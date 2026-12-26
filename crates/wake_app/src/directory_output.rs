//! Under the directory publication lock, install a complete, validated generation.
//! On Windows a private application stage may reserve a generated file name while
//! its immutable bytes remain in memory. A reservation must stay pinned until the
//! commit finishes, must never publish an empty file, and must not bypass backup,
//! ownership validation, collision checks, or the destination's atomic writer.

use super::{
    WakeError, acquire_output_commit_lock, atomic_write, is_output_commit_lock_path,
    metadata_is_link_or_reparse_point, resolve_physical_lock_path, resolve_physical_output_path,
};
use std::borrow::Cow;
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

#[cfg(all(test, windows))]
mod tests;

#[derive(Default)]
pub(super) struct GeneratedFiles<'a> {
    files: BTreeMap<PathBuf, (&'a [u8], std::fs::File)>,
    expected: BTreeSet<PathBuf>,
}

impl<'a> GeneratedFiles<'a> {
    pub(super) fn inventory(&mut self) -> Option<&mut BTreeSet<PathBuf>> {
        (!self.files.is_empty()).then_some(&mut self.expected)
    }

    #[cfg(all(test, windows))]
    pub(super) fn write(&mut self, path: &Path, bytes: &'a [u8]) -> Result<(), WakeError> {
        if self.reserve_chunk(path, bytes) {
            return Ok(());
        }
        atomic_write(path, bytes)
    }

    pub(super) fn reserve_chunk(&mut self, path: &Path, bytes: &'a [u8]) -> bool {
        #[cfg(not(windows))]
        let _ = (path, bytes);
        // Keep the number of live handles bounded even for split applications.
        #[cfg(windows)]
        if self.files.len() < 64
            && !bytes.is_empty()
            && let Some(pin) = reserve(path)
        {
            self.files.insert(path.to_path_buf(), (bytes, pin));
            return true;
        }
        false
    }

    #[cfg(windows)]
    fn validate(&self, staging: &Path, staged: &BTreeSet<PathBuf>) -> Result<(), WakeError> {
        use std::os::windows::fs::OpenOptionsExt;
        use windows_sys::Win32::Storage::FileSystem::FILE_FLAG_OPEN_REPARSE_POINT;

        for (path, (_, pin)) in &self.files {
            let valid = path
                .strip_prefix(staging)
                .is_ok_and(|name| staged.contains(name))
                && std::fs::OpenOptions::new()
                    .read(true)
                    .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
                    .open(path)
                    .ok()
                    .and_then(|current| reservation_id(&current))
                    .is_some_and(|id| Some(id) == reservation_id(pin));
            if !valid {
                return Err(WakeError::new(
                    "WAKE_OUTPUT_COLLISION",
                    "generated output reservation changed before publication",
                )
                .at(path));
            }
        }
        Ok(())
    }
}

#[cfg(windows)]
fn reserve(path: &Path) -> Option<std::fs::File> {
    use std::os::windows::fs::OpenOptionsExt;
    use windows_sys::Win32::Storage::FileSystem::{FILE_FLAG_OPEN_REPARSE_POINT, FILE_SHARE_READ};

    std::fs::create_dir_all(path.parent()?).ok()?;
    let file = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .create_new(true)
        .share_mode(FILE_SHARE_READ)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
        .open(path)
        .ok()?;
    // Fall back to ordinary staging on filesystems without stable file IDs.
    reservation_id(&file)?;
    Some(file)
}

#[cfg(windows)]
fn reservation_id(file: &std::fs::File) -> Option<(u64, [u8; 16])> {
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::Storage::FileSystem::{
        BY_HANDLE_FILE_INFORMATION, FILE_ATTRIBUTE_DIRECTORY, FILE_ATTRIBUTE_REPARSE_POINT,
        FILE_ID_INFO, FileIdInfo, GetFileInformationByHandle, GetFileInformationByHandleEx,
    };

    let mut info = BY_HANDLE_FILE_INFORMATION::default();
    let mut id = FILE_ID_INFO::default();
    // SAFETY: the file owns this handle for both queries. The second buffer and
    // byte count correspond to FileIdInfo (including 128-bit IDs on ReFS).
    let ok = unsafe {
        GetFileInformationByHandle(file.as_raw_handle(), &mut info) != 0
            && GetFileInformationByHandleEx(
                file.as_raw_handle(),
                FileIdInfo,
                (&raw mut id).cast(),
                size_of::<FILE_ID_INFO>() as u32,
            ) != 0
    };
    (ok && info.dwFileAttributes & (FILE_ATTRIBUTE_DIRECTORY | FILE_ATTRIBUTE_REPARSE_POINT) == 0
        && info.nNumberOfLinks == 1
        && info.nFileSizeHigh == 0
        && info.nFileSizeLow == 0)
        .then_some((id.VolumeSerialNumber, id.FileId.Identifier))
}

