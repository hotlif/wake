//! 文件系统抽象：编译核心只依赖 [`FileSystem`] trait，测试用内存 FS，生产用 OS FS（DESIGN §3.3）。
//!
//! 第一版是同步阻塞接口——编译负载下顺序读很快，不值得把 async 引入编译核心
//! （DESIGN §5.2）。dev server 的网络层才用 tokio。

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use crate::index::AppendIndex;
use arc_swap::ArcSwap;

/// 抽象文件系统。`Send + Sync` 以便在工作窃取执行器的多线程间共享（`Arc<dyn FileSystem>`）。
pub trait FileSystem: Send + Sync {
    /// Resolve one stable path identity in this filesystem's logical namespace.
    ///
    /// Virtual and projected implementations must not leak or consult a shadowed physical path.
    fn canonicalize(&self, path: &Path) -> io::Result<PathBuf>;

    /// 读文件为 UTF-8 字符串。
    fn read_to_string(&self, path: &Path) -> io::Result<String>;

    /// Read immutable UTF-8 source. Respect overlays and virtual paths by default.
    fn read_source(&self, path: &Path) -> io::Result<Arc<str>> {
        self.read_to_string(path).map(Arc::from)
    }

    /// 读文件为字节。
    fn read(&self, path: &Path) -> io::Result<Vec<u8>>;

    /// 路径是否存在。
    fn exists(&self, path: &Path) -> bool;

    /// 是否是文件。
    fn is_file(&self, path: &Path) -> bool;

    /// 是否是目录。
    fn is_dir(&self, path: &Path) -> bool;

    /// 列目录直接子项（resolver 的目录级批量 listing 缓存基础，DESIGN §5.1）。
    fn read_dir(&self, path: &Path) -> io::Result<Vec<PathBuf>>;
}

/// A validated, normalized path relative to an owned projection root.
///
/// Unlike [`normalize`], construction is intentionally strict: absolute paths, empty paths,
/// prefixes, roots, and explicit `.` or `..` components are rejected instead of rewritten.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct ProjectedRelativePath(PathBuf);

impl ProjectedRelativePath {
    pub fn new(path: impl AsRef<Path>) -> Result<Self, OwnedFileTreeError> {
        let path = path.as_ref();
        if path.as_os_str().is_empty() || contains_explicit_dot_component(path) {
            return Err(OwnedFileTreeError::InvalidRelativePath {
                path: path.to_path_buf(),
            });
        }

        let mut normalized = PathBuf::new();
        for component in path.components() {
            match component {
                std::path::Component::Normal(name) => normalized.push(name),
                _ => {
                    return Err(OwnedFileTreeError::InvalidRelativePath {
                        path: path.to_path_buf(),
                    });
                }
            }
        }
        if normalized.as_os_str().is_empty() {
            return Err(OwnedFileTreeError::InvalidRelativePath {
                path: path.to_path_buf(),
            });
        }
        Ok(Self(normalized))
    }

    pub fn as_path(&self) -> &Path {
        &self.0
    }

    pub fn into_path_buf(self) -> PathBuf {
        self.0
    }
}

impl AsRef<Path> for ProjectedRelativePath {
    fn as_ref(&self) -> &Path {
        self.as_path()
    }
}

impl TryFrom<PathBuf> for ProjectedRelativePath {
    type Error = OwnedFileTreeError;

    fn try_from(path: PathBuf) -> Result<Self, Self::Error> {
        Self::new(path)
    }
}

impl TryFrom<&Path> for ProjectedRelativePath {
    type Error = OwnedFileTreeError;

    fn try_from(path: &Path) -> Result<Self, Self::Error> {
        Self::new(path)
    }
}

impl fmt::Display for ProjectedRelativePath {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.display().fmt(formatter)
    }
}

/// Validation failures raised before an immutable owned file tree is sealed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OwnedFileTreeError {
    InvalidRelativePath {
        path: PathBuf,
    },
    InvalidLogicalRoot {
        path: PathBuf,
    },
    DuplicatePath {
        path: PathBuf,
    },
    CaseEquivalentPath {
        existing: PathBuf,
        candidate: PathBuf,
    },
    FileDirectoryConflict {
        file: PathBuf,
        descendant: PathBuf,
    },
}

impl fmt::Display for OwnedFileTreeError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidRelativePath { path } => write!(
                formatter,
                "owned file path must contain only normal relative components: {}",
                path.display()
            ),
            Self::InvalidLogicalRoot { path } => write!(
                formatter,
                "owned overlay root must be a non-root path without dot components: {}",
                path.display()
            ),
            Self::DuplicatePath { path } => {
                write!(formatter, "duplicate owned file path: {}", path.display())
            }
            Self::CaseEquivalentPath {
                existing,
                candidate,
            } => write!(
                formatter,
                "case-equivalent owned paths are not allowed: {} and {}",
                existing.display(),
                candidate.display()
            ),
            Self::FileDirectoryConflict { file, descendant } => write!(
                formatter,
                "owned path is both a file and a directory: {} conflicts with {}",
                file.display(),
                descendant.display()
            ),
        }
    }
}

impl std::error::Error for OwnedFileTreeError {}

/// Single-use builder for an immutable set of owned virtual files.
///
/// The builder is deliberately not [`Clone`]. Call [`Self::seal`] exactly once to transfer every
/// byte into a cloneable [`OwnedFileTree`].
#[derive(Debug, Default)]
pub struct OwnedFileTreeBuilder {
    files: BTreeMap<ProjectedRelativePath, Arc<[u8]>>,
}

