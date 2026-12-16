//! Restore source-only TypeScript bindings and queries after resolving the executable AST.

use super::{
    BindingOccurrence, DeclKind, ExportCollector, QueryCollector, Scope, ScopeId, ScopeKind,
    SemanticModel, SourceSemanticInput, SourceSemanticModel, Symbol, SymbolId,
    analyze_with_exports,
};
use wake_common::{Atom, FxHashMap, FxHashSet, Interner, Span};
use wake_ecma_ast::{
    Program, SourceIdentifierRole, SourceNamespace, SourceNode, SourceNodeKind,
    SourceValueBindingKind,
};

fn insert_source_binding(
    model: &mut SemanticModel,
    name: Atom,
    span: Span,
    scope: ScopeId,
    decl_kind: DeclKind,
) -> SymbolId {
    let symbol = if let Some(&symbol) = model.scopes[scope as usize].bindings.get(&name) {
        symbol
    } else {
        let symbol = model.symbols.len() as SymbolId;
        model.symbols.push(Symbol {
            name,
            decl_kind,
            scope,
            span,
        });
        model.scopes[scope as usize].bindings.insert(name, symbol);
        symbol
    };
    if !model
        .binding_occurrences
        .iter()
        .any(|binding| binding.name == name && binding.span == span && binding.scope == scope)
    {
        model.binding_occurrences.push(BindingOccurrence {
            name,
            span,
            scope,
            symbol,
            decl_kind,
        });
    }
    symbol
}

fn ambient_namespace_is_eligible(namespace: &SourceNamespace, syntax: &[SourceNode]) -> bool {
    if !namespace.is_ambient || namespace.ambient.is_some() || namespace.body.is_none() {
        return false;
    }
    let mut parent = syntax.get(namespace.node).and_then(|node| node.parent);
    while let Some(index) = parent {
        if syntax
            .get(index)
            .is_some_and(|node| node.kind == SourceNodeKind::TsAmbientModule)
        {
            return false;
        }
        parent = syntax.get(index).and_then(|node| node.parent);
    }
    true
}

fn ambient_module_is_eligible(namespace: &SourceNamespace, syntax: &[SourceNode]) -> bool {
    if namespace.ambient.is_none() || namespace.body.is_none() {
        return false;
    }
    let mut parent = syntax.get(namespace.node).and_then(|node| node.parent);
    while let Some(index) = parent {
        if syntax
            .get(index)
            .is_some_and(|node| node.kind == SourceNodeKind::TsAmbientModule)
        {
            return false;
        }
        parent = syntax.get(index).and_then(|node| node.parent);
    }
    true
}

fn namespace_is_global_augmentation(namespace: &SourceNamespace, syntax: &[SourceNode]) -> bool {
    let mut parent = syntax.get(namespace.node).and_then(|node| node.parent);
    while let Some(index) = parent {
        if syntax
            .get(index)
            .is_some_and(|node| node.kind == SourceNodeKind::TsGlobalAugmentation)
        {
            return true;
        }
        parent = syntax.get(index).and_then(|node| node.parent);
    }
    false
}

fn source_binding_decl_kind(
    input: &SourceSemanticInput<'_>,
    span: Span,
    name: Atom,
    interner: &Interner,
) -> DeclKind {
    let Some(identifier) = input.identifiers.iter().find(|identifier| {
        identifier.role == SourceIdentifierRole::ValueBinding
            && identifier.span == span
            && interner.intern(&identifier.name) == name
    }) else {
        return DeclKind::Const;
    };
    if let Some(kind) = identifier.value_kind {
        return match kind {
            SourceValueBindingKind::Var => DeclKind::Var,
            SourceValueBindingKind::Let => DeclKind::Let,
            SourceValueBindingKind::Const => DeclKind::Const,
            SourceValueBindingKind::Using => DeclKind::Using,
            SourceValueBindingKind::Function => DeclKind::Function,
            SourceValueBindingKind::Class => DeclKind::Class,
        };
    }
    let first_value_binding = |container: Span| {
        input
            .identifiers
            .iter()
            .filter(|candidate| {
                candidate.role == SourceIdentifierRole::ValueBinding
                    && container.lo <= candidate.span.lo
                    && candidate.span.hi <= container.hi
            })
            .min_by_key(|candidate| (candidate.span.lo, candidate.span.hi))
            .is_some_and(|candidate| candidate.span == identifier.span)
    };
    if input.functions.iter().any(|function| {
        function.body.is_none()
            && function.scope.lo == function.span.lo
            && function.scope.lo <= span.lo
            && span.hi <= function.scope.hi
            && first_value_binding(function.scope)
    }) {
        return DeclKind::Function;
    }
    if input.syntax.iter().any(|node| {
        matches!(node.kind, SourceNodeKind::JsClass | SourceNodeKind::TsEnum)
            && node.span.lo <= span.lo
            && span.hi <= node.span.hi
            && first_value_binding(node.span)
    }) {
        return if input.syntax.iter().any(|node| {
            node.kind == SourceNodeKind::TsEnum
                && node.span.lo <= span.lo
                && span.hi <= node.span.hi
                && first_value_binding(node.span)
        }) {
            DeclKind::Const
        } else {
            DeclKind::Class
        };
    }
    DeclKind::Const
}

