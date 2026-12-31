//! Refine installation candidates against actual emitted semantics. The scan graph and
//! its physical paths stay intact for the next generation. Only the output view is folded.
use super::{
    Arc, BTreeSet, ChunkGraph, Diagnostic, FxHashMap, FxHashSet, IncrementalBundler, ModuleEdges,
    ModuleIdentity, ModuleRequestKind, Path, path_to_slash,
};
use crate::incremental::ModuleTable;
use crate::loader::digest128;
use std::collections::VecDeque;

pub(super) type Ids = FxHashMap<u32, String>;

pub(super) fn binding_issue(edges: &FxHashMap<u32, ModuleEdges>) -> Option<Diagnostic> {
    for edge in edges.values() {
        let mut targets = FxHashMap::default();
        for dep in &edge.requests {
            if !edges.contains_key(&dep.module_id) {
                return Some(binding_error("missing target in retained request"));
            }
            if let Some(previous) = targets.insert(&dep.request, dep.module_id)
                && previous != dep.module_id
            {
                return Some(binding_error("ambiguous target in retained request"));
            }
        }
    }
    None
}

// Local slots do not need a provisional chunk graph. Before codegen we only
// need to know whether a dynamic target lies outside the entry's static closure.
pub(super) fn needs_split(edges: &FxHashMap<u32, ModuleEdges>, entry: u32) -> bool {
    let mut initial = FxHashSet::default();
    let mut stack = vec![entry];
    while let Some(id) = stack.pop() {
        if initial.insert(id)
            && let Some(edge) = edges.get(&id)
        {
            stack.extend_from_slice(&edge.static_targets);
        }
    }
    initial
        .iter()
        .filter_map(|id| edges.get(id))
        .any(|edge| edge.dyn_targets.iter().any(|id| !initial.contains(id)))
}

fn file_origin(path: &Path, root: Option<&Path>) -> String {
    let relative = root
        .and_then(|root| path.strip_prefix(root).ok())
        .unwrap_or(path);
    if relative.is_absolute()
        || relative
            .components()
            .any(|part| part.as_os_str() == "node_modules")
    {
        // External files without a package are disambiguated by their incoming request.
        return format!(
            "external\0{}",
            relative.file_name().unwrap_or_default().to_string_lossy()
        );
    }
    format!("file\0{}", path_to_slash(relative))
}

// A deterministic shortest request path distinguishes unequal instances of one logical
// package without baking its dependency closure (or the install directory) into its id.
fn anchors(edges: &FxHashMap<u32, ModuleEdges>, entry: u32) -> Ids {
    let mut paths = Ids::default();
    paths.insert(entry, "entry".into());
    let mut queue = VecDeque::from([entry]);
    while let Some(id) = queue.pop_front() {
        let Some(edge) = edges.get(&id) else { continue };
        let mut requests = edge.requests.iter().collect::<Vec<_>>();
        requests.sort_unstable_by_key(|r| &r.request);
        for dep in requests {
            if !paths.contains_key(&dep.module_id) {
                let key = format!(
                    "{}\0{:?}\0{}",
                    paths[&id], dep.request.kind, dep.request.specifier
                );
                paths.insert(dep.module_id, digest128(key.as_bytes()));
                queue.push_back(dep.module_id);
            }
        }
    }
    paths
}

fn partition<K: Eq + std::hash::Hash>(
    ids: &[u32],
    mut key: impl FnMut(u32) -> K,
) -> FxHashMap<u32, u32> {
    let mut seen = FxHashMap::default();
    ids.iter()
        .map(|&id| (id, *seen.entry(key(id)).or_insert(id)))
        .collect()
}

pub(super) struct Layout {
    pub ids: Ids,
    pub chunks: Ids,
    pub graph: ChunkGraph,
}

impl IncrementalBundler {
    // Two copies can be used through different named imports. Keep their joint surface
    // available until equivalence has been proved rather than choosing the first importer.
    pub(super) fn duplicate_origins(&self, modules: &ModuleTable) -> FxHashSet<u32> {
        let mut duplicates = FxHashSet::default();
        let mut seen = FxHashMap::default();
        for (&id, rec) in modules.iter() {
            if let identity @ ModuleIdentity::Package { .. } =
                self.resolver.module_identity(&rec.path)
                && let Some(previous) = seen.insert(identity, id)
            {
                duplicates.extend([id, previous]);
            }
        }
        duplicates
    }