impl OwnedFileTreeBuilder {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn insert(
        &mut self,
        path: ProjectedRelativePath,
        contents: impl Into<Arc<[u8]>>,
    ) -> Result<(), OwnedFileTreeError> {
        for existing in self.files.keys() {
            if paths_equal_platform(existing.as_path(), path.as_path()) {
                return if existing == &path {
                    Err(OwnedFileTreeError::DuplicatePath {
                        path: path.into_path_buf(),
                    })
                } else {
                    Err(OwnedFileTreeError::CaseEquivalentPath {
                        existing: existing.as_path().to_path_buf(),
                        candidate: path.into_path_buf(),
                    })
                };
            }

            if path_starts_with_platform(path.as_path(), existing.as_path()) {
                return Err(OwnedFileTreeError::FileDirectoryConflict {
                    file: existing.as_path().to_path_buf(),
                    descendant: path.into_path_buf(),
                });
            }
            if path_starts_with_platform(existing.as_path(), path.as_path()) {
                return Err(OwnedFileTreeError::FileDirectoryConflict {
                    file: path.into_path_buf(),
                    descendant: existing.as_path().to_path_buf(),
                });
            }

            if path_has_case_equivalent_spelling_conflict(existing.as_path(), path.as_path()) {
                return Err(OwnedFileTreeError::CaseEquivalentPath {
                    existing: existing.as_path().to_path_buf(),
                    candidate: path.into_path_buf(),
                });
            }
        }

        self.files.insert(path, contents.into());
        Ok(())
    }

    pub fn seal(self) -> OwnedFileTree {
        OwnedFileTree {
            files: Arc::new(self.files),
        }
    }
}

/// Immutable, cloneable inventory of bytes owned by a logical generated-input tree.
#[derive(Debug, Clone)]
pub struct OwnedFileTree {
    files: Arc<BTreeMap<ProjectedRelativePath, Arc<[u8]>>>,
}

impl OwnedFileTree {
    pub fn len(&self) -> usize {
        self.files.len()
    }

    pub fn is_empty(&self) -> bool {
        self.files.is_empty()
    }

    pub fn get(&self, path: &ProjectedRelativePath) -> Option<&[u8]> {
        self.find_file(path.as_path()).map(AsRef::as_ref)
    }

    /// Returns the immutable shared allocation for zero-copy composition into another owner.
    pub fn get_shared(&self, path: &ProjectedRelativePath) -> Option<&Arc<[u8]>> {
        self.find_file(path.as_path())
    }

    /// Returns paths in a stable, insertion-order-independent order.
    pub fn inventory(&self) -> impl ExactSizeIterator<Item = &ProjectedRelativePath> {
        self.files.keys()
    }

    /// Returns paths and immutable shared allocations in stable path order.
    pub fn iter(&self) -> impl ExactSizeIterator<Item = (&ProjectedRelativePath, &Arc<[u8]>)> {
        self.files.iter()
    }

    fn find_file(&self, path: &Path) -> Option<&Arc<[u8]>> {
        self.files
            .iter()
            .find(|(candidate, _)| paths_equal_platform(candidate.as_path(), path))
            .map(|(_, contents)| contents)
    }

    fn is_dir(&self, path: &Path) -> bool {
        self.find_file(path).is_none()
            && self.files.keys().any(|candidate| {
                candidate.as_path().components().count() > path.components().count()
                    && path_starts_with_platform(candidate.as_path(), path)
            })
    }

    fn has_file_ancestor(&self, path: &Path) -> bool {
        self.files.keys().any(|candidate| {
            candidate.as_path().components().count() < path.components().count()
                && path_starts_with_platform(path, candidate.as_path())
        })
    }

    fn read_dir(
        &self,
        path: &Path,
        logical_root: &Path,
        requested_path: &Path,
    ) -> io::Result<Vec<PathBuf>> {
        if self.find_file(path).is_some() || self.has_file_ancestor(path) {
            return Err(path_error(io::ErrorKind::NotADirectory, requested_path));
        }

        let depth = path.components().count();
        let children = self
            .files
            .keys()
            .filter(|candidate| {
                candidate.as_path().components().count() > depth
                    && path_starts_with_platform(candidate.as_path(), path)
            })
            .map(|candidate| {
                let relative = candidate
                    .as_path()
                    .components()
                    .take(depth + 1)
                    .map(|component| component.as_os_str())
                    .collect::<PathBuf>();
                logical_root.join(relative)
            })
            .collect::<BTreeSet<_>>();

        if children.is_empty() {
            Err(path_error(io::ErrorKind::NotFound, requested_path))
        } else {
            Ok(children.into_iter().collect())
        }
    }
}

/// A filesystem overlay that exclusively owns one immutable logical subtree.
///
/// Paths below `logical_root` are answered only from `tree`; undeclared files never fall through
/// to `base`. Outside that subtree the base filesystem keeps its original semantics.
#[derive(Clone)]
pub struct OwnedOverlayFileSystem {
    base: Arc<dyn FileSystem>,
    logical_root: PathBuf,
    tree: OwnedFileTree,
}

impl OwnedOverlayFileSystem {
    pub fn try_new(
        base: Arc<dyn FileSystem>,
        logical_root: impl Into<PathBuf>,
        tree: OwnedFileTree,
    ) -> Result<Self, OwnedFileTreeError> {
        let logical_root = logical_root.into();
        if !valid_logical_root(&logical_root) {
            return Err(OwnedFileTreeError::InvalidLogicalRoot { path: logical_root });
        }
        Ok(Self {
            base,
            logical_root: normalize(&logical_root),
            tree,
        })
    }

    pub fn logical_root(&self) -> &Path {
        &self.logical_root
    }

    pub fn tree(&self) -> &OwnedFileTree {
        &self.tree
    }

    fn owned_relative(&self, path: &Path) -> Option<PathBuf> {
        strip_prefix_platform(path, &self.logical_root)
    }

