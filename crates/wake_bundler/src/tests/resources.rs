use super::*;

#[test]
fn resource_url_skips_binding_without_meta_and_checks_nested_constructors() {
    let fs = MemoryFileSystem::from_files([
        (
            "src/index.js",
            "import './lib.js'; export function run(){throw new Error('import.meta.url')}",
        ),
        (
            "src/lib.js",
            r"globalThis.image = () => new \u0055RL('./logo.svg', import.meta.url);",
        ),
        ("src/logo.svg", "<svg>logo</svg>"),
    ]);
    let before = crate::resource_refs::ANALYSES.get();
    let out = Bundler::new(Arc::new(fs)).build(Path::new("src/index.js"));
    assert!(!out.has_errors(), "{:?}", out.diagnostics);
    assert_eq!(out.assets.len(), 1, "{}", out.bundle);
    assert_eq!(out.assets[0].bytes, b"<svg>logo</svg>");
    assert_eq!(crate::resource_refs::ANALYSES.get() - before, 1);
}

#[test]
fn resource_url_emits_static_asset_and_preserves_suffix() {
    let fs = MemoryFileSystem::from_files([
        (
            "src/index.js",
            "globalThis.image = new URL('./logo.svg?q=1#icon', import.meta.url);",
        ),
        ("src/logo.svg", "<svg>logo</svg>"),
    ]);
    let out = Bundler::new(Arc::new(fs)).build(Path::new("src/index.js"));
    assert!(!out.has_errors(), "{:?}", out.diagnostics);
    assert_eq!(out.assets.len(), 1, "{}", out.bundle);
    assert_eq!(out.assets[0].bytes, b"<svg>logo</svg>");
    assert!(
        out.bundle
            .contains(&format!("/{}?q=1#icon", out.assets[0].file_name)),
        "{}",
        out.bundle
    );
}

#[test]
fn resource_url_decodes_paths_and_encodes_published_names() {
    let fs = MemoryFileSystem::from_files([
        (
            "src/index.js",
            "globalThis.image=new URL('./icon%20%23.svg?v=1#part',import.meta.url);",
        ),
        ("src/icon #.svg", "icon"),
    ]);
    let output = Bundler::new(Arc::new(fs)).build(Path::new("src/index.js"));
    assert!(!output.has_errors(), "{:?}", output.diagnostics);
    assert_eq!(output.assets.len(), 1);
    assert!(output.bundle.contains("icon%20%23."), "{}", output.bundle);
    assert!(output.bundle.contains("?v=1#part"));
}

#[test]
fn resource_url_shadowed_constructor_is_unchanged() {
    let fs = MemoryFileSystem::from_files([(
        "src/index.js",
        "function make(URL) { return new URL('./missing.svg', import.meta.url); } globalThis.make = make;",
    )]);
    let out = Bundler::new(Arc::new(fs)).build(Path::new("src/index.js"));
    assert!(!out.has_errors(), "{:?}", out.diagnostics);
    assert!(out.assets.is_empty());
    assert!(out.bundle.contains("./missing.svg"));
}

#[test]
fn resource_url_missing_file_is_a_build_error() {
    let fs = MemoryFileSystem::from_files([(
        "src/index.js",
        "globalThis.image = new URL('./missing.svg', import.meta.url);",
    )]);
    let out = Bundler::new(Arc::new(fs)).build(Path::new("src/index.js"));
    assert!(
        out.has_errors(),
        "missing resource must not silently succeed"
    );
    assert!(
        out.diagnostics
            .iter()
            .any(|d| d.code.as_deref() == Some("WAKE0304"))
    );
}