    pub(super) fn portable_layout(
        &self,
        modules: &ModuleTable,
        entry: u32,
        edges: &mut FxHashMap<u32, ModuleEdges>,
        bodies: &FxHashMap<u32, Arc<String>>,
        styles: &mut [(u32, String)],
        diagnostics: &mut Vec<Diagnostic>,
    ) -> Layout {
        let paths = anchors(edges, entry);
        let mut ids = edges
            .keys()
            .copied()
            .filter(|id| paths.contains_key(id))
            .collect::<Vec<_>>();
        ids.sort_unstable_by_key(|id| (&paths[id], *id));
        let mut packages = FxHashMap::default();
        let origins: Ids = ids
            .iter()
            .map(|&id| {
                let path = &modules[&id].path;
                let origin = if id == entry {
                    "entry".into()
                } else if let ModuleIdentity::Package { package, subpath } =
                    self.resolver.module_identity(path)
                    && !package
                        .context
                        .as_deref()
                        .is_some_and(|s| s.starts_with("root:"))
                {
                    let origin = format!(
                        "package\0{}\0{}\0{}\0{}",
                        package.name,
                        package.version,
                        package.context.as_deref().unwrap_or(""),
                        subpath
                    );
                    packages.insert(id, package);
                    origin
                } else {
                    file_origin(path, self.project_root.as_deref())
                };
                (id, origin)
            })
            .collect();
        let mut css: FxHashMap<u32, Vec<&str>> = FxHashMap::default();
        for (id, text) in styles.iter() {
            css.entry(*id).or_default().push(text);
        }
        let mut classes = self.engine.enter(|| {
            partition(&ids, |id| {
                let rec = &modules[&id];
                // Source text is compared separately: an optimizer may have erased the only
                // difference. Avoid rehashing or copying unique application sources.
                let source = packages
                    .contains_key(&id)
                    .then(|| rec.tracked_content().read());
                (
                    &origins[&id],
                    origins[&id].starts_with("external\0").then_some(id),
                    source,
                    rec.source_type as u8,
                    rec.has_top_level_await,
                    &bodies[&id],
                    css.get(&id),
                    edges[&id]
                        .requests
                        .iter()
                        .map(|r| &r.request)
                        .collect::<Vec<_>>(),
                )
            })
        });
        // Starting from local equivalence, split by the ordered target classes. Each
        // pass only splits existing classes, so cycles converge without recursive hashes.
        loop {
            let next = partition(&ids, |id| {
                (
                    classes[&id],
                    edges[&id]
                        .requests
                        .iter()
                        .map(|r| classes.get(&r.module_id).copied())
                        .collect::<Vec<_>>(),
                )
            });
            if next == classes {
                break;
            }
            classes = next;
        }
        edges.retain(|id, _| classes.get(id) == Some(id));
        for edge in edges.values_mut() {
            for request in &mut edge.requests {
                request.module_id = classes[&request.module_id];
            }
            for targets in [&mut edge.static_targets, &mut edge.dyn_targets] {
                let mut seen = FxHashSet::default();
                targets.retain_mut(|target| {
                    if let Some(&canonical) = classes.get(target) {
                        *target = canonical;
                    }
                    seen.insert(*target)
                });
            }
        }
        let mut multiplicity = FxHashMap::default();
        for id in edges.keys() {
            *multiplicity.entry(&origins[id]).or_insert(0usize) += 1;
        }
        let mut seen = BTreeSet::new();
        let keys: Ids = edges
            .keys()
            .map(|&id| {
                let mut origin = origins[&id].clone();
                if multiplicity[&origin] > 1 {
                    origin.push('\0');
                    origin.push_str(&paths[&id]);
                }
                let key = digest128(origin.as_bytes());
                if !seen.insert(key.clone()) {
                    diagnostics.push(binding_error("duplicate portable module id"));
                }
                (id, key)
            })
            .collect();
        super::sort_styles(edges, entry, styles, Some(&keys));
        let scopes = crate::chunk::plan_chunks(edges, entry, self.share_threshold, true)
            .expect("entry chunk");
        #[cfg(test)]
        let pack = !self.p3_reference;
        #[cfg(not(test))]
        let pack = true;
        let packing =
            pack.then(|| super::packing::Packing::new(edges, modules, bodies, styles, &keys));
        let (mut graph, chunks) =
            super::components::group(scopes, edges, &packages, &keys, styles, packing.as_ref());
        if chunks.values().collect::<BTreeSet<_>>().len() != chunks.len() {
            diagnostics.push(binding_error("duplicate portable chunk id"));
        }
        for deps in graph
            .chunk_deps
            .values_mut()
            .chain(graph.chunk_dynamic_deps.values_mut())
        {
            deps.sort_unstable_by_key(|id| &chunks[id]);
            deps.dedup();
        }
        Layout {
            ids: keys,
            chunks,
            graph,
        }
    }
}

fn binding_error(message: &str) -> Diagnostic {
    Diagnostic::error(message).with_code("WAKE_OUTPUT_COLLISION")
}

// The finalizer emits a factory-local slot in place of a traversal id. Exactly this
// order is used to materialize the runtime table, including import/require conditions.
pub(super) fn local_slots(data: &mut super::EmitLinkerData, edges: &ModuleEdges) {
    let async_ids = std::mem::take(&mut data.async_deps);
    data.deps = edges.requests.clone();
    data.dyn_chunks.clear();
    for (slot, dep) in data.deps.iter_mut().enumerate() {
        if dep.request.kind == ModuleRequestKind::StaticImport
            && async_ids.binary_search(&dep.module_id).is_ok()
        {
            data.async_deps.push(slot as u32);
        }
        dep.module_id = slot as u32;
        // Keep the asynchronous import operation even when the current target
        // is co-located. Its physical chunk is resolved by the entry at call time.
        if dep.request.kind == ModuleRequestKind::DynamicImport {
            data.dyn_chunks.push(dep.clone());
        }
    }
}