    fn synthetic_child(&self, path: &Path) -> Option<PathBuf> {
        if path.is_absolute() != self.logical_root.is_absolute()
            || paths_equal_platform(path, &self.logical_root)
            || !path_starts_with_platform(&self.logical_root, path)
        {
            return None;
        }
        Some(
            self.logical_root
                .components()
                .take(path.components().count() + 1)
                .map(|component| component.as_os_str())
                .collect(),
        )
    }

    fn read_owned(&self, path: &Path, relative: &Path) -> io::Result<Vec<u8>> {
        if let Some(contents) = self.tree.find_file(relative) {
            return Ok(contents.to_vec());
        }
        if self.tree.is_dir(relative) {
            Err(path_error(io::ErrorKind::IsADirectory, path))
        } else if self.tree.has_file_ancestor(relative) {
            Err(path_error(io::ErrorKind::NotADirectory, path))
        } else {
            Err(path_error(io::ErrorKind::NotFound, path))
        }
    }
}

impl FileSystem for OwnedOverlayFileSystem {
    fn canonicalize(&self, path: &Path) -> io::Result<PathBuf> {
        let normalized = normalize(path);
        if let Some(relative) = self.owned_relative(&normalized) {
            if self.tree.find_file(&relative).is_some() || self.tree.is_dir(&relative) {
                return Ok(normalized);
            }
            return Err(path_error(
                if self.tree.has_file_ancestor(&relative) {
                    io::ErrorKind::NotADirectory
                } else {
                    io::ErrorKind::NotFound
                },
                path,
            ));
        }

        match self.base.canonicalize(path) {
            Err(error)
                if error.kind() == io::ErrorKind::NotFound
                    && self
                        .synthetic_child(&normalized)
                        .is_some_and(|_| !self.tree.is_empty()) =>
            {
                Ok(normalized)
            }
            result => result,
        }
    }

    fn read_to_string(&self, path: &Path) -> io::Result<String> {
        let normalized = normalize(path);
        let Some(relative) = self.owned_relative(&normalized) else {
            return self.base.read_to_string(path);
        };
        let bytes = self.read_owned(path, &relative)?;
        String::from_utf8(bytes).map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))
    }

    fn read_source(&self, path: &Path) -> io::Result<Arc<str>> {
        let normalized = normalize(path);
        let Some(relative) = self.owned_relative(&normalized) else {
            return self.base.read_source(path);
        };
        if let Some(bytes) = self.tree.find_file(&relative) {
            return std::str::from_utf8(bytes)
                .map(Arc::from)
                .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e));
        }
        self.read_to_string(path).map(Arc::from)
    }

    fn read(&self, path: &Path) -> io::Result<Vec<u8>> {
        let normalized = normalize(path);
        match self.owned_relative(&normalized) {
            Some(relative) => self.read_owned(path, &relative),
            None => self.base.read(path),
        }
    }

    fn exists(&self, path: &Path) -> bool {
        let normalized = normalize(path);
        if let Some(relative) = self.owned_relative(&normalized) {
            return self.tree.find_file(&relative).is_some() || self.tree.is_dir(&relative);
        }
        self.synthetic_child(&normalized)
            .is_some_and(|_| !self.tree.is_empty())
            || self.base.exists(path)
    }

    fn is_file(&self, path: &Path) -> bool {
        let normalized = normalize(path);
        if let Some(relative) = self.owned_relative(&normalized) {
            return self.tree.find_file(&relative).is_some();
        }
        self.base.is_file(path)
    }

    fn is_dir(&self, path: &Path) -> bool {
        let normalized = normalize(path);
        if let Some(relative) = self.owned_relative(&normalized) {
            return self.tree.is_dir(&relative);
        }
        if self
            .synthetic_child(&normalized)
            .is_some_and(|_| !self.tree.is_empty())
        {
            !self.base.is_file(path)
        } else {
            self.base.is_dir(path)
        }
    }

    fn read_dir(&self, path: &Path) -> io::Result<Vec<PathBuf>> {
        let normalized = normalize(path);
        if let Some(relative) = self.owned_relative(&normalized) {
            return self.tree.read_dir(&relative, &self.logical_root, path);
        }

        let Some(synthetic_child) = self.synthetic_child(&normalized) else {
            return self.base.read_dir(path);
        };
        let mut children = match self.base.read_dir(path) {
            Ok(children) => children,
            Err(error) if error.kind() == io::ErrorKind::NotFound && !self.tree.is_empty() => {
                Vec::new()
            }
            Err(error) => return Err(error),
        };
        children.retain(|child| !paths_equal_platform(&normalize(child), &synthetic_child));
        if !self.tree.is_empty() {
            children.push(synthetic_child);
        }
        children.sort();
        children.dedup();
        Ok(children)
    }
}

fn path_error(kind: io::ErrorKind, path: &Path) -> io::Error {
    io::Error::new(kind, format!("{}", path.display()))
}

fn valid_logical_root(path: &Path) -> bool {
    if path.as_os_str().is_empty() || contains_explicit_dot_component(path) {
        return false;
    }
    let mut saw_normal = false;
    let mut saw_prefix = false;
    for component in path.components() {
        match component {
            std::path::Component::Normal(_) => saw_normal = true,
            std::path::Component::Prefix(_) => saw_prefix = true,
            std::path::Component::RootDir => {}
            std::path::Component::CurDir | std::path::Component::ParentDir => return false,
        }
    }
    saw_normal && (!saw_prefix || path.is_absolute()) && (!path.has_root() || path.is_absolute())
}

