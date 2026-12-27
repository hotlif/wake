//! Generation-scoped read-through filesystem views.
//!
//! A build generation freezes each observable query at its first completed result. Retained and
//! one-shot views share those results, including failures. Advancing the owner keeps one stable
//! filesystem proxy while replacing its observation epoch.

use std::ffi::OsString;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, OnceLock};
use wake_common::index::{AppendIndex, Snapshot};

use wake_common::FileSystem;

use crate::BuildOutput;
use crate::session::{BuildOptions, BuildRequest, BuildSession};

/// The sole owner of every compilation view in one product build generation.
///
/// A retained application session and transient container/provider views created by this owner
/// receive the same stable filesystem proxy. [`BuildGeneration::advance_generation`] replaces the
/// proxy's observation epoch before the retained session is invalidated for the next watcher batch.
/// The owner must not advance while a build is executing.
pub struct BuildGeneration {
    fs: GenerationFileSystem,
}

impl BuildGeneration {
    pub fn new(source: Arc<dyn FileSystem>) -> Self {
        Self {
            fs: GenerationFileSystem::new(source),
        }
    }

    /// Create the retained application view owned by a build context or watcher.
    pub fn retained_session(&self, options: BuildOptions) -> BuildSession {
        BuildSession::new(self.fs.view(), options)
    }

    /// Derive a candidate compilation using this owner's fresh observation view.
    /// See [`BuildSession::fork`] for the explicit invalidation contract.
    pub fn candidate_session(
        &self,
        accepted: &mut BuildSession,
        options: BuildOptions,
        changes: Option<(&[PathBuf], bool)>,
    ) -> BuildSession {
        accepted.fork(self.fs.view(), options, changes)
    }

    /// Share the current observation proxy with product-owned planning that must precede a view.
    pub fn file_system_view(&self) -> Arc<dyn FileSystem> {
        self.fs.view()
    }

    /// Compile one transient view against the current generation observations.
    pub fn build_once(&mut self, options: BuildOptions, request: BuildRequest) -> BuildOutput {
        BuildSession::new_one_shot(self.fs.view(), options).build_once(request)
    }

    /// Directory publication reads the entry from its chunk. The redundant
    /// compatibility bundle is omitted, as in BuildSession::build_files.
    #[doc(hidden)]
    pub fn build_files_once(
        &mut self,
        options: BuildOptions,
        request: BuildRequest,
    ) -> Arc<BuildOutput> {
        Arc::new(
            BuildSession::new_one_shot(self.fs.view(), options)
                .build_once_inner(request, None, None, true),
        )
    }

    /// Collect module placement from this same one-shot build, without parsing emitted scripts.
    #[doc(hidden)]
    pub fn build_once_with_linked_modules(
        &mut self,
        options: BuildOptions,
        request: BuildRequest,
    ) -> (BuildOutput, Vec<crate::LinkedModule>) {
        let mut linked = Vec::new();
        let output = BuildSession::new_one_shot(self.fs.view(), options).build_once_inner(
            request,
            Some(&mut linked),
            None,
            false,
        );
        (output, linked)
    }

    /// Application-only exact-file transaction. Complete the cache writer
    /// before final input validation to collect its diagnostic. Dropping the
    /// completion on a cancelled or failed transaction still joins the writer.
    #[doc(hidden)]
    pub fn build_once_for_publication(
        &mut self,
        options: BuildOptions,
        request: BuildRequest,
    ) -> (BuildOutput, impl FnOnce(&mut BuildOutput) + use<>) {
        let mut pending = crate::incremental::PublicationStore::default();
        let output = BuildSession::new_one_shot(self.fs.view(), options).build_once_inner(
            request,
            None,
            Some(&mut pending),
            false,
        );
        (output, move |result| pending.finish(result))
    }

    /// Accept the next watcher batch and discard every observation from the previous generation.
    pub fn advance_generation(&mut self) -> u64 {
        self.fs.advance_generation()
    }

    pub fn generation(&self) -> u64 {
        self.fs.generation()
    }
}

/// A read-only filesystem capability whose observed facts are stable for one build generation.
///
/// This is a lazy, query-scoped snapshot because [`FileSystem`] has no transaction primitive. The
/// first completed result of each [`FileSystem`] method for an exact path spelling is retained and
/// replayed to every clone. Only [`BuildGeneration`] may replace the active observation epoch.
///
/// Path keys preserve the exact platform [`OsString`] representation. They are never normalized,
/// canonicalized, resolved through symlinks/reparse points, or case-folded. This avoids collapsing
/// `symlink/../x`, trailing-separator queries, or distinct entries in a case-sensitive Windows
/// directory. Different spellings that happen to reach the same object intentionally remain
/// different queries.
///
/// The seven trait methods are separate observation families. This type therefore guarantees
/// repeatability within each method, not a cross-method atomic filesystem transaction. For example,
/// an `exists(false)` observation does not prevent a later, first-time `read` from observing bytes
/// added in the meantime.
///
/// I/O failures preserve [`io::ErrorKind`] and either the raw OS error code or, for custom errors,
/// the captured display message. Arbitrary error sources and downcast payloads are not cloneable
/// through `io::Error` and are intentionally outside the replay contract.
#[derive(Clone)]
pub(crate) struct GenerationFileSystem {
    shared: Arc<GenerationShared>,
}

