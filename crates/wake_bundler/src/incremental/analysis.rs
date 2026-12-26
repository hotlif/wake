//! Read-only analysis of the emitted graph. Never use it to plan chunks or to
//! guess function sizes from minified text.
use super::{
    BTreeSet, FxHashMap, FxHashSet, IncrementalBundler, LiveResult, ModuleEdges, ModuleRequestKind,
    compute_live_keep, map_source_name,
};
use crate::incremental::ModuleTable;
use crate::{MixedExport, OutputChunk, RootExportUse};

impl IncrementalBundler {
    pub(super) fn mixed_exports(
        &self,
        modules: &ModuleTable,
        edges: &FxHashMap<u32, ModuleEdges>,
        entry: u32,
        chunks: &[OutputChunk],
    ) -> Vec<MixedExport> {
        let name = |id| map_source_name(&modules[&id].path, self.project_root.as_deref());
        let mut roots = FxHashSet::from_iter([entry]);
        for edge in edges.values() {
            roots.extend(edge.dyn_targets.iter().copied());
        }
        let mut uses: FxHashMap<u32, Vec<RootExportUse>> = FxHashMap::default();
        for root in roots {
            let startup = root == entry
                || (self.browser_delivery.virtual_entry
                    && edges[&entry].dyn_targets.contains(&root));
            // Only this closure contributes top-level references. Reusing global
            // liveness here would make every root appear to consume every name.
            let mut closure = FxHashSet::default();
            let mut pending = vec![root];
            let mut live = FxHashMap::default();
            let mut opaque = FxHashSet::default();
            while let Some(id) = pending.pop() {
                if !closure.insert(id) {
                    continue;
                }
                let edge = &edges[&id];
                pending.extend(edge.static_targets.iter().copied());
                if let Some(facts) = modules[&id].liveness.as_deref() {
                    live.insert(id, facts);
                    opaque.extend(
                        edge.requests
                            .iter()
                            .filter(|r| r.request.kind == ModuleRequestKind::Require)
                            .map(|r| r.module_id),
                    );
                } else {
                    opaque.extend(edge.static_targets.iter().copied());
                }
            }
            let resolve = |id, spec: &str| {
                edges[&id]
                    .requests
                    .iter()
                    .find(|r| {
                        r.request.kind == ModuleRequestKind::StaticImport
                            && r.request.specifier == spec
                    })
                    .map(|r| r.module_id)
            };
            let keep = compute_live_keep(&live, &resolve, root, &opaque);
            for id in closure {
                let exports = match keep.get(&id) {
                    Some(LiveResult::Names { observed, .. }) => {
                        let mut names: Vec<_> = observed
                            .iter()
                            .map(|key| self.interner.resolve(*key))
                            .collect();
                        names.sort_unstable();
                        Some(names)
                    }
                    _ => None,
                };
                uses.entry(id).or_default().push(RootExportUse {
                    root: name(root),
                    startup,
                    exports,
                });
            }
        }
        let mut report = Vec::new();
        for chunk in chunks {
            for id in &chunk.module_ids {
                let Some(mut usage) = uses.remove(id) else {
                    continue;
                };
                if !usage.iter().any(|u| u.startup) || !usage.iter().any(|u| !u.startup) {
                    continue;
                }
                usage.sort_by(|a, b| a.root.cmp(&b.root));
                let early_exports = if usage.iter().any(|u| u.exports.is_none()) {
                    None
                } else {
                    let names = |startup| {
                        usage
                            .iter()
                            .filter(|u| u.startup == startup)
                            .flat_map(|u| u.exports.iter().flatten())
                            .collect::<BTreeSet<_>>()
                    };
                    let initial = names(true);
                    let early: Vec<_> = names(false)
                        .difference(&initial)
                        .map(|s| (*s).clone())
                        .collect();
                    if early.is_empty() {
                        continue;
                    }
                    Some(early)
                };
                report.push(MixedExport {
                    module: name(*id),
                    file: chunk.file_name.clone(),
                    reason: if early_exports.is_some() {
                        "startup and deferred imports share one emitted module"
                    } else {
                        "shared module with opaque or unavailable export usage"
                    },
                    uses: usage,
                    early_exports,
                    early_bytes: None,
                });
            }
        }
        report.sort_by(|a, b| (&a.module, &a.file).cmp(&(&b.module, &b.file)));
        report
    }
}
