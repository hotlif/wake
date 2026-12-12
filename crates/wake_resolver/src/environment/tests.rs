use super::*;
use crate::{PnpError, ResolveErrorKind};
use wake_common::MemoryFileSystem;

#[test]
fn package_resource_authority_keeps_virtual_locators_and_rejects_escapes() {
    let disk = Arc::new(MemoryFileSystem::new());
    disk.insert(
        "app/.pnp.cjs",
        "module.exports = require('./.pnp.data.json');",
    );
    disk.insert("app/.pnp.data.json", serde_json::json!({"packageRegistryData":[
            [null,[[null,{"packageLocation":"./","packageDependencies":[]}]]],
            ["dep",[
                ["virtual:one",{"packageLocation":"../cache/__virtual__/dep-one/0/dep/","packageDependencies":[]}],
                ["virtual:two",{"packageLocation":"../cache/__virtual__/dep-two/0/dep/","packageDependencies":[]}]
            ]]
        ]}).to_string());
    disk.insert("cache/dep/index.js", "source");
    disk.insert("cache/dep/asset.bin", "resource");
    disk.insert("app/index.js", "source");
    let environment = ResolutionEnvironment::new(disk);
    let issuer = Path::new("cache/__virtual__/dep-one/0/dep/index.js");
    let target = Path::new("cache/__virtual__/dep-one/0/dep/asset.bin");
    assert!(
        environment
            .allows_package_resource(Path::new("app"), issuer, target)
            .unwrap()
    );
    assert_eq!(
        environment.file_system().canonicalize(target).unwrap(),
        target
    );
    for denied in [
        "cache/__virtual__/dep-two/0/dep/asset.bin",
        "cache/other/asset.bin",
        "app/index.js",
    ] {
        assert!(
            !environment
                .allows_package_resource(Path::new("app"), issuer, Path::new(denied))
                .unwrap()
        );
    }
    assert!(
        !environment
            .allows_package_resource(Path::new("app"), Path::new("app/index.js"), target)
            .unwrap()
    );
    assert_eq!(
        environment
            .package_resource_watches(Path::new("app"))
            .unwrap(),
        vec![PackageResourceWatch::Directory("cache/dep".into())]
    );
}

#[test]
fn package_resource_authority_rejects_physical_symlink_escape() {
    struct Linked(MemoryFileSystem);
    impl FileSystem for Linked {
        fn canonicalize(&self, path: &Path) -> std::io::Result<PathBuf> {
            if path == Path::new("cache/dep/escape.bin") {
                Ok("outside/secret.bin".into())
            } else {
                self.0.canonicalize(path)
            }
        }
        fn read(&self, path: &Path) -> std::io::Result<Vec<u8>> {
            self.0.read(path)
        }
        fn read_to_string(&self, path: &Path) -> std::io::Result<String> {
            self.0.read_to_string(path)
        }
        fn exists(&self, path: &Path) -> bool {
            self.0.exists(path)
        }
        fn is_file(&self, path: &Path) -> bool {
            self.0.is_file(path)
        }
        fn is_dir(&self, path: &Path) -> bool {
            self.0.is_dir(path)
        }
        fn read_dir(&self, path: &Path) -> std::io::Result<Vec<PathBuf>> {
            self.0.read_dir(path)
        }
    }
    let disk = MemoryFileSystem::new();
    disk.insert(
        "app/.pnp.cjs",
        "module.exports = require('./.pnp.data.json');",
    );
    disk.insert(
        "app/.pnp.data.json",
        serde_json::json!({"packageRegistryData":[
            [null,[[null,{"packageLocation":"./","packageDependencies":[]}]]],
            ["dep",[["npm:1",{"packageLocation":"../cache/dep/","packageDependencies":[]}]]]
        ]})
        .to_string(),
    );
    disk.insert("cache/dep/index.js", "source");
    disk.insert("cache/dep/escape.bin", "link");
    let environment = ResolutionEnvironment::new(Arc::new(Linked(disk)));
    assert!(
        !environment
            .allows_package_resource(
                Path::new("app"),
                Path::new("cache/dep/index.js"),
                Path::new("cache/dep/escape.bin")
            )
            .unwrap()
    );
}

