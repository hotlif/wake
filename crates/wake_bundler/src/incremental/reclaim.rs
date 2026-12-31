//! Reclamation at the joined generation boundary. Never drop a parse from
//! the producer that is still publishing its graph.
//! A retained input owns its source independently of the loader. Clearing
//! the loader cannot reduce the input charge. Only unreachable inputs may
//! shed their text, and a returning path must update the same handle first.
use super::*;
use std::collections::VecDeque;

const MAX_PENDING: usize = 2048;
const MAX_ATTEMPTS: usize = 128;

#[derive(Clone, Copy)]
pub(super) struct SourceSlot {
    pub(super) cell: Vc<Content>,
    bytes: usize,
}

pub(super) type SourceSlots = ForkMap<PathBuf, SourceSlot>;

// A stable edit cannot reintroduce a path. A rescan replaces this list
// before retirement, while a fork inherits the list and its own cursor.
#[derive(Clone)]
struct Orphans {
    paths: Arc<[PathBuf]>,
    next: usize,
}

#[derive(Clone, Default)]
pub(super) struct Reclamation {
    pub(super) input_bytes: usize,
    inactive_sources: usize,
    orphaned: Option<Orphans>,
    pending: VecDeque<(u64, Vc<ParsedModule>)>,
}

impl Reclamation {
    pub(super) fn insert(
        &mut self,
        slots: &mut SourceSlots,
        path: PathBuf,
        cell: Vc<Content>,
        bytes: usize,
    ) {
        let previous = slots.insert(path, SourceSlot { cell, bytes });
        debug_assert!(previous.is_none());
        self.input_bytes += bytes;
    }

    // The publication paths pass the length of the same immutable text
    // that is assigned to the engine. A same-size edit leaves shared index
    // pages intact, including after a failed candidate is discarded.
    pub(super) fn replacing(
        &mut self,
        slots: &mut SourceSlots,
        path: &PathBuf,
        bytes: usize,
    ) -> Option<Vc<Content>> {
        let old = *slots.get(path)?;
        if old.bytes != bytes {
            slots.get_mut(path).unwrap().bytes = bytes;
            self.input_bytes = self.input_bytes - old.bytes + bytes;
        }
        Some(old.cell)
    }

    pub(super) fn update(
        &mut self,
        slots: &mut SourceSlots,
        engine: &Engine,
        path: &PathBuf,
        text: &Content,
    ) -> Vc<Content> {
        if let Some(cell) = self.replacing(slots, path, text.len()) {
            engine.set_input(cell, text.clone());
            cell
        } else {
            let cell = engine.new_input(text.clone());
            self.insert(slots, path.clone(), cell, text.len());
            cell
        }
    }

    // On a stable edit the set of inactive paths does not change. A full
    // scan with no historical inputs (including cold discovery) is O(1).
    pub(super) fn scanned(
        &mut self,
        cache: &LoadCache,
        modules: &ModuleTable,
        slots: &SourceSlots,
    ) {
        self.orphaned = None;
        self.inactive_sources = 0;
        if slots.len() <= modules.len() {
            return;
        }
        let active: usize = modules
            .values()
            .filter_map(|m| slots.get(&m.path))
            .map(|s| s.bytes)
            .sum();
        self.inactive_sources = self.input_bytes.saturating_sub(active);
        // A retained loader can still serve a rotating working set. Inspect
        // history only after a shrink with significant unaccounted text.
        if self.inactive_sources < 4096
            || slots.len() <= cache.entries.len()
            || excess_inputs(modules.len(), slots.len(), 0)
        {
            return;
        }
        let live: FxHashSet<_> = modules
            .values()
            .filter_map(|m| m.content_vc.map(|v| v.raw()))
            .collect();
        let paths = slots
            .iter()
            .filter(|(path, slot)| {
                slot.bytes != 0
                    && !cache.entries.contains_key(path.as_path())
                    && !live.contains(&slot.cell.raw())
            })
            .map(|(path, _)| path.clone())
            .collect();
        self.orphaned = Some(Orphans { paths, next: 0 });
    }

