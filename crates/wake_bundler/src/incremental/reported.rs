//! Untagged application notifications. Only this path builds the reverse
//! index. Exact watcher events never pay to index all source text.
//! A fully reported source needs no sibling scan. Removing a spelling must
//! not revisit every other spelling of the same source.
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
        let mut reported = FxHashSet::default();
        let mut sources = FxHashMap::default();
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
            if reported.insert(key.as_path()) {
                *sources.entry(old.source.as_ref()).or_insert(0usize) += 1;
            }
        }
        let Some(&name) = reported.iter().next() else {
            return ReportedFile::Structural;
        };
        let entries = &cache.entries;
        let index = cache.reported.0.get_or_insert_with(|| {
            let mut table = BySource::default();
            table.reserve(entries.len());
            for (path, loaded) in entries.iter() {
                index_source(&mut table, &loaded.source, path);
            }
            table
        });
        // Equal old text is only a candidate for an alias. Check the OTHER
        // spellings against the new generation. This covers hard links as
        // well as symlinks and virtual files without assuming OS identity.
        // An unreadable or changed sibling still requires a global rescan.
        for (text, count) in sources {
            let Some(bucket) = index.get(text) else {
                return ReportedFile::Ambiguous;
            };
            let Spellings::Shared(candidates) = bucket else {
                continue;
            };
            if count == candidates.len() {
                continue;
            }
            for other in candidates.iter() {
                #[cfg(test)]
                VISITS.set(VISITS.get() + 1);
                if reported.contains(other.as_path()) {
                    continue;
                }
                if !is_script_path(other) {
                    return ReportedFile::Ambiguous;
                }
                work.reads += 1;
                let Ok(current) = self.fs.read_source(other) else {
                    return ReportedFile::Ambiguous;
                };
                work.bytes = work.bytes.saturating_add(current.len());
                if current.as_ref() != text {
                    return ReportedFile::Ambiguous;
                }
            }
        }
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
        assert_eq!(report.reported_file_reads, 3);
        assert_eq!(report.reported_file_bytes, 3 * old.len());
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
