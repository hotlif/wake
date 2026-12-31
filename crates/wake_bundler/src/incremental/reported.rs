//! Untagged application notifications. Only this path builds the reverse
//! index. Exact watcher events never pay to index all source text.
use super::{
    Arc, FxHashMap, FxHashSet, IncrementalBundler, Loaded, Path, PathBuf, ReportedFile,
    is_script_path, normalize,
};

type BySource = FxHashMap<Arc<str>, Vec<PathBuf>>;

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
        if let Some(files) = table.get_mut(&loaded.source) {
            files.retain(|p| p != path);
            if files.is_empty() {
                table.remove(&loaded.source);
            }
        }
    }
    pub(super) fn insert(&mut self, path: &Path, loaded: &Loaded, old: Option<&Arc<Loaded>>) {
        if self.0.is_none() {
            return;
        }
        if let Some(old) = old {
            self.remove(path, old);
        }
        if let Some(table) = &mut self.0 {
            table
                .entry(loaded.source.clone())
                .or_default()
                .push(path.to_owned());
        }
    }
}

impl IncrementalBundler {
    pub(super) fn reported_batch(&mut self, paths: &[PathBuf]) -> ReportedFile {
        let cache = &mut self.load_cache;
        let mut reported = FxHashSet::default();
        let mut sources = FxHashSet::default();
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
            reported.insert(key.as_path());
            sources.insert(old.source.as_ref());
        }
        let Some(&name) = reported.iter().next() else {
            return ReportedFile::Structural;
        };
        let entries = &cache.entries;
        let index = cache.reported.0.get_or_insert_with(|| {
            let mut table = BySource::default();
            table.reserve(entries.len());
            for (path, loaded) in entries.iter() {
                table
                    .entry(loaded.source.clone())
                    .or_default()
                    .push(path.clone());
            }
            table
        });
        // Equal old text is only a candidate for an alias. Check the OTHER
        // spellings against the new generation. This covers hard links as
        // well as symlinks and virtual files without assuming OS identity.
        // An unreadable or changed sibling still requires a global rescan.
        for text in sources {
            let Some(candidates) = index.get(text) else {
                return ReportedFile::Ambiguous;
            };
            for other in candidates {
                if !reported.contains(other.as_path())
                    && (!is_script_path(other)
                        || !self
                            .fs
                            .read_source(other)
                            .is_ok_and(|current| current.as_ref() == text))
                {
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