#[test]
fn native_worker_is_an_independent_bundle() {
    let fs = MemoryFileSystem::from_files([
        (
            "src/index.js",
            "globalThis.worker = new Worker(new URL('./worker.js', import.meta.url), { type: 'module' });",
        ),
        (
            "src/worker.js",
            "import {answer} from './answer.js'; self.postMessage(answer);",
        ),
        ("src/answer.js", "export const answer = 42;"),
    ]);
    let out = Bundler::new(Arc::new(fs)).build(Path::new("src/index.js"));
    assert!(!out.has_errors(), "{:?}", out.diagnostics);
    assert_eq!(out.module_count, 1);
    assert_eq!(out.assets.len(), 1);
    assert!(out.assets[0].file_name.ends_with(".js"));
    let worker = String::from_utf8(out.assets[0].bytes.clone()).unwrap();
    assert!(worker.contains("postMessage"));
    assert!(worker.contains("42"));
    assert!(worker.contains("__wake_require__"));
    assert!(!worker.contains("from './answer.js'"));
    assert!(out.bundle.contains(&out.assets[0].file_name));
    if node_available() {
        let executed = execute_runtime_differential_bundle(&format!(
            "globalThis.self={{postMessage:x=>process.stdout.write(String(x))}};{worker}"
        ));
        assert!(
            executed.status.success(),
            "{}",
            String::from_utf8_lossy(&executed.stderr)
        );
        assert_eq!(executed.stdout, b"42");
    }
}

#[test]
fn resource_url_changes_invalidate_cached_body() {
    let fs = Arc::new(MemoryFileSystem::from_files([
        (
            "src/index.js",
            "globalThis.image = new URL('./logo.svg', import.meta.url);",
        ),
        ("src/logo.svg", "first"),
    ]));
    let mut bundler = IncrementalBundler::new(fs.clone());
    bundler.enable_load_cache();
    let first = bundler.build(Path::new("src/index.js"));
    fs.insert("src/logo.svg", "second");
    bundler.invalidate_paths(&[PathBuf::from("src/logo.svg")], false);
    let second = bundler.build(Path::new("src/index.js"));
    assert!(!second.has_errors(), "{:?}", second.diagnostics);
    assert_ne!(first.assets[0].file_name, second.assets[0].file_name);
    assert!(second.bundle.contains(&second.assets[0].file_name));
    assert!(!second.bundle.contains(&first.assets[0].file_name));
}

#[test]
fn resource_url_persistent_cache_preserves_literal_provenance() {
    let cache_dir = tempfile::tempdir().unwrap();
    let cache = cache_dir.path().join("resources.cache");
    let fs = Arc::new(MemoryFileSystem::from_files([
        (
            "src/index.js",
            "globalThis.original='./logo.svg';globalThis.image=new URL('./logo.svg',import.meta.url);",
        ),
        ("src/logo.svg", "first"),
    ]));
    let build = || {
        let mut bundler = IncrementalBundler::new(fs.clone());
        bundler
            .enable_minify()
            .enable_persistent_cache(cache.clone());
        let out = bundler.build(Path::new("src/index.js"));
        assert!(!out.has_errors(), "{:?}", out.diagnostics);
        assert!(
            wake_cache_diagnostics(&out).is_empty(),
            "{:?}",
            out.diagnostics
        );
        out
    };
    let first = build();
    assert_eq!(first.bundle, build().bundle);
    fs.insert("src/logo.svg", "second");
    let second = build();
    assert_ne!(first.assets[0].file_name, second.assets[0].file_name);
    assert!(second.bundle.contains(&second.assets[0].file_name));
    assert!(
        second.bundle.contains("./logo.svg"),
        "ordinary string must retain its value"
    );
}

#[test]
fn resource_url_dynamic_and_remote_references_are_unchanged() {
    let fs = MemoryFileSystem::from_files([(
        "src/index.js",
        "globalThis.a=new URL(globalThis.path,import.meta.url);globalThis.b=new URL('https://example.test/a',import.meta.url);",
    )]);
    let out = Bundler::new(Arc::new(fs)).build(Path::new("src/index.js"));
    assert!(!out.has_errors(), "{:?}", out.diagnostics);
    assert!(out.assets.is_empty());
    assert!(out.bundle.contains("https://example.test/a"));
}

#[test]
fn native_worker_dependency_changes_update_public_url() {
    let fs = Arc::new(MemoryFileSystem::from_files([
        (
            "src/index.js",
            "new Worker(new URL('./worker.js', import.meta.url));",
        ),
        (
            "src/worker.js",
            "import { value } from './value.js'; self.postMessage(value);",
        ),
        ("src/value.js", "export const value = 1;"),
    ]));
    let mut bundler = IncrementalBundler::new(fs.clone());
    bundler.enable_load_cache();
    let first = bundler.build(Path::new("src/index.js"));
    fs.insert("src/value.js", "export const value = 2;");
    bundler.invalidate_paths(&[PathBuf::from("src/value.js")], false);
    let second = bundler.build(Path::new("src/index.js"));
    assert!(!second.has_errors(), "{:?}", second.diagnostics);
    assert_ne!(first.assets[0].file_name, second.assets[0].file_name);
    assert!(second.bundle.contains(&second.assets[0].file_name));
}