    pub(super) fn nominate(&mut self, key: u64, parse: Vc<ParsedModule>) {
        if self.pending.len() < MAX_PENDING {
            self.pending.push_back((key, parse));
        }
    }
}

fn excess_inputs(live: usize, slots: usize, sources: usize) -> bool {
    let inactive = slots.saturating_sub(live);
    inactive > live.saturating_mul(3).max(32)
        && exceeds(live, inactive, sources, io_budget::current())
}

fn exceeds(live: usize, inactive: usize, sources: usize, pressure: io_budget::Pressure) -> bool {
    // Under pressure keep the previous count limit. With headroom allow
    // cheap paths to survive under a separate, bounded byte allowance.
    let allowance = live.saturating_mul(32 << 10).clamp(128 << 10, 64 << 20);
    pressure != io_budget::Pressure::Normal
        || inactive
            .saturating_mul(4096)
            .saturating_add(sources.saturating_mul(16))
            > allowance
}

impl IncrementalBundler {
    /// Logical source bytes held by this branch. Forked pages can share
    /// their backing storage with another session or an old reader.
    pub(crate) fn input_bytes(&self) -> (usize, usize) {
        (
            self.reclamation.input_bytes,
            self.reclamation.inactive_sources,
        )
    }

    /// The graph and all derived queries have joined. Keep the path and
    /// its unique handle so reintroduction publishes into the original cell.
    /// A fork, output or reader holding the old Arc keeps its immutable text.
    pub(crate) fn retire_inactive_inputs(&mut self) -> (usize, usize) {
        let Some(batch) = self.reclamation.orphaned.as_mut() else {
            return (0, 0);
        };
        let (Some(_), Some(engine)) = (&self.stable_graph, Arc::get_mut(&mut self.engine)) else {
            return (0, 0);
        };
        let empty = Content::from("");
        let mut retired = 0;
        let mut parses = 0;
        let end = (batch.next + MAX_ATTEMPTS).min(batch.paths.len());
        for path in &batch.paths[batch.next..end] {
            let slot = self.content_cells.get_mut(path).unwrap();
            engine.set_input(slot.cell, empty.clone());
            parses += usize::from(engine.retire_stale_task(parse_task_id(slot.cell)));
            retired += std::mem::take(&mut slot.bytes);
        }
        batch.next = end;
        if end == batch.paths.len() {
            self.reclamation.orphaned = None;
        }
        self.reclamation.input_bytes -= retired;
        self.reclamation.inactive_sources -= retired;
        (retired, parses)
    }

    pub(crate) fn excess_inactive_inputs(&self) -> bool {
        excess_inputs(
            self.last_module_count,
            self.content_cells.len(),
            self.reclamation.inactive_sources,
        )
    }

