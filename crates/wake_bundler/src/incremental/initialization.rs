//! A discarded call is removable only when both summaries agree. Keep the
//! dependency edge: the provider may have observable top-level statements.
use super::*;

pub(super) fn prune(
    id: u32,
    issuer: &ModuleRec,
    modules: &ModuleTable,
    resolve: &dyn Fn(u32, &str) -> Option<u32>,
) -> Option<(Arc<ModuleLiveness>, Vec<Span>)> {
    let facts = issuer.liveness.as_deref()?;
    if facts.discarded_calls.is_empty() || !plain_esm(issuer) {
        return None;
    }
    let mut adjusted = None;
    let mut spans = Vec::new();
    for &(callee, span) in &facts.discarded_calls {
        let Some(import) = facts
            .named_imports
            .iter()
            .find(|import| import.local == callee)
        else {
            continue;
        };
        let Some(target) = resolve(id, &import.spec) else {
            continue;
        };
        if proven_factory(target, import.imported, modules, resolve) {
            let live = adjusted.get_or_insert_with(|| facts.clone());
            live.root_refs.remove(&callee);
            // Entry and opaque modules request all remaining imports.
            live.named_imports.retain(|item| item.local != callee);
            spans.push(span);
        }
    }
    adjusted.map(|facts| (Arc::new(facts), spans))
}

fn plain_esm(module: &ModuleRec) -> bool {
    !module.has_top_level_await
        && static_factory(module)
        && module
            .block_info
            .is_some_and(|info| info.is_esm && !info.observes_commonjs_bindings)
}

// Follow explicit forwarding chains iteratively. A leaf cannot encounter a
// caller in its own initialization, unlike a cyclic const export.
fn proven_factory(
    mut id: u32,
    mut name: wake_common::Atom,
    modules: &ModuleTable,
    resolve: &dyn Fn(u32, &str) -> Option<u32>,
) -> bool {
    let mut seen = FxHashSet::default();
    while let Some(module) = modules.get(&id) {
        if !plain_esm(module) {
            break;
        }
        let Some(facts) = module.liveness.as_ref() else {
            break;
        };
        if module.deps.is_empty() {
            return facts.pure_exports.contains(&name);
        }
        if module.deps.len() != 1 || !seen.insert(id) {
            break;
        }
        let Some((_, spec, source)) = facts
            .reexport_named
            .iter()
            .find(|(export, _, _)| *export == name)
        else {
            break;
        };
        let Some(next) = resolve(id, spec) else { break };
        id = next;
        name = *source;
    }
    false
}

/// Diagnostic-only. Report the actual link decisions, sorted independently
/// of worker order. A retained import edge still evaluates its module.
pub(super) fn trace(
    filter: &str,
    modules: &ModuleTable,
    results: &FxHashMap<u32, LiveResult>,
    removed: &FxHashMap<u32, Vec<Span>>,
    interner: &Interner,
    entry: u32,
) {
    let mut rows = Vec::new();
    for (&id, module) in modules.iter() {
        let path = path_to_slash(&module.path);
        if !path.contains(filter) {
            continue;
        }
        let names = |atoms: &FxHashSet<_>| {
            let mut names: Vec<_> = atoms.iter().map(|&a| interner.resolve(a)).collect();
            names.sort_unstable();
            names
        };
        let status = match results.get(&id) {
            Some(LiveResult::All) if id == entry => "entry: all exports".to_owned(),
            Some(LiveResult::All) => "all exports (opaque or forced)".to_owned(),
            Some(LiveResult::Names { retained, observed }) => format!(
                "requested={:?} retained={:?}",
                names(observed),
                names(retained)
            ),
            None => "missing analysis".to_owned(),
        };
        rows.push(format!("[wake:shake] {path} {status}"));
        let Some(facts) = module.liveness.as_ref() else {
            continue;
        };
        for import in &facts.named_imports {
            let reason = if facts.discarded_calls.iter().any(|(name, span)| {
                *name == import.local && removed.get(&id).is_some_and(|spans| spans.contains(span))
            }) {
                "discarded pure call; module evaluation retained"
            } else if facts.root_refs.contains(&import.local) {
                "module initialization"
            } else {
                continue;
            };
            rows.push(format!(
                "[wake:shake] {path} -> {} #{} ({reason})",
                import.spec,
                interner.resolve(import.imported)
            ));
        }
    }
    rows.sort_unstable();
    for row in rows {
        eprintln!("{row}");
    }
}
