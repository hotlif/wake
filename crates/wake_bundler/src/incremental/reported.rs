//! Untagged application notifications. Only this path builds the reverse
//! index. Exact watcher events never pay to index all source text.
//! Invalidate paths immediately, but verify equal-content siblings only at
//! the next build or fork. Reports that fill a bucket across unobserved
//! generations do not need any checks against the discarded generations.
use super::{
    Arc, FxHashMap, FxHashSet, IncrementalBundler, Loaded, Path, PathBuf, ReportedFile,
    is_script_path, normalize,
};

type BySource = FxHashMap<Arc<str>, Spellings>;

// Most files have unique contents. Store their path inline and allocate a
// set only for duplicates. Removing k paths by key takes expected O(k),
// even after switching from untagged reports to exact watcher events.
enum Spellings {
    Single(PathBuf),
    Shared(Box<FxHashSet<PathBuf>>),
}

fn index_source(index: &mut BySource, source: &Arc<str>, path: &Path) {
    use std::collections::hash_map::Entry;
    match index.entry(source.clone()) {
        Entry::Vacant(entry) => {
            entry.insert(Spellings::Single(path.to_owned()));
        }
        Entry::Occupied(mut entry) => {
            let bucket = entry.get_mut();
            if let Spellings::Single(first) = bucket {
                let mut set = FxHashSet::default();
                set.insert(std::mem::take(first));
                *bucket = Spellings::Shared(Box::new(set));
            }
            if let Spellings::Shared(files) = bucket {
                files.insert(path.to_owned());
            }
        }
    }
}

#[derive(Default)]
pub(super) struct SourceIndex(Option<BySource>);

// This is a derived index over one session's loader cache. A candidate
// may use a different filesystem and should not eagerly copy the index.
impl Clone for SourceIndex {
    fn clone(&self) -> Self {
        Self::default()
    }
}

impl SourceIndex {
    pub(super) fn remove(&mut self, path: &Path, loaded: &Loaded) {
        let Some(table) = &mut self.0 else { return };
        match table.get_mut(&loaded.source) {
            Some(Spellings::Single(only)) => debug_assert_eq!(only, path),
            Some(Spellings::Shared(files)) => {
                let removed = files.remove(path);
                debug_assert!(removed);
                if !files.is_empty() {
                    // Iterating a HashSet also visits empty buckets. Keep a
                    // formerly large group from penalizing future small checks.
                    if files.capacity() > 32 && files.len() < files.capacity() / 4 {
                        files.shrink_to_fit();
                    }
                    return;
                }
            }
            None => return,
        }
        table.remove(&loaded.source);
    }

    pub(super) fn insert(&mut self, path: &Path, loaded: &Loaded, old: Option<&Arc<Loaded>>) {
        if self.0.is_none() {
            return;
        }
        if let Some(old) = old {
            self.remove(path, old);
        }
        if let Some(table) = &mut self.0 {
            index_source(table, &loaded.source, path);
        }
    }
}

impl IncrementalBundler {
    pub(super) fn reported_batch(
        &mut self,
        paths: &[PathBuf],
        work: &mut super::ReportedWork,
    ) -> ReportedFile {
        let cache = &mut self.load_cache;
        let mut first = None;
        for path in paths {
            if !is_script_path(path)
                || path.file_name().is_some_and(|file| file == ".pnp.cjs")
                || self.resolution_environment.watch_alias(path).is_some()
                || cache.aliases.contains_key(path)
            {
                continue;
            }
            let Some((key, old)) = cache.entries.get_key_value(&normalize(path)) else {
                return ReportedFile::Ambiguous;
            };
            first.get_or_insert(key.as_path());
            let entries = &cache.entries;
            let index = cache.reported.0.get_or_insert_with(|| {
                let mut table = BySource::default();
                table.reserve(entries.len());
                for (path, loaded) in entries.iter() {
                    index_source(&mut table, &loaded.source, path);
                }
                table
            });
            match index.get(&old.source) {
                Some(Spellings::Shared(_)) => {
                    work.pending.insert(old.source.clone());
                }
                Some(Spellings::Single(_)) => {}
                None => return ReportedFile::Ambiguous,
            }
        }
        let Some(name) = first else {
            return ReportedFile::Structural;
        };
        if paths.len() == 1
            && !self
                .topology_invalidated
                .load(std::sync::atomic::Ordering::Acquire)
            && self.stable_graph.as_ref().is_some_and(|graph| {
                !graph.has_resources
                    && graph
                        .identities
                        .files
                        .get(name)
                        .and_then(|id| graph.modules.get(id))
                        .is_some_and(|m| m.path.as_os_str() == name.as_os_str())
            })
        {
            ReportedFile::CurrentScript
        } else {
            ReportedFile::Structural
        }
    }

