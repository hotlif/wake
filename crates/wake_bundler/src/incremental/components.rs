//! Physical placement of canonical factories. A load scope contains exactly the
//! modules required by the same roots. A static edge between scopes strictly
//! increases the owner set, so only projections inside one scope can form cycles.
use super::{ChunkGraph, FxHashMap, ModuleEdges, for_each_static_component, portable::Ids};
use crate::chunk::{ChunkPlan, connect_chunks};
use crate::loader::digest128;
use std::collections::BTreeMap;
use wake_resolver::PackageKey;

pub(super) fn group(
    scopes: Vec<ChunkPlan>,
    edges: &FxHashMap<u32, ModuleEdges>,
    packages: &FxHashMap<u32, PackageKey>,
    keys: &Ids,
    styles: &[(u32, String)],
    packing: Option<&super::packing::Packing<'_>>,
) -> (ChunkGraph, Ids) {
    // Remember adjacent style owners *within* a scope only. This must never
    // pull in a sibling lazy root. Folded physical copies are absent here.
    let mut ordered = FxHashMap::<u32, Vec<u32>>::default();
    if !styles.is_empty() && (!packages.is_empty() || packing.is_some()) {
        let owner: FxHashMap<_, _> = scopes
            .iter()
            .flat_map(|scope| scope.modules.iter().map(move |id| (*id, scope.id)))
            .collect();
        for (module, _) in styles {
            if let Some(&scope) = owner.get(module) {
                ordered.entry(scope).or_default().push(*module);
            }
        }
    }

    let mut plans = Vec::new();
    let mut split_scopes = super::FxHashSet::default();
    let mut constraints = Vec::new();
    for scope in scopes {
        // A non-virtual synchronous entry cannot wait for external registration.
        if scope.id == 0
            || (!scope.modules.iter().any(|m| packages.contains_key(m))
                && !packing.is_some_and(|p| p.oversized(&scope.modules)))
        {
            plans.push(scope);
            continue;
        }
        let mut groups = BTreeMap::<Option<&PackageKey>, Vec<u32>>::new();
        for &id in &scope.modules {
            groups.entry(packages.get(&id)).or_default().push(id);
        }
        let groups = if let Some(packing) = packing {
            let (groups, split_local) = packing.partition(groups);
            if split_local {
                split_scopes.insert(scope.id);
            }
            groups
        } else {
            groups.into_values().collect()
        };
        if groups.len() == 1 {
            plans.push(scope);
            continue;
        }
        refine_scope(
            &scope,
            edges,
            groups,
            ordered
                .get(&scope.id)
                .map(Vec::as_slice)
                .unwrap_or_default(),
            &mut plans,
            &mut constraints,
        );
    }

    let mut keyed = plans
        .into_iter()
        .map(|mut plan| {
            let split_local = split_scopes.contains(&plan.id);
            let key = registration_key(&mut plan, packages, keys, split_local);
            (key, plan)
        })
        .collect::<Vec<_>>();
    if !packages.is_empty() || !split_scopes.is_empty() {
        keyed.sort_unstable_by(|a, b| {
            (a.1.kind != crate::ChunkKind::Initial, &a.0)
                .cmp(&(b.1.kind != crate::ChunkKind::Initial, &b.0))
        });
    }
    let mut chunks = Ids::default();
    let plans = keyed
        .into_iter()
        .enumerate()
        .map(|(idx, (key, mut plan))| {
            plan.id = idx as u32;
            chunks.insert(plan.id, key);
            plan
        })
        .collect();
    let mut graph = connect_chunks(edges, plans);
    for (later, earlier) in constraints {
        let (source, target) = (graph.module_chunk[&later], graph.module_chunk[&earlier]);
        if source != target {
            graph.chunk_deps.entry(source).or_default().push(target);
        }
    }
    (graph, chunks)
}

fn refine_scope(
    scope: &ChunkPlan,
    edges: &FxHashMap<u32, ModuleEdges>,
    groups: Vec<Vec<u32>>,
    styles: &[u32],
    plans: &mut Vec<ChunkPlan>,
    constraints: &mut Vec<(u32, u32)>,
) {
    let mut projection = FxHashMap::default();
    let mut group_of = FxHashMap::default();
    for (idx, members) in groups.iter().enumerate() {
        projection.insert(idx as u32, Vec::new());
        for &module in members {
            group_of.insert(module, idx as u32);
        }
    }
    // Even an acyclic module graph may project to A -> B -> A/private.
    // Dynamic targets remain separate roots and never participate in SCCs.
    for (&module, &source) in &group_of {
        for target in &edges[&module].static_targets {
            if let Some(&dest) = group_of.get(target)
                && source != dest
            {
                projection.get_mut(&source).unwrap().push(dest);
            }
        }
    }
    // Link insertion follows dependency postorder. A later sheet must wait
    // for its predecessor's position. If this conflicts with static edges
    // (e.g. A.css, B.css, A2.css), keep that region in one ordered file.
    for pair in styles.windows(2) {
        let (later, earlier) = (group_of[&pair[1]], group_of[&pair[0]]);
        if later != earlier {
            projection.get_mut(&later).unwrap().push(earlier);
            constraints.push((pair[1], pair[0]));
        }
    }
    for_each_static_component(&projection, |component| {
        let modules = component
            .iter()
            .flat_map(|&idx| groups[idx as usize].iter().copied())
            .collect();
        plans.push(ChunkPlan {
            id: scope.id,
            roots: scope.roots.clone(),
            kind: scope.kind,
            name: scope.name.clone(),
            modules,
        });
    });
}

// Consumer sets and binding targets belong to the entry, never to the
// package's registration key. Sharing or unsharing it must not rename it.
fn registration_key(
    plan: &mut ChunkPlan,
    packages: &FxHashMap<u32, PackageKey>,
    keys: &Ids,
    split_local: bool,
) -> String {
    plan.modules.sort_unstable_by_key(|id| &keys[id]);
    let package = plan.modules.iter().filter_map(|id| packages.get(id)).min();
    if plan.kind != crate::ChunkKind::Initial && (package.is_some() || split_local) {
        let namespace = if let Some(pkg) = package {
            let stem: String = pkg
                .name
                .chars()
                .take(64)
                .map(|c| {
                    if c.is_ascii_alphanumeric() || c == '-' {
                        c
                    } else {
                        '_'
                    }
                })
                .collect();
            plan.name = format!("pkg-{stem}");
            "package"
        } else {
            "local"
        };
        let members = plan
            .modules
            .iter()
            .map(|id| keys[id].as_str())
            .collect::<Vec<_>>();
        digest128(format!("{namespace}\0{}", members.join("\0")).as_bytes())
    } else {
        let mut roots = plan
            .roots
            .iter()
            .map(|id| keys[id].as_str())
            .collect::<Vec<_>>();
        roots.sort_unstable();
        digest128(format!("{:?}\0{}", plan.kind, roots.join("\0")).as_bytes())
    }
}
