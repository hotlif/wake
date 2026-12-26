//! Verify a group of sibling names through one freshly opened directory. At every
//! checkpoint, including the first, a previously opened handle is usable only if
//! the current NTFS entry still names that file.
//! No directory or enumeration result survives a single group.

use std::mem::{offset_of, size_of};
use std::os::windows::{fs::OpenOptionsExt, io::AsRawHandle};
use std::path::{Component, Path, PathBuf, Prefix};
use std::sync::Arc;

use same_file::Handle;
use wake_common::FxHashMap;
use windows_sys::Win32::Foundation::ERROR_NO_MORE_FILES;
use windows_sys::Win32::Storage::FileSystem::{
    BY_HANDLE_FILE_INFORMATION, FILE_ATTRIBUTE_DIRECTORY, FILE_ATTRIBUTE_REPARSE_POINT,
    FILE_BASIC_INFO, FILE_FLAG_BACKUP_SEMANTICS, FILE_ID_BOTH_DIR_INFO, FILE_LIST_DIRECTORY,
    FILE_READ_ATTRIBUTES, FILE_STANDARD_INFO, FileBasicInfo, FileIdBothDirectoryInfo,
    FileStandardInfo, GetDriveTypeW, GetFileInformationByHandle, GetFileInformationByHandleEx,
    GetVolumeInformationByHandleW,
};

use super::{
    InputBatch, LocalDrive, PathIdentity, PreparedPins, ProtectedInput, WakeError, final_input_name,
};

pub(super) const MIN_GROUP: usize = 8;
pub(super) const PREOPEN_RUN: usize = 128;
const SPECIAL: u32 = FILE_ATTRIBUTE_DIRECTORY | FILE_ATTRIBUTE_REPARSE_POINT;

#[cfg(test)]
thread_local! {
    pub(super) static ID_QUERIES: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    pub(super) static STATUS_QUERIES: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

type Opened = Vec<(std::ffi::OsString, Handle)>;

// Each partition owns one continuation, not a parked receiver. The
// preopen handle budget bounds outstanding runs across all partitions.
struct PinWorker {
    root: Arc<Path>,
    tail: Option<wake_dataflow_engine::worker::flow::Flow<Opened>>,
}
impl PinWorker {
    fn push(&mut self, paths: Vec<PathBuf>) {
        let io = wake_dataflow_engine::worker::flow::readers();
        let root = self.root.clone();
        let open = move |mut files: Opened| {
            files.extend(paths.into_iter().filter_map(|path| open_pin(&root, path)));
            files
        };
        self.tail = Some(match self.tail.take() {
            Some(previous) => previous.then(io, open),
            None => io.start(move || open(Vec::new())),
        });
    }

    fn finish(self) -> std::thread::Result<Opened> {
        std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| self.tail.unwrap().finish()))
    }
}

fn open_pin(root: &Path, path: PathBuf) -> Option<(std::ffi::OsString, Handle)> {
    let relative = path.strip_prefix(root).ok()?;
    // Do not open the physical shadow of an exclusively owned
    // logical tree. Also leave virtual ZIP entries and parent
    // traversal to the ordinary publication path.
    for component in relative.components() {
        let Component::Normal(segment) = component else {
            return None;
        };
        let name = segment.to_str()?;
        if name.eq_ignore_ascii_case(".wake")
            || name
                .as_bytes()
                .last_chunk::<4>()
                .is_some_and(|suffix| suffix.eq_ignore_ascii_case(b".zip"))
        {
            return None;
        }
    }
    let file = std::fs::OpenOptions::new()
        .access_mode(0)
        .open(&path)
        .ok()?;
    Some((path.into_os_string(), Handle::from_file(file).ok()?))
}

/// A bounded set of metadata-only opens can overlap the compiler. No path
/// identity, directory listing or error is accepted from these workers.
pub(super) struct Preopen {
    root: PathBuf,
    batch_size: usize,
    scheduled: usize,
    limit: usize,
    pending: Vec<PathBuf>,
    workers: Vec<PinWorker>,
}

