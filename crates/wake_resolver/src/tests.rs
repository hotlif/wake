use std::io;
use std::sync::Barrier;
use std::sync::atomic::{AtomicUsize, Ordering};

use super::*;
use wake_common::MemoryFileSystem;

#[derive(Default)]
struct CountingFileSystem {
    inner: MemoryFileSystem,
    package_json_probes: AtomicUsize,
}

impl CountingFileSystem {
    fn insert(&self, path: impl AsRef<Path>, contents: impl Into<Vec<u8>>) {
        self.inner.insert(path, contents);
    }

    fn package_json_probes(&self) -> usize {
        self.package_json_probes.load(Ordering::Relaxed)
    }
}

impl FileSystem for CountingFileSystem {
    fn canonicalize(&self, path: &Path) -> io::Result<PathBuf> {
        self.inner.canonicalize(path)
    }

    fn read_to_string(&self, path: &Path) -> io::Result<String> {
        self.inner.read_to_string(path)
    }

    fn read(&self, path: &Path) -> io::Result<Vec<u8>> {
        self.inner.read(path)
    }

    fn exists(&self, path: &Path) -> bool {
        self.inner.exists(path)
    }

    fn is_file(&self, path: &Path) -> bool {
        if path.file_name().is_some_and(|name| name == "package.json") {
            self.package_json_probes.fetch_add(1, Ordering::Relaxed);
        }
        self.inner.is_file(path)
    }

    fn is_dir(&self, path: &Path) -> bool {
        self.inner.is_dir(path)
    }

    fn read_dir(&self, path: &Path) -> io::Result<Vec<PathBuf>> {
        self.inner.read_dir(path)
    }
}

fn resolver(files: &[(&str, &str)]) -> Resolver {
    let fs = MemoryFileSystem::new();
    for (p, c) in files {
        fs.insert(p, *c);
    }
    Resolver::new(Arc::new(fs))
}

#[test]
fn relative_with_extension_completion() {
    let r = resolver(&[("src/a.js", "//a"), ("src/b.js", "//b")]);
    assert_eq!(
        r.resolve("./b", Path::new("src")).unwrap(),
        PathBuf::from("src/b.js")
    );
    assert_eq!(
        r.resolve("./a.js", Path::new("src")).unwrap(),
        PathBuf::from("src/a.js")
    );
    let r2 = resolver(&[("a.js", "x"), ("src/b.js", "y")]);
    assert_eq!(
        r2.resolve("../a", Path::new("src")).unwrap(),
        PathBuf::from("a.js")
    );
}

#[test]
fn package_imports_scope_conditions_patterns_and_dependency_targets() {
    let r = resolver(&[
        (
            "app/package.json",
            r##"{"imports":{
                "#minpath":{"node":"./node.js","default":"./browser.js"},
                "#mode":{"require":"./node.js","import":"./browser.js"},
                "#files/*":"./src/*.js", "#files/private/*":null,
                "#alias":"#minpath", "#dep":"dep", "#cycle":"#cycle", "#grow/*":"#grow/x*",
                "#escape":"./../outside.js", "#blocked":null
            }}"##,
        ),
        ("app/browser.js", ""),
        ("app/node.js", ""),
        ("app/src/a.js", ""),
        ("app/src/private/a.js", ""),
        ("outside.js", ""),
        (
            "app/node_modules/dep/package.json",
            r#"{"main":"index.js"}"#,
        ),
        ("app/node_modules/dep/index.js", ""),
        ("app/nested/package.json", "{}"),
        ("app/nested/file.js", ""),
    ]);
    for (request, expected) in [
        ("#minpath", "app/browser.js"),
        ("#alias", "app/browser.js"),
        ("#files/a", "app/src/a.js"),
        ("#dep", "app/node_modules/dep/index.js"),
    ] {
        assert_eq!(
            r.resolve(request, Path::new("app/src")).unwrap(),
            PathBuf::from(expected)
        );
    }
    for (conditions, expected) in [
        (vec!["node".into()], "app/node.js"),
        (vec!["browser".into()], "app/browser.js"),
    ] {
        assert_eq!(
            r.resolve_with_conditions("#minpath", Path::new("app/src"), &conditions)
                .unwrap(),
            PathBuf::from(expected)
        );
    }
    assert_eq!(
        r.resolve_with_conditions("#mode", Path::new("app/src"), &["require".into()])
            .unwrap(),
        PathBuf::from("app/node.js")
    );
    for request in [
        "#files/private/a",
        "#blocked",
        "#cycle",
        "#grow/a",
        "#escape",
        "#missing",
        "#",
        "#/bad",
    ] {
        assert!(
            r.resolve(request, Path::new("app/src")).is_err(),
            "{request}"
        );
    }
    assert!(r.resolve("#minpath", Path::new("app/nested")).is_err());
    let error = r.resolve("#missing", Path::new("app/src")).unwrap_err();
    assert!(error.witnesses.contains(&PathBuf::from("app/package.json")));
}

#[test]
fn conditional_exports_null_blocks_later_default() {
    let r = resolver(&[
        (
            "node_modules/blocked/package.json",
            r#"{"exports":{".":{"browser":null,"default":"./index.js"}}}"#,
        ),
        ("node_modules/blocked/index.js", ""),
    ]);
    assert!(r.resolve("blocked", Path::new("src")).is_err());
    assert_eq!(
        r.resolve_with_conditions("blocked", Path::new("src"), &["node".into()])
            .unwrap(),
        PathBuf::from("node_modules/blocked/index.js")
    );
}

