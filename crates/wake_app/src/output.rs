use std::collections::BTreeMap;
#[cfg(unix)]
use std::fs::{File, OpenOptions};
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, TryLockError};
use std::thread;
use std::time::{Duration, Instant};

use serde::{Serialize, Serializer};
use wake_common::{FileSystem, FxHashSet};

use super::{WakeError, normalize_path};

#[cfg(windows)]
mod ntfs;

/// Source input captured before analysis. Unlike generated outputs this explicitly owns an
/// expected old value; it must never be replaced by an empty protected-input set.
pub(super) struct LintSourceSnapshot {
    path: PathBuf,
    physical: PathBuf,
    identity: same_file::Handle,
    permissions: std::fs::Permissions,
    limit: usize,
    pub(super) text: String,
}

fn lint_io(path: &Path, error: std::io::Error) -> WakeError {
    WakeError::new("WAKE_LINT_IO", error.to_string()).at(path)
}

impl LintSourceSnapshot {
    pub(super) fn read(path: &Path) -> Result<Self, WakeError> {
        Self::read_bounded(path, usize::MAX - 1)
    }

    pub(super) fn read_bounded(path: &Path, limit: usize) -> Result<Self, WakeError> {
        use std::io::Read;
        let physical = path.canonicalize().map_err(|e| lint_io(path, e))?;
        if is_output_commit_lock_path(path)
            || !std::fs::symlink_metadata(path)
                .map_err(|e| lint_io(path, e))?
                .file_type()
                .is_file()
        {
            return Err(WakeError::new(
                "WAKE_LINT_WRITE",
                "Lint source must be an ordinary non-symlink file",
            )
            .at(path));
        }
        let mut file = std::fs::File::open(path).map_err(|e| lint_io(path, e))?;
        let permissions = file.metadata().map_err(|e| lint_io(path, e))?.permissions();
        let mut text = String::new();
        std::io::Read::by_ref(&mut file)
            .take(limit.saturating_add(1) as u64)
            .read_to_string(&mut text)
            .map_err(|e| lint_io(path, e))?;
        if text.len() > limit {
            return Err(WakeError::new("WAKE_LINT_IO", "Lint input exceeds size limit").at(path));
        }
        let identity = same_file::Handle::from_file(file).map_err(|e| lint_io(path, e))?;
        Ok(Self {
            path: path.to_path_buf(),
            physical,
            identity,
            permissions,
            limit,
            text,
        })
    }

    fn validate(&self) -> Result<(), WakeError> {
        let current = Self::read_bounded(&self.path, self.limit).map_err(|_| {
            WakeError::new(
                "WAKE_LINT_CONFLICT",
                "Lint source is no longer the inspected file",
            )
            .at(&self.path)
        })?;
        if current.permissions.readonly()
            || lint_link_count(current.identity.as_file()).map_err(|e| lint_io(&self.path, e))? != 1
        {
            return Err(WakeError::new(
                "WAKE_LINT_WRITE",
                "Refusing to replace a read-only or multiply linked lint source",
            )
            .at(&self.path));
        }
        if self.physical != current.physical
            || self.identity != current.identity
            || self.text != current.text
            || self.permissions != current.permissions
        {
            return Err(WakeError::new(
                "WAKE_LINT_CONFLICT",
                "Lint source content, identity or permissions changed after inspection",
            )
            .at(&self.path));
        }
        Ok(())
    }
}

#[cfg(unix)]
fn lint_link_count(file: &std::fs::File) -> std::io::Result<u64> {
    use std::os::unix::fs::MetadataExt;
    Ok(file.metadata()?.nlink())
}

#[cfg(windows)]
fn lint_link_count(file: &std::fs::File) -> std::io::Result<u64> {
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::Storage::FileSystem::{
        BY_HANDLE_FILE_INFORMATION, GetFileInformationByHandle,
    };
    let mut information = std::mem::MaybeUninit::<BY_HANDLE_FILE_INFORMATION>::uninit();
    // SAFETY: the live file owns this handle; Windows initializes the complete output on success.
    if unsafe { GetFileInformationByHandle(file.as_raw_handle(), information.as_mut_ptr()) } == 0 {
        return Err(std::io::Error::last_os_error());
    }
    // SAFETY: GetFileInformationByHandle returned success above.
    Ok(unsafe { information.assume_init() }.nNumberOfLinks as u64)
}

pub(super) fn replace_lint_source(
    snapshot: LintSourceSnapshot,
    text: &str,
) -> Result<(), WakeError> {
    replace_lint_source_with(snapshot, text, || {})
}

fn replace_lint_source_with(
    snapshot: LintSourceSnapshot,
    text: &str,
    before_commit: impl FnOnce(),
) -> Result<(), WakeError> {
    let lock = acquire_output_commit_lock("lint source")?;
    snapshot.validate()?;
    for path in lock.lock_paths() {
        if same_file::is_same_file(path, &snapshot.path).unwrap_or(false) {
            return Err(WakeError::new(
                "WAKE_LINT_WRITE",
                "Lint cannot replace a live Wake publication lock",
            )
            .at(&snapshot.path));
        }
    }
    let parent = snapshot.path.parent().unwrap_or_else(|| Path::new("."));
    let mut temporary = tempfile::Builder::new()
        .prefix(".wake-lint-stage-")
        .tempfile_in(parent)
        .map_err(|e| lint_io(&snapshot.path, e))?;
    temporary
        .write_all(text.as_bytes())
        .and_then(|()| temporary.flush())
        .map_err(|e| lint_io(&snapshot.path, e))?;
    temporary
        .as_file()
        .set_permissions(snapshot.permissions.clone())
        .map_err(|e| {
            WakeError::new(
                "WAKE_LINT_IO",
                format!("Could not preserve source permissions: {e}"),
            )
            .at(&snapshot.path)
        })?;
    temporary
        .as_file()
        .sync_all()
        .map_err(|e| lint_io(&snapshot.path, e))?;
    before_commit();
    snapshot.validate()?;
    // Keep the inspected identity alive through the final comparison, then close it before
    // rename: Windows can reject replacement of an open destination. The OS commit lock remains
    // held, but external editors do not participate in this optimistic validation protocol.
    drop(snapshot.identity);
    temporary.persist(&snapshot.path).map_err(|e| {
        WakeError::new(
            "WAKE_LINT_IO",
            format!("Could not atomically replace lint source: {}", e.error),
        )
        .at(&snapshot.path)
    })?;
    Ok(())
}

/// Expected absence plus the inspected parent identity. Publication never clobbers a new occupant.
pub(super) struct LintNewFileSnapshot {
    path: PathBuf,
    parent: PathBuf,
    physical_parent: PathBuf,
    identity: same_file::Handle,
}

impl LintNewFileSnapshot {
    pub(super) fn read(path: &Path) -> Result<Self, WakeError> {
        let parent = path
            .parent()
            .ok_or_else(|| WakeError::new("WAKE_LINT_WRITE", "Missing lint output parent"))?;
        let snapshot = Self {
            path: path.into(),
            parent: parent.into(),
            physical_parent: parent.canonicalize().map_err(|e| lint_io(path, e))?,
            identity: same_file::Handle::from_path(parent).map_err(|e| lint_io(path, e))?,
        };
        snapshot.validate()?;
        Ok(snapshot)
    }

    fn validate(&self) -> Result<(), WakeError> {
        let valid_parent = self
            .parent
            .canonicalize()
            .is_ok_and(|path| path == self.physical_parent)
            && same_file::Handle::from_path(&self.parent)
                .is_ok_and(|handle| handle == self.identity)
            && std::fs::symlink_metadata(&self.parent).is_ok_and(|m| m.file_type().is_dir());
        if !valid_parent || is_output_commit_lock_path(&self.path) {
            return Err(WakeError::new(
                "WAKE_LINT_CONFLICT",
                "Lint output parent changed or is not an ordinary directory",
            )
            .at(&self.path));
        }
        match std::fs::symlink_metadata(&self.path) {
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
            _ => Err(WakeError::new(
                "WAKE_LINT_CONFLICT",
                "Lint output was created concurrently or already exists",
            )
            .at(&self.path)),
        }
    }
}

pub(super) fn create_lint_file(snapshot: LintNewFileSnapshot, text: &str) -> Result<(), WakeError> {
    create_lint_file_with(snapshot, text, || {})
}

fn create_lint_file_with(
    snapshot: LintNewFileSnapshot,
    text: &str,
    before_commit: impl FnOnce(),
) -> Result<(), WakeError> {
    let _lock = acquire_output_commit_lock("lint baseline")?;
    snapshot.validate()?;
    let mut temporary = tempfile::Builder::new()
        .prefix(".wake-lint-stage-")
        .tempfile_in(&snapshot.parent)
        .map_err(|e| lint_io(&snapshot.path, e))?;
    temporary
        .write_all(text.as_bytes())
        .and_then(|()| temporary.flush())
        .and_then(|()| temporary.as_file().sync_all())
        .map_err(|e| lint_io(&snapshot.path, e))?;
    before_commit();
    snapshot.validate()?;
    temporary
        .persist_noclobber(&snapshot.path)
        .map_err(|error| {
            WakeError::new(
                "WAKE_LINT_CONFLICT",
                format!(
                    "Could not create lint output without replacing another file: {}",
                    error.error
                ),
            )
            .at(&snapshot.path)
        })?;
    Ok(())
}

#[cfg(test)]
mod lint_source_tests {
    use super::*;
    use std::fs;