impl Preopen {
    pub(super) fn new(root: &Path, batch_size: usize) -> Option<Self> {
        let Component::Prefix(prefix) = root.components().next()? else {
            return None;
        };
        let (Prefix::Disk(letter) | Prefix::VerbatimDisk(letter)) = prefix.kind() else {
            return None;
        };
        let drive = [u16::from(letter), b':' as u16, b'\\' as u16, 0];
        const DRIVE_FIXED: u32 = 3;
        // SAFETY: drive is a zero-terminated UTF-16 drive root.
        if unsafe { GetDriveTypeW(drive.as_ptr()) } != DRIVE_FIXED {
            return None;
        }
        let limit = std::thread::available_parallelism()
            .map_or(1, usize::from)
            .clamp(1, 8);
        Some(Self {
            root: root.to_path_buf(),
            batch_size,
            scheduled: 0,
            limit,
            pending: Vec::new(),
            workers: Vec::new(),
        })
    }

    pub(super) fn record(&mut self, path: PathBuf) {
        // Preserve the original maximum of one small initial batch, one
        // medium batch on larger hosts and full-sized batches thereafter.
        let first = self.batch_size.min(512);
        let second = if self.limit >= 4 {
            self.batch_size.min(1024)
        } else {
            self.batch_size
        };
        let capacity = match self.limit {
            0 => 0,
            1 => first,
            n => first + second + (n - 2) * self.batch_size,
        };
        if self.scheduled >= capacity {
            return;
        }
        // Start at the same threshold, then distribute short runs. A single
        // late 1024-file job can otherwise outlive all the compiler work.
        let threshold = if self.scheduled == 0 {
            first
        } else {
            PREOPEN_RUN.min(self.batch_size)
        };
        self.pending.push(path);
        if self.pending.len() < threshold.min(capacity - self.scheduled) {
            return;
        }
        let mut paths = std::mem::take(&mut self.pending);
        while !paths.is_empty() {
            let tail = if paths.len() > PREOPEN_RUN {
                paths.split_off(PREOPEN_RUN)
            } else {
                Vec::new()
            };
            let index = if self.workers.len() < self.limit {
                self.workers.push(PinWorker {
                    root: Arc::from(self.root.as_path()),
                    tail: None,
                });
                self.workers.len() - 1
            } else {
                (self.scheduled / PREOPEN_RUN) % self.workers.len()
            };
            // The overall handle budget above bounds queued paths as well.
            let count = paths.len();
            self.workers[index].push(paths);
            self.scheduled += count;
            paths = tail;
        }
    }

    pub(super) fn finish(mut self) -> PreparedPins {
        let timing = std::env::var_os("WAKE_TIMING")
            .is_some()
            .then(std::time::Instant::now);
        let mut pins = PreparedPins::default();
        pins.files.reserve(self.scheduled);
        for job in self.workers.drain(..) {
            if let Ok(files) = job.finish() {
                pins.files.extend(files);
            }
        }
        if let Some(start) = timing {
            eprintln!(
                "[wake-inputs] preopened={} collect={:.1?}",
                pins.files.len(),
                start.elapsed()
            );
        }
        pins
    }
}

impl Drop for Preopen {
    fn drop(&mut self) {
        // Cancellation and unwinding must not leave a detached filesystem task.
        for worker in self.workers.drain(..) {
            let _ = worker.finish();
        }
    }
}

#[test]
fn preopen_distributes_medium_graphs_without_raising_the_handle_limit() {
    let fixture = tempfile::tempdir().unwrap();
    let root = fixture.path().canonicalize().unwrap();
    let Some(mut opens) = Preopen::new(&root, 8192) else {
        return;
    };
    // Exercise the scheduler without opening real handles or depending on
    // the number of CPUs on this runner. Logical inputs are always skipped.
    opens.limit = 8;
    let logical = root.join(".wake");
    for i in 0..511 {
        opens.record(logical.join(i.to_string()));
    }
    assert!(opens.workers.is_empty());
    for i in 511..2001 {
        opens.record(logical.join(i.to_string()));
    }
    assert_eq!(opens.scheduled, 1920);
    assert_eq!(opens.workers.len(), 8);
    for i in 2001..65536 {
        opens.record(logical.join(i.to_string()));
    }
    assert_eq!(opens.scheduled, 512 + 1024 + 6 * 8192);
    assert_eq!(opens.workers.len(), 8);
    assert!(opens.finish().files.is_empty());
}