#[cfg(test)]
pub(super) fn commit_output_tree(staging: &Path, target: &Path) -> Result<(), WakeError> {
    commit_staged_output(staging, target, None, "documentation", ".wake-docs-backup-")
}

pub(crate) fn commit_staged_output(
    staging: &Path,
    target: &Path,
    owned_roots: Option<&[&str]>,
    product: &str,
    backup_prefix: &str,
) -> Result<(), WakeError> {
    commit_staged_output_with(
        staging,
        target,
        owned_roots,
        product,
        backup_prefix,
        || Ok(()),
        None,
    )
}

pub(super) fn commit_staged_output_with(
    staging: &Path,
    target: &Path,
    owned_roots: Option<&[&str]>,
    product: &str,
    backup_prefix: &str,
    revalidate: impl FnOnce() -> Result<(), WakeError>,
    fail_after_installs: Option<usize>,
) -> Result<(), WakeError> {
    commit_with_generated(
        staging,
        target,
        owned_roots,
        product,
        backup_prefix,
        || revalidate().map(|()| GeneratedFiles::default()),
        fail_after_installs,
    )
}

pub(super) fn commit_with_generated<'a>(
    staging: &Path,
    target: &Path,
    owned_roots: Option<&[&str]>,
    product: &str,
    backup_prefix: &str,
    revalidate: impl FnOnce() -> Result<GeneratedFiles<'a>, WakeError>,
    fail_after_installs: Option<usize>,
) -> Result<(), WakeError> {
    let target_identity = resolve_physical_output_path(target)?;
    let output_scopes = resolve_directory_output_scopes(&target_identity, owned_roots)?;
    let commit_lock = acquire_output_commit_lock(product)?;
    let locked_identity = resolve_physical_output_path(target)?;
    if locked_identity != target_identity {
        return Err(WakeError::new(
            "WAKE_OUTPUT_COLLISION",
            "output target identity changed while waiting for its publication lock",
        )
        .at(&locked_identity));
    }
    let locked_scopes = resolve_directory_output_scopes(&locked_identity, owned_roots)?;
    if locked_scopes != output_scopes {
        return Err(WakeError::new(
            "WAKE_OUTPUT_COLLISION",
            "output mutation scope identity changed while waiting for its publication lock",
        )
        .at(&locked_identity));
    }
    validate_directory_output_commit_scope(&locked_scopes, commit_lock.lock_paths(), product)?;
    let generated = revalidate()?;
    commit_staged_output_locked(
        staging,
        generated,
        &locked_identity,
        owned_roots,
        product,
        backup_prefix,
        fail_after_installs,
    )
}

fn resolve_directory_output_scopes(
    target: &Path,
    owned_roots: Option<&[&str]>,
) -> Result<Vec<PathBuf>, WakeError> {
    let mut scopes = owned_roots
        .map(|roots| {
            roots
                .iter()
                .map(|root| resolve_physical_output_path(&target.join(root)))
                .collect::<Result<Vec<_>, _>>()
        })
        .unwrap_or_else(|| Ok(vec![resolve_physical_output_path(target)?]))?;
    if scopes.is_empty() {
        return Err(WakeError::new(
            "WAKE_INTERNAL",
            "directory output commit requires at least one mutation scope",
        ));
    }
    scopes.sort();
    scopes.dedup();
    Ok(scopes)
}

pub(super) fn validate_directory_output_commit_scope(
    scopes: &[PathBuf],
    lock_paths: &[PathBuf],
    product: &str,
) -> Result<(), WakeError> {
    for lock_path in lock_paths {
        let lock_path = resolve_physical_lock_path(lock_path)?;
        for scope in scopes {
            if lock_path.starts_with(scope) || scope.starts_with(&lock_path) {
                return Err(WakeError::new(
                    "WAKE_OUTPUT_COLLISION",
                    format!(
                        "refusing to publish {product} output over a live Wake output-commit lock"
                    ),
                )
                .at(scope));
            }
        }
    }
    Ok(())
}