#[cfg(windows)]
#[test]
fn windows_absolute_specifiers_use_the_same_file_resolver() {
    let r = resolver(&[("C:/project/src/value.ts", "export const value = 42")]);
    assert_eq!(
        r.resolve("C:/project/src/value", Path::new("C:/project/tests"))
            .unwrap(),
        PathBuf::from("C:/project/src/value.ts")
    );
}

#[test]
fn ts_js_extension_import() {
    // TS 约定：`import "./App.js"` 磁盘上是 `./App.tsx`（moduleResolution nodenext）。
    let r = resolver(&[("src/App.tsx", "//app"), ("src/util.ts", "//util")]);
    assert_eq!(
        r.resolve("./App.js", Path::new("src")).unwrap(),
        PathBuf::from("src/App.tsx")
    );
    assert_eq!(
        r.resolve("./util.js", Path::new("src")).unwrap(),
        PathBuf::from("src/util.ts")
    );
    // 真实 .js 存在时不被孪生规则劫持——字面命中优先。
    let r2 = resolver(&[("src/real.js", "//js"), ("src/real.ts", "//ts")]);
    assert_eq!(
        r2.resolve("./real.js", Path::new("src")).unwrap(),
        PathBuf::from("src/real.js")
    );
}

#[test]
fn directory_index() {
    let r = resolver(&[("lib/index.js", "//idx")]);
    assert_eq!(
        r.resolve("./lib", Path::new(".")).unwrap(),
        PathBuf::from("lib/index.js")
    );
}

#[test]
fn node_modules_main_and_module() {
    let r = resolver(&[
        (
            "node_modules/view-core/package.json",
            r#"{"name":"view-core","main":"index.js","module":"esm/view-core.js"}"#,
        ),
        ("node_modules/view-core/index.js", "//cjs"),
        ("node_modules/view-core/esm/view-core.js", "//esm"),
    ]);
    assert_eq!(
        r.resolve("view-core", Path::new("src")).unwrap(),
        PathBuf::from("node_modules/view-core/esm/view-core.js")
    );
    let node = ResolutionProfile {
        conditions: vec!["node".into(), "require".into()],
        main_fields: vec!["main".into(), "module".into()],
    };
    assert_eq!(
        r.resolve_with_profile("view-core", Path::new("src"), &node)
            .unwrap(),
        PathBuf::from("node_modules/view-core/index.js")
    );
}

#[test]
fn standard_profiles_and_their_clones_use_the_same_compact_cache_keys() {
    let profiles = [
        (
            ResolutionProfile::browser_import(),
            ProfileKey::BrowserImport,
        ),
        (
            ResolutionProfile::browser_require(),
            ProfileKey::BrowserRequire,
        ),
        (ResolutionProfile::node_import(), ProfileKey::NodeImport),
        (ResolutionProfile::node_require(), ProfileKey::NodeRequire),
    ];
    for (profile, key) in profiles {
        assert_eq!(profile.cache_key(), key);
        assert_eq!(profile.clone().cache_key(), key);
    }
    let options = ResolveOptions::default();
    let default = ResolutionProfile {
        conditions: options.conditions,
        main_fields: options.main_fields,
    };
    assert_eq!(default.cache_key(), ProfileKey::BrowserDefault);
    assert_eq!(
        ResolutionProfile::browser_import(),
        &browser_import_profile()
    );
}

#[test]
fn path_cache_preserves_profile_order_without_two_vectors_in_every_key() {
    let r = resolver(&[
        (
            "node_modules/dual/package.json",
            r#"{"main":"main.js","module":"module.js"}"#,
        ),
        ("node_modules/dual/main.js", ""),
        ("node_modules/dual/module.js", ""),
    ]);
    let browser = browser_import_profile();
    let mut reordered = browser.clone();
    reordered.conditions.swap(0, 1);
    let mut main_first = browser.clone();
    main_first.main_fields.reverse();
    for (profile, expected) in [
        (&browser, "module.js"),
        (&reordered, "module.js"),
        (&main_first, "main.js"),
        (ResolutionProfile::browser_import(), "module.js"),
    ] {
        let path = r
            .resolve_with_profile("dual", Path::new("src"), profile)
            .unwrap();
        assert_eq!(path, Path::new("node_modules/dual").join(expected));
    }
    assert_eq!(r.cache.load().paths.iter().count(), 3);
    assert_eq!(
        r.cache
            .load()
            .paths
            .iter()
            .filter(|((_, key), _)| matches!(key.profile, ProfileKey::Custom(_)))
            .count(),
        2
    );
    // The specifier plus a discriminant and at most one profile pointer.
    let size = size_of::<ResolutionKey>();
    assert!(
        size <= size_of::<String>() + 2 * size_of::<usize>(),
        "key size {size}"
    );
}

#[test]
fn module_identity_flattens_same_name_and_version_across_install_paths() {
    let r = resolver(&[
        (
            "node_modules/a/node_modules/shared/package.json",
            r#"{"name":"shared","version":"1.2.0"}"#,
        ),
        ("node_modules/a/node_modules/shared/index.js", "// a"),
        (
            "node_modules/b/node_modules/shared/package.json",
            r#"{"name":"shared","version":"1.2.0"}"#,
        ),
        ("node_modules/b/node_modules/shared/index.js", "// b"),
    ]);
    let a = r.module_identity(Path::new("node_modules/a/node_modules/shared/index.js"));
    let b = r.module_identity(Path::new("node_modules/b/node_modules/shared/index.js"));
    assert_eq!(a, b);
}