#[test]
fn node_modules_view_keeps_installed_package_directory_boundaries_literal() {
    let root = normalize(&std::env::temp_dir().join("installed-type-view"));
    let disk = Arc::new(MemoryFileSystem::new());
    disk.insert(
        root.join(".pnp.cjs"),
        "module.exports = require('./.pnp.data.json');",
    );
    let location = "./.yarn/__virtual__/pkg-one/0/cache/pkg.zip/node_modules/pkg/";
    disk.insert(root.join(".pnp.data.json"), serde_json::json!({"packageRegistryData":[
            [null,[[null,{"packageLocation":"./","packageDependencies":[["alias",["pkg","virtual:one"]]]}]]],
            ["pkg",[["virtual:one",{"packageLocation":location,"packageDependencies":[]}]]]
        ]}).to_string());
    let environment = ResolutionEnvironment::new(disk);
    let view = environment.node_modules_view(&root).unwrap();
    for suffix in ["", "index.d.ts"] {
        let path = normalize(&root.join(location).join(suffix));
        assert_eq!(view.resolve(&path).unwrap(), NodeModulesPath::Native(path));
    }
}

#[test]
fn node_modules_view_uses_pnp_visibility_aliases_scopes_and_transitive_authority() {
    let root = normalize(&std::env::temp_dir().join("type-view-project"));
    let cache = root.parent().unwrap().join("type-view-cache");
    let fs = Arc::new(MemoryFileSystem::new());
    fs.insert(
        root.join(".pnp.cjs"),
        "module.exports = require('./.pnp.data.json');",
    );
    fs.insert(root.join(".pnp.data.json"), serde_json::json!({
            "ignorePatternData":"(^|/)ignored/", "enableTopLevelFallback":true,
            "fallbackPool":[["fallback","npm:1"]],
            "packageRegistryData":[
                [null,[[null,{"packageLocation":"./","packageDependencies":[["first",["pkg","npm:1"]],["@scope/tool","npm:1"],["missing",null]]}]]],
                ["pkg",[["npm:1",{"packageLocation":"../type-view-cache/pkg/","packageDependencies":[["peer","npm:1"]]}]]],
                ["peer",[["npm:1",{"packageLocation":"../type-view-cache/peer/","packageDependencies":[]}]]],
                ["@scope/tool",[["npm:1",{"packageLocation":"../type-view-cache/tool/","packageDependencies":[]}]]],
                ["fallback",[["npm:1",{"packageLocation":"../type-view-cache/fallback/","packageDependencies":[]}]]]
            ]
        }).to_string());
    fs.insert(
        root.join("node_modules/undeclared/index.d.ts"),
        "physical shadow",
    );
    let environment = ResolutionEnvironment::new(fs.clone());
    let view = environment.node_modules_view(&root).unwrap();
    assert_eq!(
        view.resolve(&root.join("node_modules")).unwrap(),
        NodeModulesPath::Directory(vec!["@scope".into(), "fallback".into(), "first".into()])
    );
    assert_eq!(
        view.resolve(&root.join("node_modules/@scope")).unwrap(),
        NodeModulesPath::Directory(vec!["tool".into()])
    );
    for (request, expected) in [
        (
            "node_modules/first/index.d.ts",
            cache.join("pkg/index.d.ts"),
        ),
        (
            "src/node_modules/first/node_modules/peer/index.d.ts",
            cache.join("peer/index.d.ts"),
        ),
        (
            "node_modules/@scope/tool/index.d.ts",
            cache.join("tool/index.d.ts"),
        ),
        (
            "node_modules/fallback/index.d.ts",
            cache.join("fallback/index.d.ts"),
        ),
    ] {
        let NodeModulesPath::Projected { path, context } =
            view.resolve(&root.join(request)).unwrap()
        else {
            panic!("{request}");
        };
        assert_eq!(path, expected);
        assert_eq!(context, environment.context_for_issuer(&root).unwrap());
    }
    for request in [
        "node_modules/undeclared/index.d.ts",
        "node_modules/missing/index.d.ts",
        "node_modules/@absent",
        "node_modules/@scope/absent",
    ] {
        assert_eq!(
            view.resolve(&root.join(request)).unwrap(),
            NodeModulesPath::Missing
        );
    }
    let ordinary = root.join("ignored/node_modules/undeclared/index.d.ts");
    assert_eq!(
        view.resolve(&ordinary).unwrap(),
        NodeModulesPath::Native(ordinary)
    );
    let outside = root
        .parent()
        .unwrap()
        .join("unmanaged/node_modules/pkg/file.ts");
    assert_eq!(
        view.resolve(&outside).unwrap(),
        NodeModulesPath::Native(outside)
    );
    let context = view.context_for_issuer(&cache.join("pkg")).unwrap();
    assert_eq!(context, environment.context_for_issuer(&root).unwrap());
    let retained = view.in_context(context);
    assert!(
        matches!(retained.resolve(&cache.join("pkg/node_modules/peer/index.d.ts")).unwrap(),
            NodeModulesPath::Projected { path, .. } if path == cache.join("peer/index.d.ts"))
    );
    for ancestor in [&cache, root.parent().unwrap()] {
        assert_eq!(
            retained
                .resolve(&ancestor.join("node_modules/undeclared/index.d.ts"))
                .unwrap(),
            NodeModulesPath::Missing,
            "ancestor node_modules cannot bypass a PnP rejection"
        );
    }
    fs.insert(root.join("nested/.pnp.cjs"), "broken");
    assert!(
        view.resolve(&root.join("nested/node_modules/first/index.d.ts"))
            .is_err()
    );
}

