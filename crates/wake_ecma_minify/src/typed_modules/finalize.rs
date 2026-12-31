use super::{
    CurrentBinding, TypedFinalModuleFacts, TypedFinalModuleReport, TypedFinalModuleTarget,
    TypedGeneratedModuleRequest, TypedGeneratedModuleRequestRole, TypedModuleError,
    TypedModuleMode, TypedModulePhase, TypedModulePlan, TypedModuleRequestKind,
    TypedResolvedModule, allocate_runtime_binding, binding_reference, collect_reserved_names,
    derived_origin, is_receiver_position, module_error, name_record, ordinary_function_expression,
    preserved_host_global, sequence_zero, set_derived_origin, string_value,
};
use crate::typed_ir::{
    ChildRole, IrNode, IrNodeData, IrOrigin, ListId, NameRole, NodeId, TypedProgram,
};
use crate::typed_lowering::{Binding, SyntheticFactory};
use std::collections::{BTreeSet, HashMap, HashSet};
use wake_ecma_ast::LogicalOperator;
use wake_ecma_semantic::{DeclKind, SymbolId};

type Resolved<'a> = HashMap<(&'a str, TypedModuleRequestKind), &'a TypedFinalModuleTarget>;

pub(super) fn validate_final_facts(
    facts: &TypedFinalModuleFacts,
) -> Result<Resolved<'_>, TypedModuleError> {
    let mut resolved = HashMap::new();
    for module in &facts.modules {
        if module.specifier.is_empty() {
            return Err(TypedModuleError::InvalidInput {
                phase: TypedModulePhase::Finalize,
                message: "resolved module specifier must not be empty".into(),
            });
        }
        if let TypedFinalModuleTarget::External {
            rewritten_specifier,
        } = &module.target
            && rewritten_specifier.is_empty()
        {
            return Err(TypedModuleError::InvalidInput {
                phase: TypedModulePhase::Finalize,
                message: format!(
                    "external rewrite for `{}` must not be empty",
                    module.specifier
                ),
            });
        }
        if let TypedFinalModuleTarget::RuntimeDynamic { request, expose } = &module.target {
            if request.is_empty() {
                return Err(TypedModuleError::InvalidInput {
                    phase: TypedModulePhase::Finalize,
                    message: format!(
                        "runtime-owned request for `{}` must not be empty",
                        module.specifier
                    ),
                });
            }
            if module.request_kind != TypedModuleRequestKind::DynamicImport {
                return Err(TypedModuleError::InvalidInput {
                    phase: TypedModulePhase::Finalize,
                    message: format!(
                        "runtime-owned request `{}` must originate from a dynamic import",
                        module.specifier
                    ),
                });
            }
            if expose.as_ref().is_some_and(String::is_empty) {
                return Err(TypedModuleError::InvalidInput {
                    phase: TypedModulePhase::Finalize,
                    message: format!(
                        "runtime-owned request for `{}` has an empty expose identity",
                        module.specifier
                    ),
                });
            }
        }
        if let TypedFinalModuleTarget::RuntimeShared { request, scope } = &module.target
            && (request.is_empty() || scope.is_empty())
        {
            return Err(TypedModuleError::InvalidInput {
                phase: TypedModulePhase::Finalize,
                message: format!(
                    "runtime shared request and scope for `{}` must not be empty",
                    module.specifier
                ),
            });
        }
        if resolved
            .insert(
                (module.specifier.as_str(), module.request_kind),
                &module.target,
            )
            .is_some()
        {
            return Err(TypedModuleError::InvalidInput {
                phase: TypedModulePhase::Finalize,
                message: format!(
                    "duplicate final facts for `{}'/{:?}",
                    module.specifier, module.request_kind
                ),
            });
        }
    }
    let mut rewrite_keys = HashSet::new();
    for rewrite in &facts.request_rewrites {
        if rewrite.specifier.is_empty() || rewrite.rewritten_specifier.is_empty() {
            return Err(TypedModuleError::InvalidInput {
                phase: TypedModulePhase::Finalize,
                message: "kind-specific rewrites must have non-empty source and target".into(),
            });
        }
        if !rewrite_keys.insert((rewrite.specifier.as_str(), rewrite.request_kind)) {
            return Err(TypedModuleError::InvalidInput {
                phase: TypedModulePhase::Finalize,
                message: format!(
                    "duplicate kind-specific rewrite for `{}'/{:?}",
                    rewrite.specifier, rewrite.request_kind
                ),
            });
        }
    }
    Ok(resolved)
}

fn resolved_target<'a>(
    resolved: &Resolved<'a>,
    specifier: &str,
    kind: TypedModuleRequestKind,
) -> Option<&'a TypedFinalModuleTarget> {
    resolved.get(&(specifier, kind)).copied()
}

fn rewrite_with_kind<'a>(
    facts: &'a TypedFinalModuleFacts,
    specifier: &str,
    kind: TypedModuleRequestKind,
) -> Option<&'a str> {
    facts
        .request_rewrites
        .iter()
        .find(|rewrite| rewrite.specifier == specifier && rewrite.request_kind == kind)
        .map(|rewrite| rewrite.rewritten_specifier.as_str())
}

fn apply_external_rewrite(
    target: TypedFinalModuleTarget,
    facts: &TypedFinalModuleFacts,
    specifier: &str,
    kind: TypedModuleRequestKind,
) -> TypedFinalModuleTarget {
    match target {
        TypedFinalModuleTarget::External {
            rewritten_specifier,
        } => TypedFinalModuleTarget::External {
            rewritten_specifier: rewrite_with_kind(facts, specifier, kind)
                .unwrap_or(&rewritten_specifier)
                .to_owned(),
        },
        internal => internal,
    }
}