fn contains_explicit_dot_component(path: &Path) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::ffi::OsStrExt;

        path.as_os_str()
            .as_bytes()
            .split(|byte| *byte == b'/')
            .any(|component| component == b"." || component == b"..")
    }
    #[cfg(windows)]
    {
        use std::os::windows::ffi::OsStrExt;

        let path = path.as_os_str().encode_wide().collect::<Vec<_>>();
        path.split(|unit| *unit == u16::from(b'/') || *unit == u16::from(b'\\'))
            .any(|component| {
                component == [u16::from(b'.')] || component == [u16::from(b'.'), u16::from(b'.')]
            })
    }
    #[cfg(not(any(unix, windows)))]
    {
        path.components().any(|component| {
            matches!(
                component,
                std::path::Component::CurDir | std::path::Component::ParentDir
            )
        })
    }
}

fn path_has_case_equivalent_spelling_conflict(left: &Path, right: &Path) -> bool {
    #[cfg(not(windows))]
    {
        let _ = (left, right);
        false
    }
    #[cfg(windows)]
    {
        for (left, right) in left.components().zip(right.components()) {
            let left = left.as_os_str().to_string_lossy();
            let right = right.as_os_str().to_string_lossy();
            if !left.eq_ignore_ascii_case(&right) {
                return false;
            }
            if left != right {
                return true;
            }
        }
        false
    }
}

/// Presents a caller-owned physical generation tree at a stable logical path.
///
/// Build identities must not contain random staging-directory names. The resolver therefore sees
/// `logical_root`, while reads are projected to `physical_root`. Directory listings are mapped
/// back to logical children so an absolute physical path never escapes into module identity.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileSystemProjection {
    pub logical_root: PathBuf,
    pub physical_root: PathBuf,
    kind: FileSystemProjectionKind,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum FileSystemProjectionKind {
    ExactFile,
    Tree,
}

fn join_projection_relative(root: &Path, relative: &Path) -> PathBuf {
    if relative.as_os_str().is_empty() {
        root.to_path_buf()
    } else {
        root.join(relative)
    }
}

impl FileSystemProjection {
    pub fn exact_file(logical: impl Into<PathBuf>, physical: impl Into<PathBuf>) -> Self {
        Self::with_kind(logical, physical, FileSystemProjectionKind::ExactFile)
    }

    pub fn tree(logical: impl Into<PathBuf>, physical: impl Into<PathBuf>) -> Self {
        Self::with_kind(logical, physical, FileSystemProjectionKind::Tree)
    }

    fn with_kind(
        logical_root: impl Into<PathBuf>,
        physical_root: impl Into<PathBuf>,
        kind: FileSystemProjectionKind,
    ) -> Self {
        Self {
            logical_root: normalize(&logical_root.into()),
            physical_root: normalize(&physical_root.into()),
            kind,
        }
    }

    fn contains_logical(&self, path: &Path) -> bool {
        match self.kind {
            FileSystemProjectionKind::ExactFile => paths_equal_platform(path, &self.logical_root),
            FileSystemProjectionKind::Tree => path_starts_with_platform(path, &self.logical_root),
        }
    }

    fn contains_physical(&self, path: &Path) -> bool {
        match self.kind {
            FileSystemProjectionKind::ExactFile => paths_equal_platform(path, &self.physical_root),
            FileSystemProjectionKind::Tree => path_starts_with_platform(path, &self.physical_root),
        }
    }

    pub fn to_physical(&self, path: &Path) -> PathBuf {
        let path = normalize(path);
        self.contains_logical(&path)
            .then(|| strip_prefix_platform(&path, &self.logical_root).expect("checked projection"))
            .map(|relative| join_projection_relative(&self.physical_root, &relative))
            .unwrap_or(path)
    }

    pub fn to_logical(&self, path: &Path) -> PathBuf {
        let path = normalize(path);
        self.contains_physical(&path)
            .then(|| strip_prefix_platform(&path, &self.physical_root).expect("checked projection"))
            .map(|relative| join_projection_relative(&self.logical_root, &relative))
            .unwrap_or(path)
    }
}

#[derive(Clone)]
pub struct ProjectedFileSystem {
    inner: Arc<dyn FileSystem>,
    projections: Vec<FileSystemProjection>,
    hidden_trees: Vec<(PathBuf, PathBuf)>,
    _lifetime_guard: Option<Arc<dyn Send + Sync>>,
}