fn manifest(package_location: &str, ignore_pattern: Option<&str>) -> String {
    let mut value = serde_json::json!({
        "enableTopLevelFallback": false,
        "dependencyTreeRoots": [[null, null]],
        "packageRegistryData": [
            [null, [[null, {
                "packageLocation": "./",
                "packageDependencies": [["ghost", "npm:1.0.0"]]
            }]]],
            ["ghost", [["npm:1.0.0", {
                "packageLocation": package_location,
                "packageDependencies": [["ghost", "npm:1.0.0"]]
            }]]]
        ]
    });
    if let Some(pattern) = ignore_pattern {
        value["ignorePatternData"] = serde_json::Value::String(pattern.to_string());
    }
    value.to_string()
}

fn external_loader(fs: &MemoryFileSystem, root: &str, data: String) {
    fs.insert(
        Path::new(root).join(".pnp.cjs"),
        "module.exports = require('./.pnp.data.json');",
    );
    fs.insert(Path::new(root).join(".pnp.data.json"), data);
}

#[test]
fn malformed_loader_is_final_even_when_node_modules_exists() {
    let fs = Arc::new(MemoryFileSystem::new());
    fs.insert("project/.pnp.cjs", "this is truncated");
    fs.insert("project/node_modules/ghost/index.js", "module.exports = 1");
    let base: Arc<dyn FileSystem> = fs;
    let environment = ResolutionEnvironment::new(base);

    let error = environment
        .resolver()
        .resolve("ghost", Path::new("project/src"))
        .unwrap_err();
    assert!(matches!(error.kind(), ResolveErrorKind::PnpManifest(_)));
}

#[test]
fn package_request_identity_reuses_alias_and_pnp_routing_without_requiring_installation() {
    for mode in ["absent", "managed", "ignored", "malformed"] {
        let fs = Arc::new(MemoryFileSystem::new());
        if mode == "malformed" {
            fs.insert("project/.pnp.cjs", "truncated");
        } else if mode != "absent" {
            external_loader(
                &fs,
                "project",
                manifest(
                    "../cache/ghost/node_modules/ghost/",
                    (mode == "ignored").then_some("^src(?:/|$)"),
                ),
            );
        }
        let environment = ResolutionEnvironment::with_options(
            fs,
            ResolveOptions {
                alias: vec![
                    ("ghost".into(), "project/local.js".into()),
                    ("@".into(), "project/src".into()),
                ],
                ..Default::default()
            },
        );
        let resolver = environment.resolver();
        let issuer = Path::new("project/src");
        assert_eq!(
            resolver.package_request("./relative", issuer).unwrap(),
            None
        );
        assert_eq!(resolver.package_request("#imports", issuer).unwrap(), None);
        assert_eq!(resolver.package_request("@/alias", issuer).unwrap(), None);
        assert_eq!(resolver.package_request("@bad", issuer).unwrap(), None);
        if mode == "malformed" {
            assert!(matches!(
                resolver
                    .package_request("ghost/sub", issuer)
                    .unwrap_err()
                    .kind(),
                ResolveErrorKind::PnpManifest(_)
            ));
        } else {
            assert_eq!(
                resolver.package_request("ghost/sub", issuer).unwrap(),
                (mode != "absent").then_some("ghost")
            );
            assert_eq!(
                resolver
                    .package_request("@scope/missing/deep", issuer)
                    .unwrap(),
                Some("@scope/missing")
            );
        }
    }
}