#[cfg(test)]
thread_local! {
    pub(super) static INDEXED_REQUESTS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    pub(super) static LINEAR_COMPARISONS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    pub(super) static SPELLING_WALKS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

// Scratch for a single finalization. Plans may be cloned, rebound or
// replayed, so keep the derived index out of their identity and lifetime.
struct NamespaceIndex {
    positions: Option<HashMap<SymbolId, usize>>,
    spellings: Option<HashMap<SymbolId, Option<super::NameId>>>,
}

impl NamespaceIndex {
    fn new(plan: &TypedModulePlan) -> Self {
        let requests = &plan.namespace_requests;
        let positions = (requests.len() > 16).then(|| {
            let mut positions = HashMap::with_capacity(requests.len());
            for (i, request) in requests.iter().enumerate() {
                // Preserve the first matching request as in the small table.
                positions.entry(request.symbol).or_insert(i);
            }
            positions
        });
        Self {
            positions,
            spellings: None,
        }
    }

    fn get<'p>(
        &self,
        plan: &'p TypedModulePlan,
        symbol: SymbolId,
    ) -> Option<&'p super::NamespaceRequest> {
        if let Some(positions) = &self.positions {
            #[cfg(test)]
            INDEXED_REQUESTS.set(INDEXED_REQUESTS.get() + 1);
            return positions.get(&symbol).map(|&i| &plan.namespace_requests[i]);
        }
        plan.namespace_requests.iter().find(|request| {
            #[cfg(test)]
            LINEAR_COMPARISONS.set(LINEAR_COMPARISONS.get() + 1);
            request.symbol == symbol
        })
    }

    // Namespace reads must preserve the post-mangle spelling. These
    // rewrites can copy references but never rename the sealed bindings.
    // Only build this second index if a namespace read actually survives.
    fn spelling<'p>(
        &mut self,
        program: &'p TypedProgram,
        symbol: SymbolId,
    ) -> Result<Option<&'p str>, TypedModuleError> {
        let Some(positions) = &self.positions else {
            return Ok(None);
        };
        if self.spellings.is_none() {
            #[cfg(test)]
            SPELLING_WALKS.set(SPELLING_WALKS.get() + 1);
            // Name occurrences use stable arena indices. Keep the first name
            // only when all occurrences agree. Conflicts and missing names
            // fall back to the regular diagnostic with the complete set.
            let mut names = HashMap::with_capacity(positions.len());
            for node in program.preorder_validated()? {
                let Some(IrNodeData::Name { name }) = program.node(node).map(IrNode::data) else {
                    continue;
                };
                let Some(record) = program.name(*name) else {
                    continue;
                };
                let Some(id) = record.symbol().filter(|id| positions.contains_key(id)) else {
                    continue;
                };
                let first = names.entry(id).or_insert(Some(*name));
                if let Some(previous) = first.and_then(|name| program.name(name))
                    && previous.emitted() != record.emitted()
                {
                    *first = None;
                }
            }
            self.spellings = Some(names);
        }
        Ok(self
            .spellings
            .as_ref()
            .and_then(|names| names.get(&symbol))
            .copied()
            .flatten()
            .and_then(|name| program.name(name))
            .map(|record| record.emitted()))
    }
}

