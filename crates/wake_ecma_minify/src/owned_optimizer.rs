//! Adapter from the build-facing optimizer input to the owned typed pipeline.
//!
//! Build-facing values are converted once to typed edits, module options, and typed provenance.

mod templates;
pub(crate) use templates::Templates;

use std::collections::BTreeSet;
use std::error::Error as _;

use wake_common::{FxHashMap, FxHashSet, Interner, Span};
use wake_ecma_ast::{ExportDefaultKind, ModuleExportName, Pattern, Program, Statement};
use wake_ecma_semantic::{SemanticModel, SymbolId, analyze};

use crate::typed_edits::{
    LINEAR_RETENTION_LIMIT, OriginKey, TypedDefineValue, TypedEditDependency, TypedEditInput,
    TypedRemovalKind, TypedTrustedExpressionEdit, TypedTrustedRemoval, TypedValidatedDefine,
};
use crate::typed_ir::{
    DerivedOriginKind, IrNodeData, IrOrigin, SyntheticOriginKind, TypedLoweringPlan, TypedProgram,
    is_presemantic_inert_export_const,
};
use crate::typed_modules::{
    TypedLinkerLiveness, TypedModuleError, TypedModuleId, TypedModuleMode, TypedModuleOptions,
    TypedModulePlan, TypedModuleRequestEdge,
};
use crate::typed_pipeline::{
    TypedPipelineOptions, TypedPipelineReport, run_typed_pipeline_with_modules,
};
use crate::{
    MinifyDiagnostic, MinifyDiagnosticKind, NodeOrigin, OptimizationPass, OptimizeDependency,
    OptimizeInput, SyntheticReason, ValidatedDefineValue,
};