#[test]
fn explicit_context_owns_external_cache_issuers_without_capturing_other_projects() {
    let fs = Arc::new(MemoryFileSystem::new());
    external_loader(
        &fs,
        "project",
        manifest("../cache/ghost/node_modules/ghost/", None),
    );
    external_loader(
        &fs,
        "nested",
        manifest("../cache/other/node_modules/ghost/", None),
    );
    fs.insert(
        "cache/ghost/node_modules/ghost/index.js",
        "export default 1;",
    );
    fs.insert(
        "cache/other/node_modules/ghost/index.js",
        "export default 2;",
    );
    let environment = ResolutionEnvironment::new(fs.clone());
    let context = environment
        .context_for_issuer(Path::new("project/src"))
        .unwrap();
    assert_ne!(context, ResolutionContext::default());
    let retained =
        ResolutionEnvironment::with_context(fs, ResolveOptions::default(), context.clone());
    assert_eq!(
        retained
            .context_for_issuer(Path::new("cache/ghost/node_modules/ghost"))
            .unwrap(),
        context
    );
    assert_eq!(
        retained
            .resolver()
            .resolve("ghost", Path::new("cache/ghost/node_modules/ghost"))
            .unwrap(),
        PathBuf::from("cache/ghost/node_modules/ghost/index.js")
    );
    assert_eq!(
        retained
            .context_for_issuer(Path::new("unrelated/src"))
            .unwrap(),
        ResolutionContext::default()
    );
    assert_ne!(
        retained
            .context_for_issuer(Path::new("nested/src"))
            .unwrap(),
        context
    );
    assert_eq!(
        retained
            .resolver()
            .resolve("ghost", Path::new("nested/src"))
            .unwrap(),
        PathBuf::from("cache/other/node_modules/ghost/index.js")
    );
    assert_eq!(
        environment
            .context_for_issuer(Path::new("cache/ghost/node_modules/ghost"))
            .unwrap(),
        ResolutionContext::default()
    );
}

#[test]
fn pnp_dependency_rejection_is_final() {
    let fs = Arc::new(MemoryFileSystem::new());
    let data = manifest("../cache/ghost/node_modules/ghost/", None)
        .replace("[[\"ghost\",\"npm:1.0.0\"]]", "[]");
    external_loader(&fs, "project", data);
    fs.insert("project/node_modules/ghost/index.js", "module.exports = 1");
    let base: Arc<dyn FileSystem> = fs;
    let environment = ResolutionEnvironment::new(base);

    let error = environment
        .resolver()
        .resolve("ghost", Path::new("project/src"))
        .unwrap_err();
    assert_eq!(
        error.kind(),
        &ResolveErrorKind::PnpDependency(PnpError::Undeclared)
    );
}

#[test]
fn ignore_pattern_routes_to_classic_node_resolution() {
    let fs = Arc::new(MemoryFileSystem::new());
    external_loader(
        &fs,
        "project",
        manifest(
            "../cache/ghost/node_modules/ghost/",
            Some(r"^ignored(?:/|$)"),
        ),
    );
    fs.insert(
        "project/ignored/node_modules/ghost/index.js",
        "module.exports = 1",
    );
    let base: Arc<dyn FileSystem> = fs;
    let environment = ResolutionEnvironment::new(base);

    assert_eq!(
        environment
            .resolver()
            .resolve("ghost", Path::new("project/ignored/src"))
            .unwrap(),
        PathBuf::from("project/ignored/node_modules/ghost/index.js")
    );
}