impl ProjectedFileSystem {
    pub fn try_new(
        inner: Arc<dyn FileSystem>,
        projections: impl IntoIterator<Item = FileSystemProjection>,
    ) -> io::Result<Self> {
        let mut projections = projections.into_iter().collect::<Vec<_>>();
        projections.sort_by_key(|projection| {
            std::cmp::Reverse(projection.logical_root.components().count())
        });
        for (index, projection) in projections.iter().enumerate() {
            for other in &projections[index + 1..] {
                if paths_equal_platform(&projection.logical_root, &other.logical_root)
                    || path_starts_with_platform(&projection.logical_root, &other.logical_root)
                    || path_starts_with_platform(&other.logical_root, &projection.logical_root)
                {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidInput,
                        "overlapping logical filesystem projections",
                    ));
                }
                if paths_equal_platform(&projection.physical_root, &other.physical_root)
                    || path_starts_with_platform(&projection.physical_root, &other.physical_root)
                    || path_starts_with_platform(&other.physical_root, &projection.physical_root)
                {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidInput,
                        "overlapping physical filesystem projections",
                    ));
                }
            }
        }
        Ok(Self {
            inner,
            projections,
            hidden_trees: Vec::new(),
            _lifetime_guard: None,
        })
    }

    /// Keep the owner of projected physical paths alive for every clone of this filesystem.
    pub fn with_lifetime_guard(mut self, guard: Arc<dyn Send + Sync>) -> Self {
        self._lifetime_guard = Some(guard);
        self
    }

    /// Hide an internal physical namespace from unprojected logical reads and listings.
    pub fn with_hidden_tree(mut self, path: impl Into<PathBuf>) -> Self {
        let declared = normalize(&path.into());
        let resolved = resolve_existing_prefix(&declared);
        self.hidden_trees.push((declared, resolved));
        self.hidden_trees.sort();
        self.hidden_trees.dedup();
        self
    }

    fn is_hidden(&self, path: &Path) -> bool {
        let path = normalize(path);
        let resolved = resolve_existing_prefix(&path);
        self.hidden_trees.iter().any(|(declared, physical)| {
            path_starts_with_platform(&path, declared)
                || path_starts_with_platform(&resolved, physical)
        })
    }

    fn hidden_listing_entry(&self, path: &Path) -> bool {
        let path = normalize(path);
        let resolved = resolve_existing_prefix(&path);
        self.hidden_trees.iter().any(|(declared, physical)| {
            path_starts_with_platform(&path, declared)
                || path_starts_with_platform(&resolved, physical)
        })
    }

    fn hidden_error(path: &Path) -> io::Error {
        io::Error::new(io::ErrorKind::NotFound, format!("{}", path.display()))
    }

    fn projected(&self, path: &Path) -> Option<(&FileSystemProjection, PathBuf)> {
        let path = normalize(path);
        self.projections.iter().find_map(|projection| {
            projection
                .contains_logical(&path)
                .then(|| strip_prefix_platform(&path, &projection.logical_root))
                .flatten()
                .map(|relative| {
                    (
                        projection,
                        join_projection_relative(&projection.physical_root, &relative),
                    )
                })
        })
    }

    fn projection_children(&self, path: &Path) -> Vec<PathBuf> {
        let path = normalize(path);
        let mut children = self
            .projections
            .iter()
            .filter(|projection| self.inner.exists(&projection.physical_root))
            .filter_map(|projection| {
                let relative = strip_prefix_platform(&projection.logical_root, &path)?;
                let first = relative.components().next()?;
                Some(path.join(first.as_os_str()))
            })
            .collect::<Vec<_>>();
        children.sort();
        children.dedup();
        children
    }
}

/// Resolve an existing path to its physical identity. For a missing path, resolve its nearest
/// existing ancestor and append the untouched missing suffix.
pub fn resolve_existing_prefix(path: &Path) -> PathBuf {
    if let Ok(path) = path.canonicalize() {
        return normalize(&path);
    }
    let mut ancestor = path;
    let mut suffix = Vec::new();
    while !ancestor.exists() {
        let Some(name) = ancestor.file_name() else {
            return normalize(path);
        };
        suffix.push(name.to_os_string());
        let Some(parent) = ancestor.parent() else {
            return normalize(path);
        };
        ancestor = parent;
    }
    let mut resolved = ancestor
        .canonicalize()
        .map(|path| normalize(&path))
        .unwrap_or_else(|_| normalize(ancestor));
    for name in suffix.iter().rev() {
        resolved.push(name);
    }
    resolved
}

fn path_starts_with_platform(path: &Path, root: &Path) -> bool {
    #[cfg(not(windows))]
    {
        path.starts_with(root)
    }
    #[cfg(windows)]
    {
        let mut path = path.components();
        for root_component in root.components() {
            let Some(path_component) = path.next() else {
                return false;
            };
            if !path_component
                .as_os_str()
                .to_string_lossy()
                .eq_ignore_ascii_case(&root_component.as_os_str().to_string_lossy())
            {
                return false;
            }
        }
        true
    }
}

fn paths_equal_platform(left: &Path, right: &Path) -> bool {
    left.components().count() == right.components().count()
        && path_starts_with_platform(left, right)
}

fn strip_prefix_platform(path: &Path, root: &Path) -> Option<PathBuf> {
    if !path_starts_with_platform(path, root) {
        return None;
    }
    Some(
        path.components()
            .skip(root.components().count())
            .map(|component| component.as_os_str())
            .collect(),
    )
}

impl FileSystem for ProjectedFileSystem {
    fn canonicalize(&self, path: &Path) -> io::Result<PathBuf> {
        let normalized = normalize(path);
        if let Some((_, physical)) = self.projected(&normalized) {
            self.inner.canonicalize(&physical)?;
            return Ok(normalized);
        }
        if self.is_hidden(path) {
            return Err(Self::hidden_error(path));
        }

        match self.inner.canonicalize(path) {
            Err(error)
                if error.kind() == io::ErrorKind::NotFound
                    && !self.projection_children(&normalized).is_empty() =>
            {
                Ok(normalized)
            }
            result => result,
        }
    }

    fn read_to_string(&self, path: &Path) -> io::Result<String> {
        if let Some((_, physical)) = self.projected(path) {
            self.inner.read_to_string(&physical)
        } else if self.is_hidden(path) {
            Err(Self::hidden_error(path))
        } else {
            self.inner.read_to_string(path)
        }
    }

    fn read_source(&self, path: &Path) -> io::Result<Arc<str>> {
        if let Some((_, physical)) = self.projected(path) {
            self.inner.read_source(&physical)
        } else if self.is_hidden(path) {
            Err(Self::hidden_error(path))
        } else {
            self.inner.read_source(path)
        }
    }

    fn read(&self, path: &Path) -> io::Result<Vec<u8>> {
        if let Some((_, physical)) = self.projected(path) {
            self.inner.read(&physical)
        } else if self.is_hidden(path) {
            Err(Self::hidden_error(path))
        } else {
            self.inner.read(path)
        }
    }

    fn exists(&self, path: &Path) -> bool {
        self.projected(path)
            .map(|(_, path)| self.inner.exists(&path))
            .unwrap_or_else(|| {
                let children = self.projection_children(path);
                !children.is_empty() || (!self.is_hidden(path) && self.inner.exists(path))
            })
    }