#[test]
fn module_identity_flattens_equivalent_peer_graphs_across_project_roots() {
    let r = resolver(&[
        (
            "host-project/node_modules/widget/package.json",
            r#"{"name":"widget","version":"1.0.0","peerDependencies":{"view-core":"^18","task-queue":"*"}}"#,
        ),
        ("host-project/node_modules/widget/index.js", "// host"),
        (
            "host-project/node_modules/view-core/package.json",
            r#"{"name":"view-core","version":"18.3.1"}"#,
        ),
        (
            "host-project/node_modules/task-queue/package.json",
            r#"{"name":"task-queue","version":"0.23.2"}"#,
        ),
        (
            "remote-project/node_modules/widget/package.json",
            r#"{"name":"widget","version":"1.0.0","peerDependencies":{"task-queue":"*","view-core":"^18"}}"#,
        ),
        ("remote-project/node_modules/widget/index.js", "// remote"),
        (
            "remote-project/node_modules/view-core/package.json",
            r#"{"name":"view-core","version":"18.3.1"}"#,
        ),
        (
            "remote-project/node_modules/task-queue/package.json",
            r#"{"name":"task-queue","version":"0.23.2"}"#,
        ),
    ]);
    let host = r.module_identity(Path::new("host-project/node_modules/widget/index.js"));
    let remote = r.module_identity(Path::new("remote-project/node_modules/widget/index.js"));

    assert_eq!(host, remote);
    let ModuleIdentity::Package { package, .. } = host else {
        panic!("widget should have a package identity");
    };
    let context = package.context.expect("peer dependencies require context");
    assert!(context.starts_with("peers-v1:"));
    assert!(!context.contains("host-project"));
    assert!(!context.contains("remote-project"));
}