pub(crate) struct OwnedOptimizationResult {
    pub program: TypedProgram,
    pub finalization: Option<std::sync::Weak<crate::typed_modules::FinalizationSlot>>,
    pub module_plan: TypedModulePlan,
    pub report: TypedPipelineReport,
    pub retained_dependencies: Vec<OptimizeDependency>,
    pub dynamic_scope_hazard: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct ExportSymbolBinding {
    export_name: String,
    local_name: String,
    symbol_id: SymbolId,
}

fn module_symbol(semantic: &SemanticModel, name: wake_common::Atom) -> Option<SymbolId> {
    semantic
        .scopes
        .first()
        .and_then(|scope| scope.bindings.get(&name))
        .copied()
}

/// Resolve stable public export names while the parser AST and its one semantic model are both
/// alive. The resulting SymbolIds are consumed immediately by typed lowering/module planning and
/// never cross an optimizer task or persistence boundary.
fn collect_export_symbol_bindings(
    program: &Program<'_>,
    interner: &Interner,
    semantic: &SemanticModel,
) -> Vec<ExportSymbolBinding> {
    fn pattern_bindings(
        pattern: &Pattern<'_>,
        interner: &Interner,
        semantic: &SemanticModel,
        bindings: &mut Vec<ExportSymbolBinding>,
    ) {
        match pattern {
            Pattern::Ident(identifier) => {
                if let Some(symbol_id) = module_symbol(semantic, identifier.name) {
                    let name = interner.resolve(identifier.name);
                    bindings.push(ExportSymbolBinding {
                        export_name: name.clone(),
                        local_name: name,
                        symbol_id,
                    });
                }
            }
            Pattern::Array(array) => {
                for element in array.elements.iter().flatten() {
                    pattern_bindings(element, interner, semantic, bindings);
                }
            }
            Pattern::Object(object) => {
                for property in object.properties.iter() {
                    pattern_bindings(&property.value, interner, semantic, bindings);
                }
                if let Some(rest) = &object.rest {
                    pattern_bindings(&rest.argument, interner, semantic, bindings);
                }
            }
            Pattern::Assignment(assignment) => {
                pattern_bindings(&assignment.left, interner, semantic, bindings);
            }
            Pattern::Rest(rest) => {
                pattern_bindings(&rest.argument, interner, semantic, bindings);
            }
        }
    }

    let mut bindings = Vec::new();
    for statement in program.body.iter() {
        match statement {
            Statement::ExportNamed(export) => {
                if let Some(declaration) = &export.declaration {
                    match declaration {
                        Statement::VariableDeclaration(declaration) => {
                            for declarator in declaration.declarations.iter() {
                                pattern_bindings(&declarator.id, interner, semantic, &mut bindings);
                            }
                        }
                        Statement::FunctionDeclaration(function) => {
                            if let Some(identifier) = function.id
                                && let Some(symbol_id) = module_symbol(semantic, identifier.name)
                            {
                                let name = interner.resolve(identifier.name);
                                bindings.push(ExportSymbolBinding {
                                    export_name: name.clone(),
                                    local_name: name,
                                    symbol_id,
                                });
                            }
                        }
                        Statement::ClassDeclaration(class) => {
                            if let Some(identifier) = class.id
                                && let Some(symbol_id) = module_symbol(semantic, identifier.name)
                            {
                                let name = interner.resolve(identifier.name);
                                bindings.push(ExportSymbolBinding {
                                    export_name: name.clone(),
                                    local_name: name,
                                    symbol_id,
                                });
                            }
                        }
                        _ => {}
                    }
                }
                for specifier in export.specifiers.iter().filter(|_| export.source.is_none()) {
                    let export_name = match &specifier.exported {
                        ModuleExportName::Ident(identifier) => interner.resolve(identifier.name),
                        ModuleExportName::String(value) => interner.resolve(*value),
                    };
                    let ModuleExportName::Ident(local) = &specifier.local else {
                        continue;
                    };
                    if let Some(symbol_id) = module_symbol(semantic, local.name) {
                        bindings.push(ExportSymbolBinding {
                            export_name,
                            local_name: interner.resolve(local.name),
                            symbol_id,
                        });
                    }
                }
            }
            Statement::ExportDefault(export) => {
                let identifier = match &export.declaration {
                    ExportDefaultKind::Function(function) => function.id,
                    ExportDefaultKind::Class(class) => class.id,
                    ExportDefaultKind::Expression(_) => None,
                };
                if let Some(identifier) = identifier
                    && let Some(symbol_id) = module_symbol(semantic, identifier.name)
                {
                    bindings.push(ExportSymbolBinding {
                        export_name: "default".to_owned(),
                        local_name: interner.resolve(identifier.name),
                        symbol_id,
                    });
                }
            }
            _ => {}
        }
    }
    bindings
}

/// Build the parser-only half of the whole-module trivial fast path.
///
/// `Some(empty)` linker liveness is an authoritative wake_graph proof that this module has no
/// externally or locally rooted export. We still accept only a deliberately tiny statement
/// grammar here: direct export functions and strictly inert `export const` declarations may be
/// elided, while empty exports/statements and expression statements may remain. Aliases,
/// re-exports, imports, local declarations and every other statement shape fall back to the
/// ordinary semantic path.
fn pre_semantic_trivial_module_elision(
    program: &Program<'_>,
    input: &OptimizeInput<'_>,
) -> Option<TypedLoweringPlan> {
    if !input.bundled_commonjs() {
        return None;
    }
    let liveness = input.linker_liveness.as_ref()?;
    if !liveness.live_export_names().is_empty() {
        return None;
    }

    let mut plan = TypedLoweringPlan::default();
    let mut elided_any = false;
    for (ordinal, statement) in program.body.iter().enumerate() {
        match statement {
            Statement::ExportNamed(export) => match export.declaration {
                Some(Statement::FunctionDeclaration(function))
                    if export.specifiers.is_empty()
                        && export.source.is_none()
                        && export.attributes.is_none()
                        && function
                            .id
                            .is_some_and(|identifier| !identifier.span.is_dummy())
                        && !export.span.is_dummy()
                        && !function.span.is_dummy()
                        && !overlaps_trusted_input(input, export.span) =>
                {
                    plan.elide_top_level_export_function(ordinal);
                    elided_any = true;
                }
                Some(Statement::VariableDeclaration(declaration))
                    if export.specifiers.is_empty()
                        && export.source.is_none()
                        && export.attributes.is_none()
                        && !export.span.is_dummy()
                        && is_presemantic_inert_export_const(declaration)
                        && !overlaps_trusted_input(input, export.span) =>
                {
                    plan.elide_top_level_export_const(ordinal);
                    elided_any = true;
                }
                None if export.specifiers.is_empty()
                    && export.source.is_none()
                    && export.attributes.is_none() => {}
                _ => return None,
            },
            Statement::ExportDefault(export) => {
                let ExportDefaultKind::Function(function) = export.declaration else {
                    return None;
                };
                if export.span.is_dummy()
                    || function.span.is_dummy()
                    || function
                        .id
                        .is_some_and(|identifier| identifier.span.is_dummy())
                    || overlaps_trusted_input(input, export.span)
                {
                    return None;
                }
                plan.elide_top_level_export_function(ordinal);
                elided_any = true;
            }
            Statement::Empty(_) | Statement::Expression(_) => {}
            _ => return None,
        }
    }
    elided_any.then_some(plan)
}

/// Try the whole-module semantic-free owner. Rejection is not an optimizer error: it merely asks
/// the caller to run the existing parser semantic + typed lowering path.
fn lower_exact_trivial_without_semantic(
    program: &Program<'_>,
    interner: &Interner,
    input: &OptimizeInput<'_>,
) -> Option<TypedProgram> {
    let plan = pre_semantic_trivial_module_elision(program, input)?;
    let owned = TypedProgram::lower_with_plan(program, interner, None, &plan).ok()?;
    is_semantic_free_trivial_owner(&owned).then_some(owned)
}

/// Validate the residual owner with an allow-list. This is intentionally stricter than proving
/// individual expressions pure: residual expressions are kept, but none may conceal syntax which
/// needs binding analysis or dynamic-scope/module planning. New IR variants therefore fall back
/// until they are reviewed and explicitly admitted here.
fn is_semantic_free_trivial_owner(program: &TypedProgram) -> bool {
    let Some(IrNodeData::Program {
        spread_helper,
        object_spread_helper,
        for_of_helper,
        body,
        ..
    }) = program.node(program.root()).map(|node| node.data())
    else {
        return false;
    };
    if spread_helper.is_some() || object_spread_helper.is_some() || for_of_helper.is_some() {
        return false;
    }
    let Some(body) = program.list(*body) else {
        return false;
    };
    if body.items().iter().any(
        |statement| match program.node(*statement).map(|node| node.data()) {
            Some(IrNodeData::EmptyStatement | IrNodeData::ExpressionStatement { .. }) => false,
            Some(IrNodeData::ExportNamedDeclaration {
                declaration: None,
                specifiers,
                source: None,
                attributes: None,
            }) => program
                .list(*specifiers)
                .is_none_or(|specifiers| !specifiers.items().is_empty()),
            _ => true,
        },
    ) {
        return false;
    }

    program.nodes().iter().all(|node| {
        if node.is_tombstone() {
            return false;
        }
        match node.data() {
            IrNodeData::Program { .. }
            | IrNodeData::EmptyStatement
            | IrNodeData::ExpressionStatement { .. }
            | IrNodeData::NumberLiteral { .. }
            | IrNodeData::StringLiteral { .. }
            | IrNodeData::BooleanLiteral { .. }
            | IrNodeData::NullLiteral
            | IrNodeData::BigIntLiteral { .. }
            | IrNodeData::RegExpLiteral { .. }
            | IrNodeData::TemplateLiteral { .. }
            | IrNodeData::TemplateElement { .. }
            | IrNodeData::Name { .. }
            | IrNodeData::Identifier { .. }
            | IrNodeData::ArrayExpression { .. }
            | IrNodeData::Elision
            | IrNodeData::ObjectExpression { .. }
            | IrNodeData::UnaryExpression { .. }
            | IrNodeData::UpdateExpression { .. }
            | IrNodeData::BinaryExpression { .. }
            | IrNodeData::PrivateInExpression { .. }
            | IrNodeData::LogicalExpression { .. }
            | IrNodeData::AssignmentExpression { .. }
            | IrNodeData::ConditionalExpression { .. }
            | IrNodeData::MemberExpression { .. }
            | IrNodeData::SequenceExpression { .. }
            | IrNodeData::SpreadElement { .. } => true,
            IrNodeData::ObjectProperty { method, .. } => !method,
            IrNodeData::ExportNamedDeclaration {
                declaration: None,
                specifiers,
                source: None,
                attributes: None,
            } => program
                .list(*specifiers)
                .is_some_and(|specifiers| specifiers.items().is_empty()),
            // Function/arrow/class, call/new/tagged, await/yield/import/meta/this/super/with and
            // every declaration or unreviewed syntax form all land here.
            _ => false,
        }
    })
}

/// Prove which dead export function declarations never need to enter owned IR.
///
/// This deliberately recognizes only the narrow case needed by bundled CommonJS lowering with
/// exact linker liveness. A candidate is rejected when another export alias names its symbol,
/// another source occurrence references it, a direct-eval-like unresolved `eval` reference makes
/// module bindings observable, or a trusted structural edit overlaps its source. The only symbol
/// reference accepted by this first slice is one contained by the declaration itself (for example
/// direct self recursion).
fn pre_lower_export_function_elision(
    program: &Program<'_>,
    interner: &Interner,
    semantic: &SemanticModel,
    export_bindings: &[ExportSymbolBinding],
    input: &OptimizeInput<'_>,
) -> TypedLoweringPlan {
    if !input.bundled_commonjs() {
        return TypedLoweringPlan::default();
    }
    let Some(liveness) = input.linker_liveness.as_ref() else {
        return TypedLoweringPlan::default();
    };

    // The parser semantic model records reference identity but not call parents. Treating every
    // unresolved `eval` occurrence as potentially direct is intentionally conservative: it
    // prevents elision whenever source-level dynamic lookup might observe a hoisted function.
    let eval = interner.intern("eval");
    if semantic
        .references
        .iter()
        .any(|reference| reference.name == eval && reference.resolved.is_none())
    {
        return TypedLoweringPlan::default();
    }

    let mut plan = TypedLoweringPlan::default();
    for (ordinal, statement) in program.body.iter().enumerate() {
        let (function, direct_export_name) = match statement {
            Statement::ExportNamed(export) => {
                let Some(Statement::FunctionDeclaration(function)) = export.declaration else {
                    continue;
                };
                let Some(identifier) = function.id else {
                    continue;
                };
                (function, interner.resolve(identifier.name))
            }
            Statement::ExportDefault(export) => {
                let ExportDefaultKind::Function(function) = export.declaration else {
                    continue;
                };
                (function, "default".to_owned())
            }
            _ => continue,
        };
        let declaration_span = statement.span();
        if declaration_span.is_dummy()
            || function.span.is_dummy()
            || overlaps_trusted_input(input, declaration_span)
            || liveness.live_export_names().contains(&direct_export_name)
        {
            continue;
        }

        let symbol = match function.id {
            Some(identifier) => {
                if identifier.span.is_dummy() {
                    continue;
                }
                let Some(symbol) = module_symbol(semantic, identifier.name) else {
                    continue;
                };
                // Multiple declarations or a separate local export alias need a declaration to
                // remain in the pre-module semantic model. They are outside this first slice even
                // when all aliases happen to be dead.
                if semantic
                    .binding_occurrences
                    .iter()
                    .filter(|occurrence| occurrence.symbol == symbol)
                    .count()
                    != 1
                    || export_bindings
                        .iter()
                        .filter(|binding| binding.symbol_id == symbol)
                        .count()
                        != 1
                    || export_bindings.iter().any(|binding| {
                        binding.symbol_id == symbol
                            && liveness.live_export_names().contains(&binding.export_name)
                    })
                    || semantic.references.iter().any(|reference| {
                        reference.resolved == Some(symbol)
                            && (reference.span.is_dummy()
                                || !declaration_span.contains(reference.span))
                    })
                {
                    continue;
                }
                Some(symbol)
            }
            None => None,
        };

        debug_assert!(symbol.is_some() || direct_export_name == "default");
        plan.elide_top_level_export_function(ordinal);
    }
    plan
}

fn overlaps_trusted_input(input: &OptimizeInput<'_>, candidate: Span) -> bool {
    input
        .expression_edits()
        .iter()
        .map(|edit| edit.target())
        .chain(input.statement_removals().iter().copied())
        .chain(input.binding_removals().iter().copied())
        .any(|target| spans_overlap(candidate, target))
}

fn spans_overlap(left: Span, right: Span) -> bool {
    left.is_dummy()
        || right.is_dummy()
        || left.contains(right)
        || right.contains(left)
        || (left.lo < right.hi && right.lo < left.hi)
}

#[cfg(test)]
fn optimize_owned_program(
    program: &Program<'_>,
    interner: &Interner,
    input: &OptimizeInput<'_>,
) -> Result<OwnedOptimizationResult, MinifyDiagnostic> {
    optimize_with_templates(program, interner, input, None, None)
}

#[cfg(test)]
thread_local! {
    static SEMANTIC_FALLBACKS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

// These statements cannot introduce bindings or nested scopes. Keep the
// ordinary typed planner and all of its wrapper/define checks. Anything
// outside this closed set still uses the parser's semantic model.
pub fn binding_free_effects(program: &Program<'_>) -> bool {
    inspect_binding_free_effects(program, |_| {}).is_some()
}

/// Return the number of bare imports and visit each direct call receiver.
/// Discard any observations if a later statement invalidates the proof.
pub fn inspect_binding_free_effects(
    program: &Program<'_>,
    receiver: impl FnMut(wake_common::Atom),
) -> Option<usize> {
    effect_shape(program, receiver).map(|shape| shape.imports)
}

struct EffectShape {
    imports: usize,
    arguments: usize,
}

fn effect_shape(
    program: &Program<'_>,
    mut receiver: impl FnMut(wake_common::Atom),
) -> Option<EffectShape> {
    use wake_ecma_ast::{Expression, MemberProperty};
    let mut imports = 0;
    let mut arguments = 0;
    for statement in &program.body {
        match statement {
            Statement::Import(import)
                if import.specifiers.is_empty() && import.attributes.is_none() =>
            {
                imports += 1
            }
            Statement::Expression(stmt) => {
                let Expression::Call(call) = stmt.expression else {
                    return None;
                };
                let Expression::Member(member) = call.callee else {
                    return None;
                };
                let Expression::Identifier(object) = member.object else {
                    return None;
                };
                if call.optional
                    || member.optional
                    || !matches!(member.property, MemberProperty::Ident(_))
                    || !call.arguments.iter().all(|arg| {
                        matches!(
                            arg,
                            Expression::StringLiteral(_)
                                | Expression::BooleanLiteral(_)
                                | Expression::NullLiteral(_)
                        )
                    })
                {
                    return None;
                }
                arguments += call.arguments.len();
                receiver(object.name);
            }
            _ => return None,
        }
    }
    Some(EffectShape { imports, arguments })
}

pub(crate) fn optimize_with_templates(
    program: &Program<'_>,
    interner: &Interner,
    input: &OptimizeInput<'_>,
    templates: Option<&Templates>,
    bound: Option<&SemanticModel>,
) -> Result<OwnedOptimizationResult, MinifyDiagnostic> {
    let lowering_progress = wake_common::progress::step("ir-lower", String::new);
    let semantic_free = if bound.is_none()
        && !input.minify
        && input.bundled_commonjs()
        && let Some(shape) = effect_shape(program, |_| {})
    {
        TypedProgram::lower_effects(program, interner, shape.imports, shape.arguments).ok()
    } else {
        lower_exact_trivial_without_semantic(program, interner, input)
    };
    let (owned, export_bindings) = if let Some(owned) = semantic_free {
        (owned, Vec::new())
    } else {
        let local;
        let semantic = if let Some(model) = bound {
            model
        } else {
            let _progress = wake_common::progress::step("parser-semantic", String::new);
            #[cfg(test)]
            SEMANTIC_FALLBACKS.with(|count| count.set(count.get() + 1));
            local = analyze(program, interner);
            &local
        };
        let export_bindings = collect_export_symbol_bindings(program, interner, semantic);
        let mut lowering_plan =
            pre_lower_export_function_elision(program, interner, semantic, &export_bindings, input);
        lowering_plan.bundled_commonjs = input.bundled_commonjs();
        lowering_plan.aot_imports.clone_from(&input.aot_imports);
        let owned =
            TypedProgram::lower_with_plan(program, interner, Some(semantic), &lowering_plan)
                .map_err(|error| {
                    diagnostic(
                        input,
                        MinifyDiagnosticKind::InvalidIr,
                        OptimizationPass::ApplyTrustedEdits,
                        0,
                        format!("owned typed IR lowering failed: {error}"),
                    )
                })?;
        (owned, export_bindings)
    };
    drop(lowering_progress);
    let edits = typed_edit_input(input)?;
    let mut reserved_names = Vec::new();
    if input.minify {
        reserved_names.clone_from(&input.reserved_names);
        reserved_names.extend(
            export_bindings
                .iter()
                .map(|binding| binding.local_name.clone()),
        );
    }
    let pipeline_options = TypedPipelineOptions {
        minify: input.minify,
        compact_bundled_loader: input.compact_bundled_loader,
        drop_debugger: input.drop_debugger,
        drop_console: input.drop_console,
        reserved_names,
    };
    let module_options = typed_module_options(input, &export_bindings);
    let result = match templates {
        Some(templates) if input.source.len() <= 16 * 1024 => {
            templates.run(owned, &edits, &pipeline_options, &module_options)
        }
        _ => run_typed_pipeline_with_modules(owned, &edits, &pipeline_options, &module_options)
            .map(|output| (output, None)),
    };
    let ((owned, report, module_plan, dynamic_scope_hazard), finalization) =
        result.map_err(|error| {
            let unsupported_transform = error.source().is_some_and(is_unsupported_transform_source);
            let invalid_linker_liveness = error
                .source()
                .and_then(|source| source.downcast_ref::<TypedModuleError>())
                .is_some_and(|source| {
                    matches!(
                        source,
                        TypedModuleError::InvalidInput { message, .. }
                            if message.contains("linker liveness references unknown symbol")
                    )
                });
            let kind = if unsupported_transform {
                MinifyDiagnosticKind::UnsupportedTransform
            } else if error.iterations == crate::typed_pipeline::MAX_TYPED_PIPELINE_ITERATIONS
                && error.message.contains("converge")
            {
                MinifyDiagnosticKind::DidNotConverge
            } else if error.pass == OptimizationPass::ApplyTrustedEdits || invalid_linker_liveness {
                MinifyDiagnosticKind::InvalidTrustedEdit
            } else {
                MinifyDiagnosticKind::InvalidIr
            };
            diagnostic(
                input,
                kind,
                error.pass,
                error.iterations,
                pipeline_error_message(&error),
            )
        })?;
    let retained_dependencies = retained_dependencies(
        &input.dependencies,
        &report.retained_dependencies,
        module_plan.requests(),
    );

    Ok(OwnedOptimizationResult {
        program: owned,
        finalization,
        module_plan,
        report,
        retained_dependencies,
        dynamic_scope_hazard,
    })
}

fn pipeline_error_message(error: &crate::typed_pipeline::TypedPipelineError) -> String {
    let mut message = error.to_string();
    let mut source = error.source();
    while let Some(cause) = source {
        message.push_str(": ");
        message.push_str(&cause.to_string());
        source = cause.source();
    }
    message
}

fn is_unsupported_transform_source(source: &(dyn std::error::Error + 'static)) -> bool {
    source
        .downcast_ref::<crate::typed_decorators::DecoratorLoweringError>()
        .is_some_and(|source| {
            matches!(
                source,
                crate::typed_decorators::DecoratorLoweringError::Unsupported { .. }
            )
        })
        || source
            .downcast_ref::<TypedModuleError>()
            .is_some_and(|source| matches!(source, TypedModuleError::Unsupported { .. }))
}

#[cfg(test)]
thread_local! {
    static LINEAR_EDGE_PROBES: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

fn retained_dependencies(
    dependencies: &[OptimizeDependency],
    retained: &[TypedEditDependency],
    requests: &[TypedModuleRequestEdge],
) -> Vec<OptimizeDependency> {
    if dependencies.len() <= LINEAR_RETENTION_LIMIT
        || retained.len().max(requests.len()) <= LINEAR_RETENTION_LIMIT
    {
        return scan_retained_dependencies(dependencies, retained, requests);
    }

    // Unchanged imports usually have a matching request in source order.
    // Prove all edges survive before allocating either index.
    if dependencies.len() == requests.len()
        && dependencies
            .iter()
            .zip(requests)
            .all(|(dependency, request)| {
                request.specifier == dependency.specifier
                    && request.kind == dependency.kind
                    && origins_share_source_lineage(request.origin, typed_origin(dependency.origin))
            })
    {
        return dependencies.to_vec();
    }

    // The edit report has exact origins and no request kind. Only module
    // requests match by source containment, and only within the same kind.
    let exact: FxHashSet<_> = retained
        .iter()
        .map(|edge| (edge.specifier.as_str(), OriginKey(edge.origin)))
        .collect();
    let mut by_request =
        FxHashMap::<_, RequestSpans>::with_capacity_and_hasher(requests.len(), Default::default());
    for request in requests {
        by_request
            .entry((request.specifier.as_str(), request.kind))
            .or_default()
            .add(request.origin);
    }
    for group in by_request.values_mut() {
        group.prepare();
    }
    dependencies
        .iter()
        .filter(|dependency| {
            let name = dependency.specifier.as_str();
            let origin = typed_origin(dependency.origin);
            exact.contains(&(name, OriginKey(origin)))
                || by_request
                    .get(&(name, dependency.kind))
                    .is_some_and(|group| group.matches(origin))
        })
        .cloned()
        .collect()
}

fn scan_retained_dependencies(
    dependencies: &[OptimizeDependency],
    retained: &[TypedEditDependency],
    requests: &[TypedModuleRequestEdge],
) -> Vec<OptimizeDependency> {
    dependencies
        .iter()
        .filter(|dependency| {
            let origin = typed_origin(dependency.origin);
            retained.iter().any(|retained| {
                #[cfg(test)]
                LINEAR_EDGE_PROBES.set(LINEAR_EDGE_PROBES.get() + 1);
                retained.specifier == dependency.specifier && retained.origin == origin
            }) || requests.iter().any(|request| {
                #[cfg(test)]
                LINEAR_EDGE_PROBES.set(LINEAR_EDGE_PROBES.get() + 1);
                request.specifier == dependency.specifier
                    && request.kind == dependency.kind
                    && origins_share_source_lineage(request.origin, origin)
            })
        })
        .cloned()
        .collect()
}

fn origins_share_source_lineage(live: IrOrigin, dependency: IrOrigin) -> bool {
    let Some(dependency_anchor) = dependency.anchor() else {
        return true;
    };
    let Some(live_anchor) = live.anchor() else {
        return false;
    };
    live_anchor.contains(dependency_anchor) || dependency_anchor.contains(live_anchor)
}

#[derive(Default)]
struct RequestSpans {
    // Most names occur once. Keep the first span inline.
    first: Option<Span>,
    repeated: Vec<SpanBounds>,
}

struct SpanBounds {
    lo: u32,
    prefix_max_hi: u32,
    suffix_min_hi: u32,
}

impl RequestSpans {
    fn add(&mut self, origin: IrOrigin) {
        if let Some(span) = origin.anchor() {
            if self.first.is_none() {
                self.first = Some(span);
            } else {
                self.repeated.push(SpanBounds {
                    lo: span.lo,
                    prefix_max_hi: span.hi,
                    suffix_min_hi: span.hi,
                });
            }
        }
    }

    fn prepare(&mut self) {
        self.repeated.sort_unstable_by_key(|entry| entry.lo);
        let mut max_hi = 0;
        for entry in &mut self.repeated {
            max_hi = max_hi.max(entry.prefix_max_hi);
            entry.prefix_max_hi = max_hi;
        }
        let mut min_hi = u32::MAX;
        for entry in self.repeated.iter_mut().rev() {
            min_hi = min_hi.min(entry.suffix_min_hi);
            entry.suffix_min_hi = min_hi;
        }
    }

    fn matches(&self, origin: IrOrigin) -> bool {
        // An unanchored dependency matches any request in the group, even
        // if none of those requests has a source anchor.
        let Some(span) = origin.anchor() else {
            return true;
        };
        if self
            .first
            .is_some_and(|first| first.contains(span) || span.contains(first))
        {
            return true;
        }
        // Earlier starts can contain this span, later starts can be
        // contained by it. Equal starts always satisfy one direction.
        let split = self.repeated.partition_point(|entry| entry.lo < span.lo);
        (split > 0 && self.repeated[split - 1].prefix_max_hi >= span.hi)
            || self
                .repeated
                .get(split)
                .is_some_and(|entry| entry.lo == span.lo || entry.suffix_min_hi <= span.hi)
    }
}

fn typed_edit_input(input: &OptimizeInput<'_>) -> Result<TypedEditInput, MinifyDiagnostic> {
    let mut defines = Vec::with_capacity(input.defines.len());
    for define in &input.defines {
        let value = match &define.value {
            ValidatedDefineValue::Primitive(value) => TypedDefineValue::Primitive(value.clone()),
            ValidatedDefineValue::Expression(expression) => TypedDefineValue::Expression(
                required_owner(input, expression.owner(), "define expression")?,
            ),
        };
        defines.push(TypedValidatedDefine {
            key: define.key.clone(),
            value,
        });
    }

    let mut expression_edits = Vec::with_capacity(input.expression_edits().len());
    for edit in input.expression_edits() {
        expression_edits.push(TypedTrustedExpressionEdit::new(
            edit.target(),
            required_owner(input, edit.expression().owner(), "trusted expression edit")?,
        ));
    }
    let mut removals =
        Vec::with_capacity(input.statement_removals().len() + input.binding_removals().len());
    removals.extend(
        input
            .statement_removals()
            .iter()
            .copied()
            .map(|target| TypedTrustedRemoval {
                target,
                kind: TypedRemovalKind::Statement,
            }),
    );
    removals.extend(
        input
            .binding_removals()
            .iter()
            .copied()
            .map(|target| TypedTrustedRemoval {
                target,
                kind: TypedRemovalKind::Binding,
            }),
    );
    let dependencies = input
        .dependencies
        .iter()
        .map(|dependency| TypedEditDependency {
            specifier: dependency.specifier.clone(),
            origin: typed_origin(dependency.origin),
        })
        .collect();

    Ok(TypedEditInput {
        defines,
        expression_edits,
        removals,
        dependencies,
    })
}

fn required_owner(
    input: &OptimizeInput<'_>,
    owner: Option<&crate::typed_ir::TypedExpressionOwner>,
    description: &str,
) -> Result<crate::typed_ir::TypedExpressionOwner, MinifyDiagnostic> {
    owner.cloned().ok_or_else(|| {
        diagnostic(
            input,
            MinifyDiagnosticKind::InvalidTrustedEdit,
            OptimizationPass::ApplyTrustedEdits,
            0,
            format!("{description} is not backed by parser-validated owned IR"),
        )
    })
}

fn typed_module_options(
    input: &OptimizeInput<'_>,
    export_bindings: &[ExportSymbolBinding],
) -> TypedModuleOptions {
    let mode = if input.bundled_commonjs() {
        TypedModuleMode::BundledCommonJs
    } else if input.preserve_commonjs() {
        TypedModuleMode::PreserveCommonJs
    } else {
        TypedModuleMode::PreserveEsm
    };
    let module_id = TypedModuleId(
        input
            .linker_liveness
            .as_ref()
            .map_or(0, |liveness| liveness.module_id()),
    );
    let mut linker_liveness = TypedLinkerLiveness::default();
    let observed_export_names = input
        .linker_liveness
        .as_ref()
        .map(|liveness| {
            liveness
                .observed_export_names()
                .iter()
                .cloned()
                .collect::<BTreeSet<_>>()
        })
        .unwrap_or_default();
    if let Some(liveness) = &input.linker_liveness {
        for binding in export_bindings {
            if liveness.live_export_names().contains(&binding.export_name) {
                linker_liveness.insert(module_id, binding.symbol_id);
            }
        }
    }
    TypedModuleOptions {
        mode,
        module_id,
        preserve_all_exports: input.linker_liveness.is_none(),
        removable_requests: input.removable_requests.clone(),
        associated_request: input.associated_request.clone(),
        export_stars: input.linker_export_stars().to_vec(),
        observed_export_names,
        linker_liveness,
    }
}

fn typed_origin(origin: NodeOrigin) -> IrOrigin {
    match origin {
        NodeOrigin::Source(span) => IrOrigin::Source(span),
        NodeOrigin::Synthetic { anchor, reason } => match reason {
            SyntheticReason::LoweringGenerated => IrOrigin::Derived {
                anchor,
                kind: DerivedOriginKind::ParserLowering,
            },
            SyntheticReason::TrustedReplacement => IrOrigin::Synthetic {
                anchor,
                kind: SyntheticOriginKind::TrustedEdit,
            },
            SyntheticReason::OptimizerGenerated => IrOrigin::Synthetic {
                anchor,
                kind: SyntheticOriginKind::Optimization,
            },
        },
    }
}

fn diagnostic(
    input: &OptimizeInput<'_>,
    kind: MinifyDiagnosticKind,
    pass: OptimizationPass,
    iterations: usize,
    message: impl Into<String>,
) -> MinifyDiagnostic {
    MinifyDiagnostic {
        kind,
        module_name: input.module_name.clone(),
        pass: Some(pass),
        iterations,
        message: message.into(),
    }
}

#[cfg(test)]
mod tests;