    fn is_file(&self, path: &Path) -> bool {
        self.projected(path)
            .map(|(_, path)| self.inner.is_file(&path))
            .unwrap_or_else(|| !self.is_hidden(path) && self.inner.is_file(path))
    }

    fn is_dir(&self, path: &Path) -> bool {
        self.projected(path)
            .map(|(_, path)| self.inner.is_dir(&path))
            .unwrap_or_else(|| {
                let children = self.projection_children(path);
                !self.inner.is_file(path)
                    && (!children.is_empty() || (!self.is_hidden(path) && self.inner.is_dir(path)))
            })
    }

    fn read_dir(&self, path: &Path) -> io::Result<Vec<PathBuf>> {
        if let Some((projection, physical)) = self.projected(path) {
            return self.inner.read_dir(&physical).map(|paths| {
                let mut paths = paths
                    .into_iter()
                    .map(|path| {
                        let path = normalize(&path);
                        if !path
                            .parent()
                            .is_some_and(|parent| paths_equal_platform(parent, &physical))
                        {
                            return Err(io::Error::new(
                                io::ErrorKind::InvalidData,
                                "projected filesystem returned a non-child directory entry",
                            ));
                        }
                        Ok(projection.to_logical(&path))
                    })
                    .collect::<io::Result<Vec<_>>>()?;
                paths.sort();
                paths.dedup();
                Ok(paths)
            })?;
        }
        if self.is_hidden(path) {
            let children = self.projection_children(path);
            return if children.is_empty() {
                Err(Self::hidden_error(path))
            } else {
                Ok(children)
            };
        }
        let mut paths = match self.inner.read_dir(path) {
            Ok(paths) => paths,
            Err(error)
                if error.kind() == io::ErrorKind::NotFound
                    && !self.projection_children(path).is_empty() =>
            {
                Vec::new()
            }
            Err(error) => return Err(error),
        };
        paths.retain(|path| !self.hidden_listing_entry(path));
        paths.extend(self.projection_children(path));
        paths.sort();
        paths.dedup();
        Ok(paths)
    }
}

/// 真实操作系统文件系统。
#[derive(Debug, Default, Clone, Copy)]
pub struct OsFileSystem;

// Reuse a small worker-local buffer. A large source spills once and never
// raises the next build's retained capacity. Avoid stat on small files.
fn read_utf8_source(mut reader: impl io::Read, scratch: &mut Vec<u8>) -> io::Result<Arc<str>> {
    let decode = |bytes: &[u8]| {
        std::str::from_utf8(bytes)
            .map(Arc::from)
            .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))
    };
    let mut used = 0;
    // One byte beyond each threshold lets an exact-size read observe EOF
    // without promotion. Readers of small files keep only the first tier.
    const SMALL: usize = 8192 + 1;
    const LIMIT: usize = 32768 + 1;
    loop {
        if used == scratch.len() {
            if used == LIMIT {
                break;
            }
            scratch.resize(if used == 0 { SMALL } else { LIMIT }, 0);
        }
        match reader.read(&mut scratch[used..]) {
            Ok(0) => return decode(&scratch[..used]),
            Ok(n) => used += n,
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(e),
        }
    }
    let mut bytes = scratch.to_vec();
    reader.read_to_end(&mut bytes)?;
    decode(&bytes)
}

#[cfg(test)]
#[test]
fn source_reads_handle_short_reads_spills_and_reuse() {
    struct Short(bool, &'static [u8]);
    impl io::Read for Short {
        fn read(&mut self, dst: &mut [u8]) -> io::Result<usize> {
            if std::mem::take(&mut self.0) {
                return Err(io::ErrorKind::Interrupted.into());
            }
            let n = dst.len().min(2);
            self.1.read(&mut dst[..n])
        }
    }
    let mut buf = Vec::new();
    for text in ["abc中文", "abcd", "abc", ""] {
        assert_eq!(
            &*read_utf8_source(Short(true, text.as_bytes()), &mut buf).unwrap(),
            text
        );
    }
    assert_eq!(buf.len(), 8193);
    for size in [8192, 8193, 32768, 32769] {
        let text = "a".repeat(size);
        assert_eq!(&*read_utf8_source(text.as_bytes(), &mut buf).unwrap(), text);
        assert_eq!(buf.len(), if size <= 8192 { 8193 } else { 32769 });
        let split = format!("{}界", "x".repeat(size - 1));
        assert_eq!(
            &*read_utf8_source(split.as_bytes(), &mut buf).unwrap(),
            split
        );
    }
    let mut invalid = vec![b'x'; 33000];
    invalid.push(0xff);
    assert_eq!(
        read_utf8_source(invalid.as_slice(), &mut buf)
            .unwrap_err()
            .kind(),
        io::ErrorKind::InvalidData
    );
    for bad in [&b"ab\xff"[..], &b"abcd\xff"[..]] {
        assert_eq!(
            read_utf8_source(bad, &mut buf).unwrap_err().kind(),
            io::ErrorKind::InvalidData
        );
    }
}

#[cfg(target_os = "linux")]
fn retry_without_noatime(error: rustix::io::Errno) -> bool {
    use rustix::io::Errno;
    matches!(error, Errno::PERM | Errno::INVAL | Errno::OPNOTSUPP)
}

// Source scans never need access timestamps. Non-owners and filesystems
// without O_NOATIME must still be able to read the same files.
#[cfg(target_os = "linux")]
fn open_source(path: &Path) -> io::Result<std::fs::File> {
    use rustix::fs::{Mode, OFlags, open};
    let flags = OFlags::RDONLY | OFlags::CLOEXEC | OFlags::NOATIME;
    match open(path, flags, Mode::empty()) {
        Ok(fd) => Ok(fd.into()),
        Err(e) if retry_without_noatime(e) => std::fs::File::open(path),
        Err(e) => Err(e.into()),
    }
}

#[cfg(not(target_os = "linux"))]
fn open_source(path: &Path) -> io::Result<std::fs::File> {
    let mut options = std::fs::File::options();
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        options.custom_flags(0x0800_0000); // FILE_FLAG_SEQUENTIAL_SCAN
    }
    options.read(true).open(path)
}

