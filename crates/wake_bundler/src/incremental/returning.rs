//! A returning leaf may reuse a detached body only under the same loader
//! identity, module id and optimizer inputs. A cache miss is a normal scan.
//! Never keep a previous graph, parser arena or source alive for reuse.
//! A fork starts with an empty table and waits for evidence of local reuse
//! before writing. Replacements without hits delay further writes, while
//! reads always require the same loader and optimizer identities.
use super::*;

use std::collections::VecDeque;
use std::sync::Weak;

// Fixed sessions can alternate between disjoint sets without exhausting the
// input budget. Keep only small, binding-free, standalone JS effects. Bound
// both count and bytes. FIFO eviction never drains a whole generation.
const LIMIT: usize = 16 << 20;
const MAX_ENTRIES: usize = 8192;
const MAX_ITEM: usize = 8192;

// Give a displaced working set a chance to return before replacing more
// entries. Only outgoing graph rotations advance this bounded probe window.
const READ_ONLY_ROUNDS: u8 = 4;

/// Work in the returning leaf table during a single build. These counters
/// are owned by the planning thread, independent of task execution counts.
#[derive(Clone, Copy, Default, Debug, PartialEq, Eq)]
pub struct ReturningWork {
    /// New or replaced bodies, excluding entries already present unchanged.
    pub writes: usize,
    /// Optimizer results accepted after validating every reuse identity.
    pub hits: usize,
    /// Body probes with no matching entry, including identity mismatches.
    pub misses: usize,
    /// Subset of misses where a content key matched but the result was unsafe.
    pub identity_misses: usize,
    /// Entries displaced by key replacement or FIFO capacity limits.
    pub evictions: usize,
    /// Local admission was delayed for a fork or after unproductive churn.
    pub deferred: bool,
}

impl IncrementalBundler {
    pub(crate) fn returning_work(&self) -> ReturningWork {
        self.load_cache.returning.work
    }
}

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
    work: ReturningWork,
    inherited: bool,
    read_only: u8,
}

// Derived from this session's loader. A candidate has a different source view.
impl Clone for Leaves {
    fn clone(&self) -> Self {
        Self {
            inherited: true,
            ..Self::default()
        }
    }
}

impl Leaves {
    pub(super) fn clear(&mut self) {
        if self.slots.is_empty() {
            self.work = ReturningWork::default();
            self.inherited = false;
            self.read_only = 0;
        } else {
            *self = Self::default();
        }
    }

    pub(super) fn begin(&mut self, eligible: bool) -> bool {
        if !eligible {
            self.clear();
            return false;
        }
        let last = std::mem::take(&mut self.work);
        // Nothing can be read from the accepted table. Saving the outgoing
        // graph pays only if this candidate is itself reused in place.
        if std::mem::take(&mut self.inherited) {
            self.work.deferred = true;
            return false;
        }
        // Misses while warming a table are normal. Back off only after
        // actual replacement with no corresponding reuse. Keep probing
        // existing entries so a partially resident working set still wins.
        if last.evictions > 0 && last.hits == 0 && last.misses > 0 {
            self.read_only = READ_ONLY_ROUNDS;
        }
        true
    }

    pub(super) fn scan(&self, key: u64, source: &Arc<Loaded>) -> Option<&MemoryScanSummary> {
        let leaf = self.slots.get(&key)?;
        (leaf.source.as_ptr() == Arc::as_ptr(source)).then_some(&leaf.scan)
    }