    #[test]
    fn new_lint_artifacts_never_overwrite_concurrent_files_and_clean_staging() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("baseline.json");
        let snapshot = LintNewFileSnapshot::read(&path).unwrap();
        let error = create_lint_file_with(snapshot, "candidate", || {
            fs::write(&path, "concurrent").unwrap();
        })
        .unwrap_err();
        assert_eq!(error.code, "WAKE_LINT_CONFLICT");
        assert_eq!(fs::read_to_string(&path).unwrap(), "concurrent");
        assert_eq!(fs::read_dir(root.path()).unwrap().count(), 1);
        assert!(LintNewFileSnapshot::read(&path).is_err());
        let path = root.path().join("new.json");
        create_lint_file(LintNewFileSnapshot::read(&path).unwrap(), "new").unwrap();
        assert_eq!(fs::read_to_string(path).unwrap(), "new");
    }

    #[test]
    fn bounded_lint_snapshot_rejects_oversized_inputs() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("baseline.json");
        fs::write(&path, "12345").unwrap();
        assert!(LintSourceSnapshot::read_bounded(&path, 4).is_err());
        assert_eq!(
            LintSourceSnapshot::read_bounded(&path, 5).unwrap().text,
            "12345"
        );
    }

    #[test]
    fn lint_source_replacement_waits_for_the_shared_publication_lock() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("source.js");
        fs::write(&path, "original").unwrap();
        let snapshot = LintSourceSnapshot::read(&path).unwrap();
        let lock = acquire_output_commit_lock("lint lock test").unwrap();
        let (started_tx, started_rx) = std::sync::mpsc::channel();
        let (done_tx, done_rx) = std::sync::mpsc::channel();
        let worker = std::thread::spawn(move || {
            started_tx.send(()).unwrap();
            done_tx.send(replace_lint_source(snapshot, "new")).unwrap();
        });
        started_rx.recv().unwrap();
        assert!(matches!(
            done_rx.recv_timeout(Duration::from_millis(100)),
            Err(std::sync::mpsc::RecvTimeoutError::Timeout)
        ));
        assert_eq!(fs::read_to_string(&path).unwrap(), "original");
        drop(lock);
        done_rx
            .recv_timeout(Duration::from_secs(10))
            .unwrap()
            .unwrap();
        worker.join().unwrap();
        assert_eq!(fs::read_to_string(&path).unwrap(), "new");
    }

    #[test]
    #[cfg(unix)]
    fn lint_replacement_preserves_unix_mode_and_rejects_symlinks() {
        use std::os::unix::fs::{PermissionsExt, symlink};
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("source.js");
        fs::write(&path, "original").unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o751)).unwrap();
        replace_lint_source(LintSourceSnapshot::read(&path).unwrap(), "new").unwrap();
        assert_eq!(
            fs::metadata(&path).unwrap().permissions().mode() & 0o777,
            0o751
        );
        let alias = root.path().join("alias.js");
        symlink(&path, &alias).unwrap();
        assert!(LintSourceSnapshot::read(&alias).is_err());
    }

    #[test]
    fn lint_replacement_checks_content_identity_and_permission_before_writing() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("source.jsx");
        fs::write(&path, "<C></C>").unwrap();
        let snapshot = LintSourceSnapshot::read(&path).unwrap();
        fs::write(&path, "// editor changed").unwrap();
        assert_eq!(
            replace_lint_source(snapshot, "<C/>").unwrap_err().code,
            "WAKE_LINT_CONFLICT"
        );
        assert_eq!(fs::read_to_string(&path).unwrap(), "// editor changed");
        let snapshot = LintSourceSnapshot::read(&path).unwrap();
        fs::rename(&path, root.path().join("previous.jsx")).unwrap();
        fs::write(&path, "// editor changed").unwrap();
        assert_eq!(
            replace_lint_source(snapshot, "new").unwrap_err().code,
            "WAKE_LINT_CONFLICT"
        );
        let snapshot = LintSourceSnapshot::read(&path).unwrap();
        let original = fs::metadata(&path).unwrap().permissions();
        let mut readonly = original.clone();
        readonly.set_readonly(true);
        fs::set_permissions(&path, readonly).unwrap();
        assert_eq!(
            replace_lint_source(snapshot, "new").unwrap_err().code,
            "WAKE_LINT_WRITE"
        );
        fs::set_permissions(&path, original).unwrap();
        let snapshot = LintSourceSnapshot::read(&path).unwrap();
        replace_lint_source(snapshot, "<C/>\r\n").unwrap();
        assert_eq!(fs::read_to_string(&path).unwrap(), "<C/>\r\n");
    }

    #[test]
    fn lint_replacement_rechecks_after_staging_and_rejects_hardlinks() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("source.js");
        fs::write(&path, "original").unwrap();
        let snapshot = LintSourceSnapshot::read(&path).unwrap();
        let error = replace_lint_source_with(snapshot, "candidate", || {
            fs::write(&path, "editor").unwrap();
        })
        .unwrap_err();
        assert_eq!(error.code, "WAKE_LINT_CONFLICT");
        assert_eq!(fs::read_to_string(&path).unwrap(), "editor");
        assert_eq!(fs::read_dir(root.path()).unwrap().count(), 1);
        fs::hard_link(&path, root.path().join("alias.js")).unwrap();
        let snapshot = LintSourceSnapshot::read(&path).unwrap();
        assert_eq!(
            replace_lint_source(snapshot, "candidate").unwrap_err().code,
            "WAKE_LINT_WRITE"
        );
        assert_eq!(
            fs::read_to_string(root.path().join("alias.js")).unwrap(),
            "editor"
        );
    }

    #[test]
    #[cfg(windows)]
    fn lint_locked_destination_keeps_original_and_cleans_staging() {
        use std::os::windows::fs::OpenOptionsExt;
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("source.js");
        fs::write(&path, "original").unwrap();
        let snapshot = LintSourceSnapshot::read(&path).unwrap();
        let _locked = fs::OpenOptions::new()
            .read(true)
            .share_mode(1)
            .open(&path)
            .unwrap();
        assert!(replace_lint_source(snapshot, "candidate").is_err());
        assert_eq!(fs::read_to_string(&path).unwrap(), "original");
        assert_eq!(fs::read_dir(root.path()).unwrap().count(), 1);
    }
}

/// One exact-file publication.
pub(super) struct ExactOutput<'a> {
    path: &'a Path,
    bytes: &'a [u8],
}

impl<'a> ExactOutput<'a> {
    pub(super) fn write(path: &'a Path, bytes: &'a [u8]) -> Self {
        Self { path, bytes }
    }
}

/// Records successful content reads while preserving the exact `FileSystem` behavior used by the
/// bundler. Resolution probes are deliberately not recorded: only files whose bytes influenced the
/// candidate output belong to the protected input set.
#[derive(Clone)]
pub(super) struct RecordingFileSystem {
    inner: Arc<dyn FileSystem>,
    inputs: Arc<Mutex<ReadLog>>,
}

#[derive(Default)]
struct RecordedInputs {
    paths: FxHashSet<PathBuf>,
    #[cfg(windows)]
    preopen: Option<ntfs::Preopen>,
}

impl RecordedInputs {
    fn insert(&mut self, path: PathBuf) {
        #[cfg(windows)]
        if let Some(preopen) = &mut self.preopen {
            if self.paths.insert(path.clone()) {
                preopen.record(path);
            }
            return;
        }
        self.paths.insert(path);
    }
}

#[derive(Default)]
struct ReadLog {
    recorded: RecordedInputs,
    #[cfg(windows)]
    worker: Option<InputWorker>,
}

// Preserve the order of successful reads under the recorder lock. Only
// hashing, deduplication and scheduling metadata opens move off that lock.
#[cfg(windows)]
struct InputWorker {
    send: Option<std::sync::mpsc::SyncSender<Vec<PathBuf>>>,
    pending: Vec<PathBuf>,
    job: Option<thread::JoinHandle<RecordedInputs>>,
}

#[cfg(windows)]
impl InputWorker {
    fn start(inputs: &mut RecordedInputs) -> Option<Self> {
        use std::sync::mpsc::sync_channel;
        let (init, first) = sync_channel::<RecordedInputs>(1);
        let (send, batches) = sync_channel::<Vec<PathBuf>>(8);
        let job = thread::Builder::new()
            .name("wake-input-log".into())
            .spawn(move || {
                let mut recorded = first.recv().expect("initial input records");
                for batch in batches {
                    for path in batch {
                        recorded.insert(path);
                    }
                }
                recorded
            })
            .ok()?;
        // On spawn failure the caller still owns every record and pin.
        init.send(std::mem::take(inputs))
            .expect("running input collector");
        Some(Self {
            send: Some(send),
            pending: Vec::new(),
            job: Some(job),
        })
    }

    fn push(&mut self, path: PathBuf) {
        self.pending.push(path);
        // Forward a complete preopen run while compilation is still in progress.
        if self.pending.len() == ntfs::PREOPEN_RUN {
            self.send
                .as_ref()
                .unwrap()
                .send(std::mem::take(&mut self.pending))
                .expect("running input collector");
        }
    }

    fn finish(mut self) -> RecordedInputs {
        drop(self.send.take());
        let mut recorded = self
            .job
            .take()
            .unwrap()
            .join()
            .unwrap_or_else(|panic| std::panic::resume_unwind(panic));
        for path in self.pending.drain(..) {
            recorded.insert(path);
        }
        recorded
    }
}

#[cfg(windows)]
impl Drop for InputWorker {
    fn drop(&mut self) {
        drop(self.send.take());
        if let Some(job) = self.job.take() {
            let _ = job.join();
        }
    }
}

impl ReadLog {
    fn finish(&mut self) -> &mut RecordedInputs {
        #[cfg(windows)]
        if let Some(worker) = self.worker.take() {
            self.recorded = worker.finish();
        }
        &mut self.recorded
    }
}

impl RecordingFileSystem {
    pub(super) fn new(inner: Arc<dyn FileSystem>) -> Self {
        Self {
            inner,
            inputs: Arc::default(),
        }
    }

    pub(super) fn inputs(&self) -> Vec<PathBuf> {
        let paths = self
            .inputs
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .finish()
            .paths
            .iter()
            .cloned()
            .collect();
        Self::ordered(paths)
    }

    /// Only the terminal bundle transaction consumes the read log. All compiler
    /// reads have joined and later diagnostic reads do not affect the payload.
    pub(super) fn take_inputs(&self) -> Vec<PathBuf> {
        let paths = {
            let mut log = self.inputs.lock().unwrap_or_else(|p| p.into_inner());
            std::mem::take(&mut log.finish().paths)
        };
        Self::ordered(paths.into_iter().collect())
    }

    fn ordered(mut paths: Vec<PathBuf>) -> Vec<PathBuf> {
        // Sort outside the read-side lock. For large trees the cheap byte order usually
        // consists of long runs in component order. The adaptive Path sort still decides
        // the final order, including separators, prefixes and explicit dot components.
        if paths.len() >= 128 {
            paths.sort_unstable_by(|a, b| a.as_os_str().cmp(b.as_os_str()));
        }
        paths.sort();
        paths
    }

    fn record(&self, path: &Path) {
        let owned = path.to_path_buf();
        let mut inputs = self
            .inputs
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        #[cfg(windows)]
        if let Some(worker) = &mut inputs.worker {
            worker.push(owned);
            return;
        }
        inputs.recorded.insert(owned);
        #[cfg(windows)]
        if inputs.recorded.paths.len() == 1024 && inputs.recorded.preopen.is_some() {
            inputs.worker = InputWorker::start(&mut inputs.recorded);
        }
    }

    #[cfg(windows)]
    pub(super) fn prepare_pins(&self, root: &Path, batch_size: usize) {
        self.inputs
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .finish()
            .preopen = ntfs::Preopen::new(root, batch_size);
    }

    pub(super) fn take_pins(&self) -> PreparedPins {
        #[cfg(windows)]
        {
            let preopen = self
                .inputs
                .lock()
                .unwrap_or_else(|p| p.into_inner())
                .finish()
                .preopen
                .take();
            if let Some(preopen) = preopen {
                return preopen.finish();
            }
        }
        PreparedPins::default()
    }
}

impl FileSystem for RecordingFileSystem {
    fn canonicalize(&self, path: &Path) -> std::io::Result<PathBuf> {
        self.inner.canonicalize(path)
    }

    fn read_to_string(&self, path: &Path) -> std::io::Result<String> {
        let source = self.inner.read_to_string(path)?;
        self.record(path);
        Ok(source)
    }

    fn read(&self, path: &Path) -> std::io::Result<Vec<u8>> {
        let bytes = self.inner.read(path)?;
        self.record(path);
        Ok(bytes)
    }

    fn exists(&self, path: &Path) -> bool {
        self.inner.exists(path)
    }

    fn is_file(&self, path: &Path) -> bool {
        self.inner.is_file(path)
    }

    fn is_dir(&self, path: &Path) -> bool {
        self.inner.is_dir(path)
    }

    fn read_dir(&self, path: &Path) -> std::io::Result<Vec<PathBuf>> {
        self.inner.read_dir(path)
    }
}

static OUTPUT_COMMIT: Mutex<()> = Mutex::new(());
pub(super) const OUTPUT_COMMIT_LOCK_FILE: &str = ".wake-output.lock";
pub(super) const OUTPUT_COMMIT_LOCK_NAMESPACE: &str = "wake-output-publication-v1";
const OUTPUT_COMMIT_LOCK_TIMEOUT: Duration = Duration::from_secs(30);
const OUTPUT_COMMIT_LOCK_RETRY: Duration = Duration::from_millis(10);