#[test]
fn module_identity_storage_scales_with_directories_and_resets_with_package_ownership() {
    let fs = Arc::new(MemoryFileSystem::new());
    fs.insert("app/package.json", r#"{"name":"app","version":"1"}"#);
    fs.insert("app/child/package.json", r#"{"name":"child"}"#);
    let resolver = Resolver::new(fs.clone());
    for index in 0..256 {
        let path = PathBuf::from(format!("app/child/src/file-{index}.js"));
        assert_eq!(
            resolver.module_identity(&path),
            ModuleIdentity::File(normalize(&path))
        );
    }
    assert_eq!(resolver.cache.load().module_identities.iter().count(), 2);
    fs.insert(
        "app/child/package.json",
        r#"{"name":"child","version":"2"}"#,
    );
    resolver.clear_cache();
    assert!(
        resolver
            .cache
            .load()
            .module_identities
            .iter()
            .next()
            .is_none()
    );
    for name in ["a", "b"] {
        let path = format!("app/child/src/../src/{name}.js");
        assert!(matches!(
            resolver.module_identity(Path::new(&path)),
            ModuleIdentity::Package { package, subpath }
                if package.name == "child" && package.version == "2"
                    && subpath == format!("src/{name}.js")
        ));
    }
}

#[test]
fn module_identity_compresses_package_root_lookups_by_directory() {
    let fs = Arc::new(CountingFileSystem::default());
    fs.insert(
        "project/package.json",
        r#"{"name":"app","version":"1.0.0"}"#,
    );
    for index in 0..64 {
        fs.insert(
            format!("project/src/pages/page-{index}.js"),
            "export default 1",
        );
        fs.insert(
            format!("project/src/utils/util-{index}.js"),
            "export default 1",
        );
    }
    let resolver = Resolver::new(fs.clone());

    for (directory, prefix) in [("pages", "page"), ("utils", "util")] {
        for index in 0..64 {
            let path = format!("project/src/{directory}/{prefix}-{index}.js");
            assert!(matches!(
                resolver.module_identity(Path::new(&path)),
                ModuleIdentity::Package { package, .. } if package.name == "app"
            ));
        }
    }

    // pages 首次：pages → src → project；utils 首次：utils → 已缓存 src。
    assert_eq!(fs.package_json_probes(), 4);
}

#[test]
fn package_owner_path_compression_is_safe_under_parallel_discovery() {
    const THREADS: usize = 8;
    const FILES_PER_THREAD: usize = 8;
    let fs = Arc::new(CountingFileSystem::default());
    fs.insert(
        "project/package.json",
        r#"{"name":"app","version":"1.0.0"}"#,
    );
    for index in 0..=THREADS * FILES_PER_THREAD {
        fs.insert(
            format!("project/src/pages/page-{index}.js"),
            "export default 1",
        );
    }
    let resolver = Arc::new(Resolver::new(fs.clone()));
    let barrier = Arc::new(Barrier::new(THREADS));
    let mut handles = Vec::new();
    for thread in 0..THREADS {
        let resolver = Arc::clone(&resolver);
        let barrier = Arc::clone(&barrier);
        handles.push(std::thread::spawn(move || {
            barrier.wait();
            for offset in 0..FILES_PER_THREAD {
                let index = thread * FILES_PER_THREAD + offset;
                let path = format!("project/src/pages/page-{index}.js");
                assert!(matches!(
                    resolver.module_identity(Path::new(&path)),
                    ModuleIdentity::Package { package, .. } if package.name == "app"
                ));
            }
        }));
    }
    for handle in handles {
        handle.join().unwrap();
    }

    let probes = fs.package_json_probes();
    assert!(probes <= THREADS * 3);
    assert!(matches!(
        resolver.module_identity(Path::new("project/src/pages/page-64.js")),
        ModuleIdentity::Package { package, .. } if package.name == "app"
    ));
    assert_eq!(fs.package_json_probes(), probes);
}

#[test]
fn cached_parent_owner_does_not_hide_a_nested_package_boundary() {
    let fs = Arc::new(CountingFileSystem::default());
    fs.insert(
        "project/package.json",
        r#"{"name":"outer","version":"1.0.0"}"#,
    );
    fs.insert("project/src/outer.js", "export default 1");
    fs.insert(
        "project/src/vendor/nested/package.json",
        r#"{"name":"nested","version":"2.0.0"}"#,
    );
    fs.insert("project/src/vendor/nested/index.js", "export default 2");
    fs.insert(
        "project/src/vendor/nested/lib/feature.js",
        "export default 3",
    );
    let resolver = Resolver::new(fs);

    assert!(matches!(
        resolver.module_identity(Path::new("project/src/outer.js")),
        ModuleIdentity::Package { package, .. } if package.name == "outer"
    ));
    for path in [
        "project/src/vendor/nested/index.js",
        "project/src/vendor/nested/lib/feature.js",
    ] {
        assert!(matches!(
            resolver.module_identity(Path::new(path)),
            ModuleIdentity::Package { package, .. } if package.name == "nested"
        ));
    }
}

#[test]
fn clear_cache_invalidates_package_owner_path_compression() {
    let fs = Arc::new(CountingFileSystem::default());
    fs.insert("project/src/value.js", "export default 1");
    let resolver = Resolver::new(fs.clone());
    let path = Path::new("project/src/value.js");

    assert!(matches!(
        resolver.module_identity(path),
        ModuleIdentity::File(_)
    ));
    fs.insert(
        "project/package.json",
        r#"{"name":"app","version":"1.0.0"}"#,
    );
    resolver.clear_cache();
    assert!(matches!(
        resolver.module_identity(path),
        ModuleIdentity::Package { package, .. } if package.name == "app"
    ));
}

#[test]
fn module_identity_keeps_versions_and_peer_contexts_separate() {
    let r = resolver(&[
        (
            "node_modules/a/node_modules/shared/package.json",
            r#"{"name":"shared","version":"1.2.0"}"#,
        ),
        ("node_modules/a/node_modules/shared/index.js", "// v1"),
        (
            "node_modules/b/node_modules/shared/package.json",
            r#"{"name":"shared","version":"2.0.0"}"#,
        ),
        ("node_modules/b/node_modules/shared/index.js", "// v2"),
        (
            "node_modules/x/node_modules/widget/package.json",
            r#"{"name":"widget","version":"1.0.0","peerDependencies":{"view-core":"*"}}"#,
        ),
        (
            "node_modules/x/node_modules/widget/index.js",
            "// view-core 18",
        ),
        (
            "node_modules/x/node_modules/view-core/package.json",
            r#"{"name":"view-core","version":"18.3.1"}"#,
        ),
        (
            "node_modules/y/node_modules/widget/package.json",
            r#"{"name":"widget","version":"1.0.0","peerDependencies":{"view-core":"*"}}"#,
        ),
        (
            "node_modules/y/node_modules/widget/index.js",
            "// view-core 19",
        ),
        (
            "node_modules/y/node_modules/view-core/package.json",
            r#"{"name":"view-core","version":"19.1.0"}"#,
        ),
    ]);
    assert_ne!(
        r.module_identity(Path::new("node_modules/a/node_modules/shared/index.js")),
        r.module_identity(Path::new("node_modules/b/node_modules/shared/index.js"))
    );
    assert_ne!(
        r.module_identity(Path::new("node_modules/x/node_modules/widget/index.js")),
        r.module_identity(Path::new("node_modules/y/node_modules/widget/index.js"))
    );
}

#[test]
fn module_identity_keeps_yarn_pnp_virtual_instances_separate() {
    let r = resolver(&[
        (
            "host-project/.yarn/__virtual__/widget-view18/0/cache/widget/node_modules/widget/package.json",
            r#"{"name":"widget","version":"1.0.0"}"#,
        ),
        (
            "host-project/.yarn/__virtual__/widget-view18/0/cache/widget/node_modules/widget/index.js",
            "// view-core 18",
        ),
        (
            "remote-project/.yarn/__virtual__/widget-view18/7/cache/widget/node_modules/widget/package.json",
            r#"{"name":"widget","version":"1.0.0"}"#,
        ),
        (
            "remote-project/.yarn/__virtual__/widget-view18/7/cache/widget/node_modules/widget/index.js",
            "// equivalent view-core 18 virtual instance",
        ),
        (
            "remote-project/.yarn/__virtual__/widget-view19/0/cache/widget/node_modules/widget/package.json",
            r#"{"name":"widget","version":"1.0.0"}"#,
        ),
        (
            "remote-project/.yarn/__virtual__/widget-view19/0/cache/widget/node_modules/widget/index.js",
            "// view-core 19",
        ),
    ]);
    let host_view_18 = r.module_identity(Path::new(
        "host-project/.yarn/__virtual__/widget-view18/0/cache/widget/node_modules/widget/index.js",
    ));
    let remote_view_18 = r.module_identity(Path::new(
            "remote-project/.yarn/__virtual__/widget-view18/7/cache/widget/node_modules/widget/index.js",
        ));
    assert_eq!(host_view_18, remote_view_18);
    assert_ne!(
            host_view_18,
            r.module_identity(Path::new(
                "remote-project/.yarn/__virtual__/widget-view19/0/cache/widget/node_modules/widget/index.js"
            ))
        );
}

#[test]
fn package_exports_select_import_condition_and_subpaths() {
    let r = resolver(&[
        (
            "node_modules/modern/package.json",
            r#"{
                    "exports": {
                        ".": {
                            "types": "./types/index.d.ts",
                            "import": "./esm/index.mjs",
                            "default": "./cjs/index.cjs"
                        },
                        "./feature": "./esm/feature.js",
                        "./icons/*": "./esm/icons/*.js"
                    }
                }"#,
        ),
        ("node_modules/modern/esm/index.mjs", "// esm"),
        ("node_modules/modern/cjs/index.cjs", "// cjs"),
        ("node_modules/modern/esm/feature.js", "// feature"),
        ("node_modules/modern/esm/icons/add.js", "// icon"),
    ]);
    assert_eq!(
        r.resolve("modern", Path::new("src")).unwrap(),
        PathBuf::from("node_modules/modern/esm/index.mjs")
    );
    assert_eq!(
        r.resolve("modern/feature", Path::new("src")).unwrap(),
        PathBuf::from("node_modules/modern/esm/feature.js")
    );
    assert_eq!(
        r.resolve("modern/icons/add", Path::new("src")).unwrap(),
        PathBuf::from("node_modules/modern/esm/icons/add.js")
    );
}

#[test]
fn package_export_patterns_prefer_the_longer_base_before_total_key_length() {
    let r = resolver(&[
        (
            "node_modules/patterns/package.json",
            r#"{"exports":{"./a*def":"./broad/*.js","./abc*":"./specific/*.js"}}"#,
        ),
        ("node_modules/patterns/broad/bc.js", "// broad"),
        ("node_modules/patterns/specific/def.js", "// specific"),
    ]);

    assert_eq!(
        r.resolve("patterns/abcdef", Path::new("src")).unwrap(),
        PathBuf::from("node_modules/patterns/specific/def.js")
    );
}

#[test]
fn conditional_exports_cache_isolated_by_platform_and_edge_kind() {
    let r = resolver(&[
        (
            "node_modules/dual/package.json",
            r#"{"exports":{".":{"node":{"import":"./node-import.js","require":"./node-require.js"},"browser":{"import":"./browser-import.js","require":"./browser-require.js"},"default":"./default.js"}}}"#,
        ),
        ("node_modules/dual/node-import.js", "// node import"),
        ("node_modules/dual/node-require.js", "// node require"),
        ("node_modules/dual/browser-import.js", "// browser import"),
        ("node_modules/dual/browser-require.js", "// browser require"),
        ("node_modules/dual/default.js", "// default"),
    ]);
    let node_import = ["node", "import", "default"].map(str::to_string);
    let node_require = ["node", "require", "default"].map(str::to_string);
    let browser_import = ["browser", "import", "module", "default"].map(str::to_string);
    let browser_require = ["browser", "require", "default"].map(str::to_string);
    assert_eq!(
        r.resolve_with_conditions("dual", Path::new("src"), &node_import)
            .unwrap(),
        PathBuf::from("node_modules/dual/node-import.js")
    );
    assert_eq!(
        r.resolve_with_conditions("dual", Path::new("src"), &node_require)
            .unwrap(),
        PathBuf::from("node_modules/dual/node-require.js")
    );
    assert_eq!(
        r.resolve_with_conditions("dual", Path::new("src"), &browser_import)
            .unwrap(),
        PathBuf::from("node_modules/dual/browser-import.js")
    );
    assert_eq!(
        r.resolve_with_conditions("dual", Path::new("src"), &browser_require)
            .unwrap(),
        PathBuf::from("node_modules/dual/browser-require.js")
    );
    for (profile, file) in [
        (ResolutionProfile::browser_import(), "browser-import.js"),
        (ResolutionProfile::browser_require(), "browser-require.js"),
        (ResolutionProfile::node_import(), "node-import.js"),
        (ResolutionProfile::node_require(), "node-require.js"),
    ] {
        assert_eq!(
            r.resolve_with_profile("dual", Path::new("src"), profile)
                .unwrap(),
            Path::new("node_modules/dual").join(file)
        );
    }
}

#[test]
fn conditional_exports_follow_package_declaration_order() {
    let r = resolver(&[
        (
            "node_modules/ordered/package.json",
            r#"{"exports":{".":{"default":"./default.js","node":"./node.js"}}}"#,
        ),
        ("node_modules/ordered/default.js", "// default first"),
        ("node_modules/ordered/node.js", "// node second"),
    ]);
    let node = ResolutionProfile {
        conditions: vec!["node".into(), "import".into()],
        main_fields: vec!["main".into(), "module".into()],
    };
    assert_eq!(
        r.resolve_with_profile("ordered", Path::new("src"), &node)
            .unwrap(),
        PathBuf::from("node_modules/ordered/default.js")
    );
}

#[test]
fn package_exports_honor_development_condition() {
    let fs = MemoryFileSystem::new();
    fs.insert(
        "node_modules/router/package.json",
        r#"{"exports":{".":{"development":"./dev.js","default":"./prod.js"}}}"#,
    );
    fs.insert("node_modules/router/dev.js", "// dev");
    fs.insert("node_modules/router/prod.js", "// prod");
    let options = ResolveOptions {
        conditions: vec!["development".to_string(), "import".to_string()],
        ..ResolveOptions::default()
    };
    let r = Resolver::with_options(Arc::new(fs), options);
    assert_eq!(
        r.resolve("router", Path::new("src")).unwrap(),
        PathBuf::from("node_modules/router/dev.js")
    );
}

#[test]
fn pnp_packages_use_exports_from_the_package_root() {
    let fs = MemoryFileSystem::new();
    fs.insert(
        "project/.pnp.cjs",
        "module.exports = require('./.pnp.data.json');",
    );
    fs.insert(
        "project/.pnp.data.json",
        r#"{
                "enableTopLevelFallback": true,
                "fallbackExclusionList": [],
                "fallbackPool": [],
                "packageRegistryData": [
                    [null, [[null, {
                        "packageLocation": "./",
                        "packageDependencies": [["modern", "npm:1.0.0"]],
                        "linkType": "SOFT"
                    }]]],
                    ["modern", [["npm:1.0.0", {
                        "packageLocation": "../cache/modern/node_modules/modern/",
                        "packageDependencies": [["modern", "npm:1.0.0"]],
                        "linkType": "HARD"
                    }]]]
                ]
            }"#,
    );
    fs.insert("project/src/entry.js", "import 'modern'");
    fs.insert(
        "cache/modern/node_modules/modern/package.json",
        r#"{"exports":{".":{"import":"./esm/index.mjs"}}}"#,
    );
    fs.insert("cache/modern/node_modules/modern/esm/index.mjs", "// esm");
    let manifest = PnpManifest::load(&fs, Path::new("project")).unwrap();
    let resolver = Resolver::with_pnp(Arc::new(fs), Arc::new(manifest));
    assert_eq!(
        resolver
            .resolve("modern", Path::new("project/src"))
            .unwrap(),
        PathBuf::from("cache/modern/node_modules/modern/esm/index.mjs")
    );
}

