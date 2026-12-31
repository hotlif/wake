//! A module cycle alone does not imply circular aliases. Follow only
//! unguarded identifier aliases and type-only import / re-export links.
//! An object or array constructor ends this relation, so recursive data
//! structures are legal. Each vertex has at most one direct successor.
use super::{Diagnostic, FxHashMap, Interner, Node, Span, path_to_slash};
use wake_ecma_ast::TypeFact;

type Binding = (usize, wake_common::Atom);

pub(super) fn diagnose(
    nodes: &[Node],
    group: &[usize],
    cyclic: bool,
    interner: &Interner,
    diagnostics: &mut Vec<Diagnostic>,
) {
    let mut edges: FxHashMap<Binding, (Binding, Option<Span>)> = FxHashMap::default();
    for &id in group {
        let parsed = &nodes[id].parsed.compiler;
        let source = parsed.source();
        for &(name, target, span) in parsed.direct_aliases(interner) {
            edges.insert((id, name), ((id, target), Some(span)));
        }
        if !cyclic {
            continue;
        }
        let targets: FxHashMap<_, _> = nodes[id].targets();
        for &fact in parsed.type_link_facts() {
            let (request, local, referenced) = match fact {
                TypeFact::Import {
                    request,
                    local,
                    imported,
                } => (Some(request), local.name, imported.name),
                TypeFact::TypeExport {
                    request,
                    local,
                    exported,
                    ..
                } => (request, exported, local),
                _ => continue,
            };
            let target = if let Some(span) = request {
                let key = source[span.lo as usize..span.hi as usize].trim_matches(['\'', '"']);
                let Some(&target) = targets.get(key) else {
                    continue;
                };
                target
            } else {
                id
            };
            if id != target || local != referenced {
                edges
                    .entry((id, local))
                    .or_insert(((target, referenced), None));
            }
        }
    }
    let mut trace = Vec::new();
    let mut seen = FxHashMap::default();
    let mut errors = Vec::new();
    for (run, &root) in edges.keys().enumerate() {
        trace.clear();
        let mut vertex = root;
        while let Some(&(next, span)) = edges.get(&vertex) {
            if let Some(&(first, start)) = seen.get(&vertex) {
                if first == run {
                    errors.extend_from_slice(&trace[start..]);
                }
                break;
            }
            seen.insert(vertex, (run, trace.len()));
            if let Some(span) = span {
                trace.push((vertex.0, vertex.1, span));
            }
            vertex = next;
        }
    }
    errors.sort_by_key(|&(id, _, span)| (&nodes[id].path, span.lo));
    for (id, name, span) in errors {
        let name = interner.resolve(name);
        let message = format!("Type alias '{name}' circularly references itself.");
        diagnostics.push(
            Diagnostic::error(message.clone())
                .with_code("TS2456")
                .with_path(path_to_slash(&nodes[id].path))
                .with_primary(span, message),
        );
    }
}

pub(super) type Missing = FxHashMap<usize, wake_common::FxHashSet<String>>;

/// Diagnose required names only when both the request and the provider are in
/// the supported fragment. Erased unused imports and ambient packages retain
/// the previous permissive behavior.
pub(super) fn validate_imports(
    nodes: &[Node],
    ids: impl IntoIterator<Item = usize>,
    results: &[Option<super::TypeResult>],
    missing: &Missing,
    interner: &Interner,
    diagnostics: &mut Vec<Diagnostic>,
) {
    let mut closed = FxHashMap::default();
    for id in ids {
        let node = &nodes[id];
        let module = &node.parsed.compiler;
        if module.type_requests().is_empty() {
            continue;
        }
        let source = module.source();
        let names = module.required_type_names(interner);
        if names.is_empty() {
            continue;
        }
        let targets: FxHashMap<_, _> = node.targets();
        let mut reported = wake_common::FxHashSet::default();
        for &(request, imported) in names {
            let spec = source[request.lo as usize..request.hi as usize].trim_matches(['\'', '"']);
            if !(spec.starts_with("./") || spec.starts_with("../"))
                || !matches!(
                    std::path::Path::new(spec)
                        .extension()
                        .and_then(|ext| ext.to_str()),
                    None | Some("ts" | "tsx" | "mts" | "cts")
                )
            {
                continue;
            }
            let (code, message, span) = if missing.get(&id).is_some_and(|deps| deps.contains(spec))
            {
                if !reported.insert(spec) {
                    continue;
                }
                (
                    "TS2307",
                    format!("Cannot find module '{spec}' or its corresponding type declarations."),
                    request,
                )
            } else {
                let Some(&target) = targets.get(spec) else {
                    continue;
                };
                let Some(result) = results[target].as_ref() else {
                    continue;
                };
                let name = interner.resolve(imported.name);
                if result.exports.provides_alias(&name) {
                    continue;
                }
                let provider = &nodes[target].parsed.compiler;
                if !*closed
                    .entry(target)
                    .or_insert_with(|| provider.has_only_alias_declarations())
                {
                    continue;
                }
                (
                    "TS2305",
                    format!("Module '{spec}' has no exported member '{name}'."),
                    imported.span,
                )
            };
            diagnostics.push(
                Diagnostic::error(message.clone())
                    .with_code(code)
                    .with_path(path_to_slash(&node.path))
                    .with_primary(span, message),
            );
        }
    }
}
