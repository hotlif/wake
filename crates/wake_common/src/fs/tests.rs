use super::*;

struct OwnedRootPanicFileSystem {
    forbidden_root: PathBuf,
}

impl OwnedRootPanicFileSystem {
    fn reject_owned_path(&self, path: &Path) {
        assert!(
            !path_starts_with_platform(&normalize(path), &self.forbidden_root),
            "base filesystem was accessed inside owned root: {}",
            path.display()
        );
    }
}

impl FileSystem for OwnedRootPanicFileSystem {
    fn canonicalize(&self, path: &Path) -> io::Result<PathBuf> {
        self.reject_owned_path(path);
        Err(path_error(io::ErrorKind::NotFound, path))
    }

    fn read_to_string(&self, path: &Path) -> io::Result<String> {
        self.reject_owned_path(path);
        Err(path_error(io::ErrorKind::NotFound, path))
    }

    fn read(&self, path: &Path) -> io::Result<Vec<u8>> {
        self.reject_owned_path(path);
        Err(path_error(io::ErrorKind::NotFound, path))
    }

    fn exists(&self, path: &Path) -> bool {
        self.reject_owned_path(path);
        false
    }

    fn is_file(&self, path: &Path) -> bool {
        self.reject_owned_path(path);
        false
    }

    fn is_dir(&self, path: &Path) -> bool {
        self.reject_owned_path(path);
        false
    }

    fn read_dir(&self, path: &Path) -> io::Result<Vec<PathBuf>> {
        self.reject_owned_path(path);
        Err(path_error(io::ErrorKind::NotFound, path))
    }
}

struct ExactDelegationFileSystem;

impl ExactDelegationFileSystem {
    fn assert_original_path(path: &Path) {
        assert_eq!(path, Path::new("outside/./entry"));
    }
}

impl FileSystem for ExactDelegationFileSystem {
    fn canonicalize(&self, path: &Path) -> io::Result<PathBuf> {
        Self::assert_original_path(path);
        Ok(PathBuf::from("base-canonical"))
    }

    fn read_to_string(&self, path: &Path) -> io::Result<String> {
        Self::assert_original_path(path);
        Ok("base-string-method".to_string())
    }

    fn read(&self, path: &Path) -> io::Result<Vec<u8>> {
        Self::assert_original_path(path);
        Ok(b"base-read-method".to_vec())
    }

    fn exists(&self, path: &Path) -> bool {
        Self::assert_original_path(path);
        true
    }

    fn is_file(&self, path: &Path) -> bool {
        Self::assert_original_path(path);
        true
    }

    fn is_dir(&self, path: &Path) -> bool {
        Self::assert_original_path(path);
        true
    }

    fn read_dir(&self, path: &Path) -> io::Result<Vec<PathBuf>> {
        Self::assert_original_path(path);
        Ok(vec![PathBuf::from("base-listing")])
    }
}

struct TestDirectory(PathBuf);

impl TestDirectory {
    fn new(label: &str) -> Self {
        let nonce = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let path = std::env::temp_dir().join(format!(
            "wake-owned-overlay-{label}-{}-{nonce}",
            std::process::id()
        ));
        std::fs::create_dir(&path).unwrap();
        Self(path)
    }

    fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for TestDirectory {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn projected_path(path: impl AsRef<Path>) -> ProjectedRelativePath {
    ProjectedRelativePath::new(path).unwrap()
}

fn owned_tree(entries: &[(&str, &str)]) -> OwnedFileTree {
    let mut builder = OwnedFileTreeBuilder::new();
    for (path, contents) in entries {
        builder
            .insert(projected_path(path), contents.as_bytes())
            .unwrap();
    }
    builder.seal()
}

#[test]
fn projected_relative_path_rejects_non_normal_components() {
    let invalid = [
        PathBuf::new(),
        PathBuf::from("."),
        PathBuf::from("./entry.ts"),
        PathBuf::from("nested/./entry.ts"),
        PathBuf::from(".."),
        PathBuf::from("../entry.ts"),
        PathBuf::from("nested/../entry.ts"),
        std::env::current_dir().unwrap().join("entry.ts"),
    ];
    for path in invalid {
        assert!(matches!(
            ProjectedRelativePath::new(&path),
            Err(OwnedFileTreeError::InvalidRelativePath { .. })
        ));
    }

    #[cfg(windows)]
    for path in [Path::new(r"C:entry.ts"), Path::new(r"\entry.ts")] {
        assert!(matches!(
            ProjectedRelativePath::new(path),
            Err(OwnedFileTreeError::InvalidRelativePath { .. })
        ));
    }

    assert_eq!(
        ProjectedRelativePath::new("nested//entry.ts")
            .unwrap()
            .as_path(),
        Path::new("nested/entry.ts")
    );
}

#[test]
fn owned_tree_rejects_duplicates_and_file_directory_collisions() {
    let mut duplicate = OwnedFileTreeBuilder::new();
    duplicate
        .insert(projected_path("entry.ts"), &b"one"[..])
        .unwrap();
    assert!(matches!(
        duplicate.insert(projected_path("entry.ts"), &b"two"[..]),
        Err(OwnedFileTreeError::DuplicatePath { .. })
    ));

    let mut file_first = OwnedFileTreeBuilder::new();
    file_first
        .insert(projected_path("pages"), &b"file"[..])
        .unwrap();
    assert!(matches!(
        file_first.insert(projected_path("pages/index.ts"), &b"child"[..]),
        Err(OwnedFileTreeError::FileDirectoryConflict { .. })
    ));

    let mut directory_first = OwnedFileTreeBuilder::new();
    directory_first
        .insert(projected_path("pages/index.ts"), &b"child"[..])
        .unwrap();
    assert!(matches!(
        directory_first.insert(projected_path("pages"), &b"file"[..]),
        Err(OwnedFileTreeError::FileDirectoryConflict { .. })
    ));
}

#[cfg(windows)]
#[test]
fn owned_tree_rejects_case_equivalent_file_and_directory_identities() {
    let mut exact = OwnedFileTreeBuilder::new();
    exact
        .insert(projected_path("Pages/Entry.ts"), &b"one"[..])
        .unwrap();
    assert!(matches!(
        exact.insert(projected_path("pages/entry.ts"), &b"two"[..]),
        Err(OwnedFileTreeError::CaseEquivalentPath { .. })
    ));

    let mut shared_directory = OwnedFileTreeBuilder::new();
    shared_directory
        .insert(projected_path("Pages/a.ts"), &b"a"[..])
        .unwrap();
    assert!(matches!(
        shared_directory.insert(projected_path("pages/b.ts"), &b"b"[..]),
        Err(OwnedFileTreeError::CaseEquivalentPath { .. })
    ));

    let mut file_directory = OwnedFileTreeBuilder::new();
    file_directory
        .insert(projected_path("PAGES"), &b"file"[..])
        .unwrap();
    assert!(matches!(
        file_directory.insert(projected_path("pages/index.ts"), &b"child"[..]),
        Err(OwnedFileTreeError::FileDirectoryConflict { .. })
    ));
}

#[test]
fn sealed_tree_owns_bytes_and_has_a_stable_inventory() {
    let mut builder = OwnedFileTreeBuilder::new();
    let mut source = b"original".to_vec();
    let shared: Arc<[u8]> = Arc::from(&b"shared"[..]);
    builder
        .insert(projected_path("z-last.ts"), source.clone())
        .unwrap();
    builder
        .insert(projected_path("a-first.ts"), &b"first"[..])
        .unwrap();
    builder
        .insert(projected_path("m-shared.ts"), Arc::clone(&shared))
        .unwrap();
    source.fill(b'x');

    let tree = builder.seal();
    assert_eq!(tree.len(), 3);
    assert!(!tree.is_empty());
    assert_eq!(
        tree.get(&projected_path("z-last.ts")),
        Some(&b"original"[..])
    );
    assert!(Arc::ptr_eq(
        tree.get_shared(&projected_path("m-shared.ts")).unwrap(),
        &shared
    ));
    assert_eq!(
        tree.inventory()
            .map(|path| path.as_path().to_path_buf())
            .collect::<Vec<_>>(),
        vec![
            PathBuf::from("a-first.ts"),
            PathBuf::from("m-shared.ts"),
            PathBuf::from("z-last.ts")
        ]
    );
    assert_eq!(
        tree.iter()
            .map(|(path, contents)| (path.as_path().to_path_buf(), contents.as_ref().to_vec()))
            .collect::<Vec<_>>(),
        vec![
            (PathBuf::from("a-first.ts"), b"first".to_vec()),
            (PathBuf::from("m-shared.ts"), b"shared".to_vec()),
            (PathBuf::from("z-last.ts"), b"original".to_vec()),
        ]
    );
}

#[test]
fn owned_root_operations_never_touch_the_base_filesystem() {
    let logical_root = PathBuf::from("project/.wake");
    let base: Arc<dyn FileSystem> = Arc::new(OwnedRootPanicFileSystem {
        forbidden_root: logical_root.clone(),
    });
    let fs = OwnedOverlayFileSystem::try_new(
        base,
        &logical_root,
        owned_tree(&[("nested/entry.txt", "owned")]),
    )
    .unwrap();
    let entry = logical_root.join("nested/entry.txt");
    let nested = logical_root.join("nested");
    let rogue = logical_root.join("rogue.txt");

    assert_eq!(fs.canonicalize(&entry).unwrap(), entry);
    assert_eq!(fs.canonicalize(&nested).unwrap(), nested);
    assert_eq!(fs.read_to_string(&entry).unwrap(), "owned");
    assert_eq!(fs.read(&entry).unwrap(), b"owned");
    assert!(fs.exists(&entry));
    assert!(fs.is_file(&entry));
    assert!(fs.is_dir(&nested));
    assert_eq!(fs.read_dir(&nested).unwrap(), vec![entry.clone()]);

    assert_eq!(
        fs.read_to_string(&rogue).unwrap_err().kind(),
        io::ErrorKind::NotFound
    );
    assert_eq!(fs.read(&rogue).unwrap_err().kind(), io::ErrorKind::NotFound);
    assert!(!fs.exists(&rogue));
    assert!(!fs.is_file(&rogue));
    assert!(!fs.is_dir(&rogue));
    assert_eq!(
        fs.canonicalize(&rogue).unwrap_err().kind(),
        io::ErrorKind::NotFound
    );
    assert_eq!(
        fs.read_dir(&rogue).unwrap_err().kind(),
        io::ErrorKind::NotFound
    );
    assert_eq!(
        fs.read(&nested).unwrap_err().kind(),
        io::ErrorKind::IsADirectory
    );
    assert_eq!(
        fs.read_dir(&entry).unwrap_err().kind(),
        io::ErrorKind::NotADirectory
    );
    assert_eq!(
        fs.read(&entry.join("child")).unwrap_err().kind(),
        io::ErrorKind::NotADirectory
    );
}

#[test]
fn owned_overlay_derives_directories_and_merges_ancestor_listings() {
    let base: Arc<dyn FileSystem> = Arc::new(MemoryFileSystem::from_files([
        ("project/.wake/rogue.bin", "rogue"),
        ("project/src/index.ts", "source"),
    ]));
    let fs = OwnedOverlayFileSystem::try_new(
        base,
        "project/.wake",
        owned_tree(&[
            ("docs/generated/index.ts", "index"),
            ("manifest.json", "manifest"),
        ]),
    )
    .unwrap();

    assert_eq!(
        fs.read_dir(Path::new("project")).unwrap(),
        vec![PathBuf::from("project/.wake"), PathBuf::from("project/src")]
    );
    assert_eq!(
        fs.read_dir(Path::new("project/.wake")).unwrap(),
        vec![
            PathBuf::from("project/.wake/docs"),
            PathBuf::from("project/.wake/manifest.json"),
        ]
    );
    assert_eq!(
        fs.read_dir(Path::new("project/.wake/docs")).unwrap(),
        vec![PathBuf::from("project/.wake/docs/generated")]
    );
    assert!(!fs.exists(Path::new("project/.wake/rogue.bin")));

    let no_base: Arc<dyn FileSystem> = Arc::new(MemoryFileSystem::new());
    let nested = OwnedOverlayFileSystem::try_new(
        no_base,
        "workspace/project/.wake",
        owned_tree(&[("entry.ts", "entry")]),
    )
    .unwrap();
    assert_eq!(
        nested.read_dir(Path::new("")).unwrap(),
        vec![PathBuf::from("workspace")]
    );
    assert_eq!(
        nested.read_dir(Path::new("workspace")).unwrap(),
        vec![PathBuf::from("workspace/project")]
    );
    assert!(nested.exists(Path::new("workspace/project")));
    assert!(nested.is_dir(Path::new("workspace/project")));
}

#[test]
fn empty_owned_tree_still_hides_a_physical_root() {
    let base: Arc<dyn FileSystem> = Arc::new(MemoryFileSystem::from_files([
        ("project/.wake/rogue.bin", "rogue"),
        ("project/src/index.ts", "source"),
    ]));
    let tree = OwnedFileTreeBuilder::new().seal();
    let fs = OwnedOverlayFileSystem::try_new(base, "project/.wake", tree).unwrap();

    assert_eq!(
        fs.read_dir(Path::new("project")).unwrap(),
        vec![PathBuf::from("project/src")]
    );
    assert!(!fs.exists(Path::new("project/.wake")));
    assert!(!fs.exists(Path::new("project/.wake/rogue.bin")));
    assert_eq!(
        fs.read_dir(Path::new("project/.wake")).unwrap_err().kind(),
        io::ErrorKind::NotFound
    );
}

#[test]
fn physical_root_mutation_cannot_change_sealed_overlay_bytes() {
    let temp = TestDirectory::new("host-mutation");
    let logical_root = temp.path().join("project/.wake");
    std::fs::create_dir_all(&logical_root).unwrap();
    std::fs::write(logical_root.join("entry.txt"), "host-before").unwrap();

    let fs = OwnedOverlayFileSystem::try_new(
        Arc::new(OsFileSystem),
        &logical_root,
        owned_tree(&[("entry.txt", "sealed")]),
    )
    .unwrap();
    std::fs::write(logical_root.join("entry.txt"), "host-after").unwrap();
    std::fs::write(logical_root.join("rogue.txt"), "rogue").unwrap();
    assert_eq!(
        &*fs.read_source(&logical_root.join("entry.txt")).unwrap(),
        "sealed"
    );
    assert_eq!(
        fs.read_source(&logical_root.join("rogue.txt"))
            .unwrap_err()
            .kind(),
        io::ErrorKind::NotFound
    );

    assert_eq!(
        fs.read_to_string(&logical_root.join("entry.txt")).unwrap(),
        "sealed"
    );
    assert!(!fs.exists(&logical_root.join("rogue.txt")));
    assert_eq!(
        fs.read_dir(&logical_root).unwrap(),
        vec![logical_root.join("entry.txt")]
    );
    assert_eq!(
        fs.read_dir(Path::new("")).unwrap_err().kind(),
        io::ErrorKind::NotFound
    );
    assert!(!fs.exists(Path::new("")));
    assert!(!fs.is_dir(Path::new("")));
}

#[test]
fn overlay_clones_share_one_stable_sealed_tree() {
    let base = Arc::new(MemoryFileSystem::new());
    let fs = OwnedOverlayFileSystem::try_new(
        base.clone(),
        "project/.wake",
        owned_tree(&[("entry.txt", "sealed")]),
    )
    .unwrap();
    let cloned = fs.clone();
    base.insert("project/.wake/entry.txt", "host-change");
    base.insert("project/.wake/rogue.txt", "rogue");

    for filesystem in [fs, cloned] {
        assert_eq!(
            filesystem
                .read_to_string(Path::new("project/.wake/entry.txt"))
                .unwrap(),
            "sealed"
        );
        assert!(!filesystem.exists(Path::new("project/.wake/rogue.txt")));
    }
}

#[test]
fn owned_overlay_preserves_each_base_method_and_original_outside_path() {
    let fs = OwnedOverlayFileSystem::try_new(
        Arc::new(ExactDelegationFileSystem),
        "project/.wake",
        OwnedFileTreeBuilder::new().seal(),
    )
    .unwrap();
    let outside = Path::new("outside/./entry");

    assert_eq!(
        fs.canonicalize(outside).unwrap(),
        PathBuf::from("base-canonical")
    );
    assert_eq!(fs.read_to_string(outside).unwrap(), "base-string-method");
    assert_eq!(fs.read(outside).unwrap(), b"base-read-method");
    assert!(fs.exists(outside));
    assert!(fs.is_file(outside));
    assert!(fs.is_dir(outside));
    assert_eq!(
        fs.read_dir(outside).unwrap(),
        vec![PathBuf::from("base-listing")]
    );
}

#[test]
fn owned_overlay_rejects_ambiguous_logical_roots() {
    let base: Arc<dyn FileSystem> = Arc::new(MemoryFileSystem::new());
    let tree = OwnedFileTreeBuilder::new().seal();
    for root in ["", ".", "./.wake", "project/../.wake"] {
        assert!(matches!(
            OwnedOverlayFileSystem::try_new(Arc::clone(&base), root, tree.clone()),
            Err(OwnedFileTreeError::InvalidLogicalRoot { .. })
        ));
    }

    #[cfg(windows)]
    for root in [r"C:project\.wake", r"\project\.wake"] {
        assert!(matches!(
            OwnedOverlayFileSystem::try_new(Arc::clone(&base), root, tree.clone()),
            Err(OwnedFileTreeError::InvalidLogicalRoot { .. })
        ));
    }
}

#[test]
fn memory_fs_read_write() {
    let fs = MemoryFileSystem::new();
    fs.insert("src/index.js", "let x = 1;");
    assert!(fs.is_file(Path::new("src/index.js")));
    assert_eq!(
        fs.read_to_string(Path::new("src/index.js")).unwrap(),
        "let x = 1;"
    );
    assert!(fs.read(Path::new("nope.js")).is_err());
}

#[test]
fn memory_fs_normalizes_keys() {
    let fs = MemoryFileSystem::new();
    fs.insert("src/./a.js", "a");
    assert!(fs.is_file(Path::new("src/a.js")));
    assert_eq!(
        fs.read_to_string(Path::new("src/foo/../a.js")).unwrap(),
        "a"
    );
}

#[test]
fn memory_fs_dirs_and_listing() {
    let fs =
        MemoryFileSystem::from_files([("pkg/a.js", "a"), ("pkg/b.js", "b"), ("pkg/sub/c.js", "c")]);
    assert!(fs.is_dir(Path::new("pkg")));
    assert!(!fs.is_file(Path::new("pkg")));
    let mut listing = fs.read_dir(Path::new("pkg")).unwrap();
    listing.sort();
    assert_eq!(
        listing,
        vec![
            PathBuf::from("pkg/a.js"),
            PathBuf::from("pkg/b.js"),
            PathBuf::from("pkg/sub"),
        ]
    );
}

#[test]
fn memory_fs_read_dir_distinguishes_files_and_missing_directories() {
    let fs = MemoryFileSystem::from_files([("pkg/file.js", "file")]);

    assert_eq!(
        fs.read_dir(Path::new("pkg/file.js")).unwrap_err().kind(),
        io::ErrorKind::NotADirectory
    );
    assert_eq!(
        fs.read_dir(Path::new("missing")).unwrap_err().kind(),
        io::ErrorKind::NotFound
    );
}

#[test]
fn memory_fs_synthesizes_a_directory_from_nested_files_only() {
    let fs = std::sync::Arc::new(MemoryFileSystem::from_files([(
        "pkg/nested/file.js",
        "file",
    )]));
    let (sender, receiver) = std::sync::mpsc::channel();
    let worker = {
        let fs = std::sync::Arc::clone(&fs);
        std::thread::spawn(move || {
            sender.send(fs.read_dir(Path::new("pkg"))).unwrap();
        })
    };

    assert_eq!(
        receiver
            .recv_timeout(std::time::Duration::from_secs(2))
            .expect("MemoryFileSystem::read_dir must not re-enter its files mutex")
            .unwrap(),
        vec![PathBuf::from("pkg/nested")]
    );
    worker.join().unwrap();
}

#[test]
fn memory_fs_directory_matching_is_component_aware() {
    let fs = MemoryFileSystem::from_files([
        ("pkg/nested/file.js", "package"),
        ("pkg-other/file.js", "sibling"),
    ]);

    assert_eq!(
        fs.read_dir(Path::new("pkg")).unwrap(),
        vec![PathBuf::from("pkg/nested")]
    );
    assert!(!fs.is_dir(Path::new("pk")));
    assert_eq!(
        fs.read_dir(Path::new("pk")).unwrap_err().kind(),
        io::ErrorKind::NotFound
    );
}

#[test]
fn projected_fs_keeps_physical_generation_paths_out_of_identity() {
    let inner: Arc<dyn FileSystem> = Arc::new(MemoryFileSystem::from_files([
        ("physical/generation/pages/a.tsx", "export default 1"),
        ("project/src/index.ts", "source"),
    ]));
    let fs = ProjectedFileSystem::try_new(
        inner,
        [FileSystemProjection::tree(
            "project/.wake/docs/generated",
            "physical/generation",
        )],
    )
    .unwrap();

    assert_eq!(
        &*fs.read_source(Path::new("project/.wake/docs/generated/pages/a.tsx"))
            .unwrap(),
        "export default 1"
    );
    assert_eq!(
        &*fs.read_source(Path::new("project/src/index.ts")).unwrap(),
        "source"
    );
    assert_eq!(
        fs.read_to_string(Path::new("project/.wake/docs/generated/pages/a.tsx"))
            .unwrap(),
        "export default 1"
    );
    assert_eq!(
        fs.canonicalize(Path::new("project/.wake/docs/generated/pages/a.tsx"))
            .unwrap(),
        PathBuf::from("project/.wake/docs/generated/pages/a.tsx")
    );
    assert_eq!(
        fs.canonicalize(Path::new("project/.wake/docs/generated/pages/missing.tsx"))
            .unwrap_err()
            .kind(),
        io::ErrorKind::NotFound
    );
    assert_eq!(
        fs.read_dir(Path::new("project/.wake/docs/generated/pages"))
            .unwrap(),
        vec![PathBuf::from("project/.wake/docs/generated/pages/a.tsx")]
    );
    assert!(
        fs.read_dir(Path::new("project/.wake/docs/generated/pages"))
            .unwrap()
            .iter()
            .all(|path| !path.starts_with("physical"))
    );
}

#[test]
fn projected_fs_hides_reserved_tree_but_synthesizes_allowed_children() {
    let inner: Arc<dyn FileSystem> = Arc::new(MemoryFileSystem::from_files([
        ("project/.wake/cache.bin", "cache"),
        ("project/.wake/dev-candidates/other/entry.tsx", "leak"),
        ("project/.wake/docs/generated/entry.tsx", "docs"),
        ("project/src/index.ts", "source"),
    ]));
    let fs = ProjectedFileSystem::try_new(
        inner,
        [FileSystemProjection::tree(
            "project/.wake/docs/generated",
            "project/.wake/docs/generated",
        )],
    )
    .unwrap()
    .with_hidden_tree("project/.wake");

    assert!(fs.is_dir(Path::new("project/.wake")));
    assert_eq!(
        fs.read_dir(Path::new("project/.wake")).unwrap(),
        vec![PathBuf::from("project/.wake/docs")]
    );
    assert!(!fs.exists(Path::new("project/.wake/cache.bin")));
    assert!(!fs.exists(Path::new("project/.wake/dev-candidates/other/entry.tsx")));
    assert_eq!(
        fs.read_to_string(Path::new("project/.wake/docs/generated/entry.tsx"))
            .unwrap(),
        "docs"
    );
}

#[test]
fn projected_fs_rejects_overlapping_or_exact_prefix_mappings() {
    let inner: Arc<dyn FileSystem> = Arc::new(MemoryFileSystem::from_files([
        ("physical/entry.tsx", "entry"),
        ("physical/entry.tsx/child", "child"),
    ]));
    let exact = ProjectedFileSystem::try_new(
        Arc::clone(&inner),
        [FileSystemProjection::exact_file(
            "logical/entry.tsx",
            "physical/entry.tsx",
        )],
    )
    .unwrap();
    assert!(exact.is_file(Path::new("logical/entry.tsx")));
    assert!(!exact.is_file(Path::new("logical/entry.tsx/child")));
    assert!(
        ProjectedFileSystem::try_new(
            inner,
            [
                FileSystemProjection::tree("logical", "physical/a"),
                FileSystemProjection::tree("logical/nested", "physical/b"),
            ],
        )
        .is_err()
    );
}

#[test]
fn exact_file_projection_reads_an_os_file_without_a_directory_suffix() {
    let root = std::env::temp_dir().join(format!(
        "wake-projected-exact-file-{}-{:?}",
        std::process::id(),
        std::thread::current().id()
    ));
    std::fs::create_dir(&root).unwrap();
    let physical = root.join("physical-entry.tsx");
    let logical = root.join("logical-entry.tsx");
    std::fs::write(&physical, "export default 1").unwrap();

    let projection = FileSystemProjection::exact_file(&logical, &physical);
    assert_eq!(projection.to_physical(&logical), physical);
    assert_eq!(projection.to_logical(&physical), logical);
    let fs = ProjectedFileSystem::try_new(Arc::new(OsFileSystem), [projection]).unwrap();
    assert!(fs.exists(&logical));
    assert!(fs.is_file(&logical));
    assert_eq!(fs.canonicalize(&logical).unwrap(), logical);
    assert_eq!(fs.read_to_string(&logical).unwrap(), "export default 1");

    let stable_generation = ProjectedFileSystem::try_new(
        Arc::new(OsFileSystem),
        [FileSystemProjection::exact_file(&physical, &physical)],
    )
    .unwrap()
    .with_hidden_tree(&root);
    assert_eq!(
        stable_generation.read_to_string(&physical).unwrap(),
        "export default 1"
    );

    std::fs::remove_file(&physical).unwrap();
    std::fs::remove_dir(&root).unwrap();
}

#[test]
#[cfg(windows)]
fn drive_normalization_matches_component_spelling_and_defers_special_paths() {
    use std::ffi::OsString;
    use std::os::windows::ffi::OsStringExt;

    // Path equality treats alternate separators as equal. Check the exact bytes
    // carried across the resolver, cache and publication boundaries instead.
    for name in [
        r"C:\dir\entry.ts",
        r"D:\nested\..\index.js",
        r"C:\a\\b",
        r"X:\.hidden\x",
    ] {
        let path = Path::new(name);
        assert_eq!(
            normalize(path).as_os_str(),
            normalize_components(path).as_os_str()
        );
    }
    let parts = [
        "",
        ".",
        "..",
        "...",
        "dir",
        "sp ace",
        "😀",
        "分/支",
        r"deep\path",
        "a..",
    ];
    for root in [r"c:\", "D:/", r"e:\\/"] {
        for a in parts {
            for b in parts {
                for c in parts {
                    let path = PathBuf::from(format!(r"{root}{a}/{b}\{c}"));
                    let expected = normalize_components(&path);
                    let disk = normalize_disk_path(&path).expect("ordinary absolute drive");
                    assert_eq!(disk.as_os_str(), expected.as_os_str(), "{path:?}");
                }
            }
        }
    }
    for name in [
        r"C:local",
        r"\\server\share\p",
        r"\\?\C:\a\..\b",
        r"\\.\pipe\p",
        r"C:\p\D:target",
        "a.js",
    ] {
        let path = Path::new(name);
        assert!(normalize_disk_path(path).is_none());
        assert_eq!(
            normalize(path).as_os_str(),
            normalize_components(path).as_os_str()
        );
    }
    let wide = OsString::from_wide(&[67, 58, 92, 0xd800]);
    let path = Path::new(&wide);
    assert!(normalize_disk_path(path).is_none());
    assert_eq!(normalize(path).as_os_str(), wide);
}

#[test]
fn normalize_cases() {
    assert_eq!(normalize(Path::new("a/./b")), PathBuf::from("a/b"));
    assert_eq!(normalize(Path::new("a/b/../c")), PathBuf::from("a/c"));
    assert_eq!(normalize(Path::new("../x")), PathBuf::from("../x"));
    // 连续前导 `..` 必须累积，不能互相弹出（PnP 的 `../../../../../../cache` 依赖此）。
    assert_eq!(
        normalize(Path::new("../../../cache/x")),
        PathBuf::from("../../../cache/x")
    );
    assert_eq!(normalize(Path::new("a/../../b")), PathBuf::from("../b"));

    #[cfg(windows)]
    {
        assert_eq!(
            normalize(Path::new(r"\\?\C:\work\src\index.js")),
            normalize(Path::new(r"C:\work\src\index.js"))
        );
        assert_eq!(
            normalize(Path::new(r"\\?\UNC\server\share\src\index.js")),
            normalize(Path::new(r"\\server\share\src\index.js"))
        );
    }
}

#[cfg(unix)]
#[test]
fn unix_source_keys_match_component_spelling() {
    use std::os::unix::ffi::OsStrExt;
    for prefix in ["", "/", "//", "./", "../", "/../", "a/", "a//", "a/../"] {
        for tail in [
            "",
            ".",
            "..",
            "a",
            ".env",
            "a/b/",
            "./a",
            "b/../c",
            "测试.js",
            r"b\c",
        ] {
            let path = PathBuf::from(format!("{prefix}{tail}"));
            assert_eq!(
                normalize(&path).as_os_str(),
                normalize_components(&path).as_os_str()
            );
        }
    }
    let raw = Path::new(std::ffi::OsStr::from_bytes(b"/src/\xff.ts"));
    assert!(matches!(normalized_key(raw), std::borrow::Cow::Borrowed(_)));
    assert_eq!(normalize(raw).as_os_str(), raw.as_os_str());
}