#[test]
fn failed_pnp_exports_keep_resolver_owned_manifest_and_package_witnesses() {
    let fs = MemoryFileSystem::new();
    fs.insert(
        "project/.pnp.cjs",
        "module.exports = require('./.pnp.data.json');",
    );
    fs.insert(
        "project/.pnp.data.json",
        r#"{
                "packageRegistryData": [
                    [null, [[null, {
                        "packageLocation": "./",
                        "packageDependencies": [["modern", "npm:1.0.0"]],
                        "linkType": "SOFT"
                    }]]],
                    ["modern", [["npm:1.0.0", {
                        "packageLocation": "../cache/modern/node_modules/modern/",
                        "packageDependencies": [["modern", "npm:1.0.0"]],
                        "linkType": "HARD"
                    }]]]
                ]
            }"#,
    );
    fs.insert(
        "cache/modern/node_modules/modern/package.json",
        r#"{"exports":{".":"./index.js"}}"#,
    );
    let manifest = PnpManifest::load(&fs, Path::new("project")).unwrap();
    let resolver = Resolver::with_pnp(Arc::new(fs), Arc::new(manifest));

    let error = resolver
        .resolve("modern/private", Path::new("project/src"))
        .unwrap_err();

    assert!(
        error
            .witnesses()
            .contains(&PathBuf::from("project/.pnp.cjs"))
    );
    assert!(
        error
            .witnesses()
            .contains(&PathBuf::from("cache/modern/node_modules/modern/private"))
    );
    assert!(
        error
            .witnesses()
            .contains(&PathBuf::from("cache/modern/node_modules/modern"))
    );
}