#[cfg(unix)]
const OUTPUT_COMMIT_LOCK_PATH: &str = "/tmp/wake-output-publication-v1.lock";

#[cfg(windows)]
const OUTPUT_COMMIT_MUTEX_NAME: &str = "Global\\wake-output-publication-v1";

/// The commit guard shared by every overlapping directory and exact-file publication.
///
/// The process mutex makes thread semantics independent from operating-system lock quirks. The OS
/// lock has one environment-independent name for the whole machine/OS namespace, so nested and
/// cross-project output scopes cannot select different lock inodes. Unix uses one fixed `/tmp`
/// advisory-lock file; Windows uses a named mutex and treats an abandoned owner as acquisition.
/// Exact outputs may never target the retained `.wake-output.lock` migration namespace, and Unix
/// output scopes are revalidated against the live global lock inode.
pub(super) struct OutputCommitLock {
    _process: MutexGuard<'static, ()>,
    _os: OsOutputCommitLock,
    lock_paths: Vec<PathBuf>,
}

impl OutputCommitLock {
    pub(super) fn lock_paths(&self) -> &[PathBuf] {
        &self.lock_paths
    }
}

#[cfg(unix)]
struct OsOutputCommitLock {
    _file: File,
}

#[cfg(windows)]
struct OsOutputCommitLock {
    handle: windows_sys::Win32::Foundation::HANDLE,
}

#[cfg(windows)]
impl Drop for OsOutputCommitLock {
    fn drop(&mut self) {
        // SAFETY: `handle` is a live mutex handle returned by `CreateMutexW`, and this guard is
        // constructed only after the current thread acquired it. Drop runs exactly once.
        unsafe {
            windows_sys::Win32::System::Threading::ReleaseMutex(self.handle);
            windows_sys::Win32::Foundation::CloseHandle(self.handle);
        }
    }
}

#[cfg(unix)]
fn open_unix_output_commit_lock(path: &Path) -> std::io::Result<File> {
    use std::os::unix::fs::OpenOptionsExt as _;

    loop {
        match std::fs::symlink_metadata(path) {
            Ok(metadata) => {
                if metadata.file_type().is_symlink() || !metadata.is_file() {
                    return Err(std::io::Error::new(
                        std::io::ErrorKind::InvalidData,
                        "global output commit lock is not a regular file",
                    ));
                }
                let mut read_write = OpenOptions::new();
                read_write
                    .read(true)
                    .write(true)
                    .custom_flags(libc::O_NOFOLLOW);
                match read_write.open(path) {
                    Ok(file) => return Ok(file),
                    Err(error) if error.kind() == std::io::ErrorKind::NotFound => continue,
                    Err(_) => {
                        let mut read_only = OpenOptions::new();
                        read_only.read(true).custom_flags(libc::O_NOFOLLOW);
                        match read_only.open(path) {
                            Ok(file) => return Ok(file),
                            Err(error) if error.kind() == std::io::ErrorKind::NotFound => continue,
                            Err(error) => return Err(error),
                        }
                    }
                }
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                let mut create = OpenOptions::new();
                create
                    .read(true)
                    .write(true)
                    .create_new(true)
                    .mode(0o666)
                    .custom_flags(libc::O_NOFOLLOW);
                match create.open(path) {
                    Ok(file) => return Ok(file),
                    Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => continue,
                    Err(error) => return Err(error),
                }
            }
            Err(error) => return Err(error),
        }
    }
}

pub(super) fn acquire_output_commit_lock(product: &str) -> Result<OutputCommitLock, WakeError> {
    let _progress = wake_common::progress::phase("publish-lock", || product.to_owned());
    let started = Instant::now();
    let process = loop {
        match OUTPUT_COMMIT.try_lock() {
            Ok(process) => break process,
            Err(TryLockError::Poisoned(poisoned)) => break poisoned.into_inner(),
            Err(TryLockError::WouldBlock) => {
                let remaining = OUTPUT_COMMIT_LOCK_TIMEOUT.saturating_sub(started.elapsed());
                if remaining.is_zero() {
                    return Err(WakeError::new(
                        "WAKE_IO",
                        format!(
                            "timed out waiting for {product} output commit process gate `{OUTPUT_COMMIT_LOCK_NAMESPACE}`"
                        ),
                    ));
                }
                thread::sleep(remaining.min(OUTPUT_COMMIT_LOCK_RETRY));
            }
        }
    };

    #[cfg(unix)]
    {
        let path = PathBuf::from(OUTPUT_COMMIT_LOCK_PATH);
        let file = open_unix_output_commit_lock(&path).map_err(|error| {
            WakeError::new(
                "WAKE_IO",
                format!(
                    "{product} output commit lock failed while opening `{}`: {error}",
                    path.display()
                ),
            )
            .at(&path)
        })?;
        loop {
            match file.try_lock() {
                Ok(()) => break,
                Err(error) => {
                    let error: std::io::Error = error.into();
                    if error.kind() != std::io::ErrorKind::WouldBlock {
                        return Err(WakeError::new(
                            "WAKE_IO",
                            format!(
                                "{product} output commit lock failed for `{}`: {error}",
                                path.display()
                            ),
                        )
                        .at(&path));
                    }
                    let remaining = OUTPUT_COMMIT_LOCK_TIMEOUT.saturating_sub(started.elapsed());
                    if remaining.is_zero() {
                        return Err(WakeError::new(
                            "WAKE_IO",
                            format!(
                                "timed out waiting for {product} output commit lock `{}`",
                                path.display()
                            ),
                        )
                        .at(&path));
                    }
                    thread::sleep(remaining.min(OUTPUT_COMMIT_LOCK_RETRY));
                }
            }
        }
        let opened = same_file::Handle::from_file(
            file.try_clone()
                .map_err(|error| WakeError::new("WAKE_IO", error.to_string()).at(&path))?,
        )
        .map_err(|error| WakeError::new("WAKE_IO", error.to_string()).at(&path))?;
        let named = same_file::Handle::from_path(&path)
            .map_err(|error| WakeError::new("WAKE_IO", error.to_string()).at(&path))?;
        if opened != named {
            return Err(WakeError::new(
                "WAKE_OUTPUT_COLLISION",
                "Wake's global output commit lock identity changed while acquiring it",
            )
            .at(&path));
        }
        Ok(OutputCommitLock {
            _process: process,
            _os: OsOutputCommitLock { _file: file },
            lock_paths: vec![path],
        })
    }

    #[cfg(windows)]
    {
        use windows_sys::Win32::Foundation::{WAIT_ABANDONED, WAIT_OBJECT_0, WAIT_TIMEOUT};
        use windows_sys::Win32::System::Threading::{CreateMutexW, WaitForSingleObject};

        let name = OUTPUT_COMMIT_MUTEX_NAME
            .encode_utf16()
            .chain(std::iter::once(0))
            .collect::<Vec<_>>();
        // SAFETY: the security-attributes pointer is null, ownership is initially false, and
        // `name` is a live NUL-terminated UTF-16 buffer for the duration of the call.
        let handle = unsafe { CreateMutexW(std::ptr::null(), 0, name.as_ptr()) };
        if handle.is_null() {
            return Err(WakeError::new(
                "WAKE_IO",
                format!(
                    "{product} output commit mutex `{OUTPUT_COMMIT_LOCK_NAMESPACE}` could not be opened: {}",
                    std::io::Error::last_os_error()
                ),
            ));
        }
        let remaining = OUTPUT_COMMIT_LOCK_TIMEOUT.saturating_sub(started.elapsed());
        if remaining.is_zero() {
            // SAFETY: the mutex was opened but never acquired.
            unsafe { windows_sys::Win32::Foundation::CloseHandle(handle) };
            return Err(WakeError::new(
                "WAKE_IO",
                format!(
                    "timed out waiting for {product} output commit mutex `{OUTPUT_COMMIT_LOCK_NAMESPACE}`"
                ),
            ));
        }
        let timeout_ms =
            u32::try_from(remaining.as_millis()).expect("output lock timeout fits in u32");
        // SAFETY: `handle` is a live mutex handle and the bounded timeout contains no pointers.
        let wait = unsafe { WaitForSingleObject(handle, timeout_ms) };
        match wait {
            WAIT_OBJECT_0 | WAIT_ABANDONED => Ok(OutputCommitLock {
                _process: process,
                _os: OsOutputCommitLock { handle },
                lock_paths: Vec::new(),
            }),
            WAIT_TIMEOUT => {
                // SAFETY: the mutex was not acquired, but the live handle must still be closed.
                unsafe { windows_sys::Win32::Foundation::CloseHandle(handle) };
                Err(WakeError::new(
                    "WAKE_IO",
                    format!(
                        "timed out waiting for {product} output commit mutex `{OUTPUT_COMMIT_LOCK_NAMESPACE}`"
                    ),
                ))
            }
            _ => {
                let error = std::io::Error::last_os_error();
                // SAFETY: the wait failed, but the live handle must still be closed.
                unsafe { windows_sys::Win32::Foundation::CloseHandle(handle) };
                Err(WakeError::new(
                    "WAKE_IO",
                    format!(
                        "{product} output commit mutex `{OUTPUT_COMMIT_LOCK_NAMESPACE}` failed: {error}"
                    ),
                ))
            }
        }
    }
}

#[derive(Debug)]
struct PathIdentity {
    lexical: Arc<str>,
    // None means the physical comparison uses the lexical key, not that it is skipped.
    distinct_physical: Option<String>,
    #[cfg(not(windows))]
    file: Option<same_file::Handle>,
    #[cfg(windows)]
    file: Option<Arc<same_file::Handle>>,
}

impl PathIdentity {
    fn physical(&self) -> &str {
        self.distinct_physical.as_deref().unwrap_or(&self.lexical)
    }
}

// Only absolute lexical paths are invariant for the transaction. A relative input must
// still resolve against the current working directory at each checkpoint.
struct ProtectedInput<'a> {
    path: &'a Path,
    absolute: std::sync::OnceLock<Option<(PathBuf, Arc<str>)>>,
    // A live handle pins an ID, but never proves that the path still names that file.
    #[cfg(windows)]
    pin: std::sync::OnceLock<ntfs::Pin>,
}

impl<'a> ProtectedInput<'a> {
    fn new(path: &'a Path) -> Self {
        Self {
            path,
            absolute: std::sync::OnceLock::new(),
            #[cfg(windows)]
            pin: std::sync::OnceLock::new(),
        }
    }

    // Normalize on the first lookup worker. Only lexical work is shared
    // between checkpoints, never the results of a filesystem lookup.
    fn absolute(&self) -> Option<&(PathBuf, Arc<str>)> {
        self.absolute
            .get_or_init(|| {
                self.path.is_absolute().then(|| {
                    let normalized = normalize_path(self.path);
                    let key = Arc::from(path_key(&normalized));
                    (normalized, key)
                })
            })
            .as_ref()
    }

    fn identify(&self, batch: Option<&mut InputBatch>) -> Result<PathIdentity, WakeError> {
        match self.absolute() {
            Some((absolute, key)) => {
                identify_normalized(self.path, absolute, key.clone(), true, batch)
            }
            None => identify_path(self.path, true),
        }
    }
}

// A batch belongs to a single worker in a single validation pass. Never retain
// a drive mapping on ProtectedInput, which lives across all four checkpoints.
#[derive(Default)]
struct InputBatch {
    #[cfg(windows)]
    drive: Option<LocalDrive>,
}