pub(super) fn identify_grouped(
    paths: &[ProtectedInput],
    mut lookup: Option<&mut InputBatch>,
) -> Result<Vec<PathIdentity>, WakeError> {
    fn parent(input: &ProtectedInput) -> Option<&std::ffi::OsStr> {
        input.path.parent().map(Path::as_os_str)
    }
    let mut result = Vec::with_capacity(paths.len());
    for group in paths.chunk_by(|a, b| parent(a) == parent(b)) {
        let dense = group.len() >= MIN_GROUP && group[0].absolute().is_some();
        // Pins arrive in read order. A missing pin for the lexically first
        // sibling says nothing about the rest of the directory.
        let directory = (dense && group.iter().any(|input| input.pin.get().is_some()))
            .then(|| Directory::read(group[0].absolute()?.0.parent()?, group.len()))
            .flatten();
        for input in group {
            if let Some(identity) = directory.as_ref().and_then(|dir| dir.verify(input)) {
                result.push(identity);
                continue;
            }
            let identity = input.identify(lookup.as_deref_mut())?;
            if dense
                && identity.distinct_physical.is_none()
                && let Some(file) = &identity.file
            {
                input.pin.get_or_init(|| Pin::new(Arc::clone(file)));
            }
            result.push(identity);
        }
    }
    Ok(result)
}

/// Only the volume and file index belong to the pinned NTFS object for its
/// lifetime. Neither the directory binding nor any mutable status is cached.
pub(super) struct Pin {
    pub(super) file: Arc<Handle>,
    identity: std::sync::OnceLock<(u32, u64)>,
}

impl Pin {
    pub(super) fn new(file: Arc<Handle>) -> Self {
        Self {
            file,
            identity: std::sync::OnceLock::new(),
        }
    }

    fn matches(&self, serial: u32, id: u64) -> bool {
        let handle = self.file.as_raw_handle();
        let key = (serial, id);
        if let Some(identity) = self.identity.get() {
            if *identity != key {
                return false;
            }
            let mut basic = FILE_BASIC_INFO::default();
            // SAFETY: the pin owns the handle and the output matches FileBasicInfo.
            let ok = unsafe {
                GetFileInformationByHandleEx(
                    handle,
                    FileBasicInfo,
                    (&raw mut basic).cast(),
                    size_of::<FILE_BASIC_INFO>() as u32,
                )
            };
            if ok == 0 || basic.FileAttributes & SPECIAL != 0 {
                return false;
            }
        } else {
            #[cfg(test)]
            ID_QUERIES.set(ID_QUERIES.get() + 1);
            let mut info = BY_HANDLE_FILE_INFORMATION::default();
            // SAFETY: the handle remains open and info is a full writable structure.
            if unsafe { GetFileInformationByHandle(handle, &mut info) } == 0 {
                return false;
            }
            let index = u64::from(info.nFileIndexHigh) << 32 | u64::from(info.nFileIndexLow);
            if (info.dwVolumeSerialNumber, index) != key || info.dwFileAttributes & SPECIAL != 0 {
                return false;
            }
            self.identity.get_or_init(|| key);
        }
        #[cfg(test)]
        STATUS_QUERIES.set(STATUS_QUERIES.get() + 1);
        let mut standard = FILE_STANDARD_INFO::default();
        // SAFETY: the output matches FileStandardInfo and the handle is still pinned.
        let ok = unsafe {
            GetFileInformationByHandleEx(
                handle,
                FileStandardInfo,
                (&raw mut standard).cast(),
                size_of::<FILE_STANDARD_INFO>() as u32,
            )
        };
        ok != 0 && standard.DeletePending == 0 && standard.Directory == 0
    }
}

struct Directory<'a> {
    path: &'a Path,
    serial: u32,
    entries: FxHashMap<String, u64>,
}

