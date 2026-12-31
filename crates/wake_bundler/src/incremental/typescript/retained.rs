//! Successful DAGs retain dependency-first ranks. Only a validated runtime
//! refresh can consume this state. Cyclic graphs still use the SCC solver.
use super::*;
use std::{cmp::Reverse, collections::BinaryHeap};

pub(in crate::incremental) struct Retained {
    nodes: Vec<Node>,
    results: Results,
    runtime: FxHashMap<u32, usize>,
    ranks: Vec<usize>,
    consumers: Consumers,
    runtime_edits: Vec<u32>,
    erased_edits: FxHashSet<usize>,
}

// One contiguous reverse adjacency list. A slot identifies the consumer's
// original request even when several specifiers resolve to the same provider.
struct Consumers {
    offsets: Vec<usize>,
    edges: Vec<(usize, usize)>,
}

impl Consumers {
    fn new(nodes: &[Node]) -> Self {
        let mut offsets = vec![0; nodes.len() + 1];
        for node in nodes {
            for &(_, dependency) in &node.edges {
                offsets[dependency] += 1;
            }
        }
        // Prefix sums give exclusive ends. Filling backwards leaves each
        // offset at the beginning of its row and the final sentinel intact.
        for id in 1..offsets.len() {
            offsets[id] += offsets[id - 1];
        }
        let mut edges = vec![(0, 0); offsets[nodes.len()]];
        for (id, node) in nodes.iter().enumerate().rev() {
            for (slot, &(_, dependency)) in node.edges.iter().enumerate().rev() {
                offsets[dependency] -= 1;
                edges[offsets[dependency]] = (id, slot);
            }
        }
        Self { offsets, edges }
    }

    fn of(&self, id: usize) -> &[(usize, usize)] {
        &self.edges[self.offsets[id]..self.offsets[id + 1]]
    }
}

impl IncrementalBundler {
    pub(in crate::incremental) fn mark_type_files(&mut self, paths: &FxHashSet<PathBuf>) -> bool {
        let mut changed = false;
        for path in paths {
            if let Some(&(id, _)) = self.type_files.get(path) {
                changed = true;
                if let Some(graph) = &mut self.type_graph {
                    graph.erased_edits.insert(id);
                }
            }
        }
        changed
    }
}

impl Retained {
    pub(super) fn new(
        nodes: Vec<Node>,
        results: Results,
        runtime: FxHashMap<u32, usize>,
        order: Vec<usize>,
    ) -> Self {
        let consumers = Consumers::new(&nodes);
        let mut ranks = vec![0; nodes.len()];
        for (rank, id) in order.into_iter().enumerate() {
            ranks[id] = rank;
        }
        Self {
            nodes,
            results,
            runtime,
            ranks,
            consumers,
            runtime_edits: vec![],
            erased_edits: Default::default(),
        }
    }

    pub(in crate::incremental) fn record_runtime_edits(&mut self, changed: &[u32]) {
        self.runtime_edits
            .extend(changed.iter().filter(|id| self.runtime.contains_key(id)));
    }

    fn replace(
        &mut self,
        id: usize,
        next: Arc<ParsedModule>,
        queue: &mut BinaryHeap<Reverse<(usize, usize)>>,
        changed_policy: &mut FxHashSet<usize>,
    ) -> bool {
        let prev = &mut self.nodes[id].parsed;
        if Arc::ptr_eq(prev, &next) {
            return true;
        }
        if !next.diagnostics.is_empty()
            || next.compiler.type_requests() != prev.compiler.type_requests()
            || !same_dependency_shape(&prev.deps, &next.deps)
        {
            return false;
        }
        // TS2305 also depends on whether a provider can be proved complete.
        if prev.compiler.has_only_alias_declarations()
            != next.compiler.has_only_alias_declarations()
        {
            changed_policy.insert(id);
        }
        *prev = next;
        queue.push(Reverse((self.ranks[id], id)));
        true
    }

    pub(super) fn refresh(
        &mut self,
        bundler: &mut IncrementalBundler,
        modules: &mut ModuleTable,
        diagnostics: &mut Vec<Diagnostic>,
    ) -> bool {
        let mut queue = BinaryHeap::new();
        let mut changed_policy = FxHashSet::default();
        while let Some(runtime) = self.runtime_edits.pop() {
            let id = self.runtime[&runtime];
            let parsed = bundler.type_input(modules, runtime);
            if !self.replace(id, parsed, &mut queue, &mut changed_policy) {
                return false;
            }
        }
        for id in std::mem::take(&mut self.erased_edits) {
            let path = &self.nodes[id].path;
            let Some(parsed) = bundler.read_type_file(path) else {
                return false;
            };
            bundler.type_files.get_mut(path).unwrap().1 = parsed.clone();
            if !self.replace(id, parsed, &mut queue, &mut changed_policy) {
                return false;
            }
        }

        // All predecessors rank lower. Coalesced edits and diamonds therefore
        // settle exactly once, without clearing an O(graph size) visited bitset.
        let mut visited = Vec::new();
        #[cfg(feature = "stage-profile")]
        let mut pruned = FxHashSet::default();
        let interner = &bundler.interner;
        let work = &mut bundler.type_work;
        while let Some(Reverse((_, id))) = queue.pop() {
            if visited.last() == Some(&id) {
                continue;
            }
            visited.push(id);
            aliases::diagnose(&self.nodes, &[id], false, interner, diagnostics);
            let result = evaluate(&self.nodes, id, &self.results, interner, false, work);
            let policy_changed = changed_policy.contains(&id);
            let old = self.results[id].as_ref().map(|r| &r.exports);
            let new = result.as_ref().map(|r| &r.exports);
            if policy_changed || old != new {
                let consumers = self.consumers.of(id);
                work.edges += consumers.len();
                for &(consumer, slot) in consumers {
                    let node = &self.nodes[consumer];
                    if !policy_changed
                        && let (Some(old), Some(new)) = (old, new)
                        && node.parsed.compiler.unchanged_import(
                            interner,
                            &node.edges[slot].0,
                            old,
                            new,
                        )
                    {
                        #[cfg(feature = "stage-profile")]
                        pruned.insert(consumer);
                        continue;
                    }
                    queue.push(Reverse((self.ranks[consumer], consumer)));
                }
            }
            self.results[id] = result;
        }
        // Match cold diagnostic order even for several independent edits.
        visited.sort_unstable();
        #[cfg(feature = "stage-profile")]
        for id in pruned {
            if visited.binary_search(&id).is_err() {
                trace_step(&self.nodes, id, false, crate::work::CheckAction::Reused);
            }
        }
        aliases::validate_imports(
            &self.nodes,
            visited.iter().copied(),
            &self.results,
            &aliases::Missing::default(),
            interner,
            diagnostics,
        );
        for id in visited {
            if let Some(result) = &self.results[id] {
                extend_module_diagnostics(diagnostics, &result.diagnostics, &self.nodes[id].path);
            }
        }
        true
    }
}