fn commit_staged_output_locked(
    staging: &Path,
    mut generated: GeneratedFiles<'_>,
    target: &Path,
    owned_roots: Option<&[&str]>,
    product: &str,
    backup_prefix: &str,
    fail_after_installs: Option<usize>,
) -> Result<(), WakeError> {
    #[cfg(all(test, windows))]
    tests::inspect_staging(staging);
    if !staging.is_dir() {
        return Err(WakeError::new(
            "WAKE_IO",
            format!(
                "{product} output prepare failed: staging directory does not exist: {}",
                staging.display()
            ),
        )
        .at(staging));
    }
    let staged_files = collect_scoped_output_files(staging, owned_roots, product, true)?;
    let existing_files = collect_scoped_output_files(target, owned_roots, product, false)?;
    let staged_set = if let Some(expected) = generated.inventory() {
        // A copied reservation would otherwise look like another empty asset.
        // Reuse this inventory as the stale-file filter after comparing names.
        if staged_files.iter().ne(expected.iter()) {
            return Err(WakeError::new(
                "WAKE_OUTPUT_COLLISION",
                "staged application output does not match its generated file list",
            )
            .at(staging));
        }
        std::mem::take(expected)
    } else {
        staged_files.iter().cloned().collect()
    };
    let mut replacements = Vec::new();

    for relative in staged_files {
        let source = staging.join(&relative);
        let destination = target.join(&relative);
        validate_output_file_shape(target, &relative, product)?;
        let bytes = match generated.files.get(&source) {
            Some((bytes, _)) => Cow::Borrowed(*bytes),
            None => Cow::Owned(std::fs::read(&source).map_err(|error| {
                output_commit_error(product, "prepare", "read staged file", &source, error)
            })?),
        };
        if destination.is_file() {
            let current = std::fs::read(&destination).map_err(|error| {
                output_commit_error(
                    product,
                    "prepare",
                    "read existing output file",
                    &destination,
                    error,
                )
            })?;
            if current.as_slice() == bytes.as_ref() {
                continue;
            }
        }
        replacements.push((relative, bytes));
    }
    #[cfg(windows)]
    generated.validate(staging, &staged_set)?;
    let stale = existing_files
        .into_iter()
        .filter(|relative| !staged_set.contains(relative))
        .collect::<Vec<_>>();
    if replacements.is_empty() && stale.is_empty() {
        return Ok(());
    }

    let parent = target.parent().unwrap_or_else(|| Path::new("."));
    std::fs::create_dir_all(parent).map_err(|error| {
        output_commit_error(product, "prepare", "create output parent", parent, error)
    })?;
    let backup = tempfile::Builder::new()
        .prefix(backup_prefix)
        .tempdir_in(parent)
        .map_err(|error| {
            output_commit_error(product, "backup", "create output backup", parent, error)
        })?;
    let mut backup_paths = replacements
        .iter()
        .map(|(relative, _)| relative.clone())
        .chain(stale.iter().cloned())
        .collect::<Vec<_>>();
    backup_paths.sort();
    backup_paths.dedup();
    for relative in backup_paths {
        let current = target.join(&relative);
        if !current.is_file() {
            continue;
        }
        let saved = backup.path().join(&relative);
        let saved_parent = saved.parent().unwrap_or_else(|| backup.path());
        std::fs::create_dir_all(saved_parent).map_err(|error| {
            output_commit_error(
                product,
                "backup",
                "create output backup directory",
                saved_parent,
                error,
            )
        })?;
        std::fs::copy(&current, &saved).map_err(|error| {
            output_commit_error(product, "backup", "back up output file", &current, error)
        })?;
    }

    let mut touched = Vec::new();
    for (installs, (relative, bytes)) in replacements.into_iter().enumerate() {
        let destination = target.join(&relative);
        if fail_after_installs == Some(installs) {
            return Err(rollback_output_tree(
                target,
                backup.path(),
                &touched,
                WakeError::new("WAKE_IO", "injected directory output install failure")
                    .at(&destination),
            ));
        }
        if let Err(error) = atomic_write(&destination, &bytes) {
            return Err(rollback_output_tree(
                target,
                backup.path(),
                &touched,
                WakeError::new(
                    "WAKE_IO",
                    format!(
                        "{product} output install failed while replacing `{}`: {}",
                        destination.display(),
                        error.message
                    ),
                )
                .at(&destination),
            ));
        }
        touched.push(relative);
    }
    for relative in stale {
        let destination = target.join(&relative);
        if let Err(error) = std::fs::remove_file(&destination) {
            return Err(rollback_output_tree(
                target,
                backup.path(),
                &touched,
                output_commit_error(
                    product,
                    "remove",
                    "remove stale output file",
                    &destination,
                    error,
                ),
            ));
        }
        touched.push(relative);
    }
    if let Err(error) = remove_empty_output_directories(target, owned_roots, product) {
        return Err(rollback_output_tree(target, backup.path(), &touched, error));
    }
    Ok(())
}