#[cfg(all(test, target_os = "linux"))]
#[test]
fn linux_source_open_retries_only_unsupported_hints() {
    for error in [
        rustix::io::Errno::PERM,
        rustix::io::Errno::INVAL,
        rustix::io::Errno::OPNOTSUPP,
    ] {
        assert!(retry_without_noatime(error));
    }
    assert!(!retry_without_noatime(rustix::io::Errno::NOENT));
    assert!(!retry_without_noatime(rustix::io::Errno::ACCESS));
}

impl FileSystem for OsFileSystem {
    fn canonicalize(&self, path: &Path) -> io::Result<PathBuf> {
        std::fs::canonicalize(path).map(|path| normalize(&path))
    }

    fn read_to_string(&self, path: &Path) -> io::Result<String> {
        std::fs::read_to_string(path)
    }

    fn read_source(&self, path: &Path) -> io::Result<Arc<str>> {
        thread_local! {
            static BUFFER: std::cell::RefCell<Vec<u8>> = const { std::cell::RefCell::new(Vec::new()) };
        }
        let file = open_source(path)?;
        BUFFER.with_borrow_mut(|buf| read_utf8_source(file, buf))
    }

    fn read(&self, path: &Path) -> io::Result<Vec<u8>> {
        std::fs::read(path)
    }

    fn exists(&self, path: &Path) -> bool {
        path.exists()
    }

    fn is_file(&self, path: &Path) -> bool {
        path.is_file()
    }

    fn is_dir(&self, path: &Path) -> bool {
        path.is_dir()
    }

    fn read_dir(&self, path: &Path) -> io::Result<Vec<PathBuf>> {
        let mut out = Vec::new();
        for entry in std::fs::read_dir(path)? {
            out.push(entry?.path());
        }
        Ok(out)
    }
}

/// 内存文件系统，供单测 / fixture 使用（DESIGN §3.3：测试可用内存 FS）。
///
/// 路径以 [`normalize`] 规范化后作为键，因此 `a/./b` 与 `a/b` 等价。
#[derive(Default)]
pub struct MemoryFileSystem {
    files: AppendIndex<PathBuf, ArcSwap<Vec<u8>>>,
}

impl MemoryFileSystem {
    pub fn new() -> MemoryFileSystem {
        MemoryFileSystem::default()
    }

    /// 写入 / 覆盖一个文件。
    pub fn insert(&self, path: impl AsRef<Path>, contents: impl Into<Vec<u8>>) {
        let key = normalize(path.as_ref());
        let bytes = Arc::new(contents.into());
        if let Some(slot) = self.files.get(&key) {
            slot.store(bytes);
        } else {
            let (slot, inserted) = self.files.insert(key, ArcSwap::from(bytes.clone()));
            if !inserted {
                slot.store(bytes)
            }
        }
    }

    /// 便捷构造：从 `(路径, 内容)` 列表建立。
    pub fn from_files<P, C>(entries: impl IntoIterator<Item = (P, C)>) -> MemoryFileSystem
    where
        P: AsRef<Path>,
        C: Into<Vec<u8>>,
    {
        let fs = MemoryFileSystem::new();
        for (p, c) in entries {
            fs.insert(p, c);
        }
        fs
    }
}

#[cfg(test)]
#[test]
fn shared_source_is_a_snapshot_across_file_replacements() {
    let fs = MemoryFileSystem::new();
    let path = Path::new("src/module.js");
    fs.insert(path, "export default '初始';");
    let old = fs.read_source(path).unwrap();
    fs.insert(path, vec![0xff]);
    assert_eq!(
        fs.read_source(path).unwrap_err().kind(),
        io::ErrorKind::InvalidData
    );
    fs.insert(path, "export default 2;");
    assert_eq!(&*old, "export default '初始';");
    assert_eq!(&*fs.read_source(path).unwrap(), "export default 2;");
}

impl FileSystem for MemoryFileSystem {
    fn canonicalize(&self, path: &Path) -> io::Result<PathBuf> {
        let normalized = normalize(path);
        if self.exists(&normalized) {
            Ok(normalized)
        } else {
            Err(path_error(io::ErrorKind::NotFound, path))
        }
    }