pub(super) fn finalize_requests(
    program: &mut TypedProgram,
    plan: &mut TypedModulePlan,
    resolved: &Resolved<'_>,
    facts: &TypedFinalModuleFacts,
    report: &mut TypedFinalModuleReport,
    generated_module_requests: &mut Vec<TypedGeneratedModuleRequest>,
) -> Result<Option<NodeId>, TypedModuleError> {
    let mut namespaces = NamespaceIndex::new(plan);
    // The caller checked the sealed revision before any finalization edits.
    // Consume nested calls first, as in the full walk for unindexed plans.
    let nodes = if let Some(sites) = plan.request_sites.take() {
        sites.into_vec()
    } else {
        #[cfg(test)]
        super::REQUEST_SCANS.set(super::REQUEST_SCANS.get() + 1);
        program.collect_subtree(
            program.root(),
            |_| true,
            |id| {
                matches!(program.node(id)?.data(), IrNodeData::CallExpression { .. }).then_some(id)
            },
        )?
    };
    // The sealing pass preserves source order. The replacement walk runs
    // backwards, so collect the ordered dependencies before consuming sites.
    let mut first_static = None;
    let mut bindings = HashSet::new();
    let mut dependencies = Vec::new();
    if facts.ordered_async_evaluation {
        for &site in &nodes {
            let Some(IrNodeData::CallExpression {
                callee, arguments, ..
            }) = program.node(site).map(IrNode::data)
            else {
                continue;
            };
            if identifier_symbol(program, *callee) != Some(plan.static_import_request.symbol) {
                continue;
            }
            let Some(specifier) = program
                .list(*arguments)
                .and_then(|list| list.items().first())
                .and_then(|id| string_value(program, *id))
            else {
                continue;
            };
            if let Some(TypedFinalModuleTarget::Internal { module_id, .. }) =
                resolved_target(resolved, specifier, TypedModuleRequestKind::StaticImport)
            {
                first_static.get_or_insert(program.node(site).unwrap().origin());
                dependencies.push(module_id.0);
            }
        }
    }
    for node in nodes.into_iter().rev() {
        let Some(record) = program.node(node) else {
            continue;
        };
        if record.is_tombstone() {
            continue;
        }
        let IrNodeData::CallExpression {
            callee, arguments, ..
        } = record.data()
        else {
            continue;
        };
        let Some(symbol) = identifier_symbol(program, *callee) else {
            continue;
        };
        let kind = if symbol == plan.static_import_request.symbol {
            Some(TypedModuleRequestKind::StaticImport)
        } else if plan
            .require_request
            .as_ref()
            .is_some_and(|b| symbol == b.symbol)
        {
            Some(TypedModuleRequestKind::Require)
        } else if plan
            .dynamic_request
            .as_ref()
            .is_some_and(|b| symbol == b.symbol)
        {
            Some(TypedModuleRequestKind::DynamicImport)
        } else {
            None
        };
        if plan
            .default_read
            .as_ref()
            .is_some_and(|b| symbol == b.symbol)
        {
            finalize_default_read(
                program,
                plan,
                node,
                *arguments,
                resolved,
                facts,
                &namespaces,
            )?;
            report.lowered_default_reads += 1;
            continue;
        }
        if plan
            .namespace_read
            .as_ref()
            .is_some_and(|b| symbol == b.symbol)
        {
            finalize_namespace_read(
                program,
                plan,
                node,
                *arguments,
                resolved,
                facts,
                &mut namespaces,
            )?;
            continue;
        }
        let Some(kind) = kind else { continue };
        let arguments = program
            .list(*arguments)
            .expect("validated request arguments")
            .items()
            .to_vec();
        if arguments.is_empty() {
            return Err(module_error(
                TypedModulePhase::Finalize,
                Some(node),
                "module request sentinel has no source argument",
            ));
        }
        let specifier = string_value(program, arguments[0])
            .ok_or_else(|| {
                module_error(
                    TypedModulePhase::Finalize,
                    Some(arguments[0]),
                    "module request source is not a string literal",
                )
            })?
            .to_owned();
        let target = resolved_target(resolved, &specifier, kind)
            .cloned()
            .unwrap_or_else(|| TypedFinalModuleTarget::External {
                rewritten_specifier: rewrite_with_kind(facts, &specifier, kind)
                    .unwrap_or(&specifier)
                    .to_owned(),
            });
        let target = apply_external_rewrite(target, facts, &specifier, kind);
        let request_role = if kind == TypedModuleRequestKind::StaticImport
            && static_request_value_is_discarded(program, node)
            && matches!(
                target,
                TypedFinalModuleTarget::Internal {
                    async_dependency: false,
                    ..
                }
            ) {
            TypedGeneratedModuleRequestRole::DiscardedStatic
        } else {
            TypedGeneratedModuleRequestRole::Value
        };
        let origin = program.node(node).expect("request node").origin();
        let replacement = match kind {
            TypedModuleRequestKind::StaticImport => {
                if arguments.len() != 1 {
                    return Err(module_error(
                        TypedModulePhase::Finalize,
                        Some(node),
                        "static request sentinel must have exactly one argument",
                    ));
                }
                report.lowered_static_requests += 1;
                let namespace = request_namespace_symbol(program, node);
                // Only move an entire generated namespace declaration. Arbitrary
                // expressions and CJS interop still run after dependency evaluation.
                if facts.ordered_async_evaluation
                    && namespace.is_some()
                    && matches!(
                        target,
                        TypedFinalModuleTarget::Internal {
                            async_dependency: true,
                            ..
                        } | TypedFinalModuleTarget::Internal { is_esm: true, .. }
                    )
                    && let Some(decl) = program
                        .node(node)
                        .and_then(IrNode::parent)
                        .and_then(|p| program.node(p.parent()))
                        .and_then(IrNode::parent)
                    && let Some(IrNodeData::VariableDeclaration { declarations, .. }) =
                        program.node(decl.parent()).map(IrNode::data)
                    && program
                        .list(*declarations)
                        .is_some_and(|l| l.items().len() == 1)
                {
                    bindings.insert(decl.parent());
                }
                let namespace_interop = namespace.is_some_and(|symbol| {
                    namespaces
                        .get(plan, symbol)
                        .is_some_and(|request| request.requires_namespace_interop)
                        && !matches!(
                            target,
                            TypedFinalModuleTarget::Internal { is_esm: true, .. }
                        )
                });
                final_static_request(
                    program,
                    plan,
                    &target,
                    origin,
                    if facts.ordered_async_evaluation {
                        StaticLoad::Scheduled
                    } else {
                        StaticLoad::Await
                    },
                    namespace_interop,
                    report,
                )?
            }
            TypedModuleRequestKind::Require => {
                if arguments.len() != 1 {
                    return Err(module_error(
                        TypedModulePhase::Finalize,
                        Some(node),
                        "require sentinel must have exactly one argument",
                    ));
                }
                report.lowered_require_requests += 1;
                final_static_request(
                    program,
                    plan,
                    &target,
                    origin,
                    StaticLoad::Require,
                    false,
                    report,
                )?
            }
            TypedModuleRequestKind::DynamicImport => {
                if arguments.len() > 2 {
                    return Err(module_error(
                        TypedModulePhase::Finalize,
                        Some(node),
                        "dynamic request sentinel has too many arguments",
                    ));
                }
                let options = arguments
                    .get(1)
                    .copied()
                    .map(|options| program.clone_detached_subtree(options))
                    .transpose()?;
                report.lowered_dynamic_requests += 1;
                final_dynamic_request(
                    program,
                    plan,
                    &target,
                    options,
                    origin,
                    facts.lower_external_dynamic_to_require,
                )?
            }
        };
        program.replace_node(node, replacement.root)?;
        if let (Some(target_node), TypedFinalModuleTarget::Internal { module_id, .. }) =
            (replacement.target_node, &target)
        {
            generated_module_requests.push(TypedGeneratedModuleRequest {
                target_node,
                target: *module_id,
                role: request_role,
                specifier: specifier.clone(),
                kind,
            });
        }
    }
    if facts.ordered_async_evaluation {
        let origin = first_static.unwrap_or_else(|| program.node(program.root()).unwrap().origin());
        let native = plan.has_top_level_await && super::prepare_module_awaits(program)?;
        let (gate, registration) =
            enter_static_dependencies(program, plan, origin, &dependencies, native)?;
        let body = super::program_body(program)?;
        let prefix = super::directive_prefix_len(program, body);
        if bindings.is_empty() {
            program.splice_list(body, prefix..prefix, &[gate])?;
        } else {
            let mut statements = program.take_program_statements(body);
            let (mut early, late): (Vec<_>, Vec<_>) = statements
                .drain(prefix..)
                .partition(|id| bindings.contains(id));
            statements.append(&mut early);
            statements.push(gate);
            statements.extend(late);
            program.splice_list(body, 0..0, &statements)?;
        }
        return Ok(registration);
    }
    Ok(None)
}