    pub(super) fn lookup(
        &mut self,
        id: u32,
        module: &ModuleRec,
        key: u128,
        files: &ForkMap<PathBuf, Arc<Loaded>>,
    ) -> Option<&RetainedOptimization> {
        let Some(leaf) = self.slots.get(&module.content_key) else {
            self.work.misses += 1;
            return None;
        };
        if leaf.id == id
            && leaf.result.key == key
            && module
                .content_vc
                .is_some_and(|cell| leaf.owner == cell.raw())
            && files
                .get(&module.path)
                .is_some_and(|source| leaf.source.as_ptr() == Arc::as_ptr(source))
        {
            self.work.hits += 1;
            Some(&leaf.result)
        } else {
            self.work.misses += 1;
            self.work.identity_misses += 1;
            None
        }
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
        if self.read_only != 0 {
            self.read_only -= 1;
            self.work.deferred = true;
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
            self.work.evictions += 1;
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
        self.work.writes += 1;
        while self.bytes > LIMIT || self.slots.len() > MAX_ENTRIES {
            let oldest = self.fifo.pop_front().expect("returning leaf order");
            self.bytes -= self.slots.remove(&oldest).expect("returning leaf").bytes;
            self.work.evictions += 1;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{BuildRequest, BuildSession};
    use wake_common::MemoryFileSystem;

    fn sources(index: &Path, initial: usize, duplicate: bool) -> Arc<MemoryFileSystem> {
        let fs = Arc::new(MemoryFileSystem::default());
        for group in 0..4 {
            for i in 0..128 {
                let log = if duplicate && group < 2 {
                    "same".to_owned()
                } else {
                    format!("group-{group}-{i}")
                };
                fs.insert(format!("m{group}_{i}.js"), format!("console.log('{log}');"));
            }
        }
        fs.insert(index, imports(initial));
        fs
    }

    fn imports(group: usize) -> String {
        (0..128)
            .map(|i| format!("import './m{group}_{i}.js';"))
            .collect()
    }

    #[test]
    fn fork_waits_for_local_reuse_before_recording_outgoing_bodies() {
        let index = PathBuf::from("index.js");
        let paths = std::slice::from_ref(&index);
        let req = BuildRequest::new(&index);
        let fs = sources(&index, 0, false);
        let mut parent = BuildSession::new(fs.clone(), Default::default());
        let first = parent.build_files(req.clone());
        fs.insert(&index, imports(1));
        parent.invalidate_paths(paths, false);
        let held = parent.build_files(req.clone());
        assert_eq!(parent.last_execution().returning.writes, 128);

        let broken = sources(&index, 2, false);
        broken.insert(&index, "import './missing.js';");
        let mut rejected = parent.fork(broken, Default::default(), Some((paths, false)));
        assert!(rejected.build_files(req.clone()).has_errors());
        assert_eq!(rejected.last_execution().returning.writes, 0);
        drop(rejected);

        let next = sources(&index, 0, false);
        let mut candidate = parent.fork(next.clone(), Default::default(), Some((paths, false)));
        let result = candidate.build_files(req.clone());
        assert_eq!(result.entry().code, first.entry().code);
        let work = candidate.last_execution().returning;
        assert!(work.deferred);
        assert_eq!((work.writes, work.hits), (0, 0));

        // Keeping the candidate turns it into a retained session. Its own
        // second transition may save bodies and its third can reuse them.
        next.insert(&index, imports(1));
        candidate.invalidate_paths(paths, false);
        assert_eq!(
            candidate.build_files(req.clone()).entry().code,
            held.entry().code
        );
        assert_eq!(candidate.last_execution().returning.writes, 128);

        // Independently retained tables survive both the failed fork and
        // the sibling's successful build.
        for (mut session, view) in [(candidate, next), (parent, fs)] {
            view.insert(&index, imports(0));
            session.invalidate_paths(paths, false);
            assert_eq!(
                session.build_files(req.clone()).entry().code,
                first.entry().code
            );
            assert_eq!(session.last_execution().returning.hits, 128);
            assert_eq!(session.last_execution().emitted, 1);
            session.build_files(req.clone());
            assert_eq!(session.last_execution().returning, ReturningWork::default());
        }
    }

    #[test]
    fn missed_replacements_pause_writes_then_probe_for_recovery() {
        let index = PathBuf::from("index.js");
        let paths = std::slice::from_ref(&index);
        let req = BuildRequest::new(&index);
        let fs = sources(&index, 0, true);
        let mut session = BuildSession::new(fs.clone(), Default::default());
        session.build_files(req.clone());
        let mut visit = |group| {
            fs.insert(&index, imports(group));
            session.invalidate_paths(paths, false);
            let actual = session.build_files(req.clone());
            let cold = BuildSession::new(fs.clone(), Default::default()).build_files(req.clone());
            assert!(!actual.has_errors());
            assert_eq!(actual.entry().code, cold.entry().code);
            session.last_execution().returning
        };
        let churn = visit(1);
        assert_eq!((churn.hits, churn.writes, churn.evictions), (0, 128, 127));
        assert_eq!(churn.identity_misses, 128);
        for round in 0..READ_ONLY_ROUNDS {
            let work = visit(2 + usize::from(round % 2));
            assert!(work.deferred);
            assert_eq!(work.writes, 0);
        }
        let probe_group = 2 + usize::from(READ_ONLY_ROUNDS % 2);
        assert_eq!(visit(probe_group).writes, 128);
        assert_eq!(visit(5 - probe_group).hits, 128);
    }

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