    fn read_to_string(&self, path: &Path) -> io::Result<String> {
        let bytes = self.read(path)?;
        String::from_utf8(bytes).map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))
    }

    fn read_source(&self, path: &Path) -> io::Result<Arc<str>> {
        let key = normalized_key(path);
        let slot = self.files.get(key.as_ref()).ok_or_else(|| {
            io::Error::new(io::ErrorKind::NotFound, format!("{}", path.display()))
        })?;
        let bytes = slot.load();
        std::str::from_utf8(&bytes)
            .map(Arc::from)
            .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))
    }

    fn read(&self, path: &Path) -> io::Result<Vec<u8>> {
        let key = normalized_key(path);
        self.files
            .get(key.as_ref())
            .map(|slot| slot.load().as_ref().clone())
            .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, format!("{}", path.display())))
    }

    fn exists(&self, path: &Path) -> bool {
        self.is_file(path) || self.is_dir(path)
    }

    fn is_file(&self, path: &Path) -> bool {
        let key = normalized_key(path);
        self.files.get(key.as_ref()).is_some()
    }

    fn is_dir(&self, path: &Path) -> bool {
        let dir = normalize(path);
        let files = &self.files;
        files.get(&dir).is_none()
            && files
                .iter()
                .any(|(key, _)| key != &dir && key.starts_with(&dir))
    }

    fn read_dir(&self, path: &Path) -> io::Result<Vec<PathBuf>> {
        let dir = normalize(path);
        let files = &self.files;

        if files.get(&dir).is_some() {
            return Err(io::Error::new(
                io::ErrorKind::NotADirectory,
                format!("{}", path.display()),
            ));
        }

        let mut directory_exists = false;
        let mut children = std::collections::BTreeSet::new();
        for (key, _) in files.iter() {
            let Ok(relative) = key.strip_prefix(&dir) else {
                continue;
            };
            let Some(first) = relative.components().next() else {
                continue;
            };
            directory_exists = true;
            children.insert(dir.join(first.as_os_str()));
        }

        if !directory_exists {
            return Err(io::Error::new(
                io::ErrorKind::NotFound,
                format!("{}", path.display()),
            ));
        }

        Ok(children.into_iter().collect())
    }
}

// A normal Unix path needs no component reconstruction. Inspect bytes
// without requiring UTF-8, preserving the exact spelling of dotfiles.
#[cfg(unix)]
fn canonical_spelling(path: &Path) -> bool {
    let bytes = path.as_os_str().as_encoded_bytes();
    if bytes == b"/" || bytes.is_empty() {
        return true;
    }
    let rest = bytes.strip_prefix(b"/").unwrap_or(bytes);
    rest.split(|&b| b == b'/')
        .all(|part| !matches!(part, b"" | b"." | b".."))
}

fn normalized_key(path: &Path) -> std::borrow::Cow<'_, Path> {
    #[cfg(unix)]
    if canonical_spelling(path) {
        return std::borrow::Cow::Borrowed(path);
    }
    std::borrow::Cow::Owned(normalize_slow(path))
}

/// 轻量路径规范化：折叠 `.`、消解 `..`、统一分隔符为 `/`。
///
/// **不** 触碰文件系统（不解析 symlink，不判大小写）——真正的规范化在 resolver
/// （DESIGN §5.1）里做，这里只为内存 FS 的键稳定。
pub fn normalize(path: &Path) -> PathBuf {
    normalized_key(path).into_owned()
}

fn normalize_slow(path: &Path) -> PathBuf {
    #[cfg(windows)]
    if let Some(disk) = normalize_disk_path(path) {
        return disk;
    }
    normalize_components(path)
}

/// For an ordinary rooted drive path, build the full spelling in one allocation.
/// Pushing each component onto a Windows PathBuf repeatedly parses the growing
/// prefix. Keep the component implementation for device paths, UNC, embedded
/// drive prefixes, drive-relative paths and names which are not Unicode.
#[cfg(windows)]
fn normalize_disk_path(path: &Path) -> Option<PathBuf> {
    let text = path.to_str()?;
    let &[drive, b':', b'\\' | b'/', ..] = text.as_bytes() else {
        return None;
    };
    if !drive.is_ascii_alphabetic() || text[3..].contains(':') {
        return None;
    }
    // Most resolver inputs already have the canonical rooted spelling. An
    // ambiguous component still goes through the ordinary normalization below.
    if drive.is_ascii_uppercase()
        && !text.contains('/')
        && !text.ends_with('\\')
        && !text.contains("\\\\")
        && !text.contains("\\.")
    {
        return Some(path.to_owned());
    }
    let mut out = String::with_capacity(text.len());
    out.push(char::from(drive.to_ascii_uppercase()));
    out.push_str(":\\");
    for part in text[3..].split(['\\', '/']) {
        match part {
            "" | "." => continue,
            // Only a normal directory cancels "..". Preserve leading parents
            // even at a drive root, exactly as in normalize_components.
            ".." if out.len() > 3 && !out.ends_with("\\..") => {
                out.truncate(out.rfind('\\')?.max(3));
                continue;
            }
            _ => {}
        }
        if out.len() > 3 {
            out.push('\\');
        }
        out.push_str(part);
    }
    Some(PathBuf::from(out))
}

fn normalize_components(path: &Path) -> PathBuf {
    use std::path::Component;
    let mut out = PathBuf::with_capacity(path.as_os_str().len());
    for comp in path.components() {
        match comp {
            #[cfg(windows)]
            Component::Prefix(prefix) => {
                use std::ffi::OsString;
                use std::path::Prefix;

                match prefix.kind() {
                    Prefix::Disk(drive) | Prefix::VerbatimDisk(drive) => {
                        let mut disk = OsString::from(char::from(drive).to_string());
                        disk.push(":");
                        out.push(disk);
                    }
                    Prefix::UNC(server, share) | Prefix::VerbatimUNC(server, share) => {
                        let mut unc = OsString::from(r"\\");
                        unc.push(server);
                        unc.push(r"\");
                        unc.push(share);
                        out.push(unc);
                    }
                    _ => out.push(prefix.as_os_str()),
                }
            }
            Component::CurDir => {}
            Component::ParentDir => {
                // 仅当末段是真实目录名（Normal）时才消解；否则（空 / 末段已是 `..` / 根）
                // 累积 `..`——否则连续前导 `../..` 会互相弹出，把 `../../x` 误缩成 `x`。
                match out.components().next_back() {
                    Some(Component::Normal(_)) => {
                        out.pop();
                    }
                    _ => out.push(".."),
                }
            }
            other => out.push(other.as_os_str()),
        }
    }
    out
}

#[cfg(test)]
mod tests;