struct GenerationShared {
    source: Arc<dyn FileSystem>,
    generation: AtomicU64,
    active: Snapshot<GenerationState>,
}

#[derive(Default)]
struct GenerationState {
    canonical_paths: QueryCache<CachedIo<PathBuf>>,
    text_contents: QueryCache<CachedIo<String>>,
    contents: QueryCache<CachedIo<Vec<u8>>>,
    existence: QueryCache<bool>,
    files: QueryCache<bool>,
    directories: QueryCache<bool>,
    directory_entries: QueryCache<CachedIo<Vec<PathBuf>>>,
}

impl GenerationFileSystem {
    /// Start a generation backed by `source` with no observed filesystem facts.
    pub fn new(source: Arc<dyn FileSystem>) -> Self {
        Self {
            shared: Arc::new(GenerationShared {
                source,
                generation: AtomicU64::new(0),
                active: Snapshot::default(),
            }),
        }
    }

    /// Return a trait-object view sharing this generation's observation cache.
    pub fn view(&self) -> Arc<dyn FileSystem> {
        Arc::new(self.clone())
    }

    fn active(&self) -> Arc<GenerationState> {
        self.shared.active.load()
    }

    fn advance_generation(&self) -> u64 {
        self.shared.active.store(GenerationState::default());
        self.shared.generation.fetch_add(1, Ordering::AcqRel) + 1
    }

    fn generation(&self) -> u64 {
        self.shared.generation.load(Ordering::Acquire)
    }
}

impl FileSystem for GenerationFileSystem {
    fn canonicalize(&self, path: &Path) -> io::Result<PathBuf> {
        let state = self.active();
        let cell = state.canonical_paths.cell(path);
        cell.get_or_init(|| CachedIo::capture(self.shared.source.canonicalize(path)))
            .replay()
    }

    fn read_to_string(&self, path: &Path) -> io::Result<String> {
        let state = self.active();
        let cell = state.text_contents.cell(path);
        cell.get_or_init(|| CachedIo::capture(self.shared.source.read_to_string(path)))
            .replay()
    }

    fn read(&self, path: &Path) -> io::Result<Vec<u8>> {
        let state = self.active();
        let cell = state.contents.cell(path);
        cell.get_or_init(|| CachedIo::capture(self.shared.source.read(path)))
            .replay()
    }

    fn exists(&self, path: &Path) -> bool {
        let state = self.active();
        let cell = state.existence.cell(path);
        *cell.get_or_init(|| self.shared.source.exists(path))
    }

    fn is_file(&self, path: &Path) -> bool {
        let state = self.active();
        let cell = state.files.cell(path);
        *cell.get_or_init(|| self.shared.source.is_file(path))
    }

    fn is_dir(&self, path: &Path) -> bool {
        let state = self.active();
        let cell = state.directories.cell(path);
        *cell.get_or_init(|| self.shared.source.is_dir(path))
    }

    fn read_dir(&self, path: &Path) -> io::Result<Vec<PathBuf>> {
        let state = self.active();
        let cell = state.directory_entries.cell(path);
        cell.get_or_init(|| CachedIo::capture(self.shared.source.read_dir(path)))
            .replay()
    }
}

struct QueryCache<T> {
    entries: AppendIndex<OsString, OnceLock<T>>,
}

impl<T> Default for QueryCache<T> {
    fn default() -> Self {
        Self {
            entries: AppendIndex::default(),
        }
    }
}

impl<T> QueryCache<T> {
    fn cell(&self, path: &Path) -> &OnceLock<T> {
        let key = path.as_os_str();
        self.entries
            .get(key)
            .unwrap_or_else(|| self.entries.insert(key.to_owned(), OnceLock::new()).0)
    }
}

#[derive(Clone)]
enum CachedIo<T> {
    Ok(T),
    Err(IoErrorSnapshot),
}

impl<T> CachedIo<T> {
    fn capture(result: io::Result<T>) -> Self {
        match result {
            Ok(value) => Self::Ok(value),
            Err(error) => Self::Err(IoErrorSnapshot::capture(&error)),
        }
    }
}

impl<T: Clone> CachedIo<T> {
    fn replay(&self) -> io::Result<T> {
        match self {
            Self::Ok(value) => Ok(value.clone()),
            Self::Err(error) => Err(error.replay()),
        }
    }
}

#[derive(Clone, PartialEq, Eq)]
pub(super) struct IoErrorSnapshot {
    kind: io::ErrorKind,
    raw_os_error: Option<i32>,
    message: String,
}

impl IoErrorSnapshot {
    pub(super) fn capture(error: &io::Error) -> Self {
        Self {
            kind: error.kind(),
            raw_os_error: error.raw_os_error(),
            message: error.to_string(),
        }
    }

    fn replay(&self) -> io::Error {
        self.raw_os_error.map_or_else(
            || io::Error::new(self.kind, self.message.clone()),
            io::Error::from_raw_os_error,
        )
    }
}

#[cfg(test)]
mod tests;