#[test]
fn resource_url_project_boundary_is_explicit() {
    let fs = MemoryFileSystem::from_files([
        ("app/index.js", "new URL('../outside.svg',import.meta.url);"),
        ("outside.svg", "outside"),
    ]);
    let output = crate::BuildSession::new_one_shot(
        Arc::new(fs),
        crate::BuildOptions {
            project_root: Some(PathBuf::from("app")),
            ..crate::BuildOptions::default()
        },
    )
    .build_once(crate::BuildRequest::new("app/index.js"));
    assert!(output.has_errors());
    assert!(
        output
            .diagnostics
            .iter()
            .any(|d| d.message.contains("project root"))
    );
}

fn external_pnp_resource_fixture(request: &str) -> Arc<MemoryFileSystem> {
    let fs = Arc::new(MemoryFileSystem::new());
    fs.insert(
        "app/.pnp.cjs",
        "module.exports = require('./.pnp.data.json');",
    );
    fs.insert(
        "app/.pnp.data.json",
        serde_json::json!({"packageRegistryData":[
            [null,[[null,{"packageLocation":"./","packageDependencies":[["dep","npm:1"]]}]]],
            ["dep",[["npm:1",{"packageLocation":"../cache/dep/","packageDependencies":[]}]]],
            ["other",[["npm:1",{"packageLocation":"../cache/other/","packageDependencies":[]}]]]
        ]})
        .to_string(),
    );
    fs.insert("app/index.js", "import 'dep';");
    fs.insert(
        "cache/dep/package.json",
        r#"{"name":"dep","main":"index.js"}"#,
    );
    fs.insert(
        "cache/dep/index.js",
        format!("globalThis.resource = new URL('{request}', import.meta.url);"),
    );
    fs.insert("cache/dep/payload.data", "package resource");
    fs.insert("cache/other/payload.data", "other package");
    fs
}

#[test]
fn resource_url_external_pnp_package_is_allowed() {
    let output = crate::BuildSession::new_one_shot(
        external_pnp_resource_fixture("./payload.data"),
        crate::BuildOptions {
            project_root: Some("app".into()),
            ..Default::default()
        },
    )
    .build_once(crate::BuildRequest::new("app/index.js"));
    assert!(!output.has_errors(), "{:?}", output.diagnostics);
    assert_eq!(output.assets.len(), 1);
    assert_eq!(output.assets[0].bytes, b"package resource");
}

#[test]
fn resource_url_external_pnp_package_cannot_escape_to_another_package() {
    let output = crate::BuildSession::new_one_shot(
        external_pnp_resource_fixture("../other/payload.data"),
        crate::BuildOptions {
            project_root: Some("app".into()),
            ..Default::default()
        },
    )
    .build_once(crate::BuildRequest::new("app/index.js"));
    assert!(output.has_errors());
    assert!(
        output
            .diagnostics
            .iter()
            .any(|d| d.code.as_deref() == Some("WAKE0304"))
    );
}

#[test]
fn native_worker_external_pnp_package_keeps_relative_dependency_closure() {
    let fs = external_pnp_resource_fixture("./payload.data");
    fs.insert(
        "cache/dep/index.js",
        "globalThis.worker = new Worker(new URL('./worker.js', import.meta.url));",
    );
    fs.insert(
        "cache/dep/worker.js",
        "import { value } from './value.js'; self.postMessage(value);",
    );
    fs.insert("cache/dep/value.js", "export const value = 42;");
    let output = crate::BuildSession::new_one_shot(
        fs,
        crate::BuildOptions {
            project_root: Some("app".into()),
            ..Default::default()
        },
    )
    .build_once(crate::BuildRequest::new("app/index.js"));
    assert!(!output.has_errors(), "{:?}", output.diagnostics);
    assert_eq!(output.assets.len(), 1);
    if node_available() {
        let worker = String::from_utf8(output.assets[0].bytes.clone()).unwrap();
        let executed = execute_runtime_differential_bundle(&format!(
            "globalThis.self={{postMessage:x=>process.stdout.write(String(x))}};{worker}"
        ));
        assert!(
            executed.status.success(),
            "{}",
            String::from_utf8_lossy(&executed.stderr)
        );
        assert_eq!(String::from_utf8_lossy(&executed.stdout), "42");
    }
}

