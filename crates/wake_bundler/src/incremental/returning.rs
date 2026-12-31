//! A returning leaf may reuse a detached body only under the same loader
//! identity, module id and optimizer inputs. A cache miss is a normal scan.
//! Never keep a previous graph, parser arena or source alive for reuse.
use super::*;

use std::collections::VecDeque;
use std::sync::Weak;

// Fixed sessions can alternate between disjoint sets without exhausting the
// input budget. Keep only small, binding-free, standalone JS effects. Bound
// both count and bytes. FIFO eviction never drains a whole generation.
const LIMIT: usize = 16 << 20;
const MAX_ENTRIES: usize = 8192;
const MAX_ITEM: usize = 8192;

struct Leaf {
    id: u32,
    owner: RawVc,
    source: Weak<Loaded>,
    scan: MemoryScanSummary,
    result: RetainedOptimization,
    bytes: usize,
}

#[derive(Default)]
pub(super) struct Leaves {
    slots: FxHashMap<u64, Box<Leaf>>,
    fifo: VecDeque<u64>,
    bytes: usize,
}

// Derived from this session's loader. A candidate has a different source view.
impl Clone for Leaves {
    fn clone(&self) -> Self {
        Self::default()
    }
}

impl Leaves {
    pub(super) fn clear(&mut self) {
        if !self.slots.is_empty() {
            *self = Self::default();
        }
    }

    pub(super) fn scan(&self, key: u64, source: &Arc<Loaded>) -> Option<&MemoryScanSummary> {
        let leaf = self.slots.get(&key)?;
        (leaf.source.as_ptr() == Arc::as_ptr(source)).then_some(&leaf.scan)
    }

    pub(super) fn lookup(
        &self,
        id: u32,
        module: &ModuleRec,
        key: u128,
        files: &ForkMap<PathBuf, Arc<Loaded>>,
    ) -> Option<&RetainedOptimization> {
        let leaf = self.slots.get(&module.content_key)?;
        (leaf.id == id
            && leaf.result.key == key
            && leaf.owner == module.content_vc?.raw()
            && leaf.source.as_ptr() == Arc::as_ptr(files.get(&module.path)?))
        .then_some(&leaf.result)
    }

    pub(super) fn estimated_bytes(&self) -> usize {
        self.bytes
            + self.slots.capacity() * size_of::<(u64, Box<Leaf>)>()
            + self.fifo.capacity() * size_of::<u64>()
    }

    pub(super) fn remember(
        &mut self,
        graph: &StableModuleGraph,
        files: &ForkMap<PathBuf, Arc<Loaded>>,
        summaries: &ForkMap<u64, MemoryScanSummary>,
    ) {
        // A sequential pass larger than the FIFO would evict its own hits.
        if graph.optimized.len() > MAX_ENTRIES {
            return;
        }
        for id in 0..graph.optimized.len() {
            let Some(result) = &graph.optimized[id] else {
                continue;
            };
            let id = id as u32;
            if let Some(module) = graph.modules.get(&id)
                && module.path != graph.entry
            {
                self.record(id, module, result, files, summaries);
            }
        }
    }

    fn record(
        &mut self,
        id: u32,
        module: &ModuleRec,
        result: &RetainedOptimization,
        files: &ForkMap<PathBuf, Arc<Loaded>>,
        summaries: &ForkMap<u64, MemoryScanSummary>,
    ) {
        if result.cell.is_some()
            || !result.requests.is_empty()
            || !module.deps.is_empty()
            || module.source_type != SourceType::Module
            || !module.block_info.is_some_and(|b| b.binding_free_effects)
            || !static_factory(module)
            || module.has_top_level_await
        {
            return;
        }
        let Some(body) = &result.body else { return };
        let key = module.content_key;
        let Some(source) = files.get(&module.path) else {
            return;
        };
        if let Some(old) = self.slots.get(&key)
            && old.result.key == result.key
            && old.id == id
            && old.source.as_ptr() == Arc::as_ptr(source)
        {
            return;
        }
        let Some(scan) = summaries.get(&key) else {
            return;
        };
        if !scan.deps.is_empty()
            || !scan.block_info.binding_free_effects
            || !body.generated_module_requests.is_empty()
            || !body.runtime_names.is_canonical()
            || source.source.len() > 4096
        {
            return;
        }
        let bytes = size_of::<Leaf>()
            + size_of::<EmittedBody>()
            + size_of::<ModuleLiveness>()
            + size_of::<Loaded>()
            + size_of::<ModuleSummary>()
            + size_of::<ModuleMappings>()
            + body.mapping_facts.mappings.capacity() * size_of::<Mapping>()
            + body.mapping_facts.names.capacity() * size_of::<String>()
            + body
                .mapping_facts
                .names
                .iter()
                .map(String::capacity)
                .sum::<usize>()
            + source.source.len()
            + body.code.capacity()
            + scan.liveness.root_refs.capacity() * (size_of::<wake_common::Atom>() + 1);
        if bytes > MAX_ITEM {
            return;
        }
        // Updating an existing key keeps its original FIFO position.
        if let Some(old) = self.slots.remove(&key) {
            self.bytes -= old.bytes;
        } else {
            self.fifo.push_back(key);
        }
        let mut scan = scan.clone();
        scan.parse = None;
        self.slots.insert(
            key,
            Box::new(Leaf {
                id,
                owner: module.tracked_content().raw(),
                source: Arc::downgrade(source),
                scan,
                result: result.clone(),
                bytes,
            }),
        );
        self.bytes += bytes;
        while self.bytes > LIMIT || self.slots.len() > MAX_ENTRIES {
            let oldest = self.fifo.pop_front().expect("returning leaf order");
            self.bytes -= self.slots.remove(&oldest).expect("returning leaf").bytes;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use wake_common::MemoryFileSystem;
    #[test]
    fn returning_leaves_skip_emission_and_validate_changed_files() {
        let fs = Arc::new(MemoryFileSystem::default());
        let mut driver = IncrementalBundler::new(fs.clone());
        driver.set_test_thread_count(4);
        driver.enable_load_cache();
        for set in 0..3 {
            for i in 0..256 {
                fs.insert(
                    format!("s{set}_{i}.js"),
                    format!("console.log('s{set}_{i}');"),
                );
            }
        }
        let path = Path::new("index.js");
        for (round, set) in [0, 1, 2, 0, 1, 2, 0].into_iter().enumerate() {
            let mut paths = vec![path.to_owned()];
            let mut files: Vec<_> = (0..256).map(|i| format!("s{set}_{i}.js")).collect();
            if round == 5 {
                fs.insert(&files[31], "console.log('changed');");
                paths.push(PathBuf::from(&files[31]));
            }
            if round == 6 {
                files.swap(3, 4);
            }
            fs.insert(
                path,
                files
                    .iter()
                    .map(|p| format!("import './{p}';"))
                    .collect::<String>(),
            );
            driver.invalidate_paths(&paths, false);
            let before = codegen_exec_count(&driver.codegen_exec_counts);
            let out = driver.build(path);
            let count = codegen_exec_count(&driver.codegen_exec_counts) - before;
            let fresh = IncrementalBundler::new(fs.clone()).build(path);
            assert!(!out.has_errors());
            assert_eq!(out.bundle, fresh.bundle);
            if round >= 3 {
                assert!(count <= 3, "round {round} emitted {count} bodies");
            }
        }
    }
}