fn pnp_authoritative_resolver(component_declares_css: bool) -> Resolver {
    let mut component_dependencies = vec![serde_json::json!(["@crab-dev/rc-button", "npm:1.0.0"])];
    if component_declares_css {
        component_dependencies.push(serde_json::json!(["@crab-dev/css", "npm:2.0.0"]));
    }
    let manifest_value = serde_json::json!({
        "enableTopLevelFallback": false,
        "packageRegistryData": [
            [null, [[null, {
                "packageLocation": "./",
                "packageDependencies": [["@crab-dev/rc-button", "npm:1.0.0"]]
            }]]],
            ["@crab-dev/rc-button", [["npm:1.0.0", {
                "packageLocation": "../cache/button/node_modules/@crab-dev/rc-button/",
                "packageDependencies": component_dependencies
            }]]],
            ["@crab-dev/css", [["npm:2.0.0", {
                "packageLocation": "../cache/css/node_modules/@crab-dev/css/",
                "packageDependencies": [["@crab-dev/css", "npm:2.0.0"]]
            }]]]
        ]
    });
    let fs = MemoryFileSystem::new();
    fs.insert(
        "project/.pnp.cjs",
        "module.exports = require('./.pnp.data.json');",
    );
    fs.insert("project/.pnp.data.json", manifest_value.to_string());
    fs.insert(
        "cache/button/node_modules/@crab-dev/rc-button/package.json",
        r##"{"imports":{"#css":"@crab-dev/css","#local":"./local.js"}}"##,
    );
    fs.insert(
        "cache/button/node_modules/@crab-dev/rc-button/local.js",
        "// local",
    );
    fs.insert(
        "cache/css/node_modules/@crab-dev/css/package.json",
        r#"{"exports":{".":"./index.js"}}"#,
    );
    fs.insert("cache/css/node_modules/@crab-dev/css/index.js", "// css");
    fs.insert("alias/crab-css.js", "// alias");
    let manifest = PnpManifest::load(&fs, Path::new("project")).unwrap();
    Resolver::with_pnp_options(
        Arc::new(fs),
        Arc::new(manifest),
        ResolveOptions {
            alias: vec![(
                "@crab-dev/css".to_string(),
                PathBuf::from("alias/crab-css.js"),
            )],
            ..ResolveOptions::default()
        },
    )
}