#[test]
fn npm_project_uses_installed_tree_and_package_lock_only_invalidates() {
    let fs = Arc::new(MemoryFileSystem::new());
    fs.insert("project/package-lock.json", "{ definitely not valid json");
    // Neither an orphan data file nor a Yarn lock activates PnP.
    fs.insert("project/.pnp.data.json", "{ also not a manifest");
    fs.insert("project/yarn.lock", "not a real Yarn lock");
    let base: Arc<dyn FileSystem> = fs.clone();
    let environment = ResolutionEnvironment::new(base);
    let resolver = environment.resolver();

    let missing = resolver
        .resolve("installed", Path::new("project/src"))
        .unwrap_err();
    assert_eq!(missing.kind(), &ResolveErrorKind::NotFound);

    fs.insert(
        "project/node_modules/installed/package.json",
        r#"{"exports":"./index.js"}"#,
    );
    fs.insert(
        "project/node_modules/installed/index.js",
        "module.exports = 42",
    );
    environment.invalidate_paths([Path::new("project/package-lock.json")]);

    assert_eq!(
        resolver
            .resolve("installed", Path::new("project/src"))
            .unwrap(),
        PathBuf::from("project/node_modules/installed/index.js")
    );
}

#[test]
fn npm_project_keeps_wake_alias_precedence() {
    let fs = Arc::new(MemoryFileSystem::new());
    fs.insert("project/alias/view-core.js", "module.exports = 'alias'");
    fs.insert(
        "project/node_modules/view-core/index.js",
        "module.exports = 'installed'",
    );
    let base: Arc<dyn FileSystem> = fs;
    let environment = ResolutionEnvironment::with_options(
        base,
        ResolveOptions {
            alias: vec![(
                "view-core".to_string(),
                PathBuf::from("project/alias/view-core.js"),
            )],
            ..ResolveOptions::default()
        },
    );

    assert_eq!(
        environment
            .resolver()
            .resolve("view-core", Path::new("project/src"))
            .unwrap(),
        PathBuf::from("project/alias/view-core.js")
    );
}

#[test]
fn absolute_issuer_outside_the_cwd_pnp_tree_stays_classic() {
    let fs = Arc::new(MemoryFileSystem::new());
    external_loader(&fs, "", manifest("cache/ghost/node_modules/ghost/", None));
    let base: Arc<dyn FileSystem> = fs;
    let environment = ResolutionEnvironment::new(base);
    let issuer = std::env::temp_dir().join("wake-unmanaged-issuer/src");

    assert!(!environment.has_pnp_root(&issuer));
    assert_eq!(
        environment
            .resolver()
            .resolve("ghost", &issuer)
            .unwrap_err()
            .kind(),
        &ResolveErrorKind::NotFound
    );
}

#[test]
fn pnp_preserves_non_package_wake_internal_aliases() {
    let fs = Arc::new(MemoryFileSystem::new());
    external_loader(
        &fs,
        "project",
        manifest("../cache/ghost/node_modules/ghost/", None),
    );
    fs.insert(
        "project/.wake/docs/generated/runtime/app.tsx",
        "export const App = 1",
    );
    let base: Arc<dyn FileSystem> = fs;
    let environment = ResolutionEnvironment::with_options(
        base,
        ResolveOptions {
            alias: vec![(
                "@@wake/docs".to_string(),
                PathBuf::from("project/.wake/docs/generated"),
            )],
            ..ResolveOptions::default()
        },
    );

    assert_eq!(
        environment
            .resolver()
            .resolve("@@wake/docs/runtime/app.tsx", Path::new("project/src"))
            .unwrap(),
        PathBuf::from("project/.wake/docs/generated/runtime/app.tsx")
    );
}

#[test]
fn nearest_nested_pnp_root_owns_resolution() {
    let fs = Arc::new(MemoryFileSystem::new());
    external_loader(
        &fs,
        "project",
        manifest("../cache/v1/node_modules/ghost/", None),
    );
    external_loader(
        &fs,
        "project/nested",
        manifest("../../cache/v2/node_modules/ghost/", None),
    );
    fs.insert("cache/v1/node_modules/ghost/index.js", "module.exports = 1");
    fs.insert("cache/v2/node_modules/ghost/index.js", "module.exports = 2");
    let base: Arc<dyn FileSystem> = fs;
    let environment = ResolutionEnvironment::new(base);

    assert_eq!(
        environment
            .resolver()
            .resolve("ghost", Path::new("project/nested/src"))
            .unwrap(),
        PathBuf::from("cache/v2/node_modules/ghost/index.js")
    );
}