fn collect_scoped_output_files(
    base: &Path,
    owned_roots: Option<&[&str]>,
    product: &str,
    reject_commit_locks: bool,
) -> Result<Vec<PathBuf>, WakeError> {
    let Some(owned_roots) = owned_roots else {
        return collect_output_tree_files(base, product, reject_commit_locks);
    };
    let mut files = Vec::new();
    for owned in owned_roots {
        let directory = base.join(owned);
        if !directory.exists() {
            continue;
        }
        if !directory.is_dir() {
            return Err(WakeError::new(
                "WAKE_IO",
                format!(
                    "{product} output prepare failed: expected directory `{}`",
                    directory.display()
                ),
            )
            .at(&directory));
        }
        files.extend(
            collect_output_tree_files(&directory, product, reject_commit_locks)?
                .into_iter()
                .map(|relative| PathBuf::from(owned).join(relative)),
        );
    }
    files.sort();
    Ok(files)
}

pub(super) fn collect_output_tree_files(
    base: &Path,
    product: &str,
    reject_commit_locks: bool,
) -> Result<Vec<PathBuf>, WakeError> {
    fn visit(
        base: &Path,
        directory: &Path,
        files: &mut Vec<PathBuf>,
        product: &str,
        reject_commit_locks: bool,
    ) -> Result<(), WakeError> {
        for entry in std::fs::read_dir(directory).map_err(|error| {
            output_commit_error(
                product,
                "prepare",
                "read output directory",
                directory,
                error,
            )
        })? {
            let entry = entry.map_err(|error| {
                output_commit_error(product, "prepare", "read output entry", directory, error)
            })?;
            let path = entry.path();
            let metadata = std::fs::symlink_metadata(&path).map_err(|error| {
                output_commit_error(product, "prepare", "inspect output entry", &path, error)
            })?;
            if is_output_commit_lock_path(&path) {
                if reject_commit_locks {
                    return Err(WakeError::new(
                        "WAKE_OUTPUT_COLLISION",
                        "staged directory output uses Wake's reserved output-commit lock name",
                    )
                    .at(&path));
                }
                if metadata_is_link_or_reparse_point(&metadata) || !metadata.is_file() {
                    return Err(WakeError::new(
                        "WAKE_CONFIG",
                        "invalid Wake output-commit lock metadata",
                    )
                    .at(&path));
                }
                continue;
            }
            if metadata.file_type().is_symlink() {
                return Err(WakeError::new(
                    "WAKE_IO",
                    format!(
                        "{product} output contains a symbolic link, which Wake will not follow: {}",
                        path.display()
                    ),
                )
                .at(&path));
            }
            if metadata.is_dir() {
                visit(base, &path, files, product, reject_commit_locks)?;
            } else if metadata.is_file() {
                files.push(
                    path.strip_prefix(base)
                        .expect("visited output is below its root")
                        .to_path_buf(),
                );
            } else {
                return Err(WakeError::new(
                    "WAKE_IO",
                    format!("unsupported {product} output entry: {}", path.display()),
                )
                .at(&path));
            }
        }
        Ok(())
    }

    if !base.exists() {
        return Ok(Vec::new());
    }
    let metadata = std::fs::symlink_metadata(base).map_err(|error| {
        output_commit_error(product, "prepare", "inspect output root", base, error)
    })?;
    if metadata.file_type().is_symlink() || !metadata.is_dir() {
        return Err(WakeError::new(
            "WAKE_IO",
            format!(
                "{product} output root is not a real directory: {}",
                base.display()
            ),
        )
        .at(base));
    }
    let mut files = Vec::new();
    visit(base, base, &mut files, product, reject_commit_locks)?;
    files.sort();
    Ok(files)
}