/// Static imports are module-top-level syntax. Statement merging may place their generated request
/// into a root sequence, so walk only through direct sequence parents and require the enclosing
/// expression statement to belong to the Program body. A non-final sequence operand is discarded
/// regardless of the outer value; the final operand is discarded only when that outer sequence is.
fn static_request_value_is_discarded(program: &TypedProgram, request: NodeId) -> bool {
    let mut current = request;
    loop {
        let Some(parent_link) = program.node(current).and_then(IrNode::parent) else {
            return false;
        };
        let parent = parent_link.parent();
        match program.node(parent).map(IrNode::data) {
            Some(IrNodeData::SequenceExpression { expressions }) => {
                let Some(items) = program.list(*expressions).map(|list| list.items()) else {
                    return false;
                };
                let Some(&last) = items.last() else {
                    return false;
                };
                // Parent/list membership was validated before finalization. Only the final
                // sequence element contributes the sequence value, so this proof remains O(1)
                // even for generated barrels with thousands of adjacent requests.
                if last != current {
                    return sequence_is_in_program_expression_statement(program, parent);
                }
                current = parent;
            }
            Some(IrNodeData::ExpressionStatement { expression, .. }) if *expression == current => {
                return expression_statement_is_in_program(program, parent);
            }
            _ => return false,
        }
    }
}

fn sequence_is_in_program_expression_statement(
    program: &TypedProgram,
    mut sequence: NodeId,
) -> bool {
    loop {
        let Some(parent) = program
            .node(sequence)
            .and_then(IrNode::parent)
            .map(|link| link.parent())
        else {
            return false;
        };
        match program.node(parent).map(IrNode::data) {
            Some(IrNodeData::SequenceExpression { .. }) => sequence = parent,
            Some(IrNodeData::ExpressionStatement { expression, .. }) if *expression == sequence => {
                return expression_statement_is_in_program(program, parent);
            }
            _ => return false,
        }
    }
}

fn expression_statement_is_in_program(program: &TypedProgram, statement: NodeId) -> bool {
    program
        .node(statement)
        .and_then(IrNode::parent)
        .is_some_and(|parent| {
            matches!(
                program.node(parent.parent()).map(IrNode::data),
                Some(IrNodeData::Program { .. })
            )
        })
}

pub(super) fn identifier_symbol(program: &TypedProgram, node: NodeId) -> Option<SymbolId> {
    name_record(program, node).and_then(|(_, name)| name.symbol())
}

fn request_namespace_symbol(program: &TypedProgram, request: NodeId) -> Option<SymbolId> {
    let declarator = program.node(request)?.parent()?.parent();
    let IrNodeData::VariableDeclarator { binding, .. } = program.node(declarator)?.data() else {
        return None;
    };
    identifier_symbol(program, *binding)
}

struct FinalizedModuleRequest {
    root: NodeId,
    target_node: Option<NodeId>,
}