/// Lowering erases direct `declare` members but retains their enclosing JS scopes.
/// Collect each group in source order and publish blocks before functions and switches
/// to preserve the resolver's symbol numbering.
fn project_declared_locals(
    input: &SourceSemanticInput<'_>,
    interner: &Interner,
    signature_parameters: &FxHashSet<(Span, Atom)>,
    queries: &QueryCollector,
    model: &mut SemanticModel,
    ambient_value_symbols: &mut FxHashSet<SymbolId>,
) {
    let mut blocks: FxHashMap<Span, Vec<(Span, Atom)>> = FxHashMap::default();
    let mut functions: FxHashMap<Span, Vec<(Span, Atom)>> = FxHashMap::default();
    let mut switches = Vec::new();

    for identifier in input.identifiers {
        if identifier.role != SourceIdentifierRole::ValueBinding {
            continue;
        }
        let span = identifier.span;
        let binding = (span, interner.intern(&identifier.name));
        if signature_parameters.contains(&binding) {
            continue;
        }
        let containers = || {
            input
                .syntax
                .iter()
                .filter(|node| node.span.lo <= span.lo && span.hi <= node.span.hi)
        };
        if !containers().any(|node| node.kind == SourceNodeKind::TsDeclare) {
            continue;
        }
        let nearest = |kind| {
            containers()
                .filter(|node| node.kind == kind)
                .min_by_key(|node| node.span.hi - node.span.lo)
                .map(|node| node.span)
        };
        let inside_type_scope = |kind| {
            matches!(
                kind,
                SourceNodeKind::TsAmbientModule
                    | SourceNodeKind::TsNamespace
                    | SourceNodeKind::TsSignature
            )
        };

        let block = nearest(SourceNodeKind::JsBlock);
        if let Some(block) = block
            && !containers().any(|node| inside_type_scope(node.kind))
        {
            blocks.entry(block).or_default().push(binding);
        }
        // Nested blocks retain their own declarations, even inside a function body.
        if let Some(body) = nearest(SourceNodeKind::JsFunctionBody)
            && block.is_none_or(|block| block.hi - block.lo >= body.hi - body.lo)
        {
            functions.entry(body).or_default().push(binding);
        }
        // Cases share a switch scope unless a nested environment owns the binding.
        if let Some(switch) = nearest(SourceNodeKind::JsSwitchBody)
            && !containers().any(|node| {
                (matches!(
                    node.kind,
                    SourceNodeKind::JsBlock | SourceNodeKind::JsFunctionBody
                ) || inside_type_scope(node.kind))
                    && node.span.hi - node.span.lo < switch.hi - switch.lo
            })
        {
            switches.push(binding);
        }
    }

    let mut insert = |scope, (span, name)| {
        let kind = source_binding_decl_kind(input, span, name, interner);
        let symbol = insert_source_binding(model, name, span, scope, kind);
        ambient_value_symbols.insert(symbol);
    };
    for (container, bindings) in blocks.into_iter().chain(functions) {
        if let Some(scope) = queries.scope_for(container) {
            for binding in bindings {
                insert(scope, binding);
            }
        }
    }
    for (span, name) in switches {
        if let Some((scope, _)) = queries.enclosing_scope(span) {
            insert(scope, (span, name));
        }
    }
}