fn validate_output_file_shape(
    target: &Path,
    relative: &Path,
    product: &str,
) -> Result<(), WakeError> {
    let destination = target.join(relative);
    if destination.is_dir() {
        return Err(WakeError::new(
            "WAKE_IO",
            format!(
                "{product} output file collides with an existing directory: {}",
                destination.display()
            ),
        )
        .at(&destination));
    }
    let mut ancestor = relative.parent();
    while let Some(path) = ancestor {
        let destination = target.join(path);
        if destination.is_file() {
            return Err(WakeError::new(
                "WAKE_IO",
                format!(
                    "{product} output directory collides with an existing file: {}",
                    destination.display()
                ),
            )
            .at(&destination));
        }
        ancestor = path.parent();
    }
    Ok(())
}

fn remove_empty_output_directories(
    root: &Path,
    owned_roots: Option<&[&str]>,
    product: &str,
) -> Result<(), WakeError> {
    fn collect(
        directory: &Path,
        directories: &mut Vec<PathBuf>,
        product: &str,
    ) -> Result<bool, WakeError> {
        if !directory.is_dir() {
            return Ok(false);
        }
        let mut contains_files = false;
        for entry in std::fs::read_dir(directory).map_err(|error| {
            output_commit_error(
                product,
                "cleanup",
                "read output directory",
                directory,
                error,
            )
        })? {
            let path = entry
                .map_err(|error| {
                    output_commit_error(product, "cleanup", "read output entry", directory, error)
                })?
                .path();
            if path.is_dir() {
                contains_files |= collect(&path, directories, product)?;
            } else {
                contains_files = true;
            }
        }
        if !contains_files {
            directories.push(directory.to_path_buf());
        }
        Ok(contains_files)
    }

    if !root.is_dir() {
        return Ok(());
    }
    let mut directories = Vec::new();
    if let Some(owned_roots) = owned_roots {
        for owned in owned_roots {
            collect(&root.join(owned), &mut directories, product)?;
        }
    } else {
        collect(root, &mut directories, product)?;
        directories.retain(|directory| directory != root);
    }
    directories.sort_by_key(|path| std::cmp::Reverse(path.components().count()));
    for directory in directories {
        match std::fs::remove_dir(&directory) {
            Ok(()) => {}
            Err(error)
                if matches!(
                    error.kind(),
                    std::io::ErrorKind::DirectoryNotEmpty | std::io::ErrorKind::NotFound
                ) => {}
            Err(error) => {
                return Err(output_commit_error(
                    product,
                    "cleanup",
                    "remove empty output directory",
                    &directory,
                    error,
                ));
            }
        }
    }
    Ok(())
}

fn rollback_output_tree(
    target: &Path,
    backup: &Path,
    touched: &[PathBuf],
    primary: WakeError,
) -> WakeError {
    let mut failures = Vec::new();
    for relative in touched.iter().rev() {
        let saved = backup.join(relative);
        let destination = target.join(relative);
        let result = if saved.is_file() {
            std::fs::read(&saved)
                .map_err(|error| error.to_string())
                .and_then(|bytes| atomic_write(&destination, &bytes).map_err(|error| error.message))
        } else if destination.exists() {
            std::fs::remove_file(&destination).map_err(|error| error.to_string())
        } else {
            Ok(())
        };
        if let Err(error) = result {
            failures.push(format!("{}: {error}", destination.display()));
        }
    }
    if failures.is_empty() {
        primary
    } else {
        WakeError::new(
            primary.code,
            format!(
                "{}; rollback also failed for {}",
                primary.message,
                failures.join(", ")
            ),
        )
        .at(Path::new(primary.path.as_deref().unwrap_or(".")))
    }
}

fn output_commit_error(
    product: &str,
    phase: &str,
    operation: &str,
    path: &Path,
    error: std::io::Error,
) -> WakeError {
    WakeError::new(
        "WAKE_IO",
        format!(
            "{product} output {phase} failed while attempting to {operation} `{}`: {error}",
            path.display()
        ),
    )
    .at(path)
}