impl<'a> Directory<'a> {
    fn read(path: &'a Path, group_len: usize) -> Option<Self> {
        let handle = Handle::from_file(
            std::fs::OpenOptions::new()
                .access_mode(FILE_LIST_DIRECTORY | FILE_READ_ATTRIBUTES)
                .custom_flags(FILE_FLAG_BACKUP_SEMANTICS)
                .open(path)
                .ok()?,
        )
        .ok()?;
        LocalDrive::matching(path, &handle)?;
        let mut buffer = [0; 512];
        let dos = final_input_name(&handle, 0, &mut buffer)?;
        let name = path.to_str()?;
        let name = name.strip_prefix(r"\\?\").unwrap_or(name);
        if !dos
            .iter()
            .copied()
            .eq(r"\\?\".encode_utf16().chain(name.encode_utf16()))
        {
            return None;
        }
        let mut serial = 0;
        let mut fs_name = [0u16; 32];
        // SAFETY: the handle is open and the only requested outputs are the serial
        // and a writable file-system name buffer measured in UTF-16 units.
        let ok = unsafe {
            GetVolumeInformationByHandleW(
                handle.as_raw_handle(),
                std::ptr::null_mut(),
                0,
                &mut serial,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                fs_name.as_mut_ptr(),
                fs_name.len() as u32,
            )
        };
        if ok == 0 || !fs_name[..5].iter().copied().eq("NTFS\0".encode_utf16()) {
            return None;
        }
        Some(Self {
            path,
            serial,
            entries: read_entries(&handle, group_len)?,
        })
    }

    fn verify(&self, input: &ProtectedInput) -> Option<PathIdentity> {
        let (path, lexical) = input.absolute()?;
        if path.parent()?.as_os_str() != self.path.as_os_str() {
            return None;
        }
        let id = self.entries.get(path.file_name()?.to_str()?)?;
        let pin = input.pin.get()?;
        if !pin.matches(self.serial, *id) {
            return None;
        }
        Some(PathIdentity {
            lexical: lexical.clone(),
            distinct_physical: None,
            file: Some(Arc::clone(&pin.file)),
        })
    }
}

/// NTFS can return a short page even when more siblings follow. Bound the work
/// for sparse groups. Unlisted names still take the ordinary per-file path.
fn read_entries(handle: &Handle, group_len: usize) -> Option<FxHashMap<String, u64>> {
    let mut entries = FxHashMap::default();
    let mut page = [0u64; 4096];
    for _ in 0..group_len.div_ceil(32).min(16) {
        // SAFETY: FILE_ID_BOTH_DIR_INFO requires 8-byte alignment and a byte count.
        if unsafe {
            GetFileInformationByHandleEx(
                handle.as_raw_handle(),
                FileIdBothDirectoryInfo,
                page.as_mut_ptr().cast(),
                size_of_val(&page) as u32,
            )
        } == 0
        {
            if std::io::Error::last_os_error().raw_os_error() == Some(ERROR_NO_MORE_FILES as i32) {
                break;
            }
            return None;
        }
        append_page(&page, &mut entries)?;
    }
    Some(entries)
}

fn append_page(mut rest: &[u64], entries: &mut FxHashMap<String, u64>) -> Option<()> {
    loop {
        if size_of_val(rest) < size_of::<FILE_ID_BOTH_DIR_INFO>() {
            return None;
        }
        // SAFETY: the page is initialized, the remaining length covers the fixed header,
        // and every advance is in whole u64 units. The fields contain only integers.
        let record = unsafe { &*rest.as_ptr().cast::<FILE_ID_BOTH_DIR_INFO>() };
        let next = record.NextEntryOffset as usize;
        let length = record.FileNameLength as usize;
        let start = offset_of!(FILE_ID_BOTH_DIR_INFO, FileName);
        let end = if next == 0 { size_of_val(rest) } else { next };
        if !end.is_multiple_of(8)
            || end > size_of_val(rest)
            || !length.is_multiple_of(2)
            || length == 0
            || start.checked_add(length)? > end
        {
            return None;
        }
        if record.FileAttributes & SPECIAL == 0 && record.FileId != 0 {
            // SAFETY: the complete UTF-16 name lies inside this entry and the field
            // offset is aligned. Start from the page rather than the one-element array.
            let wide = unsafe {
                std::slice::from_raw_parts(rest.as_ptr().byte_add(start).cast::<u16>(), length / 2)
            };
            if let Ok(name) = String::from_utf16(wide)
                && entries.insert(name, record.FileId as u64).is_some()
            {
                return None;
            }
        }
        if next == 0 {
            return Some(());
        }
        rest = &rest[next / 8..];
    }
}