#[test]
fn manifest_failure_and_version_switch_recover_after_invalidation() {
    let fs = Arc::new(MemoryFileSystem::new());
    fs.insert("project/.pnp.cjs", "broken");
    fs.insert("cache/v1/node_modules/ghost/index.js", "module.exports = 1");
    fs.insert("cache/v2/node_modules/ghost/index.js", "module.exports = 2");
    let base: Arc<dyn FileSystem> = fs.clone();
    let environment = ResolutionEnvironment::new(base);
    let resolver = environment.resolver();
    assert!(matches!(
        resolver
            .resolve("ghost", Path::new("project/src"))
            .unwrap_err()
            .kind(),
        ResolveErrorKind::PnpManifest(_)
    ));

    external_loader(
        &fs,
        "project",
        manifest("../cache/v1/node_modules/ghost/", None),
    );
    environment.invalidate_paths([Path::new("project/.pnp.cjs")]);
    assert_eq!(
        resolver.resolve("ghost", Path::new("project/src")).unwrap(),
        PathBuf::from("cache/v1/node_modules/ghost/index.js")
    );

    fs.insert(
        "project/.pnp.data.json",
        manifest("../cache/v2/node_modules/ghost/", None),
    );
    environment.invalidate_paths([Path::new("project/.pnp.data.json")]);
    assert_eq!(
        resolver.resolve("ghost", Path::new("project/src")).unwrap(),
        PathBuf::from("cache/v2/node_modules/ghost/index.js")
    );
}

#[test]
fn physical_archive_change_invalidates_only_that_zip_cache() {
    let fs = Arc::new(MemoryFileSystem::new());
    let first = Path::new("cache/first.zip");
    let second = Path::new("cache/second.zip");
    fs.insert(
        first,
        super::super::pnpfs::tests::one_entry_zip("pkg/index.js", b"first-v1"),
    );
    fs.insert(
        second,
        super::super::pnpfs::tests::one_entry_zip("pkg/index.js", b"second-v1"),
    );
    let base: Arc<dyn FileSystem> = fs.clone();
    let environment = ResolutionEnvironment::new(base);
    let projected = environment.file_system();

    assert_eq!(
        projected
            .read(Path::new("cache/first.zip/pkg/index.js"))
            .unwrap(),
        b"first-v1"
    );
    assert_eq!(
        projected
            .read(Path::new("cache/second.zip/pkg/index.js"))
            .unwrap(),
        b"second-v1"
    );

    fs.insert(
        first,
        super::super::pnpfs::tests::one_entry_zip("pkg/index.js", b"first-v2"),
    );
    fs.insert(
        second,
        super::super::pnpfs::tests::one_entry_zip("pkg/index.js", b"second-v2"),
    );
    environment.invalidate_paths([first]);

    assert_eq!(
        projected
            .read(Path::new("cache/first.zip/pkg/index.js"))
            .unwrap(),
        b"first-v2"
    );
    assert_eq!(
        projected
            .read(Path::new("cache/second.zip/pkg/index.js"))
            .unwrap(),
        b"second-v1"
    );
}

#[test]
fn yarn_lock_change_invalidates_every_zip_cache() {
    let fs = Arc::new(MemoryFileSystem::new());
    for archive in ["cache/first.zip", "cache/second.zip"] {
        fs.insert(
            archive,
            super::super::pnpfs::tests::one_entry_zip("pkg/index.js", b"v1"),
        );
    }
    let base: Arc<dyn FileSystem> = fs.clone();
    let environment = ResolutionEnvironment::new(base);
    let projected = environment.file_system();
    for archive in ["cache/first.zip", "cache/second.zip"] {
        assert_eq!(
            projected
                .read(&Path::new(archive).join("pkg/index.js"))
                .unwrap(),
            b"v1"
        );
        fs.insert(
            archive,
            super::super::pnpfs::tests::one_entry_zip("pkg/index.js", b"v2"),
        );
    }

    environment.invalidate_paths([Path::new("project/yarn.lock")]);

    for archive in ["cache/first.zip", "cache/second.zip"] {
        assert_eq!(
            projected
                .read(&Path::new(archive).join("pkg/index.js"))
                .unwrap(),
            b"v2"
        );
    }
}