#[test]
fn pnp_dependency_wins_over_valid_bare_package_alias() {
    let resolver = pnp_authoritative_resolver(true);
    assert_eq!(
        resolver
            .resolve(
                "@crab-dev/css",
                Path::new("cache/button/node_modules/@crab-dev/rc-button/esm")
            )
            .unwrap(),
        PathBuf::from("cache/css/node_modules/@crab-dev/css/index.js")
    );
}

#[test]
fn resolved_redirects_preserve_pnp_authority_and_cached_identity() {
    let issuer = Path::new("cache/button/node_modules/@crab-dev/rc-button/esm");
    for declared in [false, true] {
        let mut resolver = pnp_authoritative_resolver(declared);
        resolver.options.resolved_redirects.push((
            PathBuf::from("cache/css/node_modules/@crab-dev/css/index.js"),
            PathBuf::from("alias/crab-css.js"),
        ));
        for _ in 0..2 {
            let result = resolver.resolve("@crab-dev/css", issuer);
            if declared {
                assert_eq!(result.unwrap(), PathBuf::from("alias/crab-css.js"));
            } else {
                assert_eq!(
                    result.unwrap_err().kind(),
                    &ResolveErrorKind::PnpDependency(PnpError::Undeclared)
                );
            }
        }
    }
}

#[test]
fn package_imports_keep_pnp_dependency_authority() {
    let issuer = Path::new("cache/button/node_modules/@crab-dev/rc-button/esm");
    for declared in [false, true] {
        let resolver = pnp_authoritative_resolver(declared);
        assert_eq!(
            resolver.resolve("#local", issuer).unwrap(),
            PathBuf::from("cache/button/node_modules/@crab-dev/rc-button/local.js")
        );
        let resolved = resolver.resolve("#css", issuer);
        if declared {
            assert_eq!(
                resolved.unwrap(),
                PathBuf::from("cache/css/node_modules/@crab-dev/css/index.js")
            );
        } else {
            let error = resolved.unwrap_err();
            assert!(matches!(*error.kind, ResolveErrorKind::PnpDependency(_)));
            assert!(
                error
                    .witnesses
                    .contains(&PathBuf::from("project/.pnp.data.json"))
            );
        }
    }
}