    pub(crate) fn verify_reported_siblings(&self, work: &mut super::ReportedWork) -> bool {
        if work.pending.is_empty() {
            return true;
        }
        let pending = std::mem::take(&mut work.pending);
        let Some(index) = &self.load_cache.reported.0 else {
            // Another invalidation may have discarded the index (e.g. CSS).
            return false;
        };
        // invalidate_and_check has removed every reported spelling, including
        // exact events interleaved with reports. Only survivors can be stale.
        // Equal contents do not imply identity, even for canonical paths.
        for source in pending {
            let Some(bucket) = index.get(&source) else {
                continue;
            };
            let mut check = |path: &Path| {
                #[cfg(test)]
                VISITS.set(VISITS.get() + 1);
                if !is_script_path(path) {
                    return false;
                }
                work.reads += 1;
                let Ok(current) = self.fs.read_source(path) else {
                    return false;
                };
                work.bytes = work.bytes.saturating_add(current.len());
                current == source
            };
            let valid = match bucket {
                Spellings::Single(path) => check(path),
                Spellings::Shared(files) => files.iter().all(|path| check(path)),
            };
            if !valid {
                return false;
            }
        }
        true
    }
}

#[cfg(test)]
thread_local! {
    // Candidate traversals on the notifying thread, independent of wall time.
    static VISITS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{BuildRequest, BuildSession, PlanReason};
    use wake_common::MemoryFileSystem;

    #[test]
    fn reported_bucket_never_rescans_a_fully_notified_group() {
        let fs = Arc::new(MemoryFileSystem::default());
        let paths: Vec<_> = (0..256)
            .map(|i| PathBuf::from(format!("m{i}.js")))
            .collect();
        let mut entry = String::new();
        for path in &paths {
            entry.push_str(&format!("import './{}';", path.display()));
            fs.insert(path, "console.log('old');");
        }
        fs.insert("index.js", entry);
        let req = BuildRequest::new("index.js");
        let mut s = BuildSession::new(fs.clone(), Default::default());
        assert!(!s.build_current(req.clone()).has_errors());

        // The exact batch also has to maintain the index built by the first report.
        for text in ["new", "exact"] {
            for path in &paths {
                fs.insert(path, format!("console.log('{text}');"));
            }
            VISITS.set(0);
            if text == "new" {
                s.invalidate_reported_paths(&paths);
            } else {
                s.invalidate_paths(&paths, true);
            }
            assert_eq!(VISITS.get(), 0);
            let hot = s.build_current(req.clone());
            let cold = BuildSession::new(fs.clone(), Default::default()).build_current(req.clone());
            assert_eq!(hot.bundle, cold.bundle);
            assert_eq!(s.last_execution().reported_file_reads, 0);
        }
        fs.insert(&paths[0], "console.log('one');");
        // Repeating one spelling must not count as coverage of the whole bucket.
        s.invalidate_reported_paths(&vec![paths[0].clone(); paths.len()]);
        assert!(s.build_current(req).bundle.contains("one"));
        assert_eq!(s.last_execution().reported_file_reads, paths.len() - 1);
    }

    #[test]
    fn reported_work_is_separate_from_loads_and_resets_between_requests() {
        let old = "console.log('same');";
        let fs = Arc::new(MemoryFileSystem::from_files([
            (
                "index.js",
                "import './a.js';import './b.js';import './c.js';",
            ),
            ("a.js", old),
            ("b.js", old),
            ("c.js", old),
        ]));
        let mut s = BuildSession::new(fs.clone(), Default::default());
        let req = BuildRequest::new("index.js");
        assert!(!s.build_current(req.clone()).has_errors());
        for name in ["a.js", "b.js"] {
            fs.insert(name, "console.log('changed');");
            s.invalidate_reported_paths(&[name.into()]);
        }
        assert_eq!(
            s.build_current(req.clone())
                .bundle
                .matches("changed")
                .count(),
            2
        );
        let report = s.last_execution();
        // Both reports preceded the build. Only c.js was still cached.
        assert_eq!(report.reported_file_reads, 1);
        assert_eq!(report.reported_file_bytes, old.len());
        assert_eq!(report.reported_rescans, 0);
        assert_eq!(report.loads, 2);

        // An unchanged report still reads the sibling in the new generation.
        s.invalidate_reported_paths(&["a.js".into()]);
        assert!(!s.build_current(req.clone()).has_errors());
        assert_eq!(s.last_execution().reported_file_reads, 1);
        assert_eq!(s.last_execution().reported_rescans, 0);
        s.build_current(req.clone());
        assert_eq!(s.last_execution().reported_file_reads, 0);
        fs.insert("b.js", vec![0xff]);
        s.invalidate_reported_paths(&["a.js".into()]);
        assert!(s.build_current(req).has_errors());
        let report = s.last_execution();
        assert_eq!(report.reason, PlanReason::Rescan);
        assert_eq!(report.reported_file_reads, 1);
        assert_eq!(report.reported_file_bytes, 0);
        assert_eq!(report.reported_rescans, 1);
    }

    #[test]
    fn staggered_reports_validate_only_siblings_still_live_at_consumption() {
        use crate::BuildGeneration;

        let fs = Arc::new(MemoryFileSystem::default());
        let mut entry = String::new();
        let mut paths = Vec::new();
        for i in 0..256 {
            let name = format!("m{i}.js");
            fs.insert(&name, "console.log('old');");
            entry.push_str(&format!("import './{name}';"));
            paths.push(PathBuf::from(name));
        }
        fs.insert("index.js", entry);
        let mut owner = BuildGeneration::new(fs.clone());
        let mut s = owner.retained_session(Default::default());
        let req = BuildRequest::new("index.js");
        assert!(!s.build_files(req.clone()).has_errors());
        for (text, count) in [("first", paths.len()), ("second", paths.len() - 3)] {
            VISITS.set(0);
            for path in &paths[..count] {
                fs.insert(path, format!("console.log('{text}');"));
                owner.advance_generation();
                s.invalidate_reported_paths(std::slice::from_ref(path));
            }
            let hot = s.build_files(req.clone());
            let report = s.last_execution();
            assert_eq!(report.events, count);
            assert_eq!(report.loads as usize, count);
            assert_eq!(report.reported_file_reads, paths.len() - count);
            assert_eq!(VISITS.get(), paths.len() - count);
            let mut cold = BuildGeneration::new(fs.clone()).retained_session(Default::default());
            assert_eq!(hot.entry().code, cold.build_files(req.clone()).entry().code);
        }
        // A consumer observes every intermediate edit. Only exact watcher
        // notifications promise that there are no unreported aliases.
        for path in &paths[..4] {
            fs.insert(path, "console.log('watch');");
            owner.advance_generation();
            s.invalidate_paths(std::slice::from_ref(path), false);
            let hot = s.build_files(req.clone());
            let mut cold = BuildGeneration::new(fs.clone()).retained_session(Default::default());
            assert_eq!(hot.entry().code, cold.build_files(req.clone()).entry().code);
            assert_eq!(s.last_execution().reported_file_reads, 0);
        }
    }

    #[test]
    fn pending_sibling_validation_precedes_fork_and_unchanged_checks() {
        let old = "console.log('before');";
        let fs = Arc::new(MemoryFileSystem::from_files([
            (
                "index.js",
                "import './a.js';import './b.js';import './c.js';",
            ),
            ("a.js", old),
            ("b.js", old),
            ("c.js", old),
        ]));
        let req = BuildRequest::new("index.js");
        let mut s = BuildSession::new(fs.clone(), Default::default());
        let previous = s.build_files(req.clone());
        // An unchanged reported path must not mask a changed sibling.
        fs.insert("b.js", "console.log('after');");
        s.invalidate_reported_paths(&["a.js".into()]);
        let mut other = s.fork(fs.clone(), Default::default(), Some((&[], false)));
        let cold = BuildSession::new(fs.clone(), Default::default()).build_files(req.clone());
        assert_eq!(
            other.build_files(req.clone()).entry().code,
            cold.entry().code
        );
        assert_eq!(s.build_files(req).entry().code, cold.entry().code);
        assert_eq!(s.last_execution().reported_rescans, 1);
        assert_eq!(previous.entry().code.matches("before").count(), 3);
    }

    #[test]
    fn partial_reports_still_validate_aliases_in_each_observed_generation() {
        let old = "console.log('old');";
        let fs = Arc::new(MemoryFileSystem::from_files([
            (
                "index.js",
                "import './a.js';import './b.js';import './c.js';",
            ),
            ("a.js", old),
            ("b.js", old),
            ("c.js", old),
        ]));
        let req = BuildRequest::new("index.js");
        let mut s = BuildSession::new(fs.clone(), Default::default());
        assert!(!s.build_current(req.clone()).has_errors());
        s.invalidate_reported_paths(&["a.js".into()]);
        assert!(!s.build_current(req.clone()).has_errors());
        assert_eq!(s.last_execution().reported_file_reads, 2);
        s.invalidate_reported_paths(&["a.js".into()]);
        fs.insert("b.js", "console.log('edited');");
        fs.insert("c.js", "console.log('alias');");
        s.invalidate_reported_paths(&["b.js".into()]);
        let hot = s.build_current(req.clone());
        let cold = BuildSession::new(fs, Default::default()).build_current(req);
        assert_eq!(hot.bundle, cold.bundle);
        assert_eq!(s.last_execution().reported_rescans, 1);
        assert_eq!(s.last_execution().reported_file_reads, 1);
    }

    #[test]
    fn reported_hard_link_falls_back_on_different_bytes() {
        use wake_common::OsFileSystem;
        let root = tempfile::tempdir().unwrap();
        let file = |name: &str| root.path().join(name);
        std::fs::write(file("index.js"), "import './a.js';import './b.js';").unwrap();
        std::fs::write(file("a.js"), "console.log('old');").unwrap();
        std::fs::hard_link(file("a.js"), file("b.js")).unwrap();
        let mut s = BuildSession::new(Arc::new(OsFileSystem), Default::default());
        let req = BuildRequest::new(file("index.js"));
        assert_eq!(
            s.build_current(req.clone()).bundle.matches("old").count(),
            2
        );
        let new = "console.log('replaced');";
        std::fs::write(file("a.js"), new).unwrap();
        s.invalidate_reported_paths(&[file("a.js")]);
        assert_eq!(s.build_current(req).bundle.matches("replaced").count(), 2);
        let report = s.last_execution();
        assert_eq!(report.reported_file_reads, 1);
        assert_eq!(report.reported_file_bytes, new.len());
        assert_eq!(report.reported_rescans, 1);
    }
}