// The generator continuation of a synchronous importer resumes in the same
// job as the last dependency. Only a genuine TLA body may incur an await tick.
fn enter_static_dependencies(
    program: &mut TypedProgram,
    plan: &TypedModulePlan,
    origin: IrOrigin,
    deps: &[u32],
    native: bool,
) -> Result<(NodeId, Option<NodeId>), TypedModuleError> {
    let f = SyntheticFactory::new(program);
    let require = binding_reference(&f, &plan.runtime.internal_require)?;
    let enter = f.member(require, "enter")?;
    let ids = deps
        .iter()
        .map(|id| f.number(f64::from(*id)))
        .collect::<Result<Vec<_>, _>>()?;
    let module = || binding_reference(&f, &plan.runtime.module);
    let mut args = vec![module()?, f.array(ids)?];
    if plan.has_top_level_await {
        args.push(f.boolean(true)?);
    }
    let enter = f.call(enter, args)?;
    // Only a native async iterator fetched early for a live binding has
    // to yield. Otherwise it must start synchronously in evaluation order.
    let (test, registration) = if native {
        (
            f.member(module()?, "linking")?,
            Some(f.expression_statement(enter)?),
        )
    } else {
        (enter, None)
    };
    let wait = f
        .program
        .borrow_mut()
        .append_detached_node_with(derived_origin(origin), |_| {
            Ok(IrNodeData::YieldExpression {
                argument: None,
                delegate: false,
            })
        })?;
    Ok((
        f.expression_statement(f.logical(LogicalOperator::And, test, wait)?)?,
        registration,
    ))
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum StaticLoad {
    Require,
    Await,
    Scheduled,
}

fn final_static_request(
    program: &mut TypedProgram,
    plan: &mut TypedModulePlan,
    target: &TypedFinalModuleTarget,
    origin: IrOrigin,
    load: StaticLoad,
    namespace_interop: bool,
    report: &mut TypedFinalModuleReport,
) -> Result<FinalizedModuleRequest, TypedModuleError> {
    let factory = SyntheticFactory::new(program);
    let (loaded, target_node) = match target {
        TypedFinalModuleTarget::External {
            rewritten_specifier,
        } => {
            let source = factory.string(rewritten_specifier)?;
            let require = if plan.mode == TypedModuleMode::BundledCommonJs {
                plan.runtime_capabilities.external_require = true;
                let require = binding_reference(&factory, &plan.runtime.internal_require)?;
                factory.member(require, "external")?
            } else {
                preserved_host_global(&factory, plan, "require")?
            };
            let call = factory.call(require, vec![source])?;
            set_derived_origin(&factory, call, origin).map(|root| (root, None))
        }
        TypedFinalModuleTarget::Internal {
            module_id,
            async_dependency,
            is_esm,
            ..
        } => {
            let id = factory.number(f64::from(module_id.0))?;
            let require = binding_reference(&factory, &plan.runtime.internal_require)?;
            let require = if (*async_dependency || *is_esm) && load == StaticLoad::Scheduled {
                report.requires_async_module |= *async_dependency;
                factory.member(require, "namespace")?
            } else {
                require
            };
            let call = factory.call(require, vec![id])?;
            let call = set_derived_origin(&factory, call, origin)?;
            if *async_dependency && load == StaticLoad::Await {
                report.requires_async_module = true;
                let awaited = factory
                    .program
                    .borrow_mut()
                    .append_detached_node_with(derived_origin(origin), |_| {
                        Ok(IrNodeData::AwaitExpression { argument: call })
                    })?;
                Ok((awaited, Some(id)))
            } else {
                Ok((call, Some(id)))
            }
        }
        TypedFinalModuleTarget::RuntimeDynamic { request, .. } => {
            Err(TypedModuleError::InvalidInput {
                phase: TypedModulePhase::Finalize,
                message: format!(
                    "runtime-owned request `{request}` cannot be emitted by a static import or require"
                ),
            })
        }
        TypedFinalModuleTarget::RuntimeShared { request, scope } => {
            plan.runtime_capabilities.shared = true;
            let require = binding_reference(&factory, &plan.runtime.internal_require)?;
            let shared = factory.member(require, "shared")?;
            let request = factory.string(request)?;
            let scope = factory.string(scope)?;
            let call = factory.call(shared, vec![request, scope])?;
            set_derived_origin(&factory, call, origin).map(|root| (root, None))
        }
    }?;
    let root = if namespace_interop {
        namespace_interop_expression(&factory, plan, loaded, origin)
    } else {
        Ok(loaded)
    }?;
    Ok(FinalizedModuleRequest { root, target_node })
}

fn final_dynamic_request(
    program: &mut TypedProgram,
    plan: &mut TypedModulePlan,
    target: &TypedFinalModuleTarget,
    options: Option<NodeId>,
    origin: IrOrigin,
    lower_external_to_require: bool,
) -> Result<FinalizedModuleRequest, TypedModuleError> {
    let factory = SyntheticFactory::new(program);
    match target {
        TypedFinalModuleTarget::External {
            rewritten_specifier,
        } => {
            let source = factory.string(rewritten_specifier)?;
            if lower_external_to_require && options.is_none() {
                let (external, resolve) = if plan.mode == TypedModuleMode::BundledCommonJs {
                    plan.runtime_capabilities.external_require = true;
                    plan.runtime_capabilities.promise_resolve = true;
                    let require = binding_reference(&factory, &plan.runtime.internal_require)?;
                    let external = factory.member(require, "external")?;
                    let require = binding_reference(&factory, &plan.runtime.internal_require)?;
                    let resolve = factory.member(require, "promiseResolve")?;
                    (external, resolve)
                } else {
                    let external = preserved_host_global(&factory, plan, "require")?;
                    let promise = preserved_host_global(&factory, plan, "Promise")?;
                    let resolve = factory.member(promise, "resolve")?;
                    (external, resolve)
                };
                let loaded = factory.call(external, vec![source])?;
                // import() always returns a promise, even if the factory throws.
                // Defer the load so reentrant imports cannot see a partial record.
                let ready = factory.call(resolve, vec![])?;
                let then = factory.member(ready, "then")?;
                let thunk = ordinary_function_expression(&factory, &[], loaded)?;
                let promise = factory.call(then, vec![thunk])?;
                let then = factory.member(promise, "then")?;
                let namespace = namespace_interop_function(&factory, plan)?;
                let call = factory.call(then, vec![namespace])?;
                return set_derived_origin(&factory, call, origin).map(|root| {
                    FinalizedModuleRequest {
                        root,
                        target_node: None,
                    }
                });
            }
            let root = factory
                .program
                .borrow_mut()
                .append_detached_node_with(derived_origin(origin), |_| {
                    Ok(IrNodeData::ImportExpression { source, options })
                })?;
            Ok(FinalizedModuleRequest {
                root,
                target_node: None,
            })
        }
        TypedFinalModuleTarget::Internal {
            module_id,
            dynamic_chunk,
            is_esm,
            ..
        } => {
            let id = factory.number(f64::from(module_id.0))?;
            if let Some(chunk) = dynamic_chunk {
                let require = binding_reference(&factory, &plan.runtime.internal_require)?;
                let import = factory.member(require, "import")?;
                let chunk = factory.number(f64::from(chunk.0))?;
                // Project ESM directly. Wrapping after Promise resolution would
                // turn a user-exported then() result into a CJS default export.
                let mut args = vec![chunk, id];
                if *is_esm {
                    // Both chunk runtimes test truthiness. A numeric flag saves
                    // one byte per dynamic ESM import compared with minified true.
                    args.push(factory.number(1.0)?);
                }
                let call = factory.call(import, args)?;
                set_derived_origin(&factory, call, origin).map(|root| FinalizedModuleRequest {
                    root,
                    target_node: Some(id),
                })
            } else {
                let require = binding_reference(&factory, &plan.runtime.internal_require)?;
                let loaded = factory.call(require, vec![id])?;
                plan.runtime_capabilities.promise_resolve = true;
                let resolve = binding_reference(&factory, &plan.runtime.internal_require)?;
                let resolve = factory.member(resolve, "promiseResolve")?;
                // import() always returns a promise, even if the factory throws.
                // Defer the load so reentrant imports cannot see a partial record.
                let ready = factory.call(resolve, vec![])?;
                let then = factory.member(ready, "then")?;
                let thunk = ordinary_function_expression(&factory, &[], loaded)?;
                let promise = factory.call(then, vec![thunk])?;
                let call = if *is_esm {
                    promise
                } else {
                    let then = factory.member(promise, "then")?;
                    let namespace = namespace_interop_function(&factory, plan)?;
                    factory.call(then, vec![namespace])?
                };
                set_derived_origin(&factory, call, origin).map(|root| FinalizedModuleRequest {
                    root,
                    target_node: Some(id),
                })
            }
        }
        TypedFinalModuleTarget::RuntimeDynamic { request, expose } => {
            if options.is_some() {
                return Err(TypedModuleError::InvalidInput {
                    phase: TypedModulePhase::Finalize,
                    message: format!(
                        "runtime-owned request `{request}` does not support import attributes"
                    ),
                });
            }
            plan.runtime_capabilities.runtime_import = true;
            let require = binding_reference(&factory, &plan.runtime.internal_require)?;
            let runtime_import = factory.member(require, "runtimeImport")?;
            let request = factory.string(request)?;
            let mut arguments = vec![request];
            if let Some(expose) = expose {
                arguments.push(factory.string(expose)?);
            }
            let call = factory.call(runtime_import, arguments)?;
            set_derived_origin(&factory, call, origin).map(|root| FinalizedModuleRequest {
                root,
                target_node: None,
            })
        }
        TypedFinalModuleTarget::RuntimeShared { request, scope } => {
            if options.is_some() {
                return Err(TypedModuleError::InvalidInput {
                    phase: TypedModulePhase::Finalize,
                    message: format!(
                        "runtime shared request `{request}` does not support import attributes"
                    ),
                });
            }
            plan.runtime_capabilities.shared = true;
            plan.runtime_capabilities.promise_resolve = true;
            let require = binding_reference(&factory, &plan.runtime.internal_require)?;
            let shared = factory.member(require, "shared")?;
            let request = factory.string(request)?;
            let scope = factory.string(scope)?;
            let loaded = factory.call(shared, vec![request, scope])?;
            let resolve = binding_reference(&factory, &plan.runtime.internal_require)?;
            let resolve = factory.member(resolve, "promiseResolve")?;
            let promise = factory.call(resolve, vec![loaded])?;
            let then = factory.member(promise, "then")?;
            let namespace = namespace_interop_function(&factory, plan)?;
            let call = factory.call(then, vec![namespace])?;
            set_derived_origin(&factory, call, origin).map(|root| FinalizedModuleRequest {
                root,
                target_node: None,
            })
        }
    }
}

fn namespace_interop_expression(
    factory: &SyntheticFactory<'_>,
    plan: &mut TypedModulePlan,
    loaded: NodeId,
    origin: IrOrigin,
) -> Result<NodeId, TypedModuleError> {
    let wrapper = namespace_interop_function(factory, plan)?;
    let call = factory.call(wrapper, vec![loaded])?;
    set_derived_origin(factory, call, origin)
}

fn namespace_interop_function(
    factory: &SyntheticFactory<'_>,
    plan: &mut TypedModulePlan,
) -> Result<NodeId, TypedModuleError> {
    let mut reserved = collect_reserved_names(&factory.program.borrow());
    let value = allocate_runtime_binding(
        &mut factory.program.borrow_mut(),
        &mut reserved,
        "__wake_namespace_value",
        DeclKind::Param,
    )?;
    plan.local_bindings.push(value.clone());
    let value = Binding::from(&value);

    let truthy = factory.reference(&value)?;
    let marker_object = factory.reference(&value)?;
    let marker = factory.member(marker_object, "__esModule")?;
    let test = factory.logical(LogicalOperator::And, truthy, marker)?;
    let consequent = factory.reference(&value)?;

    let assign = if plan.mode == TypedModuleMode::BundledCommonJs {
        plan.runtime_capabilities.object_assign = true;
        let require = binding_reference(factory, &plan.runtime.internal_require)?;
        factory.member(require, "objectAssign")?
    } else {
        let object = preserved_host_global(factory, plan, "Object")?;
        factory.member(object, "assign")?
    };
    let empty = factory.object(Vec::new())?;
    let named = factory.reference(&value)?;
    let default_value = factory.reference(&value)?;
    let default_property = factory.data_property("default", default_value)?;
    let default_object = factory.object(vec![default_property])?;
    let alternate = factory.call(assign, vec![empty, named, default_object])?;
    let body = factory.conditional(test, consequent, alternate)?;
    ordinary_function_expression(factory, std::slice::from_ref(&value), body)
}

fn finalize_namespace_read(
    program: &mut TypedProgram,
    plan: &mut TypedModulePlan,
    request: NodeId,
    arguments: ListId,
    resolved: &Resolved<'_>,
    facts: &TypedFinalModuleFacts,
    namespaces: &mut NamespaceIndex,
) -> Result<(), TypedModuleError> {
    let arguments = program
        .list(arguments)
        .expect("validated namespace-read arguments")
        .items()
        .to_vec();
    if arguments.len() != 1 {
        return Err(module_error(
            TypedModulePhase::Finalize,
            Some(request),
            "namespace-read sentinel must have exactly one raw namespace argument",
        ));
    }
    let raw_symbol = identifier_symbol(program, arguments[0]).ok_or_else(|| {
        module_error(
            TypedModulePhase::Finalize,
            Some(arguments[0]),
            "namespace-read argument has no owned SymbolId",
        )
    })?;
    let specifier = namespaces
        .get(plan, raw_symbol)
        .map(|r| r.specifier.as_str())
        .ok_or_else(|| {
            module_error(
                TypedModulePhase::Finalize,
                Some(request),
                format!("raw namespace symbol {raw_symbol} has no module request"),
            )
        })?
        .to_owned();
    let target = resolved_target(resolved, &specifier, TypedModuleRequestKind::StaticImport)
        .cloned()
        .unwrap_or_else(|| TypedFinalModuleTarget::External {
            rewritten_specifier: rewrite_with_kind(
                facts,
                &specifier,
                TypedModuleRequestKind::StaticImport,
            )
            .unwrap_or(&specifier)
            .to_owned(),
        });
    let origin = program.node(request).expect("namespace read").origin();
    let raw = binding_for_symbol_current(program, raw_symbol, namespaces)?;
    let factory = SyntheticFactory::new(program);
    let raw = current_binding_reference(&factory, &raw)?;
    let replacement = match target {
        TypedFinalModuleTarget::Internal { is_esm: true, .. } => {
            set_derived_origin(&factory, raw, origin)?
        }
        TypedFinalModuleTarget::Internal { is_esm: false, .. }
        | TypedFinalModuleTarget::External { .. }
        | TypedFinalModuleTarget::RuntimeDynamic { .. }
        | TypedFinalModuleTarget::RuntimeShared { .. } => {
            namespace_interop_expression(&factory, plan, raw, origin)?
        }
    };
    factory
        .program
        .borrow_mut()
        .replace_node(request, replacement)?;
    Ok(())
}

fn finalize_default_read(
    program: &mut TypedProgram,
    plan: &TypedModulePlan,
    request: NodeId,
    arguments: ListId,
    resolved: &Resolved<'_>,
    facts: &TypedFinalModuleFacts,
    namespaces: &NamespaceIndex,
) -> Result<(), TypedModuleError> {
    let arguments = program
        .list(arguments)
        .expect("validated default-read arguments")
        .items()
        .to_vec();
    if arguments.len() != 1 {
        return Err(module_error(
            TypedModulePhase::Finalize,
            Some(request),
            "default-read sentinel must have exactly one namespace argument",
        ));
    }
    let namespace_symbol = identifier_symbol(program, arguments[0]).ok_or_else(|| {
        module_error(
            TypedModulePhase::Finalize,
            Some(arguments[0]),
            "default-read namespace has no owned SymbolId",
        )
    })?;
    let specifier = namespaces
        .get(plan, namespace_symbol)
        .map(|r| r.specifier.as_str())
        .ok_or_else(|| {
            module_error(
                TypedModulePhase::Finalize,
                Some(request),
                format!("namespace symbol {namespace_symbol} has no module request"),
            )
        })?;
    let target = resolved_target(resolved, specifier, TypedModuleRequestKind::StaticImport)
        .cloned()
        .unwrap_or_else(|| TypedFinalModuleTarget::External {
            rewritten_specifier: rewrite_with_kind(
                facts,
                specifier,
                TypedModuleRequestKind::StaticImport,
            )
            .unwrap_or(specifier)
            .to_owned(),
        });
    let origin = program.node(request).expect("default read").origin();
    let strip_receiver = is_receiver_position(program, request);
    let factory = SyntheticFactory::new(program);
    let replacement = match target {
        TypedFinalModuleTarget::Internal { is_esm: true, .. } => {
            let object = factory
                .program
                .borrow_mut()
                .clone_detached_subtree(arguments[0])?;
            let member = factory.member(object, "default")?;
            if strip_receiver {
                sequence_zero(&factory, member, origin)?
            } else {
                set_derived_origin(&factory, member, origin)?
            }
        }
        TypedFinalModuleTarget::Internal { is_esm: false, .. }
        | TypedFinalModuleTarget::External { .. }
        | TypedFinalModuleTarget::RuntimeDynamic { .. }
        | TypedFinalModuleTarget::RuntimeShared { .. } => {
            let test_object = factory
                .program
                .borrow_mut()
                .clone_detached_subtree(arguments[0])?;
            let marker_object = factory
                .program
                .borrow_mut()
                .clone_detached_subtree(arguments[0])?;
            let marker = factory.member(marker_object, "__esModule")?;
            let test = factory.logical(LogicalOperator::And, test_object, marker)?;
            let consequent_object = factory
                .program
                .borrow_mut()
                .clone_detached_subtree(arguments[0])?;
            let consequent = factory.member(consequent_object, "default")?;
            let alternate = factory
                .program
                .borrow_mut()
                .clone_detached_subtree(arguments[0])?;
            let conditional = factory.conditional(test, consequent, alternate)?;
            set_derived_origin(&factory, conditional, origin)?
        }
    };
    factory
        .program
        .borrow_mut()
        .replace_node(request, replacement)?;
    Ok(())
}

fn binding_for_symbol_current(
    program: &TypedProgram,
    symbol: SymbolId,
    namespaces: &mut NamespaceIndex,
) -> Result<CurrentBinding, TypedModuleError> {
    let original_name = program
        .symbol(symbol)
        .ok_or_else(|| {
            module_error(
                TypedModulePhase::Finalize,
                None,
                format!("unknown namespace symbol {symbol}"),
            )
        })?
        .original_name()
        .to_owned();
    if let Some(spelling) = namespaces.spelling(program, symbol)? {
        return Ok(CurrentBinding {
            original_name,
            emitted_name: spelling.to_owned(),
            symbol,
        });
    }
    let emitted = program
        .preorder_validated()?
        .into_iter()
        .filter_map(|node| {
            let IrNodeData::Name { name } = program.node(node)?.data() else {
                return None;
            };
            let name = program.name(*name)?;
            (name.symbol() == Some(symbol)).then(|| name.emitted().to_owned())
        })
        .collect::<BTreeSet<_>>();
    if emitted.len() != 1 {
        return Err(module_error(
            TypedModulePhase::Finalize,
            None,
            format!(
                "namespace symbol {symbol} must have one current emitted spelling, found {emitted:?}"
            ),
        ));
    }
    Ok(CurrentBinding {
        original_name,
        emitted_name: emitted.into_iter().next().expect("one spelling"),
        symbol,
    })
}

fn current_binding_reference(
    factory: &SyntheticFactory<'_>,
    binding: &CurrentBinding,
) -> Result<NodeId, TypedModuleError> {
    let identifier = factory.identifier(
        &binding.original_name,
        NameRole::Reference,
        Some(binding.symbol),
    )?;
    if binding.original_name != binding.emitted_name {
        let occurrence = {
            let program = factory.program.borrow();
            let IrNodeData::Identifier { name } =
                program.node(identifier).expect("new identifier").data()
            else {
                unreachable!()
            };
            let IrNodeData::Name { name } = program.node(*name).expect("new name").data() else {
                unreachable!()
            };
            *name
        };
        factory
            .program
            .borrow_mut()
            .set_emitted_name(occurrence, &binding.emitted_name)?;
    }
    Ok(identifier)
}

pub(super) fn rewrite_native_specifiers(
    program: &mut TypedProgram,
    facts: &TypedFinalModuleFacts,
    report: &mut TypedFinalModuleReport,
) -> Result<(), TypedModuleError> {
    // Internal targets and dynamic rewrites are already handled by finalize_requests.
    // Only a static rewrite or external static target can affect a native declaration.
    if !facts
        .request_rewrites
        .iter()
        .any(|rewrite| rewrite.request_kind == TypedModuleRequestKind::StaticImport)
        && !facts.modules.iter().any(|module| {
            module.request_kind == TypedModuleRequestKind::StaticImport
                && matches!(module.target, TypedFinalModuleTarget::External { .. })
        })
    {
        return Ok(());
    }
    let nodes = program.preorder_validated()?;
    for node in nodes {
        let Some(link) = program.node(node).and_then(|node| node.parent()) else {
            continue;
        };
        if !matches!(
            link.role(),
            ChildRole::ImportSource | ChildRole::ModuleSource
        ) {
            continue;
        }
        // Dynamic imports were already finalized with their DynamicImport rewrite profile.
        // Their source edge also uses `ImportSource`, so do not overwrite it with the static
        // import/re-export profile while rewriting native module declarations.
        if matches!(
            program.node(link.parent()).map(|node| node.data()),
            Some(IrNodeData::ImportExpression { .. })
        ) {
            continue;
        }
        let Some(source) = string_value(program, node).map(str::to_owned) else {
            continue;
        };
        let rewrite = rewrite_with_kind(facts, &source, TypedModuleRequestKind::StaticImport)
            .or_else(|| {
                match facts.modules.iter().find(|entry| {
                    entry.specifier == source
                        && entry.request_kind == TypedModuleRequestKind::StaticImport
                }) {
                    Some(TypedResolvedModule {
                        target:
                            TypedFinalModuleTarget::External {
                                rewritten_specifier,
                            },
                        ..
                    }) => Some(rewritten_specifier.as_str()),
                    _ => None,
                }
            });
        let Some(rewrite) = rewrite else { continue };
        if rewrite == source {
            continue;
        }
        match program.node(node).expect("native source").data() {
            IrNodeData::StringLiteral { .. } => program.replace_node_data(
                node,
                IrNodeData::StringLiteral {
                    value: rewrite.into(),
                },
            )?,
            IrNodeData::Name { name } => program.set_emitted_name(*name, rewrite.to_owned())?,
            _ => unreachable!("string_value accepted only literal/name syntax"),
        }
        report.rewritten_native_specifiers += 1;
    }
    Ok(())
}

pub(super) fn rewrite_resource_urls(
    program: &mut TypedProgram,
    facts: &TypedFinalModuleFacts,
) -> Result<(), TypedModuleError> {
    if facts.resource_urls.is_empty() {
        return Ok(());
    }
    for node in program.preorder_validated()? {
        let Some(record) = program.node(node) else {
            continue;
        };
        let IrNodeData::StringLiteral { value } = record.data() else {
            continue;
        };
        let span = match record.origin() {
            IrOrigin::Source(span) => Some(span),
            IrOrigin::Derived { anchor, .. } | IrOrigin::Synthetic { anchor, .. } => anchor,
        };
        let Some((_, _, url)) = facts.resource_urls.iter().find(|(source_span, source, _)| {
            span == Some(*source_span) && value.as_str() == Some(source.as_str())
        }) else {
            continue;
        };
        program.replace_node_data(node, IrNodeData::StringLiteral { value: url.into() })?;
    }
    Ok(())
}