fn external_pnp_archive_fixture(version: u8) -> Arc<MemoryFileSystem> {
    let fs = external_pnp_resource_fixture("./payload.data");
    fs.insert("app/.pnp.data.json", serde_json::json!({"packageRegistryData":[
        [null,[[null,{"packageLocation":"./","packageDependencies":[["dep","npm:1"]]}]]],
        ["dep",[["npm:1",{"packageLocation":"../cache/dep.zip/node_modules/dep/","packageDependencies":[]}]]]
    ]}).to_string());
    fs.insert("cache/dep.zip", pnp_resource_fixture::archive(version));
    fs
}

#[test]
fn resource_url_external_pnp_archive_replacement_refreshes_resource_and_module() {
    let fs = external_pnp_archive_fixture(1);
    let mut bundler = IncrementalBundler::new(fs.clone());
    bundler.set_project_root("app").enable_load_cache();
    let first = bundler.build(Path::new("app/index.js"));
    assert!(!first.has_errors(), "{:?}", first.diagnostics);
    assert_eq!(first.assets[0].bytes, b"payload-v1");
    fs.insert("cache/dep.zip", pnp_resource_fixture::archive(2));
    bundler.invalidate_paths(&["cache/dep.zip".into()], false);
    let second = bundler.build(Path::new("app/index.js"));
    assert!(!second.has_errors(), "{:?}", second.diagnostics);
    assert_eq!(second.assets[0].bytes, b"payload-v2");
    assert_ne!(first.assets[0].file_name, second.assets[0].file_name);
    assert!(second.bundle.contains(&second.assets[0].file_name));
    if node_available() {
        let output = execute_runtime_differential_bundle(&format!(
            "globalThis.location={{href:'https://example.test/'}};globalThis.document={{baseURI:'https://example.test/'}};{};process.stdout.write(String(globalThis.revision));",
            second.bundle
        ));
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        assert_eq!(String::from_utf8_lossy(&output.stdout), "2");
    }
}

fn worker_archive_project(version: u8) -> Arc<MemoryFileSystem> {
    let fs = external_pnp_archive_fixture(version);
    fs.insert(
        "app/index.js",
        "new Worker(new URL('./worker.js', import.meta.url));",
    );
    fs.insert("app/worker.js", "import 'dep';");
    fs
}

#[test]
fn worker_disk_cache_pnp_archive_replacement_matches_cold() {
    let directory = tempfile::tempdir().unwrap();
    let build = |version, worker_cache_dir| {
        let options = crate::BuildOptions {
            project_root: Some("app".into()),
            worker_cache_dir,
            ..Default::default()
        };
        crate::BuildSession::new(worker_archive_project(version), options)
            .build_entry(Path::new("app/index.js"))
    };
    let dir = Some(directory.path().to_owned());
    let first = build(1, dir.clone());
    let updated = build(2, dir);
    let cold = build(2, None);
    assert!(!first.has_errors(), "{:?}", first.diagnostics);
    assert!(!updated.has_errors(), "{:?}", updated.diagnostics);
    assert!(!cold.has_errors(), "{:?}", cold.diagnostics);
    assert_ne!(updated.bundle, first.bundle);
    assert_eq!(updated.bundle, cold.bundle);
    assert_eq!(updated.assets.len(), cold.assets.len());
    assert!(
        updated
            .assets
            .iter()
            .any(|asset| asset.bytes == b"payload-v2")
    );
    for (cached, cold) in updated.assets.iter().zip(cold.assets) {
        assert_eq!(cached.file_name, cold.file_name);
        assert_eq!(cached.bytes, cold.bytes);
        assert_eq!(cached.owner_module_ids, cold.owner_module_ids);
    }
}