struct StagedOutput {
    path: PathBuf,
    staged: Option<tempfile::NamedTempFile>,
    backup: Option<PathBuf>,
    installed: bool,
}

#[derive(Default)]
pub(super) struct PreparedPins {
    #[cfg(windows)]
    files: wake_common::FxHashMap<std::ffi::OsString, same_file::Handle>,
}

impl PreparedPins {
    #[cfg(windows)]
    fn attach(mut self, inputs: &[ProtectedInput<'_>]) {
        for input in inputs {
            if let Some(file) = self.files.remove(input.path.as_os_str()) {
                input.pin.get_or_init(|| ntfs::Pin::new(Arc::new(file)));
            }
        }
    }

    #[cfg(not(windows))]
    fn attach(self, _: &[ProtectedInput<'_>]) {}
}

pub(super) struct BundleInputs<'a> {
    pub paths: &'a [PathBuf],
    pub pins: PreparedPins,
}

pub(super) fn publish_bundle_outputs(
    candidates: &[ExactOutput<'_>],
    inputs: BundleInputs<'_>,
    finish_cache: impl FnOnce(),
) -> Result<(), WakeError> {
    let _progress =
        wake_common::progress::phase("publish", || format!("{} files", candidates.len()));
    publish_exact_outputs_inner(candidates, inputs.paths, inputs.pins, None, finish_cache)
}

/// Atomically publishes a complete exact-file set.
///
/// Every candidate is validated against every successfully read input before any parent directory
/// or temporary file is created. The global output lock is acquired before any same-directory
/// temporary is created; all byte payloads are then staged beside their destination and synced.
/// Existing files are moved to unique same-directory backups before any new file becomes visible;
/// every handled error rolls the whole set back before the lock is released.
/// Independent input lookups may overlap. Revalidate all paths and identities at every
/// checkpoint and report the first failing input in the caller's order.
pub(super) fn publish_exact_outputs(
    candidates: &[ExactOutput<'_>],
    protected_inputs: &[PathBuf],
) -> Result<(), WakeError> {
    let _progress =
        wake_common::progress::phase("publish", || format!("{} files", candidates.len()));
    publish_exact_outputs_inner(
        candidates,
        protected_inputs,
        PreparedPins::default(),
        None,
        || {},
    )
}

fn publish_exact_outputs_inner(
    candidates: &[ExactOutput<'_>],
    protected_inputs: &[PathBuf],
    pins: PreparedPins,
    fail_after_installs: Option<usize>,
    after_staging: impl FnOnce(),
) -> Result<(), WakeError> {
    if candidates.is_empty() {
        return Err(WakeError::new(
            "WAKE_INTERNAL",
            "exact output transaction requires at least one candidate",
        ));
    }

    let inputs: Vec<_> = protected_inputs
        .iter()
        .map(|path| ProtectedInput::new(path))
        .collect();
    pins.attach(&inputs);
    let (_commit, mut staged) = thread::scope(|scope| {
        let checks = InputChecks::new(scope, &inputs);
        checks.validate(candidates)?;
        validate_exact_output_lock_names(candidates)?;
        let commit = acquire_output_commit_lock("exact-file")?;
        // A protected input or destination can change while waiting. Detect that before creating even
        // destination-parent metadata, then keep the same global guard through all remaining work.
        checks.validate(candidates)?;
        for candidate in candidates {
            let parent = candidate.path.parent().ok_or_else(|| {
                WakeError::new("WAKE_CONFIG", "exact output requires a parent directory")
                    .at(candidate.path)
            })?;
            std::fs::create_dir_all(parent)
                .map_err(|error| WakeError::new("WAKE_IO", error.to_string()).at(parent))?;
        }
        // The complete output/input set and the reserved lock identity are checked while every other
        // Wake publisher is excluded. The guard is deliberately acquired before a NamedTempFile is
        // created: an ancestor directory publisher must not move or delete exact staging in between.
        checks.validate(candidates)?;
        validate_exact_output_commit_scope(candidates, commit.lock_paths())?;

        let mut staged = Vec::with_capacity(candidates.len());
        for candidate in candidates {
            let parent = candidate.path.parent().expect("validated parent");
            let mut temporary = tempfile::Builder::new()
                .prefix(".wake-exact-stage-")
                .tempfile_in(parent)
                .map_err(|error| WakeError::new("WAKE_IO", error.to_string()).at(parent))?;
            temporary
                .write_all(candidate.bytes)
                .and_then(|()| temporary.flush())
                .and_then(|()| temporary.as_file().sync_all())
                .map_err(|error| WakeError::new("WAKE_IO", error.to_string()).at(candidate.path))?;
            staged.push(StagedOutput {
                path: candidate.path.to_path_buf(),
                staged: Some(temporary),
                backup: None,
                installed: false,
            });
        }
        after_staging();
        // Staging can take time and external non-Wake actors are outside the commit lock protocol, so
        // repeat both identity checks immediately before the first destination mutation.
        checks.validate(candidates)?;
        validate_exact_output_commit_scope(candidates, commit.lock_paths())?;
        Ok::<_, WakeError>((commit, staged))
    })?;

    // Release any Windows input pins before replacing destinations.
    #[cfg(windows)]
    release_input_pins(inputs);
    #[cfg(not(windows))]
    drop(inputs);

    // Deterministic ordering makes fault behavior and rollback tests independent from caller order.
    staged.sort_by_key(|item| path_key(&item.path));
    for index in 0..staged.len() {
        let path = staged[index].path.clone();
        match std::fs::symlink_metadata(&path) {
            Ok(metadata) => {
                if metadata.is_dir() {
                    let error = WakeError::new(
                        "WAKE_OUTPUT_COLLISION",
                        "exact output destination is a directory",
                    )
                    .at(&path);
                    rollback_exact_outputs(&mut staged, error)?;
                }
                let parent = path.parent().expect("validated parent");
                let placeholder = tempfile::Builder::new()
                    .prefix(".wake-exact-backup-")
                    .tempfile_in(parent)
                    .map_err(|error| WakeError::new("WAKE_IO", error.to_string()).at(parent));
                let placeholder = match placeholder {
                    Ok(placeholder) => placeholder,
                    Err(error) => return rollback_exact_outputs(&mut staged, error),
                };
                let backup = placeholder.path().to_path_buf();
                if let Err(error) = placeholder.close() {
                    rollback_exact_outputs(
                        &mut staged,
                        WakeError::new("WAKE_IO", error.to_string()).at(parent),
                    )?;
                }
                if let Err(error) = std::fs::rename(&path, &backup) {
                    rollback_exact_outputs(
                        &mut staged,
                        WakeError::new("WAKE_IO", error.to_string()).at(&path),
                    )?;
                }
                staged[index].backup = Some(backup);
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => rollback_exact_outputs(
                &mut staged,
                WakeError::new("WAKE_IO", error.to_string()).at(&path),
            )?,
        }
    }

    let mut installs = 0;
    for index in 0..staged.len() {
        if fail_after_installs == Some(installs) {
            let path = staged[index].path.clone();
            rollback_exact_outputs(
                &mut staged,
                WakeError::new("WAKE_IO", "injected exact output install failure").at(&path),
            )?;
        }
        let temporary = staged[index].staged.take().expect("checked above");
        let path = staged[index].path.clone();
        match temporary.persist(&path) {
            Ok(_) => {
                staged[index].installed = true;
                installs += 1;
            }
            Err(error) => {
                staged[index].staged = Some(error.file);
                rollback_exact_outputs(
                    &mut staged,
                    WakeError::new("WAKE_IO", error.error.to_string()).at(&path),
                )?;
            }
        }
    }

    // All desired files are now visible, which is the transaction commit point. Backup deletion is
    // post-commit garbage collection: reporting it as a publication failure would be dishonest
    // because a backup removed earlier in this loop can no longer participate in rollback.
    for item in &mut staged {
        if let Some(backup) = item.backup.take() {
            for attempt in 0..3 {
                match std::fs::remove_file(&backup) {
                    Ok(()) => break,
                    Err(error) if error.kind() == std::io::ErrorKind::NotFound => break,
                    Err(_) if attempt < 2 => std::thread::yield_now(),
                    // A uniquely named backup is safe to retain for later manual cleanup. The
                    // committed destination set remains complete and is never rolled back here.
                    Err(_) => break,
                }
            }
        }
    }
    Ok(())
}

#[cfg(test)]
pub(super) fn publish_exact_outputs_with_staging_hook(
    candidates: &[ExactOutput<'_>],
    protected_inputs: &[PathBuf],
    after_staging: impl FnOnce(),
) -> Result<(), WakeError> {
    publish_exact_outputs_inner(
        candidates,
        protected_inputs,
        PreparedPins::default(),
        None,
        after_staging,
    )
}

fn rollback_exact_outputs(
    staged: &mut [StagedOutput],
    mut original: WakeError,
) -> Result<(), WakeError> {
    let mut rollback_errors = Vec::new();
    for item in staged.iter_mut().rev() {
        if item.installed {
            match std::fs::remove_file(&item.path) {
                Ok(()) => item.installed = false,
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                    item.installed = false;
                }
                Err(error) => rollback_errors.push(format!(
                    "could not remove partially installed `{}`: {error}",
                    item.path.display()
                )),
            }
        }
        if let Some(backup) = item.backup.take() {
            match std::fs::rename(&backup, &item.path) {
                Ok(()) => {}
                Err(error) => rollback_errors.push(format!(
                    "could not restore `{}` from `{}`: {error}",
                    item.path.display(),
                    backup.display()
                )),
            }
        }
    }
    if !rollback_errors.is_empty() {
        original
            .message
            .push_str("; exact output rollback was incomplete: ");
        original.message.push_str(&rollback_errors.join("; "));
    }
    Err(original)
}

#[cfg(test)]
thread_local! {
    static INPUT_PASSES: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    static INPUT_SPAWNS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

fn input_workers(len: usize) -> usize {
    // Keep small sets on the caller. Limit concurrent filesystem requests even on large hosts.
    const MIN_BATCH: usize = 128;
    const MAX_WORKERS: usize = if cfg!(windows) { 16 } else { 4 };
    let workers = (len / MIN_BATCH).min(MAX_WORKERS);
    if workers < 2 {
        return 1;
    }
    workers.min(thread::available_parallelism().map_or(1, usize::from))
}

fn identify_batch(paths: &[ProtectedInput<'_>]) -> Result<Vec<PathIdentity>, WakeError> {
    let mut lookup = (paths.len() > 1).then(InputBatch::default);
    #[cfg(windows)]
    if paths.len() >= ntfs::MIN_GROUP {
        return ntfs::identify_grouped(paths, lookup.as_mut());
    }
    paths
        .iter()
        .map(|input| input.identify(lookup.as_mut()))
        .collect()
}

enum InputTask {
    Check,
    Release(Vec<PathIdentity>),
}

// One scoped worker per non-local partition for the entire transaction. A worker
// never touches the commit lock or runs application callbacks. A single reply
// fits even when an earlier partition fails and the caller starts unwinding.
struct InputPartition {
    request: std::sync::mpsc::SyncSender<InputTask>,
    result: std::sync::mpsc::Receiver<Result<Vec<PathIdentity>, WakeError>>,
}

impl InputPartition {
    fn start<'scope>(
        scope: &'scope thread::Scope<'scope, '_>,
        paths: &'scope [ProtectedInput<'scope>],
    ) -> Option<Self> {
        use std::sync::mpsc::sync_channel;

        let (request, work) = sync_channel(1);
        let (reply, result) = sync_channel(1);
        #[cfg(test)]
        INPUT_SPAWNS.set(INPUT_SPAWNS.get() + 1);
        thread::Builder::new()
            .name("wake-output-check".into())
            .spawn_scoped(scope, move || {
                for task in work {
                    let batch = match task {
                        InputTask::Check => identify_batch(paths),
                        InputTask::Release(handles) => {
                            drop(handles);
                            Ok(Vec::new())
                        }
                    };
                    if reply.send(batch).is_err() {
                        break;
                    }
                }
            })
            .ok()?;
        Some(Self { request, result })
    }
}

struct InputChecks<'a> {
    local: &'a [ProtectedInput<'a>],
    workers: Vec<InputPartition>,
}

impl<'a> InputChecks<'a> {
    fn new(scope: &'a thread::Scope<'a, '_>, paths: &'a [ProtectedInput<'a>]) -> Self {
        let count = input_workers(paths.len());
        let mut workers = Vec::with_capacity(count - 1);
        let mut local = paths;
        // Assign from the end so a failed spawn leaves a contiguous prefix
        // on the caller. Restore input order before looking at results.
        if count > 1 {
            for chunk in paths.chunks(paths.len().div_ceil(count)).skip(1).rev() {
                let Some(worker) = InputPartition::start(scope, chunk) else {
                    break;
                };
                workers.push(worker);
                local = &local[..local.len() - chunk.len()];
            }
            workers.reverse();
        }
        Self { local, workers }
    }

    fn identify(&self) -> Result<Vec<Vec<PathIdentity>>, WakeError> {
        #[cfg(test)]
        INPUT_PASSES.set(INPUT_PASSES.get() + 1);
        for worker in &self.workers {
            worker
                .request
                .send(InputTask::Check)
                .expect("running input worker");
        }
        let mut inputs = Vec::with_capacity(1 + self.workers.len());
        inputs.push(identify_batch(self.local)?);
        for worker in &self.workers {
            inputs.push(worker.result.recv().expect("input check result")?);
        }
        Ok(inputs)
    }

    fn validate(&self, candidates: &[ExactOutput<'_>]) -> Result<(), WakeError> {
        let inputs = self.identify()?;
        compare_exact_outputs(candidates, &inputs)?;
        // Retain every handle through comparison, then close each partition
        // on its original thread before staging or rechecking any paths.
        let mut batches = inputs.into_iter();
        let local = batches.next();
        for (worker, batch) in self.workers.iter().zip(batches) {
            worker
                .request
                .send(InputTask::Release(batch))
                .expect("running input worker");
        }
        drop(local);
        for worker in &self.workers {
            worker
                .result
                .recv()
                .expect("input release acknowledgement")?;
        }
        Ok(())
    }
}

#[cfg(test)]
fn identify_inputs(paths: &[ProtectedInput<'_>]) -> Result<Vec<Vec<PathIdentity>>, WakeError> {
    thread::scope(|scope| InputChecks::new(scope, paths).identify())
}

// The directory fast path keeps a strong reference beyond the validation
// batches. Release those last references in parallel as well, under the lock.
#[cfg(windows)]
fn release_input_pins(mut inputs: Vec<ProtectedInput<'_>>) {
    let workers = input_workers(inputs.len());
    if workers > 1 {
        let batch_size = inputs.len().div_ceil(workers);
        // Each worker releases the normalized names with their handles. If a
        // thread cannot start, the owning vector still drops that whole chunk.
        thread::scope(|scope| {
            let release = |batch: &mut [ProtectedInput<'_>]| {
                for input in batch {
                    drop(input.pin.take());
                    drop(input.absolute.take());
                }
            };
            let (first, rest) = inputs.split_at_mut(batch_size);
            for batch in rest.chunks_mut(batch_size) {
                let _ = thread::Builder::new().spawn_scoped(scope, move || release(batch));
            }
            release(first);
        });
    }
}

fn compare_exact_outputs(
    candidates: &[ExactOutput<'_>],
    inputs: &[Vec<PathIdentity>],
) -> Result<(), WakeError> {
    let mut outputs = BTreeMap::<String, (&Path, PathIdentity)>::new();
    for candidate in candidates {
        if !candidate.path.is_absolute() || candidate.path.file_name().is_none() {
            return Err(WakeError::new(
                "WAKE_CONFIG",
                "exact output path must be an absolute file path",
            )
            .at(candidate.path));
        }
        let identity = identify_path(candidate.path, false)?;
        if let Some((previous, _)) = outputs.get(identity.physical()) {
            return Err(WakeError::new(
                "WAKE_OUTPUT_COLLISION",
                format!(
                    "exact outputs resolve to the same destination: {} and {}",
                    previous.display(),
                    candidate.path.display()
                ),
            )
            .at(candidate.path));
        }
        for input in inputs.iter().flatten() {
            if identities_alias(&identity, input) {
                return Err(WakeError::new(
                    "WAKE_OUTPUT_COLLISION",
                    format!(
                        "refusing to publish exact output over a file read as build input: {}",
                        candidate.path.display()
                    ),
                )
                .at(candidate.path));
            }
        }
        for (_, previous) in outputs.values() {
            if previous.lexical != identity.lexical && identities_alias(&identity, previous) {
                return Err(WakeError::new(
                    "WAKE_OUTPUT_COLLISION",
                    "exact output paths are physical aliases of the same file",
                )
                .at(candidate.path));
            }
        }
        outputs.insert(identity.physical().to_owned(), (candidate.path, identity));
    }
    Ok(())
}

fn validate_exact_output_lock_names(candidates: &[ExactOutput<'_>]) -> Result<(), WakeError> {
    for candidate in candidates {
        #[cfg(unix)]
        let is_global_lock =
            path_key(candidate.path) == path_key(Path::new(OUTPUT_COMMIT_LOCK_PATH));
        #[cfg(not(unix))]
        let is_global_lock = false;
        if is_output_commit_lock_path(candidate.path) || is_global_lock {
            return Err(WakeError::new(
                "WAKE_OUTPUT_COLLISION",
                "exact output uses Wake's reserved output-commit lock name",
            )
            .at(candidate.path));
        }
    }
    Ok(())
}

fn validate_exact_output_commit_scope(
    candidates: &[ExactOutput<'_>],
    lock_paths: &[PathBuf],
) -> Result<(), WakeError> {
    validate_exact_output_lock_names(candidates)?;
    let locks = lock_paths
        .iter()
        .map(|path| identify_path(path, true))
        .collect::<Result<Vec<_>, _>>()?;
    for candidate in candidates {
        let output = identify_path(candidate.path, false)?;
        if locks.iter().any(|lock| identities_alias(&output, lock)) {
            return Err(WakeError::new(
                "WAKE_OUTPUT_COLLISION",
                "exact output aliases a live Wake output-commit lock",
            )
            .at(candidate.path));
        }
    }
    Ok(())
}

pub(super) fn is_output_commit_lock_path(path: &Path) -> bool {
    path.file_name().is_some_and(|name| {
        path_key(Path::new(name)) == path_key(Path::new(OUTPUT_COMMIT_LOCK_FILE))
    })
}

fn identities_alias(left: &PathIdentity, right: &PathIdentity) -> bool {
    left.lexical == right.lexical
        || left.physical() == right.physical()
        || left
            .file
            .as_ref()
            .zip(right.file.as_ref())
            .is_some_and(|(left, right)| left == right)
}

#[cfg(all(test, windows))]
thread_local! {
    static DOS_PATH_QUERIES: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    static PATH_DECODES: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

#[cfg(windows)]
#[derive(PartialEq, Eq, Debug)]
struct LocalDrive {
    letter: u8,
    volume: u32,
}

#[cfg(windows)]
impl LocalDrive {
    // Accept only a drive root and an exact, normalized volume-relative spelling.
    // A redirected directory, a short name or a network device must use the DOS query.
    fn matching(path: &Path, file: &same_file::Handle) -> Option<Self> {
        use windows_sys::Win32::Storage::FileSystem::VOLUME_NAME_NT;

        let path = path.to_str()?;
        let path = path.strip_prefix(r"\\?\").unwrap_or(path);
        let [letter, b':', b'\\', ..] = *path.as_bytes() else {
            return None;
        };
        if !letter.is_ascii_alphabetic() {
            return None;
        }
        let mut buffer = [0u16; 512];
        let native = final_input_name(file, VOLUME_NAME_NT, &mut buffer)?;
        Self::from_native(letter, &path[3..], native)
    }

    fn from_native(letter: u8, relative: &str, native: &[u16]) -> Option<Self> {
        // Compare the complete normalized name in the OS buffer. Converting every
        // input to an owned PathBuf here would allocate again at each checkpoint.
        let mut units = native.iter().copied();
        for expected in r"\Device\HarddiskVolume".encode_utf16() {
            if units.next()? != expected {
                return None;
            }
        }
        let mut volume = 0u32;
        loop {
            let ch = u8::try_from(units.next()?).ok()?;
            if ch == b'\\' {
                break;
            }
            if !ch.is_ascii_digit() || (volume == 0 && ch == b'0') {
                return None;
            }
            volume = volume.checked_mul(10)?.checked_add(u32::from(ch - b'0'))?;
        }
        if volume == 0 || !units.eq(relative.encode_utf16()) {
            return None;
        }
        Some(Self { letter, volume })
    }
}

#[cfg(windows)]
fn final_input_name<'a>(
    file: &same_file::Handle,
    flags: u32,
    buffer: &'a mut [u16],
) -> Option<&'a [u16]> {
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::Storage::FileSystem::GetFinalPathNameByHandleW;

    #[cfg(test)]
    if flags == 0 {
        DOS_PATH_QUERIES.set(DOS_PATH_QUERIES.get() + 1);
    }
    // SAFETY: the handle remains live and the writable length is in UTF-16 code units.
    // Both volume formats request the normalized name, never FILE_NAME_OPENED.
    let len = unsafe {
        GetFinalPathNameByHandleW(
            file.as_raw_handle(),
            buffer.as_mut_ptr(),
            buffer.len() as u32,
            flags,
        )
    } as usize;
    if len == 0 || len >= buffer.len() {
        return None;
    }
    Some(&buffer[..len])
}

/// Resolve the physical path and pin the file ID through the same open handle.
/// Fall back to the ordinary path for long names, virtual inputs and filesystem errors.
#[cfg(windows)]
fn open_input_identity(
    path: &Path,
    lexical: &Arc<str>,
    batch: Option<&mut InputBatch>,
) -> Option<PathIdentity> {
    use std::os::windows::{ffi::OsStringExt, fs::OpenOptionsExt};
    use windows_sys::Win32::Storage::FileSystem::FILE_FLAG_BACKUP_SEMANTICS;

    let handle = std::fs::OpenOptions::new()
        .access_mode(0)
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS)
        .open(path)
        .ok()?;
    let file = same_file::Handle::from_file(handle).ok()?;
    let identity = |file, distinct_physical| PathIdentity {
        lexical: lexical.clone(),
        distinct_physical,
        file: Some(Arc::new(file)),
    };

    // Derive the device-to-drive mapping from both names of one live handle.
    // Each later handle must independently prove the device and the full tail.
    let drive = batch
        .as_ref()
        .and_then(|_| LocalDrive::matching(path, &file));
    if drive.is_some() && batch.as_ref().is_some_and(|batch| batch.drive == drive) {
        return Some(identity(file, None));
    }
    let mut buffer = [0u16; 512];
    let name = final_input_name(&file, 0, &mut buffer)?;
    #[cfg(test)]
    PATH_DECODES.set(PATH_DECODES.get() + 1);
    let physical = PathBuf::from(std::ffi::OsString::from_wide(name));
    // The spelling passed to open was already normalized. Only an exact match
    // (modulo the extended-length prefix) proves its key can be reused. Junctions,
    // short names and other spellings still take the full normalization path.
    let same_path = physical.as_os_str() == path.as_os_str()
        || physical
            .to_str()
            .and_then(|s| s.strip_prefix(r"\\?\"))
            .is_some_and(|s| path.as_os_str() == s);
    if same_path
        && let Some(batch) = batch
        && drive.is_some()
    {
        batch.drive = drive;
    }
    Some(identity(
        file,
        (!same_path).then(|| path_key(&normalize_path(&physical))),
    ))
}

fn identify_path(path: &Path, must_exist: bool) -> Result<PathIdentity, WakeError> {
    let absolute = if path.is_absolute() {
        normalize_path(path)
    } else {
        let cwd = std::env::current_dir()
            .map_err(|error| WakeError::new("WAKE_IO", error.to_string()).at(path))?;
        normalize_path(&cwd.join(path))
    };
    identify_normalized(
        path,
        &absolute,
        Arc::from(path_key(&absolute)),
        must_exist,
        None,
    )
}

fn identify_normalized(
    path: &Path,
    absolute: &Path,
    lexical: Arc<str>,
    must_exist: bool,
    _batch: Option<&mut InputBatch>,
) -> Result<PathIdentity, WakeError> {
    #[cfg(windows)]
    if must_exist && let Some(identity) = open_input_identity(absolute, &lexical, _batch) {
        return Ok(identity);
    }

    match std::fs::canonicalize(absolute) {
        Ok(canonical) => {
            let canonical = normalize_path(&canonical);
            let file = same_file::Handle::from_path(&canonical)
                .map_err(|error| WakeError::new("WAKE_IO", error.to_string()).at(path))?;
            #[cfg(windows)]
            let file = Arc::new(file);
            Ok(PathIdentity {
                lexical,
                distinct_physical: Some(path_key(&canonical)),
                file: Some(file),
            })
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound && !must_exist => {
            let physical = project_missing_path(absolute)?;
            Ok(PathIdentity {
                lexical,
                distinct_physical: Some(path_key(&physical)),
                file: None,
            })
        }
        Err(error)
            if error.kind() == std::io::ErrorKind::NotFound
                && looks_like_archive_virtual_path(absolute) =>
        {
            Ok(PathIdentity {
                // Virtual archive paths can be valid reads without a standalone OS file. They
                // still participate in lexical comparisons, which is the only identity available.
                distinct_physical: None,
                lexical,
                file: None,
            })
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Err(WakeError::new(
            "WAKE_OUTPUT_COLLISION",
            "a previously read input disappeared before exact output publication",
        )
        .at(path)),
        Err(error) => Err(WakeError::new("WAKE_IO", error.to_string()).at(path)),
    }
}

fn looks_like_archive_virtual_path(path: &Path) -> bool {
    path.components().any(|component| {
        component
            .as_os_str()
            .to_string_lossy()
            .to_ascii_lowercase()
            .ends_with(".zip")
    })
}

fn project_missing_path(path: &Path) -> Result<PathBuf, WakeError> {
    let mut cursor = path.to_path_buf();
    let mut missing = Vec::new();
    loop {
        match std::fs::canonicalize(&cursor) {
            Ok(existing) => {
                let mut physical = normalize_path(&existing);
                for component in missing.into_iter().rev() {
                    physical.push(component);
                }
                return Ok(physical);
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                let Some(name) = cursor.file_name() else {
                    return Err(WakeError::new(
                        "WAKE_OUTPUT_COLLISION",
                        "could not establish a physical identity for exact output",
                    )
                    .at(path));
                };
                missing.push(name.to_os_string());
                cursor = cursor.parent().unwrap_or(Path::new("")).to_path_buf();
            }
            Err(error) => return Err(WakeError::new("WAKE_IO", error.to_string()).at(&cursor)),
        }
    }
}

#[cfg(windows)]
fn path_key(path: &Path) -> String {
    path.to_string_lossy()
        .replace('\\', "/")
        .trim_start_matches("//?/")
        .to_lowercase()
}

#[cfg(not(windows))]
fn path_key(path: &Path) -> String {
    path.to_string_lossy().into_owned()
}

/// The complete set of files that Wake can report from a product build.
///
/// This enum is intentionally exhaustive. Shell adapters must handle every
/// variant explicitly so adding a new output kind cannot silently change a
/// public wire contract.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum OutputFileKind {
    Asset,
    Chunk,
    Css,
    Declaration,
    Entry,
    FederationBootstrap,
    FederationChunk,
    FederationEntry,
    FederationManifest,
    FederationShared,
    FederationTypes,
    Html,
    Manifest,
    SourceMap,
}

impl OutputFileKind {
    /// Returns the stable string used by Wake's serialized application API.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Asset => "asset",
            Self::Chunk => "chunk",
            Self::Css => "css",
            Self::Declaration => "declaration",
            Self::Entry => "entry",
            Self::FederationBootstrap => "federation-bootstrap",
            Self::FederationChunk => "federation-chunk",
            Self::FederationEntry => "federation-entry",
            Self::FederationManifest => "federation-manifest",
            Self::FederationShared => "federation-shared",
            Self::FederationTypes => "types",
            Self::Html => "html",
            Self::Manifest => "manifest",
            Self::SourceMap => "map",
        }
    }
}

impl Serialize for OutputFileKind {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: Serializer,
    {
        serializer.serialize_str(self.as_str())
    }
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct OutputFile {
    pub path: String,
    pub kind: OutputFileKind,
    pub bytes: usize,
}

#[cfg(test)]
mod tests {
    use std::path::Path;
    use std::sync::Arc;

    use wake_common::{FileSystem, OsFileSystem};

    use super::{
        ExactOutput, OutputFileKind, RecordingFileSystem, publish_exact_outputs,
        publish_exact_outputs_inner,
    };

    #[cfg(unix)]
    use super::acquire_output_commit_lock;

    #[test]
    fn output_file_kinds_have_stable_wire_names() {
        let cases = [
            (OutputFileKind::Asset, "asset"),
            (OutputFileKind::Chunk, "chunk"),
            (OutputFileKind::Css, "css"),
            (OutputFileKind::Declaration, "declaration"),
            (OutputFileKind::Entry, "entry"),
            (OutputFileKind::FederationBootstrap, "federation-bootstrap"),
            (OutputFileKind::FederationChunk, "federation-chunk"),
            (OutputFileKind::FederationEntry, "federation-entry"),
            (OutputFileKind::FederationManifest, "federation-manifest"),
            (OutputFileKind::FederationShared, "federation-shared"),
            (OutputFileKind::FederationTypes, "types"),
            (OutputFileKind::Html, "html"),
            (OutputFileKind::Manifest, "manifest"),
            (OutputFileKind::SourceMap, "map"),
        ];

        for (kind, expected) in cases {
            assert_eq!(kind.as_str(), expected);
            assert_eq!(serde_json::to_value(kind).unwrap(), expected);
        }
    }

    #[test]
    fn exact_output_commit_replaces_the_complete_set() {
        let fixture = tempfile::tempdir().unwrap();
        let code = fixture.path().join("bundle.js");
        let map = fixture.path().join("bundle.js.map");
        let sentinel = fixture.path().join("sentinel.txt");
        std::fs::write(&code, "old-code").unwrap();
        std::fs::write(&map, "old-map").unwrap();
        std::fs::write(&sentinel, "outside").unwrap();

        publish_exact_outputs(
            &[
                ExactOutput::write(&code, b"new-code"),
                ExactOutput::write(&map, b"new-map"),
            ],
            &[],
        )
        .unwrap();

        assert_eq!(std::fs::read_to_string(code).unwrap(), "new-code");
        assert_eq!(std::fs::read_to_string(map).unwrap(), "new-map");
        assert_eq!(std::fs::read_to_string(sentinel).unwrap(), "outside");
        assert_no_transaction_files(fixture.path());
    }

    #[test]
    fn exact_output_install_failure_restores_every_old_file() {
        let fixture = tempfile::tempdir().unwrap();
        let code = fixture.path().join("bundle.js");
        let map = fixture.path().join("bundle.js.map");
        let sentinel = fixture.path().join("sentinel.txt");
        std::fs::write(&code, "old-code").unwrap();
        std::fs::write(&map, "old-map").unwrap();
        std::fs::write(&sentinel, "outside").unwrap();

        let error = publish_exact_outputs_inner(
            &[
                ExactOutput::write(&code, b"new-code"),
                ExactOutput::write(&map, b"new-map"),
            ],
            &[],
            Default::default(),
            Some(1),
            || {},
        )
        .unwrap_err();

        assert_eq!(error.code, "WAKE_IO");
        assert_eq!(std::fs::read_to_string(code).unwrap(), "old-code");
        assert_eq!(std::fs::read_to_string(map).unwrap(), "old-map");
        assert_eq!(std::fs::read_to_string(sentinel).unwrap(), "outside");
        assert_no_transaction_files(fixture.path());
    }

    #[cfg(unix)]
    #[test]
    fn exact_output_cannot_replace_the_shared_commit_lock_inode() {
        let commit = acquire_output_commit_lock("exact lock collision test").unwrap();
        let lock_path = commit
            .lock_paths()
            .first()
            .expect("Unix uses one global advisory-lock file")
            .clone();
        let original = same_file::Handle::from_path(&lock_path).unwrap();
        drop(commit);

        let error =
            publish_exact_outputs(&[ExactOutput::write(&lock_path, b"replace")], &[]).unwrap_err();

        assert_eq!(error.code, "WAKE_OUTPUT_COLLISION");
        assert_eq!(same_file::Handle::from_path(lock_path).unwrap(), original);
    }

    #[test]
    fn exact_output_rejects_the_reserved_migration_lock_name() {
        let fixture = tempfile::tempdir().unwrap();
        let lock_path = fixture.path().join(".wake-output.lock");
        std::fs::write(&lock_path, "reserved").unwrap();
        let original = same_file::Handle::from_path(&lock_path).unwrap();

        let error =
            publish_exact_outputs(&[ExactOutput::write(&lock_path, b"replace")], &[]).unwrap_err();

        assert_eq!(error.code, "WAKE_OUTPUT_COLLISION");
        assert_eq!(same_file::Handle::from_path(lock_path).unwrap(), original);
    }

    #[test]
    fn bundle_revalidates_inputs_after_the_cache_writer_finishes() {
        let fixture = tempfile::tempdir().unwrap();
        let input = fixture.path().join("input.js");
        let output = fixture.path().join("out.js");
        std::fs::write(&input, "source").unwrap();
        std::fs::write(&output, "old").unwrap();
        let error = super::publish_bundle_outputs(
            &[ExactOutput::write(&output, b"new")],
            super::BundleInputs {
                paths: std::slice::from_ref(&input),
                pins: Default::default(),
            },
            || {
                assert!(
                    std::fs::read_dir(fixture.path())
                        .unwrap()
                        .flatten()
                        .any(|entry| entry
                            .file_name()
                            .to_string_lossy()
                            .starts_with(".wake-exact-stage-"))
                );
                std::fs::remove_file(&input).unwrap();
                std::fs::hard_link(&output, &input).unwrap();
            },
        )
        .unwrap_err();
        assert_eq!(error.code, "WAKE_OUTPUT_COLLISION");
        assert_eq!(std::fs::read(&output).unwrap(), b"old");
        assert_eq!(std::fs::read_dir(fixture.path()).unwrap().count(), 2);
    }

    #[test]
    fn exact_output_rechecks_hard_link_created_after_staging() {
        let fixture = tempfile::tempdir().unwrap();
        let input = fixture.path().join("input.js");
        let other = fixture.path().join("other.js");
        let output = fixture.path().join("out.js");
        std::fs::write(&input, "source").unwrap();
        std::fs::write(&other, "unrelated").unwrap();
        std::fs::write(&output, "old").unwrap();
        // Only the final batch contains the input that will become a hard link.
        let mut inputs = vec![other; 511];
        inputs.push(input.clone());
        let error = publish_exact_outputs_inner(
            &[ExactOutput::write(&output, b"new")],
            &inputs,
            Default::default(),
            None,
            || {
                std::fs::remove_file(&input).unwrap();
                std::fs::hard_link(&output, &input).unwrap();
            },
        )
        .unwrap_err();
        assert_eq!(error.code, "WAKE_OUTPUT_COLLISION");
        assert_eq!(std::fs::read(&input).unwrap(), b"old");
        assert_eq!(std::fs::read(&output).unwrap(), b"old");
        assert_eq!(std::fs::read_dir(fixture.path()).unwrap().count(), 3);
    }

    #[cfg(windows)]
    #[test]
    fn exact_output_drive_match_requires_the_full_device_and_relative_name() {
        use super::LocalDrive;

        let key = |letter, native: &str| {
            LocalDrive::from_native(
                letter,
                r"src\a.js",
                &native.encode_utf16().collect::<Vec<_>>(),
            )
        };
        let native = r"\Device\HarddiskVolume1\src\a.js";
        let drive = key(b'C', native).unwrap();
        assert_ne!(Some(&drive), key(b'D', native).as_ref());
        assert_ne!(
            Some(&drive),
            key(b'C', r"\Device\HarddiskVolume11\src\a.js").as_ref()
        );
        for other in [
            r"\Device\HarddiskVolume1\other\src\a.js",
            r"\Device\HarddiskVolume1\src\A.js",
            r"\Device\HarddiskVolume01\src\a.js",
            r"\Device\HarddiskVolume\src\a.js",
            r"\Device\HarddiskVolume4294967297\src\a.js",
            r"\Device\HarddiskVolumeShadowCopy1\src\a.js",
            r"\Device\Mup\server\share\src\a.js",
        ] {
            assert_eq!(key(b'C', other), None);
        }
    }

    #[cfg(windows)]
    #[test]
    fn exact_output_resolves_local_drive_once_per_batch_and_rechecks_each_pass() {
        let fixture = tempfile::tempdir().unwrap();
        let root = fixture.path().canonicalize().unwrap();
        let paths = ["source.js", "路径.js", "last.js"].map(|name| root.join(name));
        for path in &paths {
            std::fs::write(path, "input").unwrap();
        }
        // TEMP can be on a share or a volume without a local drive mapping.
        let file = same_file::Handle::from_path(&paths[0]).unwrap();
        if super::LocalDrive::matching(&paths[0], &file).is_none() {
            return;
        }
        let inputs = paths.each_ref().map(|p| super::ProtectedInput::new(p));
        super::DOS_PATH_QUERIES.set(0);
        super::PATH_DECODES.set(0);
        for pass in 1..=2 {
            let batches = super::identify_inputs(&inputs).unwrap();
            assert_eq!(super::DOS_PATH_QUERIES.get(), pass);
            // Only the DOS spelling used to establish a batch's drive mapping
            // needs a PathBuf. Validate every normalized NT name in place.
            assert_eq!(super::PATH_DECODES.get(), pass);
            for (identity, path) in batches.iter().flatten().zip(&paths) {
                assert_eq!(
                    identity.physical(),
                    super::path_key(&path.canonicalize().unwrap())
                );
                assert!(identity.file.is_some());
            }
        }
    }

    #[cfg(windows)]
    #[test]
    fn exact_output_shares_only_the_key_for_a_matching_physical_path() {
        use std::os::windows::io::AsRawHandle;

        let fixture = tempfile::tempdir().unwrap();
        let path = fixture.path().join("路径.js");
        std::fs::write(&path, "old").unwrap();
        let path = std::fs::canonicalize(path).unwrap();
        let input = super::ProtectedInput::new(&path);
        let first = input.identify(None).unwrap();
        let second = input.identify(None).unwrap();
        assert_eq!(first.lexical.as_ptr(), first.physical().as_ptr());
        assert_eq!(first.physical().as_ptr(), second.physical().as_ptr());
        assert_ne!(
            first.file.as_ref().unwrap().as_raw_handle(),
            second.file.as_ref().unwrap().as_raw_handle()
        );
    }

    #[test]
    #[cfg(windows)]
    fn medium_bundle_starts_preopening_before_the_large_batch_limit() {
        let fixture = tempfile::tempdir().unwrap();
        let root = fixture.path().canonicalize().unwrap();
        let recorder = RecordingFileSystem::new(Arc::new(OsFileSystem));
        recorder.prepare_pins(&root, 8192);
        for id in 0..512 {
            let path = root.join(format!("file-{id}.js"));
            std::fs::write(&path, "input").unwrap();
            recorder.read(&path).unwrap();
        }
        assert_eq!(recorder.take_pins().files.len(), 512);
    }

    #[test]
    #[cfg(windows)]
    fn exact_output_rechecks_preopened_inputs_even_at_the_first_checkpoint() {
        use std::os::windows::io::AsRawHandle;
        let fixture = tempfile::tempdir().unwrap();
        let root = fixture.path().canonicalize().unwrap();
        let output = root.join("out.js");
        std::fs::write(&output, "old").unwrap();
        let recorder = RecordingFileSystem::new(Arc::new(OsFileSystem));
        recorder.prepare_pins(&root, 32);
        for i in 0..32 {
            let file = root.join(format!("file-{i:02}.js"));
            std::fs::write(&file, "input").unwrap();
            recorder.read(&file).unwrap();
        }
        let paths = recorder.inputs();
        let pins = recorder.take_pins();
        assert_eq!(pins.files.len(), paths.len());
        let old = pins.files[paths[0].as_os_str()].as_raw_handle();
        std::fs::rename(&paths[1], root.join("previous")).unwrap();
        std::fs::hard_link(&output, &paths[1]).unwrap();
        let mut inputs = paths
            .iter()
            .map(|p| super::ProtectedInput::new(p))
            .collect::<Vec<_>>();
        pins.attach(&inputs);
        let ids = super::identify_inputs(&inputs).unwrap();
        assert_eq!(ids[0][0].file.as_ref().unwrap().as_raw_handle(), old);
        // Only the object identity belongs to a live pin. Each pass must
        // consult the current name, attributes and pending deletion state.
        let counted = super::ntfs::ID_QUERIES.get();
        let checked = super::ntfs::STATUS_QUERIES.get();
        let again = super::identify_inputs(&inputs).unwrap();
        assert_eq!(again[0][0].file.as_ref().unwrap().as_raw_handle(), old);
        assert!(super::ntfs::ID_QUERIES.get() <= counted + 1);
        assert!(super::ntfs::STATUS_QUERIES.get() >= checked + 31);
        // Read order and sorted publication order can differ. Simulate a
        // partial preopen batch with its only gap at the front of this group.
        let first = inputs[0].pin.take().unwrap();
        let sibling = inputs[2].pin.get().unwrap().file.as_raw_handle();
        let checked = super::identify_inputs(&inputs).unwrap();
        let handle = |index: usize| checked[0][index].file.as_ref().unwrap().as_raw_handle();
        assert_ne!(handle(0), first.file.as_raw_handle());
        assert_eq!(
            handle(2),
            sibling,
            "verified sibling was needlessly reopened"
        );
        assert!(super::identities_alias(
            &super::identify_path(&output, false).unwrap(),
            &checked[0][1],
        ));
        let candidate = [ExactOutput::write(&output, b"new")];
        let error = std::thread::scope(|scope| {
            super::InputChecks::new(scope, &inputs).validate(&candidate)
        })
        .unwrap_err();
        assert_eq!(error.code, "WAKE_OUTPUT_COLLISION");
        std::fs::rename(&paths[0], root.join("gone")).unwrap();
        let error = std::thread::scope(|scope| {
            super::InputChecks::new(scope, &inputs).validate(&candidate)
        })
        .unwrap_err();
        assert_eq!(error.path.as_deref(), paths[0].to_str());
        assert_eq!(std::fs::read(output).unwrap(), b"old");
    }

    #[test]
    #[cfg(windows)]
    fn publication_observes_full_input_batches_and_the_last_partial_batch() {
        let fixture = tempfile::tempdir().unwrap();
        let root = fixture.path().canonicalize().unwrap();
        let recorder = RecordingFileSystem::new(Arc::new(OsFileSystem));
        recorder.prepare_pins(&root, 8192);
        let mut expected = std::collections::BTreeSet::new();
        let other = recorder.clone();
        for index in 0..2111 {
            let first = root.join(format!("group/{index}/./entry.js"));
            recorder.record(&first);
            expected.insert(first);
            other.record(&root.join(format!("group/{index}/entry.js")));
        }
        assert!(recorder.inputs.lock().unwrap().worker.is_some());
        let snapshot = other.inputs();
        assert_eq!(snapshot.len(), expected.len());
        for (got, want) in snapshot.iter().zip(expected) {
            assert_eq!(got.as_os_str(), want.as_os_str());
        }
        recorder.record(&root.join("last.js"));
        assert_eq!(other.take_inputs().len(), snapshot.len() + 1);
        assert!(other.inputs().is_empty());
        assert!(recorder.take_pins().files.is_empty());
    }

    #[test]
    #[cfg(windows)]
    fn exact_output_never_preopens_logical_inputs_or_unread_files() {
        let fixture = tempfile::tempdir().unwrap();
        let root = fixture.path().canonicalize().unwrap();
        let shadow = root.join(".wake");
        std::fs::create_dir(&shadow).unwrap();
        let recorder = RecordingFileSystem::new(Arc::new(OsFileSystem));
        recorder.prepare_pins(&root, 8);
        for i in 0..8 {
            let path = shadow.join(format!("virtual-{i}.js"));
            std::fs::write(&path, "physical shadow").unwrap();
            recorder.record(&path);
            assert!(
                recorder
                    .read(&root.join(format!("missing-{i}.js")))
                    .is_err()
            );
        }
        assert!(recorder.take_pins().files.is_empty());
        assert_eq!(recorder.inputs().len(), 8);
    }

    #[test]
    #[cfg(windows)]
    fn exact_output_revalidates_dense_local_inputs_before_reusing_open_handles() {
        use std::os::windows::io::AsRawHandle;
        let fixture = tempfile::tempdir().unwrap();
        let root = fixture.path().canonicalize().unwrap();
        let paths = (0..32)
            .map(|i| root.join(format!("文件{i}.js")))
            .collect::<Vec<_>>();
        for path in &paths {
            std::fs::write(path, "old").unwrap();
        }
        let inputs = paths
            .iter()
            .map(|p| super::ProtectedInput::new(p))
            .collect::<Vec<_>>();
        let first = super::identify_inputs(&inputs).unwrap();
        if super::LocalDrive::matching(&paths[0], first[0][0].file.as_ref().unwrap()).is_none() {
            return;
        }
        let output = root.join("out.js");
        std::fs::write(&output, "output").unwrap();
        std::fs::rename(&paths[3], root.join("original")).unwrap();
        std::fs::hard_link(&output, &paths[3]).unwrap();
        let second = super::identify_inputs(&inputs).unwrap();
        let destination = super::identify_path(&output, false).unwrap();
        assert!(super::identities_alias(&destination, &second[0][3]));
        assert!(!super::identities_alias(&destination, &first[0][3]));
        for index in [0, 2, 4, 31] {
            assert_eq!(
                first[0][index].file.as_ref().unwrap().as_raw_handle(),
                second[0][index].file.as_ref().unwrap().as_raw_handle(),
            );
        }
        std::fs::remove_file(&paths[1]).unwrap();
        let error = super::identify_inputs(&inputs).unwrap_err();
        assert_eq!(error.path.as_deref(), paths[1].to_str());
    }

    #[test]
    #[cfg(windows)]
    fn exact_output_rechecks_inputs_beyond_the_first_32_kib_of_a_dense_directory() {
        use std::os::windows::io::AsRawHandle;

        let fixture = tempfile::tempdir().unwrap();
        let root = fixture.path().canonicalize().unwrap();
        let paths = (0..512)
            .map(|i| root.join(format!("module-{i:04}.js")))
            .collect::<Vec<_>>();
        for path in &paths {
            std::fs::write(path, "input").unwrap();
        }
        let inputs = paths
            .iter()
            .map(|p| super::ProtectedInput::new(p))
            .collect::<Vec<_>>();
        let first = super::identify_inputs(&inputs).unwrap();
        let second = super::identify_inputs(&inputs).unwrap();
        let handles = |batch: &[Vec<super::PathIdentity>]| {
            batch
                .iter()
                .flatten()
                .map(|id| id.file.as_ref().unwrap().as_raw_handle())
                .collect::<Vec<_>>()
        };
        let original = handles(&first);
        let current = handles(&second);
        if original[0] != current[0] {
            // TEMP may not support local NTFS directory verification.
            return;
        }
        assert_eq!(original[511], current[511]);
        std::fs::remove_file(&paths[511]).unwrap();
        let error = super::identify_inputs(&inputs).unwrap_err();
        assert_eq!(error.path.as_deref(), paths[511].to_str());
    }

    #[test]
    #[cfg(windows)]
    fn exact_output_rechecks_dense_directory_when_a_leaf_becomes_a_symbolic_alias() {
        let fixture = tempfile::tempdir().unwrap();
        let root = fixture.path().canonicalize().unwrap();
        let paths = (0..32)
            .map(|i| root.join(format!("{i}.js")))
            .collect::<Vec<_>>();
        for path in &paths {
            std::fs::write(path, "input").unwrap();
        }
        let output = root.join("out.js");
        std::fs::write(&output, "old").unwrap();
        let link = root.join("link.js");
        if std::os::windows::fs::symlink_file(&output, &link).is_err() {
            return;
        }
        let error = publish_exact_outputs_inner(
            &[ExactOutput::write(&output, b"new")],
            &paths,
            Default::default(),
            None,
            || {
                std::fs::rename(&paths[7], root.join("previous.js")).unwrap();
                std::fs::rename(&link, &paths[7]).unwrap();
            },
        )
        .unwrap_err();
        assert_eq!(error.code, "WAKE_OUTPUT_COLLISION");
        assert_eq!(std::fs::read(&output).unwrap(), b"old");
    }

    #[test]
    fn exact_output_large_set_rechecks_inputs_in_order_after_staging() {
        let fixture = tempfile::tempdir().unwrap();
        let source = fixture.path().join("shared.js");
        let first = fixture.path().join("first.js");
        let last = fixture.path().join("last.js");
        let output = fixture.path().join("out.js");
        for path in [&source, &first, &last, &output] {
            std::fs::write(path, "old").unwrap();
        }
        let mut inputs = vec![source; 512];
        inputs[127] = first.clone();
        inputs[384] = last.clone();
        let error = publish_exact_outputs_inner(
            &[ExactOutput::write(&output, b"new")],
            &inputs,
            Default::default(),
            None,
            || {
                std::fs::remove_file(&last).unwrap();
                std::fs::remove_file(&first).unwrap();
            },
        )
        .unwrap_err();
        assert_eq!(error.code, "WAKE_OUTPUT_COLLISION");
        assert_eq!(error.path.as_deref(), first.to_str());
        assert_eq!(std::fs::read(&output).unwrap(), b"old");
        assert_eq!(std::fs::read_dir(fixture.path()).unwrap().count(), 2);
    }

    #[test]
    fn exact_output_reuses_workers_but_revalidates_all_four_times() {
        let fixture = tempfile::tempdir().unwrap();
        let source = fixture.path().join("source.js");
        let output = fixture.path().join("out.js");
        std::fs::write(&source, "input").unwrap();
        for count in [1, 513] {
            super::INPUT_PASSES.set(0);
            super::INPUT_SPAWNS.set(0);
            let inputs = vec![source.clone(); count];
            publish_exact_outputs(&[ExactOutput::write(&output, b"result")], &inputs).unwrap();
            assert_eq!(super::INPUT_PASSES.get(), 4);
            assert_eq!(super::INPUT_SPAWNS.get(), super::input_workers(count) - 1);
            assert_eq!(std::fs::read(&output).unwrap(), b"result");
        }
    }

    #[test]
    fn exact_output_rejects_a_hard_link_to_a_read_input() {
        let fixture = tempfile::tempdir().unwrap();
        let input = fixture.path().join("input.js");
        let output = fixture.path().join("alias.js");
        std::fs::write(&input, "source").unwrap();
        std::fs::hard_link(&input, &output).unwrap();

        let error = publish_exact_outputs(
            &[ExactOutput::write(&output, b"generated")],
            std::slice::from_ref(&input),
        )
        .unwrap_err();

        assert_eq!(error.code, "WAKE_OUTPUT_COLLISION");
        assert_eq!(std::fs::read_to_string(&input).unwrap(), "source");
        assert_eq!(std::fs::read_to_string(&output).unwrap(), "source");
    }

    #[test]
    fn exact_output_rejects_a_symbolic_alias_to_a_read_input_when_supported() {
        let fixture = tempfile::tempdir().unwrap();
        let input = fixture.path().join("input.js");
        let output = fixture.path().join("alias.js");
        std::fs::write(&input, "source").unwrap();
        if create_file_symlink(&input, &output).is_err() {
            return;
        }

        // Also exercise the input lookup through the symlink. A matching file
        // handle alone would hide a broken canonical-path comparison.
        let inputs = [&input, &output].map(|path| super::ProtectedInput::new(path));
        let batches = super::identify_inputs(&inputs).unwrap();
        let alias = &batches[0][1];
        let target = super::identify_path(&input, false).unwrap();
        assert_ne!(alias.lexical.as_ref(), alias.physical());
        assert_eq!(alias.physical(), target.physical());

        let error = publish_exact_outputs(
            &[ExactOutput::write(&output, b"generated")],
            std::slice::from_ref(&input),
        )
        .unwrap_err();

        assert_eq!(error.code, "WAKE_OUTPUT_COLLISION");
        assert_eq!(std::fs::read_to_string(input).unwrap(), "source");
    }

    #[cfg(windows)]
    #[test]
    fn exact_output_locked_second_destination_rolls_back_the_first() {
        use std::os::windows::fs::OpenOptionsExt as _;

        let fixture = tempfile::tempdir().unwrap();
        let code = fixture.path().join("bundle.js");
        let map = fixture.path().join("bundle.js.map");
        let sentinel = fixture.path().join("sentinel.txt");
        std::fs::write(&code, "old-code").unwrap();
        std::fs::write(&map, "old-map").unwrap();
        std::fs::write(&sentinel, "outside").unwrap();
        let _locked = std::fs::OpenOptions::new()
            .read(true)
            .share_mode(0x0000_0001)
            .open(&map)
            .unwrap();

        let error = publish_exact_outputs(
            &[
                ExactOutput::write(&code, b"new-code"),
                ExactOutput::write(&map, b"new-map"),
            ],
            &[],
        )
        .unwrap_err();

        assert_eq!(error.code, "WAKE_IO");
        assert_eq!(std::fs::read_to_string(code).unwrap(), "old-code");
        assert_eq!(std::fs::read_to_string(map).unwrap(), "old-map");
        assert_eq!(std::fs::read_to_string(sentinel).unwrap(), "outside");
    }

    #[test]
    fn recording_file_system_reports_only_successful_content_reads() {
        let fixture = tempfile::tempdir().unwrap();
        let first = fixture.path().join("first.js");
        let second = fixture.path().join("second.bin");
        std::fs::write(&first, "first").unwrap();
        std::fs::write(&second, b"second").unwrap();
        let fs = RecordingFileSystem::new(Arc::new(OsFileSystem));

        fs.read_to_string(&first).unwrap();
        fs.read(&second).unwrap();
        assert!(fs.read(fixture.path().join("missing").as_path()).is_err());

        assert_eq!(fs.inputs(), vec![first, second]);
    }

    #[test]
    fn terminal_recording_moves_the_same_ordered_inputs_out_of_all_views() {
        let fs = RecordingFileSystem::new(Arc::new(OsFileSystem));
        let view = fs.clone();
        for index in (0..1024).rev() {
            fs.record(Path::new(&format!("group/{index}/./entry.js")));
            view.record(Path::new(&format!("group/{index}/entry.js")));
        }
        let expected = fs.inputs();
        let moved = view.take_inputs();
        assert_eq!(moved.len(), 1024);
        assert!(
            moved
                .iter()
                .zip(expected)
                .all(|(a, b)| a.as_os_str() == b.as_os_str())
        );
        assert!(fs.inputs().is_empty());
        fs.record(Path::new("diagnostic.js"));
        assert_eq!(view.inputs(), [Path::new("diagnostic.js")]);
    }

    #[test]
    fn recording_snapshot_preserves_component_order_and_the_first_spelling() {
        let fs = RecordingFileSystem::new(Arc::new(OsFileSystem));
        let paths = ["a.js", "a/./b", "a/b", "a/bc", "a-/b", "a/b/c", "z.js"];
        let mut expected = std::collections::BTreeSet::new();
        for path in paths {
            fs.record(Path::new(path));
            expected.insert(Path::new(path).to_path_buf());
        }
        let snapshot = fs.inputs();
        assert_eq!(
            snapshot.iter().map(|p| p.as_os_str()).collect::<Vec<_>>(),
            expected.iter().map(|p| p.as_os_str()).collect::<Vec<_>>()
        );
    }

    fn assert_no_transaction_files(directory: &Path) {
        let leftovers = std::fs::read_dir(directory)
            .unwrap()
            .filter_map(Result::ok)
            .filter(|entry| {
                let name = entry.file_name();
                let name = name.to_string_lossy();
                name.starts_with(".wake-exact-stage-") || name.starts_with(".wake-exact-backup-")
            })
            .collect::<Vec<_>>();
        assert!(leftovers.is_empty(), "transaction leftovers: {leftovers:?}");
    }

    #[cfg(unix)]
    fn create_file_symlink(input: &Path, output: &Path) -> std::io::Result<()> {
        std::os::unix::fs::symlink(input, output)
    }

    #[cfg(windows)]
    fn create_file_symlink(input: &Path, output: &Path) -> std::io::Result<()> {
        std::os::windows::fs::symlink_file(input, output)
    }
}