pub fn analyze_source(
    program: &Program,
    interner: &Interner,
    input: SourceSemanticInput<'_>,
) -> SourceSemanticModel {
    let needs_source_scopes = input.identifiers.iter().any(|identifier| {
        matches!(
            identifier.role,
            SourceIdentifierRole::ValueBinding | SourceIdentifierRole::EnumMemberBinding
        ) && input.syntax.iter().any(|node| {
            matches!(
                node.kind,
                SourceNodeKind::JsBlock
                    | SourceNodeKind::JsFunctionBody
                    | SourceNodeKind::JsSwitchBody
                    | SourceNodeKind::TsSignature
                    | SourceNodeKind::TsEnum
            ) && node.span.lo <= identifier.span.lo
                && identifier.span.hi <= node.span.hi
        })
    });
    let (mut model, exports, mut queries) = analyze_with_exports(
        program,
        interner,
        Some(ExportCollector::new(input.exports, interner)),
        (input
            .identifiers
            .iter()
            .any(|id| id.role == SourceIdentifierRole::TypeQuery)
            || needs_source_scopes)
            .then(|| QueryCollector::new(input, interner)),
        None,
    );
    let exports = exports.expect("source export capture was requested");
    let mut bindings = FxHashSet::default();
    let mut values = FxHashSet::default();
    for identifier in input.identifiers {
        let key = (identifier.span, interner.intern(&identifier.name));
        match identifier.role {
            SourceIdentifierRole::ValueBinding | SourceIdentifierRole::EnumMemberBinding => {
                bindings.insert(key);
            }
            SourceIdentifierRole::ValueReference => {
                values.insert(key);
                // Cover grammar can consume arrow parameters as expressions before the final
                // AST classifies them as bindings. Only real AST binding occurrences count.
                bindings.insert(key);
            }
            _ => {}
        }
    }
    // A top-level ambient declaration is erased from the executable AST, but it still creates a
    // value binding in the TypeScript source environment. Restore only declarations whose source
    // node is directly under `declare`/`declare global`; namespace members are projected into
    // their own source scopes below, while string ambient module members remain unavailable.
    // A declaration signature contributes one value binding for the function/class-like name,
    // followed by parameter bindings which belong to the erased signature scope. Keep only the
    // declaration name when projecting a top-level ambient declaration into module scope. The
    // parser records the original function span even though its body is absent, so the first
    // value binding in that span is the stable declaration anchor and the remaining bindings are
    // signature-local parameters.
    let signature_parameters: FxHashSet<_> = input
        .functions
        .iter()
        .filter(|function| function.body.is_none())
        .flat_map(|function| {
            let mut bindings: Vec<_> = input
                .identifiers
                .iter()
                .filter(|identifier| {
                    identifier.role == SourceIdentifierRole::ValueBinding
                        && function.scope.lo <= identifier.span.lo
                        && identifier.span.hi <= function.scope.hi
                })
                .map(|identifier| (identifier.span, interner.intern(&identifier.name)))
                .collect();
            bindings.sort_by_key(|(span, _)| (span.lo, span.hi));
            // A top-level `declare function` starts its source function at the `function`
            // keyword, so its name is the first binding in the same range. A method/signature
            // starts its scope after the member name; every binding in that range is therefore a
            // parameter and belongs to the synthetic signature scope.
            let first_is_declaration = usize::from(function.scope.lo == function.span.lo);
            bindings.into_iter().skip(first_is_declaration)
        })
        .collect();
    // Pure function and method type signatures are erased without a SourceFunction record, but
    // the parser still records their value parameter bindings under a TsSignature node. Assign
    // each binding to the smallest containing signature so nested signatures cannot capture or
    // project one another's parameters.
    let signature_nodes: Vec<_> = input
        .syntax
        .iter()
        .filter(|node| node.kind == SourceNodeKind::TsSignature)
        .collect();
    let mut nearest_type_signatures: FxHashMap<(Span, Atom), Span> = FxHashMap::default();
    for identifier in input.identifiers.iter().filter(|identifier| {
        identifier.role == SourceIdentifierRole::ValueBinding
            && !signature_parameters.contains(&(identifier.span, interner.intern(&identifier.name)))
    }) {
        if let Some(candidate) = signature_nodes
            .iter()
            .filter(|candidate| {
                candidate.span.lo <= identifier.span.lo && identifier.span.hi <= candidate.span.hi
            })
            .min_by_key(|candidate| candidate.span.hi - candidate.span.lo)
        {
            nearest_type_signatures.insert(
                (identifier.span, interner.intern(&identifier.name)),
                candidate.span,
            );
        }
    }
    let mut type_signature_bindings: Vec<(Span, Vec<(Span, Atom)>)> = Vec::new();
    let mut type_signature_parameters = FxHashSet::default();
    for node in signature_nodes {
        let bindings: Vec<_> = input
            .identifiers
            .iter()
            .filter_map(|identifier| {
                let binding = (identifier.span, interner.intern(&identifier.name));
                (identifier.role == SourceIdentifierRole::ValueBinding
                    && nearest_type_signatures.get(&binding) == Some(&node.span))
                .then_some(binding)
            })
            .collect();
        type_signature_parameters.extend(bindings.iter().copied());
        // Keep an explicit synthetic scope even when the signature has no value parameters.
        // Such a signature still needs to resolve complete enclosing value bindings (for
        // example `type Fn = () => typeof outer`), while the unavailable-region guard below
        // continues to reject names whose source environment is missing.
        type_signature_bindings.push((node.span, bindings));
    }
    let mut signature_parameters = signature_parameters;
    signature_parameters.extend(type_signature_parameters);
    let mut ambient_value_symbols = FxHashSet::default();
    // A declaration overload is erased to an empty executable statement, so the ordinary
    // resolver never creates its parameter scope. Recreate only the source signature scope;
    // parameters remain local to that signature and cannot leak into the module or another
    // overload. Pure type signatures use the same synthetic representation when the parser
    // supplied explicit value parameter bindings; signatures without those facts remain
    // unavailable.
    let mut signature_scopes = Vec::new();
    for function in input
        .functions
        .iter()
        .filter(|function| function.body.is_none())
    {
        let bindings: Vec<_> = input
            .identifiers
            .iter()
            .filter(|identifier| {
                identifier.role == SourceIdentifierRole::ValueBinding
                    && signature_parameters
                        .contains(&(identifier.span, interner.intern(&identifier.name)))
                    && function.scope.lo <= identifier.span.lo
                    && identifier.span.hi <= function.scope.hi
            })
            .collect();
        if bindings.is_empty() {
            continue;
        }
        let (parent, parent_depth) = queries
            .as_ref()
            .and_then(|queries| queries.enclosing_scope(function.scope))
            .unwrap_or((0, 1));
        let scope = model.scopes.len() as ScopeId;
        model.scopes.push(Scope {
            kind: ScopeKind::Function,
            parent: Some(parent),
            bindings: FxHashMap::default(),
        });
        for identifier in bindings {
            let atom = interner.intern(&identifier.name);
            insert_source_binding(&mut model, atom, identifier.span, scope, DeclKind::Param);
        }
        signature_scopes.push((function.scope, scope, parent_depth + 1));
    }
    for (span, bindings) in type_signature_bindings {
        let (parent, parent_depth) = queries
            .as_ref()
            .and_then(|queries| queries.enclosing_scope(span))
            .unwrap_or((0, 1));
        let scope = model.scopes.len() as ScopeId;
        model.scopes.push(Scope {
            kind: ScopeKind::Function,
            parent: Some(parent),
            bindings: FxHashMap::default(),
        });
        for (binding_span, name) in bindings {
            insert_source_binding(&mut model, name, binding_span, scope, DeclKind::Param);
        }
        signature_scopes.push((span, scope, parent_depth + 1));
    }
    if let Some(queries) = queries.as_ref() {
        project_declared_locals(
            &input,
            interner,
            &signature_parameters,
            queries,
            &mut model,
            &mut ambient_value_symbols,
        );
    }
    let ambient_bindings: Vec<_> = input
        .identifiers
        .iter()
        .filter(|identifier| {
            identifier.role == SourceIdentifierRole::ValueBinding
                && !signature_parameters
                    .contains(&(identifier.span, interner.intern(&identifier.name)))
                && input
                    .syntax
                    .iter()
                    .filter(|node| {
                        node.span.lo <= identifier.span.lo && identifier.span.hi <= node.span.hi
                    })
                    .any(|node| {
                        matches!(
                            node.kind,
                            SourceNodeKind::TsDeclare | SourceNodeKind::TsGlobalAugmentation
                        )
                    })
                && !input
                    .syntax
                    .iter()
                    .filter(|node| {
                        node.span.lo <= identifier.span.lo && identifier.span.hi <= node.span.hi
                    })
                    .any(|node| {
                        matches!(
                            node.kind,
                            SourceNodeKind::TsAmbientModule
                                | SourceNodeKind::TsNamespace
                                | SourceNodeKind::JsBlock
                                | SourceNodeKind::JsFunctionBody
                        )
                    })
        })
        .map(|identifier| (identifier.span, interner.intern(&identifier.name)))
        .collect();
    for (span, name) in ambient_bindings {
        if let Some(existing_symbol) = model
            .binding_occurrences
            .iter()
            .find(|binding| binding.span == span && binding.name == name)
            .map(|binding| binding.symbol)
        {
            if ambient_value_symbols.contains(&existing_symbol) {
                let decl_kind = source_binding_decl_kind(&input, span, name, interner);
                let symbol = insert_source_binding(&mut model, name, span, 0, decl_kind);
                ambient_value_symbols.insert(symbol);
            }
            ambient_value_symbols.insert(existing_symbol);
            continue;
        }
        if model.scopes[0].bindings.contains_key(&name) {
            // A module-local declaration/import already owns this spelling in the module
            // scope. `declare global` is a separate source layer and must not relabel the
            // local SymbolId as ambient; the local binding continues to shadow the global one.
            let existing_symbol = model.scopes[0].bindings[&name];
            if ambient_value_symbols.contains(&existing_symbol) {
                let decl_kind = source_binding_decl_kind(&input, span, name, interner);
                let symbol = insert_source_binding(&mut model, name, span, 0, decl_kind);
                ambient_value_symbols.insert(symbol);
            }
            continue;
        }
        let decl_kind = source_binding_decl_kind(&input, span, name, interner);
        let symbol = model.symbols.len() as SymbolId;
        model.symbols.push(Symbol {
            name,
            decl_kind,
            scope: 0,
            span,
        });
        model.scopes[0].bindings.insert(name, symbol);
        model.binding_occurrences.push(BindingOccurrence {
            name,
            span,
            scope: 0,
            symbol,
            decl_kind,
        });
        ambient_value_symbols.insert(symbol);
    }

    // String ambient modules are erased as executable statements, but direct value members still
    // form an isolated external-module source scope. Unknown names remain unavailable because
    // resolving the module's external identity belongs to the project graph.
    let mut ambient_module_ids: FxHashMap<wake_common::JsString, ScopeId> = FxHashMap::default();
    let mut ambient_module_scopes: Vec<(Span, ScopeId)> = Vec::new();
    for namespace in input
        .namespaces
        .iter()
        .filter(|namespace| ambient_module_is_eligible(namespace, input.syntax))
    {
        let Some(body) = namespace.body else {
            continue;
        };
        let module_name = namespace
            .ambient
            .as_ref()
            .expect("eligible ambient module has a specifier")
            .value
            .clone();
        let scope = if let Some(&scope) = ambient_module_ids.get(&module_name) {
            scope
        } else {
            let scope = model.scopes.len() as ScopeId;
            model.scopes.push(Scope {
                kind: ScopeKind::Module,
                parent: None,
                bindings: FxHashMap::default(),
            });
            ambient_module_ids.insert(module_name, scope);
            scope
        };
        for identifier in input.identifiers.iter().filter(|identifier| {
            identifier.role == SourceIdentifierRole::ValueBinding
                && body.lo <= identifier.span.lo
                && identifier.span.hi <= body.hi
                && input.syntax.iter().all(|node| {
                    if !(node.span.lo <= identifier.span.lo && identifier.span.hi <= node.span.hi) {
                        return true;
                    }
                    if node.kind == SourceNodeKind::TsAmbientModule {
                        return node.span == input.syntax[namespace.node].span;
                    }
                    !matches!(
                        node.kind,
                        SourceNodeKind::JsBlock
                            | SourceNodeKind::JsFunctionBody
                            | SourceNodeKind::JsSwitchBody
                            | SourceNodeKind::TsNamespace
                            | SourceNodeKind::TsSignature
                    )
                })
        }) {
            let atom = interner.intern(&identifier.name);
            let decl_kind = source_binding_decl_kind(&input, identifier.span, atom, interner);
            let symbol = insert_source_binding(&mut model, atom, identifier.span, scope, decl_kind);
            ambient_value_symbols.insert(symbol);
        }
        ambient_module_scopes.push((body, scope));
    }

    // Ambient namespaces are erased as executable statements, but their value roots and direct
    // members still form nested source scopes. Build those scopes from parser-owned namespace
    // containers before resolving source type queries.
    let eligible_namespaces: Vec<_> = input
        .namespaces
        .iter()
        .filter(|namespace| ambient_namespace_is_eligible(namespace, input.syntax))
        .collect();
    // Runtime namespace declarations are emitted as IIFEs. Their parameter scope is the
    // namespace value scope, so register those roots before projecting ambient declarations.
    // This lets a same-name `declare namespace` reuse the runtime value scope and preserves
    // TypeScript's declaration merging across declaration kind and source order.
    let mut runtime_namespace_scopes: FxHashMap<(ScopeId, Atom), ScopeId> = FxHashMap::default();
    for namespace in input.namespaces.iter().filter(|namespace| {
        !namespace.is_ambient && namespace.ambient.is_none() && namespace.body.is_some()
    }) {
        let mut parent_scope = 0;
        for (index, name) in namespace.names.iter().enumerate() {
            let atom = interner.intern(&name.name);
            let scope = model
                .binding_occurrences
                .iter()
                .find(|binding| {
                    binding.name == atom
                        && binding.span == Span::at(name.span.hi)
                        && binding.decl_kind == DeclKind::Param
                })
                .map(|binding| binding.scope)
                .or_else(|| {
                    if index + 1 == namespace.names.len() {
                        namespace
                            .names
                            .last()
                            .and_then(|last| {
                                let last_atom = interner.intern(&last.name);
                                model.binding_occurrences.iter().find(|binding| {
                                    binding.name == last_atom
                                        && binding.span == Span::at(last.span.hi)
                                        && binding.decl_kind == DeclKind::Param
                                })
                            })
                            .map(|binding| binding.scope)
                    } else {
                        None
                    }
                });
            let Some(scope) = scope else {
                break;
            };
            let canonical_scope = *runtime_namespace_scopes
                .entry((parent_scope, atom))
                .or_insert(scope);
            parent_scope = canonical_scope;
        }
    }
    let global_scope = input
        .namespaces
        .iter()
        .any(|namespace| namespace_is_global_augmentation(namespace, input.syntax))
        .then(|| {
            let scope = model.scopes.len() as ScopeId;
            model.scopes.push(Scope {
                kind: ScopeKind::Block,
                parent: None,
                bindings: FxHashMap::default(),
            });
            scope
        });
    let mut namespace_scopes: FxHashMap<(ScopeId, Atom), ScopeId> = FxHashMap::default();
    let mut namespace_nodes: FxHashMap<usize, (ScopeId, usize)> = FxHashMap::default();
    let mut projected_namespaces = Vec::new();
    for namespace in &eligible_namespaces {
        // Walk through declaration wrappers (`declare namespace` has a TsDeclare parent) until
        // the nearest namespace ancestor. Runtime namespaces are projected from their emitted
        // IIFE parameter below, so recover that parameter scope here before creating the ambient
        // child and prevent the child from leaking into the module root.
        let mut ancestor = input
            .syntax
            .get(namespace.node)
            .and_then(|node| node.parent);
        let is_global = namespace_is_global_augmentation(namespace, input.syntax);
        let mut parent_scope = if is_global {
            global_scope.expect("global scope")
        } else {
            0
        };
        let mut depth = 1;
        while let Some(parent) = ancestor {
            if let Some((scope, parent_depth)) = namespace_nodes.get(&parent).copied() {
                parent_scope = scope;
                depth = parent_depth;
                break;
            }
            if let Some(parent_namespace) = input.namespaces.iter().find(|candidate| {
                candidate.node == parent && !candidate.is_ambient && candidate.ambient.is_none()
            }) && let Some(name) = parent_namespace.names.last()
            {
                let atom = interner.intern(&name.name);
                if let Some(binding) = model.binding_occurrences.iter().find(|binding| {
                    binding.name == atom
                        && binding.span == Span::at(name.span.hi)
                        && binding.decl_kind == DeclKind::Param
                }) {
                    parent_scope = binding.scope;
                    depth = 1;
                    break;
                }
            }
            ancestor = input.syntax.get(parent).and_then(|node| node.parent);
        }
        for (index, name) in namespace.names.iter().enumerate() {
            let atom = interner.intern(&name.name);
            let decl_kind = source_binding_decl_kind(&input, name.span, atom, interner);
            let symbol =
                insert_source_binding(&mut model, atom, name.span, parent_scope, decl_kind);
            ambient_value_symbols.insert(symbol);
            if is_global && parent_scope == global_scope.expect("global scope") && index == 0 {
                model.scopes[0].bindings.entry(atom).or_insert(symbol);
            }
            let child_scope = if let Some(&scope) = namespace_scopes.get(&(parent_scope, atom)) {
                scope
            } else if !is_global
                && let Some(&scope) = runtime_namespace_scopes.get(&(parent_scope, atom))
            {
                namespace_scopes.insert((parent_scope, atom), scope);
                scope
            } else {
                let scope = model.scopes.len() as ScopeId;
                model.scopes.push(Scope {
                    kind: ScopeKind::Block,
                    parent: Some(parent_scope),
                    bindings: FxHashMap::default(),
                });
                namespace_scopes.insert((parent_scope, atom), scope);
                scope
            };
            parent_scope = child_scope;
            depth += 1;
        }
        namespace_nodes.insert(namespace.node, (parent_scope, depth));
        if let Some(body) = namespace.body {
            projected_namespaces.push((namespace.node, body, parent_scope, depth));
        }
    }
    // Runtime namespaces lower to an IIFE whose parameter keeps the original namespace name
    // span. Reuse that parser-owned parameter binding as the bridge to the generated function
    // scope; the source body itself has no executable AST node after lowering. This lets erased
    // declarations inside a runtime namespace shadow outer values without fabricating a second
    // namespace root or changing the emitted program.
    for namespace in input.namespaces.iter().filter(|namespace| {
        !namespace.is_ambient && namespace.ambient.is_none() && namespace.body.is_some()
    }) {
        let Some(body) = namespace.body else {
            continue;
        };
        if namespace.names.is_empty() {
            continue;
        }
        let mut parent_scope = 0;
        let mut canonical_scope = None;
        for name in &namespace.names {
            let atom = interner.intern(&name.name);
            let Some(scope) = runtime_namespace_scopes
                .get(&(parent_scope, atom))
                .copied()
                .or_else(|| {
                    model
                        .binding_occurrences
                        .iter()
                        .find(|binding| {
                            binding.name == atom
                                && binding.span == Span::at(name.span.hi)
                                && binding.decl_kind == DeclKind::Param
                        })
                        .map(|binding| binding.scope)
                })
            else {
                canonical_scope = None;
                break;
            };
            canonical_scope = Some(scope);
            parent_scope = scope;
        }
        let Some(scope) = canonical_scope else {
            continue;
        };
        projected_namespaces.push((namespace.node, body, scope, namespace.names.len()));
    }
    for identifier in input
        .identifiers
        .iter()
        .filter(|identifier| identifier.role == SourceIdentifierRole::ValueBinding)
    {
        if signature_parameters.contains(&(identifier.span, interner.intern(&identifier.name))) {
            continue;
        }
        let atom = interner.intern(&identifier.name);
        let source_scope = queries
            .as_ref()
            .and_then(|queries| queries.enclosing_scope(identifier.span))
            .map(|(scope, _)| scope);
        if let Some(source_scope) = source_scope
            && model.binding_occurrences.iter().any(|binding| {
                binding.span == identifier.span
                    && binding.name == atom
                    && binding.scope == source_scope
            })
        {
            // Resolver-owned loop/for-in/for-of bindings already live in their own source scope.
            // Copying them into the namespace root would make a header binding visible after the
            // loop. Erased declarations have no occurrence here and are still projected below.
            let source_scope_is_namespace = projected_namespaces
                .iter()
                .any(|(_, _, namespace_scope, _)| *namespace_scope == source_scope);
            if !source_scope_is_namespace {
                continue;
            }
        }
        // A catch parameter is declared on the catch clause, outside its body `JsBlock`.
        // Runtime namespace projection must leave it in the resolver-owned Catch scope rather
        // than copying it into the namespace scope.
        if queries.as_ref().is_some_and(|queries| {
            queries
                .enclosing_scope(identifier.span)
                .is_some_and(|(scope, _)| model.scopes[scope as usize].kind == ScopeKind::Catch)
        }) {
            continue;
        }
        let Some((_, _, scope, _)) = projected_namespaces
            .iter()
            .filter(|(_, body, _, _)| {
                body.lo <= identifier.span.lo && identifier.span.hi <= body.hi
            })
            .min_by_key(|(_, body, _, _)| body.hi - body.lo)
        else {
            continue;
        };
        if input.syntax.iter().any(|node| {
            node.span.lo <= identifier.span.lo
                && identifier.span.hi <= node.span.hi
                && matches!(
                    node.kind,
                    SourceNodeKind::TsAmbientModule
                        | SourceNodeKind::JsBlock
                        | SourceNodeKind::JsFunctionBody
                        | SourceNodeKind::JsSwitchBody
                )
        }) {
            continue;
        }
        let decl_kind = source_binding_decl_kind(&input, identifier.span, atom, interner);
        let symbol = insert_source_binding(&mut model, atom, identifier.span, *scope, decl_kind);
        ambient_value_symbols.insert(symbol);
    }
    // Enum member initializers run in a source-only lexical environment. The lowered IIFE keeps
    // the enum object but cannot represent bare member names, so project parser-owned member
    // identities into a dedicated scope without adding them to the enclosing module.
    let mut enum_scopes: Vec<(Span, ScopeId, usize)> = Vec::new();
    for node in input
        .syntax
        .iter()
        .filter(|node| node.kind == SourceNodeKind::TsEnum)
    {
        let container = projected_namespaces
            .iter()
            .filter(|(_, body, _, _)| body.lo <= node.span.lo && node.span.hi <= body.hi)
            .map(|(_, body, scope, depth)| (body.hi - body.lo, *scope, *depth))
            .chain(
                ambient_module_scopes
                    .iter()
                    .filter(|(body, _)| body.lo <= node.span.lo && node.span.hi <= body.hi)
                    .map(|(body, scope)| (body.hi - body.lo, *scope, 2)),
            )
            .min_by_key(|(size, _, _)| *size);
        let (parent, depth) = container
            .map(|(_, scope, depth)| (scope, depth + 1))
            .or_else(|| {
                queries
                    .as_ref()
                    .and_then(|queries| queries.enclosing_scope(node.span))
                    .map(|(scope, depth)| (scope, depth + 1))
            })
            .unwrap_or((0, 2));
        let scope = model.scopes.len() as ScopeId;
        model.scopes.push(Scope {
            kind: ScopeKind::Block,
            parent: Some(parent),
            bindings: FxHashMap::default(),
        });
        for identifier in input.identifiers.iter().filter(|identifier| {
            identifier.role == SourceIdentifierRole::EnumMemberBinding
                && node.span.lo <= identifier.span.lo
                && identifier.span.hi <= node.span.hi
        }) {
            let atom = interner.intern(&identifier.name);
            let symbol =
                insert_source_binding(&mut model, atom, identifier.span, scope, DeclKind::Const);
            ambient_value_symbols.insert(symbol);
        }
        enum_scopes.push((node.span, scope, depth));
    }
    // Resolver regions inside an erased ambient container otherwise retain the module parent
    // because the container has no executable AST node. Re-parent represented block/function
    // scopes to the nearest projected namespace/module while preserving a function's parameter
    // scope above its body scope.
    if let Some(queries) = queries.as_ref() {
        let container_scope = |span: Span| {
            projected_namespaces
                .iter()
                .filter(|(_, body, _, _)| body.lo <= span.lo && span.hi <= body.hi)
                .map(|(_, body, scope, _)| (body.hi - body.lo, *scope))
                .chain(
                    ambient_module_scopes
                        .iter()
                        .filter(|(body, _)| body.lo <= span.lo && span.hi <= body.hi)
                        .map(|(body, scope)| (body.hi - body.lo, *scope)),
                )
                .min_by_key(|(size, _)| *size)
                .map(|(_, scope)| scope)
        };
        for function in input
            .functions
            .iter()
            .filter(|function| function.body.is_some())
        {
            let Some(parent) = container_scope(function.span) else {
                continue;
            };
            if let Some((scope, _)) = queries.enclosing_scope(function.scope) {
                // A function region is recorded on the function scope itself. Preserve an
                // already represented lexical parent (static block, ordinary block, catch or
                // enclosing function) so namespace projection cannot erase captures. Only a
                // root module scope needs to be reparented into an ambient module container.
                let current_parent = model.scopes[scope as usize].parent;
                let can_reparent = current_parent.is_none_or(|current| {
                    current == parent || model.scopes[current as usize].kind == ScopeKind::Module
                });
                if can_reparent {
                    model.scopes[scope as usize].parent = Some(parent);
                }
            }
        }
        for node in input.syntax.iter().filter(|node| {
            matches!(
                node.kind,
                SourceNodeKind::JsBlock
                    | SourceNodeKind::JsFunctionBody
                    | SourceNodeKind::JsSwitchBody
            )
        }) {
            let Some(parent) = container_scope(node.span) else {
                continue;
            };
            if node.kind == SourceNodeKind::JsFunctionBody {
                continue;
            }
            let scope = queries.scope_for(node.span).or_else(|| {
                (node.kind == SourceNodeKind::JsSwitchBody)
                    .then(|| {
                        input
                            .identifiers
                            .iter()
                            .find(|identifier| {
                                identifier.role == SourceIdentifierRole::ValueBinding
                                    && node.span.lo <= identifier.span.lo
                                    && identifier.span.hi <= node.span.hi
                            })
                            .and_then(|identifier| {
                                queries
                                    .enclosing_scope(identifier.span)
                                    .map(|(scope, _)| scope)
                            })
                    })
                    .flatten()
            });
            if let Some(scope) = scope {
                // Reparent top-level source containers into an erased namespace, but preserve a
                // resolver-owned loop/catch/inner-block parent that is already part of the source
                // scope tree.
                let current_parent = model.scopes[scope as usize].parent;
                let can_reparent = current_parent.is_none_or(|current| {
                    current == parent
                        || matches!(
                            model.scopes[current as usize].kind,
                            ScopeKind::Module | ScopeKind::Function | ScopeKind::FunctionBody
                        )
                });
                if can_reparent {
                    model.scopes[scope as usize].parent = Some(parent);
                }
            }
        }
    }
    // Synthetic signatures are created before erased namespace/module containers are projected
    // so their parameter identities are available to all later passes. Re-parent those scopes to
    // the nearest represented erased container now, preserving namespace/module shadowing.
    for (span, scope, _) in &signature_scopes {
        if let Some((_, _body, parent, _)) = projected_namespaces
            .iter()
            .filter(|(_, body, _, _)| body.lo <= span.lo && span.hi <= body.hi)
            .min_by_key(|(_, body, _, _)| body.hi - body.lo)
        {
            model.scopes[*scope as usize].parent = Some(*parent);
        } else if let Some((_, parent)) = ambient_module_scopes
            .iter()
            .filter(|(body, _)| body.lo <= span.lo && span.hi <= body.hi)
            .min_by_key(|(body, _)| body.hi - body.lo)
        {
            model.scopes[*scope as usize].parent = Some(*parent);
        }
    }
    if let Some(queries) = queries.as_mut() {
        for (body, scope) in &ambient_module_scopes {
            queries.ambient_module(*body, *scope, 2);
        }
        for (span, scope, depth) in &signature_scopes {
            queries.signature(*span, *scope, *depth);
        }
        for (node, body, scope, depth) in &projected_namespaces {
            queries.namespace(input.syntax[*node].span, *body, *scope, *depth);
        }
        for (span, scope, depth) in &enum_scopes {
            queries.source_scope(*span, *scope, *depth);
        }
    }
    // Source references to erased declarations can be absent from the lowered executable scope or
    // initially resolve to an outer binding before a block/signature projection is installed.
    // Re-run every exact source value occurrence through the now-complete represented scope so a
    // restored inner binding can shadow that provisional resolution; names with no represented
    // target remain unresolved.
    for index in 0..model.references.len() {
        let (span, name, scope) = {
            let reference = &model.references[index];
            (reference.span, reference.name, reference.scope)
        };
        if values.contains(&(span, name)) {
            // Enum initializers are lowered into an IIFE, whose resolver scope cannot see the
            // source-only enum member environment. Reparent exact source references to the
            // nearest enum scope before resolving, just as type queries use `source_scope`.
            let source_scope = enum_scopes
                .iter()
                .filter(|(enum_span, _, _)| enum_span.lo <= span.lo && span.hi <= enum_span.hi)
                .min_by_key(|(enum_span, _, _)| enum_span.hi - enum_span.lo)
                .map_or(scope, |(_, scope, _)| *scope);
            if let Some(symbol) = model.resolve_in(source_scope, name) {
                model.references[index].scope = source_scope;
                model.references[index].resolved = Some(symbol);
            }
        }
    }
    let source_symbols: FxHashSet<SymbolId> = model
        .binding_occurrences
        .iter()
        .filter(|binding| bindings.contains(&(binding.span, binding.name)))
        .map(|binding| binding.symbol)
        .collect();
    let retained_bindings: FxHashSet<_> = model
        .binding_occurrences
        .iter()
        .map(|binding| (binding.span, binding.name))
        .collect();
    let incomplete_value_names = input
        .identifiers
        .iter()
        .filter(|id| id.role == SourceIdentifierRole::ValueBinding)
        .map(|id| (id.span, interner.intern(&id.name)))
        .filter(|binding| !retained_bindings.contains(binding))
        .map(|(_, name)| name)
        .collect();
    let incomplete_external_names: FxHashSet<_> = input
        .identifiers
        .iter()
        .filter(|id| {
            id.role == SourceIdentifierRole::ValueBinding
                && input.syntax.iter().any(|node| {
                    node.kind == SourceNodeKind::TsAmbientModule
                        && node.span.lo <= id.span.lo
                        && id.span.hi <= node.span.hi
                })
        })
        .map(|id| interner.intern(&id.name))
        .collect();
    let incomplete_local_regions: Vec<_> = input
        .identifiers
        .iter()
        .filter(|id| {
            id.role == SourceIdentifierRole::ValueBinding
                && !retained_bindings.contains(&(id.span, interner.intern(&id.name)))
                && !input.syntax.iter().any(|node| {
                    node.kind == SourceNodeKind::TsAmbientModule
                        && node.span.lo <= id.span.lo
                        && id.span.hi <= node.span.hi
                })
        })
        .filter_map(|id| {
            input
                .syntax
                .iter()
                .filter(|node| {
                    matches!(
                        node.kind,
                        SourceNodeKind::JsBlock
                            | SourceNodeKind::JsFunctionBody
                            | SourceNodeKind::TsNamespace
                            | SourceNodeKind::TsSignature
                    ) && node.span.lo <= id.span.lo
                        && id.span.hi <= node.span.hi
                })
                .min_by_key(|node| node.span.hi - node.span.lo)
                .map(|node| (node.span, interner.intern(&id.name)))
        })
        .collect();
    let references = model
        .references
        .iter()
        .enumerate()
        .filter(|(_, reference)| {
            values.contains(&(reference.span, reference.name))
                && !exports.is_named(reference.span, reference.name)
        })
        .map(|(index, _)| index)
        .collect();
    let exports = exports.finish(&model, &source_symbols);
    let type_queries = queries.map_or_else(Vec::new, |queries| {
        queries.finish(
            &model,
            &source_symbols,
            &incomplete_value_names,
            &incomplete_local_regions,
            &incomplete_external_names,
        )
    });
    SourceSemanticModel {
        model,
        source_symbols,
        ambient_value_symbols,
        incomplete_value_names,
        references,
        exports,
        type_queries,
    }
}