#[test]
fn worker_artifact_pnp_archive_replacement_validates_candidate_filesystem() {
    let request = crate::BuildRequest::new("app/index.js");
    let options = crate::BuildOptions {
        project_root: Some("app".into()),
        ..Default::default()
    };
    let builds = &crate::session::ONE_SHOT_BUILDS;
    let start = builds.get();
    let mut accepted = crate::BuildSession::new(worker_archive_project(1), options.clone());
    let initial = accepted.build_current(request.clone());
    assert!(!initial.has_errors(), "{:?}", initial.diagnostics);
    assert_eq!(initial.assets.len(), 2);
    assert!(
        initial
            .assets
            .iter()
            .any(|asset| asset.bytes == b"payload-v1")
    );
    assert_eq!(builds.get() - start, 1);

    let mut rescan = accepted.fork(worker_archive_project(1), options.clone(), None);
    let unchanged = rescan.build_current(request.clone());
    assert!(!unchanged.has_errors(), "{:?}", unchanged.diagnostics);
    assert_eq!(unchanged.bundle, initial.bundle);
    assert_eq!(builds.get() - start, 1);

    let replacement = worker_archive_project(2);
    let archive = [PathBuf::from("cache/dep.zip")];
    let mut candidate = rescan.fork(
        replacement.clone(),
        options.clone(),
        Some((&archive, false)),
    );
    let changed = candidate.build_current(request.clone());
    assert!(!changed.has_errors(), "{:?}", changed.diagnostics);
    assert_eq!(builds.get() - start, 2);
    assert_ne!(changed.bundle, initial.bundle);
    assert_eq!(changed.assets.len(), 2);
    assert!(
        changed
            .assets
            .iter()
            .any(|asset| asset.bytes == b"payload-v2")
    );

    let cold = crate::BuildSession::new_one_shot(replacement, options).build_once(request);
    assert!(!cold.has_errors(), "{:?}", cold.diagnostics);
    assert_eq!(changed.bundle, cold.bundle);
    assert_eq!(changed.assets.len(), cold.assets.len());
    for (cached, cold) in changed.assets.iter().zip(&cold.assets) {
        assert_eq!(cached.file_name, cold.file_name);
        assert_eq!(cached.bytes, cold.bytes);
        assert_eq!(cached.owner_module_ids, cold.owner_module_ids);
    }
}