#[test]
fn package_imports_refresh_after_manifest_change() {
    let fs = Arc::new(MemoryFileSystem::new());
    fs.insert("app/package.json", r##"{"imports":{"#value":"./a.js"}}"##);
    fs.insert("app/a.js", "");
    fs.insert("app/b.js", "");
    let resolver = Resolver::new(fs.clone());
    assert_eq!(
        resolver.resolve("#value", Path::new("app")).unwrap(),
        PathBuf::from("app/a.js")
    );
    fs.insert(
        "app/package.json",
        r##"{"imports":{"#value":"./b.js","#new":"./a.js"}}"##,
    );
    resolver.clear_cache();
    assert_eq!(
        resolver.resolve("#value", Path::new("app")).unwrap(),
        PathBuf::from("app/b.js")
    );
    assert_eq!(
        resolver.resolve("#new", Path::new("app")).unwrap(),
        PathBuf::from("app/a.js")
    );
}

#[test]
fn pnp_rejection_is_not_overridden_by_alias_or_components_bridge() {
    let resolver = pnp_authoritative_resolver(false);
    let error = resolver
        .resolve(
            "@crab-dev/css",
            Path::new("cache/button/node_modules/@crab-dev/rc-button/esm"),
        )
        .unwrap_err();
    assert_eq!(
        error.kind(),
        &ResolveErrorKind::PnpDependency(PnpError::Undeclared)
    );
}

fn browser_import_profile() -> ResolutionProfile {
    ResolutionProfile {
        conditions: vec!["browser".into(), "import".into(), "module".into()],
        main_fields: vec!["module".into(), "main".into()],
    }
}

#[test]
fn internal_package_target_bypasses_classic_source_alias() {
    let fs = MemoryFileSystem::from_files([
        (
            "node_modules/@crab-dev/css/package.json",
            r#"{"name":"@crab-dev/css","version":"2.0.0","module":"index.mjs"}"#,
        ),
        (
            "node_modules/@crab-dev/css/index.mjs",
            "export const source = 'package';",
        ),
        ("alias/css.mjs", "export const source = 'alias';"),
    ]);
    let resolver = Resolver::with_options(
        Arc::new(fs),
        ResolveOptions {
            alias: vec![("@crab-dev/css".to_string(), PathBuf::from("alias/css.mjs"))],
            ..ResolveOptions::default()
        },
    );

    assert_eq!(
        resolver
            .resolve_internal_package_with_profile(
                "@crab-dev/css",
                Path::new("src"),
                &browser_import_profile(),
            )
            .unwrap()
            .path,
        PathBuf::from("node_modules/@crab-dev/css/index.mjs")
    );
    assert_eq!(
        resolver.resolve("@crab-dev/css", Path::new("src")).unwrap(),
        PathBuf::from("alias/css.mjs"),
        "source-authored requests must retain normal alias behavior"
    );
}

#[test]
fn internal_package_target_keeps_pnp_declarations_authoritative() {
    let declared = pnp_authoritative_resolver(true);
    assert_eq!(
        declared
            .resolve_internal_package_with_profile(
                "@crab-dev/css",
                Path::new("cache/button/node_modules/@crab-dev/rc-button/esm"),
                &browser_import_profile(),
            )
            .unwrap()
            .path,
        PathBuf::from("cache/css/node_modules/@crab-dev/css/index.js")
    );

    let undeclared = pnp_authoritative_resolver(false);
    let error = undeclared
        .resolve_internal_package_with_profile(
            "@crab-dev/css",
            Path::new("cache/button/node_modules/@crab-dev/rc-button/esm"),
            &browser_import_profile(),
        )
        .unwrap_err();
    assert_eq!(
        error.kind(),
        &ResolveErrorKind::PnpDependency(PnpError::Undeclared)
    );
}

#[test]
fn node_modules_walk_up() {
    let r = resolver(&[("node_modules/lodash/index.js", "//lodash")]);
    assert_eq!(
        r.resolve("lodash", Path::new("src/features/auth")).unwrap(),
        PathBuf::from("node_modules/lodash/index.js")
    );
}

#[test]
fn node_modules_subpath() {
    let r = resolver(&[("node_modules/view-dom/client.js", "//client")]);
    assert_eq!(
        r.resolve("view-dom/client", Path::new(".")).unwrap(),
        PathBuf::from("node_modules/view-dom/client.js")
    );
}

#[test]
fn scoped_package() {
    let r = resolver(&[("node_modules/@babel/core/lib/index.js", "//babel")]);
    assert_eq!(
        r.resolve("@babel/core/lib", Path::new(".")).unwrap(),
        PathBuf::from("node_modules/@babel/core/lib/index.js")
    );
    assert_eq!(
        split_package("@scope/pkg/a/b"),
        ("@scope/pkg".to_string(), "a/b".to_string())
    );
    assert_eq!(
        split_package("view-core"),
        ("view-core".to_string(), String::new())
    );
}

#[test]
fn not_found_errors() {
    let r = resolver(&[("a.js", "x")]);
    assert_eq!(
        r.resolve("./missing", Path::new(".")).unwrap_err().kind(),
        &ResolveErrorKind::NotFound
    );
    assert_eq!(
        r.resolve("nonexistent-pkg", Path::new("."))
            .unwrap_err()
            .kind(),
        &ResolveErrorKind::NotFound
    );
}

#[test]
fn alias_prefix_resolution() {
    let fs = MemoryFileSystem::new();
    fs.insert("proj/src/components/Button.tsx", "//btn");
    fs.insert("proj/src/index.ts", "//idx");
    fs.insert("proj/config.json", "{}");
    let opts = ResolveOptions {
        alias: vec![
            ("@".to_string(), PathBuf::from("proj/src")),
            ("@@".to_string(), PathBuf::from("proj")),
        ],
        ..ResolveOptions::default()
    };
    let r = Resolver::with_options(Arc::new(fs), opts);
    // `@` 精确匹配 → proj/src（补 index）。
    assert_eq!(
        r.resolve("@", Path::new("proj/whatever")).unwrap(),
        PathBuf::from("proj/src/index.ts")
    );
    // `@/components/Button` → proj/src/components/Button.tsx（扩展名补全 + ts-twin 无关）。
    assert_eq!(
        r.resolve("@/components/Button", Path::new("proj/deep/dir"))
            .unwrap(),
        PathBuf::from("proj/src/components/Button.tsx")
    );
    // 最长前缀：`@@/config.json` 命中 `@@` 而非 `@`。
    assert_eq!(
        r.resolve("@@/config.json", Path::new("proj/x")).unwrap(),
        PathBuf::from("proj/config.json")
    );
    // 非别名说明符不受影响。
    assert!(r.resolve("./missing", Path::new("proj/src")).is_err());
}

#[test]
fn cache_returns_same() {
    let r = resolver(&[("src/a.js", "x")]);
    let first = r.resolve("./a", Path::new("src")).unwrap();
    let second = r.resolve("./a", Path::new("src")).unwrap();
    assert_eq!(first, second);
}

#[test]
fn esm_runtime_candidates_cover_jsx_and_mts_without_declarations() {
    let r = resolver(&[
        ("src/Button.jsx", ""),
        ("src/scale.mts", ""),
        ("src/types.d.ts", ""),
    ]);
    let src = Path::new("src");
    assert_eq!(
        r.resolve("./Button.js", src).unwrap(),
        src.join("Button.jsx")
    );
    assert_eq!(
        r.resolve("./scale.mjs", src).unwrap(),
        src.join("scale.mts")
    );
    assert!(r.resolve("./types.js", src).is_err());
}

#[test]
fn side_effects_match_the_nearest_package_and_fail_closed() {
    let fs = MemoryFileSystem::from_files([
        (
            "pkg/package.json",
            r#"{"sideEffects":["**/*.css","./esm/init.mjs","setup.js"]}"#,
        ),
        ("pkg/child/package.json", r#"{"sideEffects":true}"#),
        ("pkg/unknown/package.json", r#"{"sideEffects":["["]}"#),
        ("pkg/empty/package.json", r#"{}"#),
    ]);
    let resolver = Resolver::new(Arc::new(fs));
    assert!(resolver.declared_side_effect_free(Path::new("pkg/esm/button.mjs")));
    for path in [
        "pkg/index.css",
        "pkg/css/button.css",
        "pkg/esm/init.mjs",
        "pkg/lib/setup.js",
        "pkg/child/a.js",
        "pkg/empty/b.js",
        "pkg/unknown/c.js",
    ] {
        assert!(
            !resolver.declared_side_effect_free(Path::new(path)),
            "{path}"
        );
    }
}
