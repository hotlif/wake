//! ADR 0094 P4. Regroup inside a single owner set before projecting static
//! edges and CSS order. We never infer dependencies from generated text.
use super::{Arc, FxHashMap, FxHashSet, ModuleEdges, ModuleRequestKind, portable::Ids};
use crate::incremental::ModuleTable;
use std::collections::BTreeMap;
use wake_resolver::PackageKey;

const MIN_SIBLINGS: usize = 4;
const FACTORY_BYTES: usize = 8 * 1024;

pub(super) struct Packing<'a> {
    bodies: &'a FxHashMap<u32, Arc<String>>,
    keys: &'a Ids,
    protected: FxHashSet<u32>,
    // Only a closed leaf with one static consumer can enter a sibling group.
    consumers: FxHashMap<u32, Option<u32>>,
}

impl<'a> Packing<'a> {
    pub(super) fn new(
        edges: &FxHashMap<u32, ModuleEdges>,
        modules: &ModuleTable,
        bodies: &'a FxHashMap<u32, Arc<String>>,
        styles: &[(u32, String)],
        keys: &'a Ids,
    ) -> Self {
        let mut protected: FxHashSet<_> = styles.iter().map(|(id, _)| *id).collect();
        let mut consumers = FxHashMap::default();
        for (&id, edge) in edges {
            if modules[&id].has_top_level_await {
                protected.insert(id);
            }
            for dep in &edge.requests {
                let target = dep.module_id;
                if dep.request.kind == ModuleRequestKind::Require {
                    protected.extend([id, target]);
                }
                if !edges[&target].requests.is_empty() {
                    continue;
                }
                let parent = (dep.request.kind == ModuleRequestKind::StaticImport).then_some(id);
                let previous = consumers.entry(target).or_insert(parent);
                if *previous != parent {
                    *previous = None;
                }
            }
        }
        Self {
            bodies,
            keys,
            protected,
            consumers,
        }
    }

    fn size(&self, members: &[u32]) -> usize {
        members.iter().map(|id| self.bodies[id].len()).sum()
    }

    pub(super) fn oversized(&self, members: &[u32]) -> bool {
        members.len() > 1 && self.size(members) > FACTORY_BYTES
    }

    /// The bool distinguishes split application chunks from the legacy single
    /// local chunk keyed by its roots. Packages already use membership keys.
    pub(super) fn partition(
        &self,
        packages: BTreeMap<Option<&PackageKey>, Vec<u32>>,
    ) -> (Vec<Vec<u32>>, bool) {
        let mut result = Vec::new();
        let mut siblings = BTreeMap::<u32, Vec<u32>>::new();
        let mut split_local = false;
        for (package, members) in packages {
            if members.iter().any(|id| self.protected.contains(id)) {
                result.push(members);
            } else if package.is_some()
                && let [id] = members.as_slice()
                && let Some(Some(parent)) = self.consumers.get(id)
            {
                siblings.entry(*parent).or_default().push(*id);
            } else if self.oversized(&members) {
                split_local |= package.is_none();
                self.divide(members, &mut result);
            } else {
                result.push(members);
            }
        }
        for group in siblings.into_values() {
            if group.len() < MIN_SIBLINGS {
                result.extend(group.into_iter().map(|id| vec![id]));
            } else {
                self.divide(group, &mut result);
            }
        }
        (result, split_local)
    }

    fn divide(&self, mut members: Vec<u32>, out: &mut Vec<Vec<u32>>) {
        members.sort_unstable_by_key(|id| &self.keys[id]);
        self.divide_sorted(members, out);
    }

    // The first differing bit separates two nonempty, stable subtrees. No
    // bucket depends on the size or membership of its neighbours. At most
    // 128 decisions are needed even for a single very large factory.
    fn divide_sorted(&self, mut members: Vec<u32>, out: &mut Vec<Vec<u32>>) {
        if self.oversized(&members) {
            let bits =
                |id: &u32| u128::from_str_radix(&self.keys[id], 16).expect("portable digest");
            let different = bits(&members[0]) ^ bits(members.last().unwrap());
            // Duplicate portable ids have already produced a collision diagnostic.
            if different != 0 {
                let mask = 1_u128 << (127 - different.leading_zeros());
                let pivot = members.partition_point(|id| bits(id) & mask == 0);
                let rest = members.split_off(pivot);
                self.divide_sorted(members, out);
                self.divide_sorted(rest, out);
                return;
            }
        }
        out.push(members);
    }
}