#[test]
fn resource_url_project_boundary_uses_filesystem_identity() {
    struct LinkedFs(MemoryFileSystem);
    impl wake_common::FileSystem for LinkedFs {
        fn canonicalize(&self, path: &Path) -> std::io::Result<PathBuf> {
            if path == Path::new("app/linked.svg") {
                Ok(PathBuf::from("outside/logo.svg"))
            } else {
                self.0.canonicalize(path)
            }
        }
        fn read_to_string(&self, path: &Path) -> std::io::Result<String> {
            self.0.read_to_string(path)
        }
        fn read(&self, path: &Path) -> std::io::Result<Vec<u8>> {
            self.0.read(path)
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
    let fs = LinkedFs(MemoryFileSystem::from_files([
        ("app/index.js", "new URL('./linked.svg',import.meta.url);"),
        ("app/linked.svg", "outside"),
    ]));
    let output = crate::BuildSession::new_one_shot(
        Arc::new(fs),
        crate::BuildOptions {
            project_root: Some(PathBuf::from("app")),
            ..crate::BuildOptions::default()
        },
    )
    .build_once(crate::BuildRequest::new("app/index.js"));
    assert!(
        output.has_errors(),
        "physical targets outside the covered root must be rejected"
    );
    assert!(
        output
            .diagnostics
            .iter()
            .any(|d| d.message.contains("project root"))
    );
}

#[test]
fn resource_url_project_boundary_accepts_root_path_aliases() {
    // A Windows long root and an entry under its 8.3 alias have different spellings but one
    // filesystem identity. Model that identity without depending on volume 8.3-name settings.
    struct RootAliasFs(MemoryFileSystem);
    impl wake_common::FileSystem for RootAliasFs {
        fn canonicalize(&self, path: &Path) -> std::io::Result<PathBuf> {
            if path == Path::new("long-project-root") {
                Ok(PathBuf::from("app"))
            } else {
                self.0.canonicalize(path)
            }
        }
        fn read_to_string(&self, path: &Path) -> std::io::Result<String> {
            self.0.read_to_string(path)
        }
        fn read(&self, path: &Path) -> std::io::Result<Vec<u8>> {
            self.0.read(path)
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
    let fs = RootAliasFs(MemoryFileSystem::from_files([
        (
            "app/index.js",
            "new Worker(new URL('./worker.js',import.meta.url));new URL('./logo.svg',import.meta.url);",
        ),
        ("app/worker.js", "self.postMessage('alias-worker');"),
        ("app/logo.svg", "alias-logo"),
    ]));
    let output = crate::BuildSession::new_one_shot(
        Arc::new(fs),
        crate::BuildOptions {
            project_root: Some(PathBuf::from("long-project-root")),
            ..crate::BuildOptions::default()
        },
    )
    .build_once(crate::BuildRequest::new("app/index.js"));
    assert!(!output.has_errors(), "{:?}", output.diagnostics);
    assert_eq!(output.assets.len(), 2);
    for asset in &output.assets {
        assert!(output.bundle.contains(&asset.file_name));
    }
    assert!(
        output
            .assets
            .iter()
            .any(|asset| asset.bytes == b"alias-logo")
    );
    assert!(
        output
            .assets
            .iter()
            .any(|asset| { String::from_utf8_lossy(&asset.bytes).contains("alias-worker") })
    );
}

#[test]
fn native_worker_shared_reference_preserves_all_owners() {
    let fs = MemoryFileSystem::from_files([
        ("src/index.js", "import './a.js'; import './b.js';"),
        (
            "src/a.js",
            "new Worker(new URL('./worker.js',import.meta.url));",
        ),
        (
            "src/b.js",
            "new Worker(new URL('./worker.js',import.meta.url));",
        ),
        ("src/worker.js", "self.postMessage(1);"),
    ]);
    let output = Bundler::new(Arc::new(fs)).build(Path::new("src/index.js"));
    assert!(!output.has_errors(), "{:?}", output.diagnostics);
    assert_eq!(output.assets.len(), 1);
    assert_eq!(output.assets[0].owner_module_ids.len(), 2);
}

#[test]
fn native_worker_cycles_report_a_diagnostic() {
    let fs = MemoryFileSystem::from_files([(
        "src/index.js",
        "new Worker(new URL('./index.js', import.meta.url));",
    )]);
    let out = Bundler::new(Arc::new(fs)).build(Path::new("src/index.js"));
    assert!(out.has_errors());
    assert!(
        out.diagnostics
            .iter()
            .any(|diagnostic| diagnostic.message.contains("recursive Worker build"))
    );
}

#[test]
fn native_worker_resource_urls_use_worker_location_and_public_path() {
    for public_path in ["/app/", "./"] {
        for minify in [false, true] {
            let fs = MemoryFileSystem::from_files([
                (
                    "src/index.js",
                    "new Worker(new URL('./worker.js', import.meta.url),{type:'module'});",
                ),
                (
                    "src/worker.js",
                    "self.postMessage(new URL('./logo.svg', import.meta.url).href);",
                ),
                ("src/logo.svg", "logo"),
            ]);
            let mut bundler = IncrementalBundler::new(Arc::new(fs));
            bundler.set_public_path(public_path);
            if minify {
                bundler.enable_minify();
            }
            let out = bundler.build(Path::new("src/index.js"));
            assert!(!out.has_errors(), "{:?}", out.diagnostics);
            let worker = out
                .assets
                .iter()
                .find(|asset| asset.file_name.ends_with(".js"))
                .unwrap();
            let image = out
                .assets
                .iter()
                .find(|asset| asset.file_name.ends_with(".svg"))
                .unwrap();
            if node_available() {
                let code = format!(
                    "globalThis.location={{href:'https://example.test/app/worker.js'}};globalThis.self={{postMessage:x=>process.stdout.write(x)}};{}",
                    String::from_utf8_lossy(&worker.bytes)
                );
                let executed = execute_runtime_differential_bundle(&code);
                assert!(
                    executed.status.success(),
                    "{}",
                    String::from_utf8_lossy(&executed.stderr)
                );
                assert_eq!(
                    String::from_utf8(executed.stdout).unwrap(),
                    format!("https://example.test/app/{}", image.file_name)
                );
            }
        }
    }
}