    pub(crate) fn retire_stale_parses(&mut self, already_retired: usize) -> usize {
        let queue = &mut self.reclamation.pending;
        if queue.is_empty() {
            return 0;
        }
        let (Some(graph), Some(engine)) = (&self.stable_graph, Arc::get_mut(&mut self.engine))
        else {
            return 0;
        };
        // Cap attempts as well as successful retirements. While queued,
        // another path may have acquired the same parse in a later scan.
        let limit = if queue.len() >= MAX_PENDING / 2
            || io_budget::current() != io_budget::Pressure::Normal
        {
            MAX_ATTEMPTS
        } else {
            32
        };
        let limit = limit.min(MAX_ATTEMPTS - already_retired);
        queue
            .drain(..queue.len().min(limit))
            .filter(|(key, parse)| {
                !graph.scan.owners.contains_key(key) && engine.retire_local_stale_value(*parse)
            })
            .count()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use io_budget::Pressure::*;
    use wake_common::MemoryFileSystem;

    #[test]
    fn loader_clear_preserves_the_input_charge_until_replacement() {
        let fs = Arc::new(MemoryFileSystem::default());
        let path = Path::new("index.js");
        fs.insert(path, format!("/*{}*/console.log(1)", "x".repeat(128 << 10)));
        let mut driver = IncrementalBundler::new(fs.clone());
        driver.enable_load_cache();
        assert!(!driver.build(path).has_errors());
        let before = driver.retained_estimate();
        driver.invalidate_filesystem();
        driver.apply_invalidations();
        assert_eq!(driver.load_cache.source_bytes, 0);
        assert_eq!(driver.retained_estimate(), before);
        fs.insert(path, "console.log(2)");
        assert!(!driver.build(path).has_errors());
        assert!(driver.retained_estimate() < before - (128 << 10));
    }

    #[test]
    fn orphaned_input_retirement_preserves_shared_forks_and_readers() {
        let root = Path::new("index.js");
        let path = Path::new("old.js");
        let imports = "import './old.js';";
        let old = format!("/*{}*/console.log('old');", "x".repeat(128 << 10));
        let original = Arc::new(MemoryFileSystem::from_files([
            (root, imports),
            (path, &old),
        ]));
        let mut accepted = IncrementalBundler::new(original);
        accepted.enable_load_cache();
        assert!(!accepted.build(root).has_errors());
        let cell = accepted.content_cells.get(path).unwrap().cell;
        let reader = accepted.engine.enter(|| cell.read());
        let weak = Arc::downgrade(reader.as_ref());
        let before = accepted.input_bytes();
        let fs = Arc::new(MemoryFileSystem::from_files([(root, "console.log(1)")]));
        let mut candidate = IncrementalBundler::new(fs.clone());
        candidate.enable_load_cache();
        assert!(candidate.inherit_compilation(&mut accepted));
        candidate.invalidate_filesystem();
        assert!(!candidate.build(root).has_errors());
        assert_eq!(candidate.input_bytes().1, old.len());
        assert_eq!(candidate.retire_inactive_inputs().0, old.len());
        assert_eq!(candidate.input_bytes(), ("console.log(1)".len(), 0));
        candidate.engine.enter(|| assert!(cell.read().is_empty()));
        accepted
            .engine
            .enter(|| assert_eq!(cell.read().as_ref().as_ref(), old));
        assert_eq!(accepted.input_bytes(), before);
        drop(accepted);
        assert_eq!(reader.as_ref().as_ref(), old);
        drop(reader);
        assert!(
            weak.upgrade().is_none(),
            "a retired parse still pins its input"
        );
        fs.insert(root, imports);
        fs.insert(path, "console.log('new');");
        candidate.invalidate_paths(&[root.to_owned(), path.to_owned()], true);
        let current = candidate.build(root);
        assert!(!current.has_errors());
        assert!(current.entry().code.contains("new"));
        assert_eq!(candidate.content_cells.get(path).unwrap().cell, cell);
    }

    #[test]
    fn inactive_sources_leave_in_bounded_batches_and_reenter_with_fresh_text() {
        use crate::{BuildOptions, BuildRequest, BuildSession};
        for idle in [48, 49, 128, 129] {
            let fs = Arc::new(MemoryFileSystem::default());
            let root = PathBuf::from("index.js");
            let path = |i| PathBuf::from(format!("m{i}.js"));
            let imports = |n| {
                (0..n)
                    .map(|i| format!("import './m{i}.js';"))
                    .collect::<String>()
            };
            for i in 0..15 + idle {
                fs.insert(
                    path(i),
                    format!(
                        "/*{}*/console.log('old-{i}');",
                        " ".repeat(if i < 15 { 0 } else { 32 << 10 })
                    ),
                );
            }
            fs.insert(&root, imports(15 + idle));
            let req = BuildRequest::new(&root);
            let mut session = BuildSession::new(fs.clone(), BuildOptions::default());
            let reader = session.build_files(req.clone());
            assert_eq!(reader.module_count, 16 + idle);
            session.set_memory_budget(Some(2 << 20));
            for i in 15..15 + idle {
                fs.insert(path(i), format!("console.log('new-{i}');"));
            }
            fs.insert(&root, imports(15));
            if idle % 2 == 0 {
                session.invalidate_filesystem();
            } else {
                let mut paths = vec![root.clone()];
                paths.extend((15..15 + idle).map(path));
                session.invalidate_paths(&paths, true);
            }
            let smaller = session.build_files(req.clone());
            assert_eq!(smaller.module_count, 16);
            assert!(!smaller.has_errors());
            let report = session.last_execution();
            assert!(report.input_bytes > report.inactive_input_bytes);
            assert!(report.inactive_input_bytes >= idle * (32 << 10));
            assert!(report.retired_parses <= MAX_ATTEMPTS);
            if idle <= MAX_ATTEMPTS && io_budget::current() == Normal {
                assert_eq!(report.retired_input_bytes, report.inactive_input_bytes);
                assert!(!report.released_cache);
            } else if idle > MAX_ATTEMPTS {
                assert_eq!(report.retired_input_bytes, 0);
                assert!(report.released_cache);
            }
            assert!(
                report.estimated_bytes >= idle * (32 << 10),
                "{idle}: {report:?}"
            );
            assert!(reader.entry().code.contains("old-15"));
            fs.insert(&root, imports(15 + idle));
            session.invalidate_paths(&[root], true);
            let current = session.build_files(req);
            assert!(!current.has_errors());
            for i in 15..15 + idle {
                assert!(current.entry().code.contains(&format!("new-{i}")));
            }
        }
    }

    #[test]
    fn a_stable_edit_finishes_the_previous_scans_orphans() {
        use crate::{BuildOptions, BuildRequest, BuildSession};
        let fs = Arc::new(MemoryFileSystem::default());
        let req = BuildRequest::new("index.js");
        let mut imports = String::new();
        let live = 64;
        let mut retained = 0;
        for i in 0..live + MAX_ATTEMPTS + 1 {
            if i == live {
                retained = imports.len();
            }
            imports.push_str(&format!("import './m{i}.js';"));
            fs.insert(
                format!("m{i}.js"),
                format!("/*{}*/console.log({i});", " ".repeat(512)),
            );
        }
        fs.insert("index.js", &*imports);
        let mut session = BuildSession::new(fs.clone(), BuildOptions::default());
        assert!(!session.build_files(req.clone()).has_errors());
        imports.truncate(retained);
        fs.insert("index.js", &*imports);
        session.invalidate_filesystem();
        assert_eq!(session.build_files(req.clone()).module_count, live + 1);
        let first = session.last_execution();
        assert!(!first.released_cache);
        let remainder = first.inactive_input_bytes - first.retired_input_bytes;
        assert!((512..1024).contains(&remainder));
        fs.insert("index.js", format!("{imports}console.log('updated');"));
        session.invalidate_paths(&["index.js".into()], false);
        assert!(!session.build_files(req).has_errors());
        let second = session.last_execution();
        assert_eq!(second.loads, 1);
        assert!(second.reused_topology);
        assert_eq!(second.inactive_input_bytes, remainder);
        assert_eq!(second.retired_input_bytes, remainder);
    }

    #[test]
    fn byte_allowance_never_extends_the_count_limit_under_pressure() {
        assert!(!exceeds(1025, 4096, 120_000, Normal));
        assert!(exceeds(1025, 4096, 120_000, Elevated));
        assert!(exceeds(1025, 4096, 120_000, Critical));
        assert!(exceeds(1025, 4096, 2 << 20, Normal));
        assert!(exceeds(2, 33, 0, Normal));
        assert!(exceeds(50_000, 160_000, 0, Normal));
    }
}
