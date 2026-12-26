use super::*;

fn dev_setup_file_system(root: &Path, setup: &DevFederationSetup) -> Arc<dyn FileSystem> {
    let root = super::super::canonical_project_root(root).unwrap();
    Arc::new(
        wake_common::OwnedOverlayFileSystem::try_new(
            Arc::new(OsFileSystem),
            root.join(".wake"),
            setup.generated_inputs.clone(),
        )
        .unwrap(),
    )
}

fn assert_csp_runtime_bootstrap(source: &str) {
    let options = source
        .find("Symbol.for('wake.federation.runtime-options.v1')")
        .expect("stable runtime options symbol");
    let broker = source
        .find("getFederationRuntime(__wake_federation_runtime_options__())")
        .expect("broker created from the resolved runtime options");
    assert!(
        options < broker,
        "runtime options must be resolved before broker creation"
    );
    assert!(
        source.contains("document.querySelectorAll('script[type=\"module\"][src]')"),
        "{source}"
    );
    assert!(!source.contains("getFederationRuntime({global:globalThis})"));
}

#[test]
fn runtime_bootstrap_nonce_source_is_strict_and_explicit_options_take_precedence() {
    assert_csp_runtime_bootstrap(RUNTIME_BOOTSTRAP_SOURCE);
    let node_available = std::process::Command::new("node")
        .arg("--version")
        .output()
        .is_ok_and(|output| output.status.success());
    if !node_available {
        eprintln!("node unavailable; structural CSP bootstrap assertions completed");
        return;
    }

    let directory = tempfile::tempdir().unwrap();
    let execute = |name: &str, setup: &str| {
        let path = directory.path().join(format!("{name}.mjs"));
        let source = format!(
            r#"{setup}
let observed=null,error=null;
function getFederationRuntime(options){{observed=options;return {{}}}}
try {{
{RUNTIME_BOOTSTRAP_SOURCE}
}} catch(cause) {{error={{code:cause?.code??null,message:String(cause?.message??cause)}}}}
process.stdout.write(JSON.stringify({{nonce:observed?.nonce??null,hasNonce:observed!==null&&Object.prototype.hasOwnProperty.call(observed,'nonce'),usesPageGlobal:observed?.global===globalThis,selector:globalThis.__wakeSelector??null,error}}));
"#
        );
        std::fs::write(&path, source).unwrap();
        let executed = std::process::Command::new("node")
            .arg(&path)
            .output()
            .expect("node must execute the generated federation runtime bootstrap");
        assert!(
            executed.status.success(),
            "{}",
            String::from_utf8_lossy(&executed.stderr)
        );
        serde_json::from_slice::<serde_json::Value>(&executed.stdout).unwrap()
    };

    let explicit = execute(
        "explicit",
        r#"const optionsSymbol=Symbol.for('wake.federation.runtime-options.v1');
globalThis[optionsSymbol]=Object.freeze({nonce:'explicit-Nonce_123'});
globalThis.document={querySelectorAll(selector){globalThis.__wakeSelector=selector;return [{src:import.meta.url,nonce:'script-Nonce_456'}]}};"#,
    );
    assert_eq!(explicit["nonce"], "explicit-Nonce_123");
    assert_eq!(explicit["hasNonce"], true);
    assert_eq!(explicit["usesPageGlobal"], true);
    assert_eq!(explicit["selector"], serde_json::Value::Null);
    assert_eq!(explicit["error"], serde_json::Value::Null);

    let script = execute(
        "script",
        r#"globalThis.document={querySelectorAll(selector){globalThis.__wakeSelector=selector;return [{src:'https://other.test/bootstrap.mjs',nonce:'other-Nonce_1'},{src:import.meta.url,nonce:'script-Nonce_456'}]}};"#,
    );
    assert_eq!(script["nonce"], "script-Nonce_456");
    assert_eq!(script["selector"], "script[type=\"module\"][src]");
    assert_eq!(script["error"], serde_json::Value::Null);

    let missing = execute(
        "missing",
        r#"globalThis.document={querySelectorAll(){return [{src:import.meta.url,nonce:''}]}};"#,
    );
    assert_eq!(missing["nonce"], serde_json::Value::Null);
    assert_eq!(missing["hasNonce"], false);
    assert_eq!(missing["usesPageGlobal"], true);
    assert_eq!(missing["error"], serde_json::Value::Null);

    for (name, setup) in [
        (
            "extra-transport",
            "globalThis[Symbol.for('wake.federation.runtime-options.v1')]={nonce:'valid-Nonce_1',transport:{}};",
        ),
        (
            "missing-nonce",
            "globalThis[Symbol.for('wake.federation.runtime-options.v1')]={};",
        ),
        (
            "invalid-nonce",
            "globalThis[Symbol.for('wake.federation.runtime-options.v1')]={nonce:'not a nonce'};",
        ),
        (
            "accessor-nonce",
            "globalThis[Symbol.for('wake.federation.runtime-options.v1')]=Object.defineProperty({},'nonce',{get(){throw new Error('getter executed')}});",
        ),
        (
            "accessor-options-symbol",
            "Object.defineProperty(globalThis,Symbol.for('wake.federation.runtime-options.v1'),{get(){throw new Error('getter executed')}});",
        ),
    ] {
        let invalid = execute(name, setup);
        assert_eq!(invalid["nonce"], serde_json::Value::Null, "{invalid:#}");
        assert_eq!(
            invalid["error"]["code"], "FED_CONFIG_INVALID",
            "{invalid:#}"
        );
        assert!(
            !invalid["error"]["message"]
                .as_str()
                .unwrap()
                .contains("getter executed"),
            "{invalid:#}"
        );
    }
}

fn write(path: &Path, value: &str) {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, value).unwrap();
}

fn build_project(root: &Path, outdir: &str, source_map: bool) -> super::super::BuildResult {
    super::super::build(
        BuildOptions {
            project: super::super::ProjectOptions {
                cwd: Some(root.to_path_buf()),
                config_path: None,
            },
            entry: Some(PathBuf::from("src/main.ts")),
            outdir: Some(PathBuf::from(outdir)),
            source_map,
            ..BuildOptions::default()
        },
        &super::super::CancellationToken::default(),
    )
    .unwrap()
}

fn read_manifest(root: &Path, outdir: &str) -> Manifest {
    serde_json::from_slice(&std::fs::read(root.join(outdir).join(MANIFEST_FILE)).unwrap()).unwrap()
}

fn files_under(root: &Path) -> Vec<PathBuf> {
    fn visit(directory: &Path, files: &mut Vec<PathBuf>) {
        if !directory.is_dir() {
            return;
        }
        let mut entries = std::fs::read_dir(directory)
            .unwrap()
            .map(|entry| entry.unwrap().path())
            .collect::<Vec<_>>();
        entries.sort();
        for path in entries {
            if path.is_dir() {
                visit(&path, files);
            } else {
                files.push(path);
            }
        }
    }

    let mut files = Vec::new();
    visit(root, &mut files);
    files
}

fn build_options_for(root: &Path) -> BuildOptions {
    BuildOptions {
        project: super::super::ProjectOptions {
            cwd: Some(root.to_path_buf()),
            config_path: None,
        },
        entry: Some(PathBuf::from("src/main.ts")),
        write: false,
        ..BuildOptions::default()
    }
}

fn owned_tree_snapshot(tree: &OwnedFileTree) -> BTreeMap<PathBuf, Vec<u8>> {
    tree.iter()
        .map(|(path, contents)| (path.as_path().to_path_buf(), contents.to_vec()))
        .collect()
}

fn valid_remote_lock(manifest_url: &str, build_id: &str) -> FederationLock {
    let mut lock = FederationLock::new();
    lock.remotes.insert(
        wake_federation_contract::ContainerName::new("catalog"),
        wake_federation_contract::RemoteRef {
            manifest_url: manifest_url.to_owned(),
            build_id: BuildId::new(build_id),
            manifest_integrity: digest_bytes(b"manifest").1,
            has_exposes: false,
            types_integrity: None,
            allowed_assets: BTreeMap::from([(
                "https://catalog.example/assets/remote.mjs".to_owned(),
                digest_bytes(b"remote").1,
            )]),
        },
    );
    lock
}

struct CountingFileSystem {
    lock_path: PathBuf,
    lock_reads: std::sync::atomic::AtomicUsize,
}

impl CountingFileSystem {
    fn new(lock_path: PathBuf) -> Self {
        let lock_path = wake_common::OsFileSystem
            .canonicalize(&lock_path)
            .unwrap_or(lock_path);
        Self {
            lock_path,
            lock_reads: std::sync::atomic::AtomicUsize::new(0),
        }
    }

    fn lock_reads(&self) -> usize {
        self.lock_reads.load(std::sync::atomic::Ordering::Acquire)
    }
}

impl FileSystem for CountingFileSystem {
    fn canonicalize(&self, path: &Path) -> std::io::Result<PathBuf> {
        wake_common::OsFileSystem.canonicalize(path)
    }

    fn read_to_string(&self, path: &Path) -> std::io::Result<String> {
        std::fs::read_to_string(path)
    }

    fn read(&self, path: &Path) -> std::io::Result<Vec<u8>> {
        if wake_common::OsFileSystem
            .canonicalize(path)
            .is_ok_and(|path| path == self.lock_path)
        {
            self.lock_reads
                .fetch_add(1, std::sync::atomic::Ordering::AcqRel);
        }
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

    fn read_dir(&self, path: &Path) -> std::io::Result<Vec<PathBuf>> {
        std::fs::read_dir(path)?
            .map(|entry| entry.map(|entry| entry.path()))
            .collect()
    }
}

#[test]
fn production_render_is_pure_complete_and_slot_ordered() {
    let project = tempfile::tempdir().unwrap();
    let root = project.path();
    let config = r#"[federation]
enabled = true
name = "catalog"

[federation.exposes.Zeta]
entry = "src/zeta.ts"
mode = "generic"

[federation.exposes.Alpha]
entry = "src/alpha.ts"
mode = "generic"

[federation.shared.zod]

[federation.shared.view]
"#;
    write(&root.join("wake.config.toml"), config);
    write(&root.join("src/main.ts"), "export const main = true;\n");
    let options = build_options_for(root);
    let prepared = super::super::prepare_build(&options).unwrap();
    let physical_wake = root.join(".wake");
    assert!(!physical_wake.exists());

    let rendered = render_production_inputs(&prepared, &options).unwrap();
    assert!(
        !physical_wake.exists(),
        "render created the physical .wake tree"
    );
    let second_project = tempfile::tempdir().unwrap();
    write(&second_project.path().join("wake.config.toml"), config);
    write(
        &second_project.path().join("src/main.ts"),
        "export const main = true;\n",
    );
    let second_options = build_options_for(second_project.path());
    let second_prepared = super::super::prepare_build(&second_options).unwrap();
    let second_rendered = render_production_inputs(&second_prepared, &second_options).unwrap();
    assert_eq!(
        owned_tree_snapshot(rendered.files()),
        owned_tree_snapshot(second_rendered.files()),
        "production wrappers must not encode their physical project root"
    );
    let inventory = rendered
        .files()
        .inventory()
        .map(|path| path.as_path().to_path_buf())
        .collect::<Vec<_>>();
    assert_eq!(inventory.len(), 4, "{inventory:?}");
    assert!(
        inventory
            .iter()
            .any(|path| path.ends_with("container/expose-0000-Alpha.mjs"))
    );
    assert!(
        inventory
            .iter()
            .any(|path| path.ends_with("container/expose-0001-Zeta.mjs"))
    );
    let container_path = rendered
        .files()
        .inventory()
        .find(|path| {
            path.as_path()
                .file_name()
                .and_then(|name| name.to_str())
                .is_some_and(|name| name.starts_with("container-"))
        })
        .unwrap();
    let container = std::str::from_utf8(rendered.files().get(container_path).unwrap()).unwrap();
    assert!(
        container.find("./expose-0000-Alpha.mjs").unwrap()
            < container.find("./expose-0001-Zeta.mjs").unwrap()
    );
    let shared_path = rendered
        .files()
        .inventory()
        .find(|path| {
            path.as_path()
                .file_name()
                .and_then(|name| name.to_str())
                .is_some_and(|name| name.starts_with("shared-"))
        })
        .unwrap();
    let shared = std::str::from_utf8(rendered.files().get(shared_path).unwrap()).unwrap();
    assert!(shared.find("s0 from \"view\"").unwrap() < shared.find("s1 from \"zod\"").unwrap());

    let rogue = physical_wake.join("federation/generated/rogue.mjs");
    write(&rogue, "physical rogue");
    let before_paths = files_under(&physical_wake);
    let before_bytes = std::fs::read(&rogue).unwrap();
    let rerendered = render_production_inputs(&prepared, &options).unwrap();
    assert_eq!(files_under(&physical_wake), before_paths);
    assert_eq!(std::fs::read(&rogue).unwrap(), before_bytes);
    let overlay: Arc<dyn FileSystem> = Arc::new(
        wake_common::OwnedOverlayFileSystem::try_new(
            Arc::new(OsFileSystem),
            root.join(".wake"),
            rerendered.files().clone(),
        )
        .unwrap(),
    );
    assert!(!overlay.exists(&rogue));
    for path in rerendered.files().inventory() {
        assert!(overlay.is_file(&root.join(".wake").join(path.as_path())));
    }

    write(&root.join("src/alpha.ts"), "export const alpha = true;\n");
    write(&root.join("src/zeta.ts"), "export const zeta = true;\n");
    for package in ["view", "zod"] {
        write(
            &root.join("node_modules").join(package).join("package.json"),
            &format!(r#"{{"name":"{package}","version":"1.0.0","module":"index.js"}}"#),
        );
        write(
            &root.join("node_modules").join(package).join("index.js"),
            "export const value = true;\n",
        );
    }
    let bound = bind_production_generation(&prepared, &options, &rerendered, overlay)
        .unwrap()
        .unwrap();
    let generated_aliases = &bound.container.options.resolve.alias[prepared.aliases.len()..];
    assert_eq!(
        generated_aliases
            .iter()
            .map(|(alias, _)| alias.as_str())
            .collect::<Vec<_>>(),
        [
            "@@@/__wake_federation_expose_0000",
            "@@@/__wake_federation_expose_0001"
        ]
    );
    assert!(generated_aliases[0].1.ends_with("src/alpha.ts"));
    assert!(generated_aliases[1].1.ends_with("src/zeta.ts"));
    let shared_provider = bound.shared_provider.as_ref().unwrap();
    let shared_aliases = &shared_provider.options.resolve.alias[prepared.aliases.len()..];
    assert_eq!(
        shared_aliases
            .iter()
            .map(|(alias, _)| alias.as_str())
            .collect::<Vec<_>>(),
        ["view", "zod"]
    );
}

#[test]
fn disabled_production_render_has_no_files_or_bound_generation() {
    let project = tempfile::tempdir().unwrap();
    let root = project.path();
    write(&root.join("src/main.ts"), "export const main = true;\n");
    let options = build_options_for(root);
    let prepared = super::super::prepare_build(&options).unwrap();
    let rendered = render_production_inputs(&prepared, &options).unwrap();
    assert!(rendered.files().is_empty());
    assert!(
        bind_production_generation(
            &prepared,
            &options,
            &rendered,
            prepared.generation.file_system(),
        )
        .unwrap()
        .is_none()
    );
}

#[test]
fn enabled_production_render_without_shared_omits_the_provider_input() {
    let project = tempfile::tempdir().unwrap();
    let root = project.path();
    write(
        &root.join("wake.config.toml"),
        r#"[federation]
enabled = true
name = "catalog"

[federation.exposes.Button]
entry = "src/button.ts"
mode = "generic"
"#,
    );
    write(&root.join("src/main.ts"), "export const main = true;\n");
    let options = build_options_for(root);
    let prepared = super::super::prepare_build(&options).unwrap();
    let rendered = render_production_inputs(&prepared, &options).unwrap();
    let inventory = rendered
        .files()
        .inventory()
        .map(|path| path.as_path().to_path_buf())
        .collect::<Vec<_>>();
    assert_eq!(inventory.len(), 2, "{inventory:?}");
    assert!(inventory.iter().all(|path| {
        !path
            .file_name()
            .and_then(|name| name.to_str())
            .is_some_and(|name| name.starts_with("shared-"))
    }));
    assert!(!root.join(".wake").exists());
}

#[test]
fn production_bind_reads_and_captures_the_lock_once() {
    let project = tempfile::tempdir().unwrap();
    let root = project.path();
    let manifest_url = "https://catalog.example/wake-federation.json";
    write(
        &root.join("wake.config.toml"),
        &format!(
            r#"[federation]
enabled = true
name = "shell"

[federation.remotes.catalog]
manifest_url = "{manifest_url}"
"#
        ),
    );
    write(&root.join("src/main.ts"), "export const main = true;\n");
    let lock_path = root.join(LOCK_FILE);
    let first_lock = valid_remote_lock(manifest_url, "remote-build-a");
    write(
        &lock_path,
        &serde_json::to_string_pretty(&first_lock).unwrap(),
    );
    let options = build_options_for(root);
    let prepared = super::super::prepare_build(&options).unwrap();
    let rendered = render_production_inputs(&prepared, &options).unwrap();
    let counted = Arc::new(CountingFileSystem::new(lock_path.clone()));
    let generation_fs: Arc<dyn FileSystem> = counted.clone();
    let bound = bind_production_generation(&prepared, &options, &rendered, generation_fs)
        .unwrap()
        .unwrap();
    assert_eq!(counted.lock_reads(), 1);

    let second_lock = valid_remote_lock(manifest_url, "remote-build-b");
    write(
        &lock_path,
        &serde_json::to_string_pretty(&second_lock).unwrap(),
    );
    let captured = bound.lock.as_deref().unwrap();
    let bootstrap = bootstrap_source(
        &prepared,
        "bundle.js",
        &BuildId::new("local-build"),
        &[],
        None,
        Some(captured),
    )
    .unwrap();
    assert!(bootstrap.contains("remote-build-a"), "{bootstrap}");
    assert!(!bootstrap.contains("remote-build-b"), "{bootstrap}");
    assert_eq!(counted.lock_reads(), 1);
}

#[test]
fn all_follow_development_bootstrap_requires_no_lock_snapshot() {
    let project = tempfile::tempdir().unwrap();
    let root = project.path();
    write(
        &root.join("wake.config.toml"),
        r#"[federation]
enabled = true
name = "shell"

[federation.remotes.catalog]
manifest_url = "http://127.0.0.1:4201/wake-federation.json"
dev_follow = true
"#,
    );
    write(&root.join("src/main.ts"), "export const main = true;\n");
    let options = build_options_for(root);
    let prepared = super::super::prepare_build(&options).unwrap();
    let counted = Arc::new(CountingFileSystem::new(root.join(LOCK_FILE)));
    let fs: Arc<dyn FileSystem> = counted.clone();
    let setup = prepare_dev(&prepared, &options, fs, None).unwrap();
    assert_eq!(counted.lock_reads(), 0);
    assert!(
        setup
            .build
            .bootstrap
            .as_deref()
            .unwrap()
            .contains("\"mode\":\"development\"")
    );
}

#[test]
fn pinned_development_bootstrap_uses_the_callers_lock_snapshot() {
    let project = tempfile::tempdir().unwrap();
    let root = project.path();
    let manifest_url = "https://catalog.example/wake-federation.json";
    write(
        &root.join("wake.config.toml"),
        &format!(
            r#"[federation]
enabled = true
name = "shell"

[federation.remotes.catalog]
manifest_url = "{manifest_url}"
dev_follow = false
"#
        ),
    );
    write(&root.join("src/main.ts"), "export const main = true;\n");
    let options = build_options_for(root);
    let prepared = super::super::prepare_build(&options).unwrap();
    let captured = Arc::new(valid_remote_lock(manifest_url, "remote-build-a"));
    write(
        &root.join(LOCK_FILE),
        &serde_json::to_string_pretty(&valid_remote_lock(manifest_url, "remote-build-b")).unwrap(),
    );
    let counted = Arc::new(CountingFileSystem::new(root.join(LOCK_FILE)));
    let fs: Arc<dyn FileSystem> = counted.clone();

    let setup = prepare_dev(&prepared, &options, fs, Some(captured)).unwrap();
    let bootstrap = setup.build.bootstrap.as_deref().unwrap();
    assert!(bootstrap.contains("remote-build-a"), "{bootstrap}");
    assert!(!bootstrap.contains("remote-build-b"), "{bootstrap}");
    assert_eq!(counted.lock_reads(), 0);
}

fn css_policy_container(
    mode: ExposeMode,
    allow_global_css: bool,
    css_owner: u32,
    unscoped: bool,
) -> BuiltContainer {
    let entry = wake_bundler::OutputChunk {
        name: "container".to_owned(),
        file_name: "container.js".to_owned(),
        code: "globalThis.__container = true;".to_owned(),
        kind: wake_bundler::ChunkKind::Initial,
        is_entry: true,
        chunk_id: 0,
        module_ids: vec![0],
        imports: Vec::new(),
        dynamic_imports: vec!["button.js".to_owned()],
        styles: Vec::new(),
        source_map: None,
    };
    let expose = wake_bundler::OutputChunk {
        name: "expose-0000-Button".to_owned(),
        file_name: "button.js".to_owned(),
        code: "globalThis.__button = true;".to_owned(),
        kind: wake_bundler::ChunkKind::Async,
        is_entry: false,
        chunk_id: 1,
        module_ids: vec![1],
        imports: Vec::new(),
        dynamic_imports: vec!["lazy.js".to_owned()],
        styles: (css_owner == 1)
            .then(|| "button.css".to_owned())
            .into_iter()
            .collect(),
        source_map: None,
    };
    let lazy = wake_bundler::OutputChunk {
        name: "lazy".to_owned(),
        file_name: "lazy.js".to_owned(),
        code: "globalThis.__lazy = true;".to_owned(),
        kind: wake_bundler::ChunkKind::Async,
        is_entry: false,
        chunk_id: 2,
        module_ids: vec![2],
        imports: Vec::new(),
        dynamic_imports: Vec::new(),
        styles: (css_owner == 2)
            .then(|| "button.css".to_owned())
            .into_iter()
            .collect(),
        source_map: None,
    };
    BuiltContainer {
        directory: "federation/catalog/container".to_owned(),
        output: BuildOutput {
            hot: None,
            component_plan: None,
            browser_startup: None,
            bundle: entry.code.clone(),
            module_count: 3,
            updated_module_count: 3,
            cached_module_count: 0,
            diagnostics: Vec::new(),
            chunks: vec![entry, expose, lazy],
            entry_chunk: 0,
            assets: vec![wake_bundler::OutputAsset {
                file_name: "button.css".to_owned(),
                bytes: b"body{color:red}".to_vec(),
                is_css: true,
                owner_module_ids: vec![css_owner],
                unscoped_css_owner_module_ids: unscoped.then_some(css_owner).into_iter().collect(),
            }],
        },
        exposes: BTreeMap::from([(
            ExposeKey::new("./Button"),
            BuiltExposeRoot {
                config: ExposeConfig {
                    entry: "src/button.tsx".to_owned(),
                    mode,
                    scope: if mode == ExposeMode::Isolated {
                        "view17".to_owned()
                    } else {
                        "view18".to_owned()
                    },
                    shadow: if mode == ExposeMode::Isolated {
                        wake_federation_contract::ShadowMode::Open
                    } else {
                        wake_federation_contract::ShadowMode::None
                    },
                    allow_global_css,
                },
                chunk_name: "expose-0000-Button".to_owned(),
                loader_export: "e0".to_owned(),
            },
        )]),
    }
}

#[test]
fn host_rendered_css_policy_is_fail_closed_across_the_full_chunk_closure() {
    for owner in [1, 2] {
        let error = match materialize_container(
            "catalog",
            &BuildId::new("build-css-policy"),
            &css_policy_container(ExposeMode::HostRendered, false, owner, true),
            ProductionSourceMapMode::Hidden,
        ) {
            Ok(_) => panic!("unscoped CSS must fail the host-rendered boundary"),
            Err(error) => error,
        };
        assert_eq!(error.code, FederationErrorCode::ConfigInvalid.as_str());
        assert!(error.message.contains("button.css"), "{}", error.message);
    }

    for container in [
        css_policy_container(ExposeMode::HostRendered, true, 1, true),
        css_policy_container(ExposeMode::HostRendered, false, 1, false),
        css_policy_container(ExposeMode::Isolated, false, 1, true),
    ] {
        materialize_container(
            "catalog",
            &BuildId::new("build-css-policy"),
            &container,
            ProductionSourceMapMode::Hidden,
        )
        .expect("allowed CSS boundary");
    }
}

#[test]
fn remote_build_emits_immutable_manifest_types_and_namespaced_maps() {
    let project = tempfile::tempdir().unwrap();
    let root = project.path();
    write(
        &root.join("wake.config.toml"),
        r#"[federation]
enabled = true
name = "catalog"

[federation.exposes.Button]
entry = "src/button.ts"
mode = "generic"
"#,
    );
    write(&root.join("src/main.ts"), "globalThis.__host = true;\n");
    write(
        &root.join("src/button.ts"),
        "export const label: string = 'federated'; export const load: () => Promise<typeof import('./lazy')> = () => import('./lazy');\n",
    );
    write(
        &root.join("src/lazy.ts"),
        "export const lazyLabel: string = 'lazy-federated';\n",
    );

    let mapped = build_project(root, "dist-mapped", true);
    let mapped_manifest = read_manifest(root, "dist-mapped");
    mapped_manifest.validate().unwrap();
    let button = &mapped_manifest.exposes[&ExposeKey::from("./Button")];
    let map = button.source_map.as_ref().expect("entry source map");
    let map_text = std::fs::read_to_string(
        root.join("dist-mapped")
            .join(map.url.trim_start_matches("./")),
    )
    .unwrap();
    assert!(map_text.contains(&format!("wake://catalog@{}/", mapped_manifest.build_id)));
    let remote_map = mapped_manifest
        .remote_entry_source_map
        .as_ref()
        .expect("embedded container entry source map");
    let remote_map_text = std::fs::read_to_string(
        root.join("dist-mapped")
            .join(remote_map.url.trim_start_matches("./")),
    )
    .unwrap();
    assert!(remote_map_text.contains(&format!("wake://catalog@{}/", mapped_manifest.build_id)));
    let async_map = button
        .asynchronous_assets
        .iter()
        .filter(|asset| asset.kind == AssetKind::SourceMap)
        .find_map(|asset| {
            let text = std::fs::read_to_string(
                root.join("dist-mapped")
                    .join(asset.url.trim_start_matches("./")),
            )
            .unwrap();
            text.contains("src/lazy.ts").then_some((asset, text))
        })
        .expect("lazy chunk source map");
    let types = mapped_manifest.types.as_ref().expect("declaration bundle");
    assert_eq!(types.build_id, mapped_manifest.build_id);
    assert!(
        root.join("dist-mapped")
            .join(format!(
                "federation/catalog/{}/types/index.d.ts",
                mapped_manifest.build_id
            ))
            .is_file()
    );
    let remote_entry = std::fs::read_to_string(
        root.join("dist-mapped")
            .join(mapped_manifest.remote_entry.url.trim_start_matches("./")),
    )
    .unwrap();
    assert!(remote_entry.contains("registerContainer"));
    assert!(remote_entry.contains("Symbol.for('wake.federation.v1')"));
    let html = std::fs::read_to_string(root.join("dist-mapped/index.html")).unwrap();
    assert!(html.contains("type=\"module\" src=\"/wake-federation-bootstrap.mjs\""));
    assert!(!html.contains(&format!(
                "src=\"/{}\"",
                mapped_manifest.exposes[&ExposeKey::from("./Button")]
                    .entry
                    .url
            )));
    assert!(
        mapped
            .files
            .iter()
            .any(|file| file.kind == OutputFileKind::FederationManifest)
    );

    let hidden_root = root.join(format!(
        ".wake/federation/source-maps/catalog/{}",
        mapped_manifest.build_id
    ));
    assert!(
        !hidden_root.exists(),
        "public source maps must not also populate the hidden sink"
    );

    let plain = build_project(root, "dist-plain", false);
    let plain_manifest = read_manifest(root, "dist-plain");
    let plain_button = &plain_manifest.exposes[&ExposeKey::from("./Button")];
    assert_eq!(mapped_manifest.build_id, plain_manifest.build_id);
    assert_eq!(button.entry.content_hash, plain_button.entry.content_hash);
    assert!(plain_button.source_map.is_none());
    assert!(plain_manifest.remote_entry_source_map.is_none());
    assert!(
        plain_button
            .asynchronous_assets
            .iter()
            .all(|asset| asset.kind != AssetKind::SourceMap)
    );
    assert!(
        files_under(&root.join("dist-plain"))
            .iter()
            .all(|path| path.extension().and_then(|value| value.to_str()) != Some("map")),
        "hidden source maps must not be copied to the public outdir"
    );
    assert!(
        plain
            .files
            .iter()
            .all(|file| { file.kind != OutputFileKind::SourceMap && !file.path.ends_with(".map") }),
        "hidden source maps must not be reported as public BuildResult files"
    );

    let hidden_maps = files_under(&hidden_root);
    assert!(hidden_maps.len() >= 3, "{hidden_maps:?}");
    let hidden_remote = hidden_root.join(
        mapped_manifest
            .remote_entry
            .url
            .rsplit('/')
            .next()
            .map(|name| format!("{name}.map"))
            .unwrap(),
    );
    let hidden_expose = hidden_root.join("container").join(format!(
        "{}.map",
        button.entry.url.rsplit('/').next().unwrap()
    ));
    assert_eq!(
        std::fs::read_to_string(hidden_remote).unwrap(),
        remote_map_text
    );
    assert_eq!(std::fs::read_to_string(hidden_expose).unwrap(), map_text);
    assert!(hidden_maps.iter().any(|path| {
        std::fs::read_to_string(path)
            .unwrap()
            .contains("src/lazy.ts")
    }));
    assert!(hidden_maps.iter().all(|path| {
        std::fs::read_to_string(path)
            .unwrap()
            .contains(&format!("wake://catalog@{}/", plain_manifest.build_id))
    }));

    let javascript_assets = |manifest: &Manifest| {
        let mut assets = BTreeMap::new();
        assets.insert(
            manifest.remote_entry.url.clone(),
            manifest.remote_entry.content_hash.clone(),
        );
        for expose in manifest.exposes.values() {
            for asset in std::iter::once(&expose.entry)
                .chain(&expose.synchronous_assets)
                .chain(&expose.asynchronous_assets)
                .filter(|asset| asset.kind == AssetKind::JavaScript)
            {
                assets.insert(asset.url.clone(), asset.content_hash.clone());
            }
        }
        assets
    };
    let mapped_javascript = javascript_assets(&mapped_manifest);
    assert_eq!(mapped_javascript, javascript_assets(&plain_manifest));
    for url in mapped_javascript.keys() {
        assert_eq!(
            std::fs::read(root.join("dist-mapped").join(url.trim_start_matches("./"))).unwrap(),
            std::fs::read(root.join("dist-plain").join(url.trim_start_matches("./"))).unwrap(),
            "hidden/public source map modes must not change JavaScript `{url}`"
        );
        let source =
            std::fs::read_to_string(root.join("dist-plain").join(url.trim_start_matches("./")))
                .unwrap();
        assert!(!source.contains("sourceMappingURL"), "{url}: {source}");
    }
    assert!(async_map.1.contains("src/lazy.ts"));
}

#[test]
fn canonical_build_identity_ignores_deployment_metadata_but_tracks_runtime_policy() {
    let remote_name = wake_federation_contract::ContainerName::new("shell");
    let expose_key = ExposeKey::new("./Button");
    let baseline = wake_federation_contract::FederationConfig {
        enabled: true,
        name: wake_federation_contract::ContainerName::new("catalog"),
        remotes: BTreeMap::from([(
            remote_name.clone(),
            wake_federation_contract::RemoteConfig {
                manifest_url: "https://shell-a.example/wake-federation.json".to_owned(),
                allowed_origins: vec!["https://shell-a.example".to_owned()],
                dev_follow: true,
            },
        )]),
        exposes: BTreeMap::from([(
            expose_key.clone(),
            ExposeConfig {
                entry: "src/button.ts".to_owned(),
                mode: ExposeMode::Generic,
                scope: "default".to_owned(),
                shadow: wake_federation_contract::ShadowMode::None,
                allow_global_css: false,
            },
        )]),
        shared: BTreeMap::new(),
    };
    let projected_build_id = |config: &wake_federation_contract::FederationConfig| {
        build_id_from_identity_inputs(&[
            ("container/output.mjs".to_owned(), b"same-output".to_vec()),
            (
                "federation-policy.json".to_owned(),
                canonical_federation_identity_bytes(config, &[], "chrome>=120"),
            ),
        ])
    };

    let mut deployment_only = baseline.clone();
    let remote = deployment_only.remotes.get_mut(&remote_name).unwrap();
    remote.manifest_url = "https://shell-b.example/cdn/manifest.json".to_owned();
    remote.allowed_origins = vec![
        "https://backup.example".to_owned(),
        "https://shell-b.example".to_owned(),
    ];
    remote.dev_follow = false;
    assert_eq!(
        projected_build_id(&baseline),
        projected_build_id(&deployment_only),
        "deployment URLs, origin policy, and development follow mode are not producer identity"
    );

    let mut runtime_policy = baseline.clone();
    runtime_policy.exposes.get_mut(&expose_key).unwrap().scope = "isolated".to_owned();
    assert_ne!(
        projected_build_id(&baseline),
        projected_build_id(&runtime_policy),
        "an exposed module's runtime scope is canonical build identity"
    );
}

#[test]
fn production_host_fails_closed_without_remote_lock() {
    let project = tempfile::tempdir().unwrap();
    let root = project.path();
    write(
        &root.join("wake.config.toml"),
        r#"[federation]
enabled = true
name = "shell"

[federation.remotes.catalog]
manifest_url = "https://catalog.example/wake-federation.json"
"#,
    );
    write(&root.join("src/main.ts"), "globalThis.__host = true;\n");
    let error = super::super::build(
        BuildOptions {
            project: super::super::ProjectOptions {
                cwd: Some(root.to_path_buf()),
                config_path: None,
            },
            entry: Some(PathBuf::from("src/main.ts")),
            ..BuildOptions::default()
        },
        &super::super::CancellationToken::default(),
    )
    .unwrap_err();
    assert_eq!(error.code, "FED_LOCK_REQUIRED");
}

#[test]
fn type_only_build_changes_keep_identical_javascript_on_distinct_build_scoped_urls() {
    let project = tempfile::tempdir().unwrap();
    let root = project.path();
    write(
        &root.join("wake.config.toml"),
        r#"[federation]
enabled = true
name = "catalog"

[federation.exposes.Button]
entry = "src/button.ts"
mode = "generic"
"#,
    );
    write(&root.join("src/main.ts"), "globalThis.__host = true;\n");
    write(
        &root.join("src/button.ts"),
        "export interface Props { label: string } export const value = 1;\n",
    );
    build_project(root, "dist-one", false);
    let first = read_manifest(root, "dist-one");

    write(
        &root.join("src/button.ts"),
        "export interface Props { label: string; count?: number } export const value = 1;\n",
    );
    build_project(root, "dist-two", false);
    let second = read_manifest(root, "dist-two");

    assert_ne!(first.build_id, second.build_id);
    let first_button = &first.exposes[&ExposeKey::from("./Button")];
    let second_button = &second.exposes[&ExposeKey::from("./Button")];
    assert_eq!(
        first_button.entry.content_hash, second_button.entry.content_hash,
        "type-only edits must leave the expose JavaScript bytes unchanged"
    );
    assert_ne!(first_button.entry.url, second_button.entry.url);
    assert!(first_button.entry.url.contains(first.build_id.as_str()));
    assert!(second_button.entry.url.contains(second.build_id.as_str()));
    assert_ne!(first.remote_entry.url, second.remote_entry.url);
    assert!(first.remote_entry.url.contains(first.build_id.as_str()));
    assert!(second.remote_entry.url.contains(second.build_id.as_str()));
    assert!(
        first
            .types
            .as_ref()
            .unwrap()
            .url
            .contains(first.build_id.as_str())
    );
    assert!(
        second
            .types
            .as_ref()
            .unwrap()
            .url
            .contains(second.build_id.as_str())
    );
}

#[test]
fn standalone_federation_owns_only_its_output_and_rejects_inputs() {
    use super::super::{FederationBuildOptions, build_federation};
    let project = tempfile::tempdir().unwrap();
    let root = project.path();
    write(
        &root.join("wake.config.toml"),
        "[federation]\nenabled=true\nname='catalog'\n[federation.exposes.Button]\nentry='src/button.ts'\nmode='generic'\n",
    );
    let entry = root.join("src/button.ts");
    write(&entry, "export const button: string = 'first';");
    let options = FederationBuildOptions {
        project: build_options_for(root).project,
        ..Default::default()
    };
    let run = || build_federation(options.clone(), &CancellationToken::default());
    let first = run().unwrap();
    let output = root.join("dist-federation");
    let manifest = read_manifest(root, "dist-federation");
    let previous = std::fs::read(output.join(MANIFEST_FILE)).unwrap();
    let old_entry = output.join(&manifest.remote_entry.url);
    assert!(old_entry.is_file());
    assert!(!first.files.iter().any(|f| f.path.ends_with(".map")));
    assert!(!files_under(&root.join(".wake/federation/source-maps")).is_empty());

    write(&entry, "export const button: string = 'second';");
    let cancelled = CancellationToken::default();
    cancelled.cancel();
    assert_eq!(
        build_federation(options.clone(), &cancelled)
            .unwrap_err()
            .code,
        "WAKE_CANCELLED"
    );
    assert_eq!(std::fs::read(output.join(MANIFEST_FILE)).unwrap(), previous);
    write(
        &entry,
        "import './missing'; export const button: string = 'broken';",
    );
    assert!(run().is_err());
    assert!(old_entry.is_file());
    assert_eq!(std::fs::read(output.join(MANIFEST_FILE)).unwrap(), previous);

    write(&entry, "export const button: string = 'second';");
    run().unwrap();
    assert!(!old_entry.exists());
    assert_ne!(
        read_manifest(root, "dist-federation").build_id,
        manifest.build_id
    );
    let dependency = output.join("input.ts");
    write(&dependency, "export const text = 'protected';");
    write(
        &entry,
        "import { text } from '../dist-federation/input'; export const button: string = text;",
    );
    assert_eq!(run().unwrap_err().code, "WAKE_CONFIG");
    assert!(dependency.is_file());
}

#[test]
fn standalone_federation_supports_shared_only_providers() {
    let project = tempfile::tempdir().unwrap();
    let root = project.path();
    write(
        &root.join("wake.config.toml"),
        "[federation]\nenabled=true\nname='catalog'\n[federation.shared.demo]\nfallback=true\n",
    );
    write(
        &root.join("node_modules/demo/package.json"),
        r#"{"name":"demo","version":"1.0.0","main":"index.js"}"#,
    );
    write(
        &root.join("node_modules/demo/index.js"),
        "export const value = 'demo';",
    );
    let result = super::super::build_federation(
        super::super::FederationBuildOptions {
            project: build_options_for(root).project,
            ..Default::default()
        },
        &CancellationToken::default(),
    )
    .unwrap();
    let manifest = read_manifest(root, "dist-federation");
    manifest.validate().unwrap();
    assert!(manifest.exposes.is_empty() && manifest.types.is_none());
    assert_eq!(manifest.shared.offers.len(), 1);
    assert!(
        result
            .files
            .iter()
            .any(|f| f.kind == OutputFileKind::FederationShared)
    );
    assert!(
        !result
            .files
            .iter()
            .any(|f| f.kind == OutputFileKind::FederationBootstrap)
    );
}

#[test]
fn application_only_change_keeps_the_federation_build_identity() {
    let project = tempfile::tempdir().unwrap();
    let root = project.path();
    write(
        &root.join("wake.config.toml"),
        r#"[federation]
enabled = true
name = "catalog"

[federation.exposes.Button]
entry = "src/button.ts"
mode = "generic"
"#,
    );
    write(
        &root.join("src/main.ts"),
        "globalThis.__application = 'first';\n",
    );
    write(
        &root.join("src/button.ts"),
        "export const button: string = 'stable';\n",
    );
    build_project(root, "dist-one", false);
    let first = read_manifest(root, "dist-one");
    let first_application = std::fs::read(root.join("dist-one/bundle.js")).unwrap();

    write(
        &root.join("src/main.ts"),
        "globalThis.__application = 'second';\n",
    );
    build_project(root, "dist-two", false);
    let second = read_manifest(root, "dist-two");
    let second_application = std::fs::read(root.join("dist-two/bundle.js")).unwrap();

    assert_eq!(first.build_id, second.build_id);
    assert_ne!(first_application, second_application);
}

#[test]
fn failed_container_view_preserves_the_complete_last_published_generation() {
    let project = tempfile::tempdir().unwrap();
    let root = project.path();
    write(
        &root.join("wake.config.toml"),
        r#"[federation]
enabled = true
name = "catalog"

[federation.exposes.Button]
entry = "src/button.ts"
mode = "generic"
"#,
    );
    write(
        &root.join("src/main.ts"),
        "globalThis.__generation = 'application-v1';\n",
    );
    write(
        &root.join("src/button.ts"),
        "export const button = 'container-v1';\n",
    );
    build_project(root, "dist", false);
    let published = files_under(&root.join("dist"))
        .into_iter()
        .map(|path| {
            let relative = path.strip_prefix(root.join("dist")).unwrap().to_path_buf();
            (relative, std::fs::read(path).unwrap())
        })
        .collect::<BTreeMap<_, _>>();

    write(
        &root.join("src/main.ts"),
        "globalThis.__generation = 'application-v2-must-not-publish';\n",
    );
    write(
        &root.join("src/button.ts"),
        "import './broken.scss'; export const button: string = 'container-v2';\n",
    );
    write(&root.join("src/broken.scss"), "$color: red;\n");
    let error = super::super::build(
        BuildOptions {
            project: super::super::ProjectOptions {
                cwd: Some(root.to_path_buf()),
                config_path: None,
            },
            entry: Some(PathBuf::from("src/main.ts")),
            outdir: Some(PathBuf::from("dist")),
            ..BuildOptions::default()
        },
        &super::super::CancellationToken::default(),
    )
    .unwrap_err();
    assert_eq!(error.code, "WAKE_BUILD");

    let after = files_under(&root.join("dist"))
        .into_iter()
        .map(|path| {
            let relative = path.strip_prefix(root.join("dist")).unwrap().to_path_buf();
            (relative, std::fs::read(path).unwrap())
        })
        .collect::<BTreeMap<_, _>>();
    assert_eq!(after, published);
    assert!(
        after
            .values()
            .any(|bytes| { String::from_utf8_lossy(bytes).contains("application-v1") })
    );
    assert!(after.values().all(|bytes| {
        !String::from_utf8_lossy(bytes).contains("application-v2-must-not-publish")
    }));
}

#[test]
fn two_exposes_share_one_common_chunk_with_independent_initial_closures() {
    let project = tempfile::tempdir().unwrap();
    let root = project.path();
    write(
        &root.join("wake.config.toml"),
        r#"[federation]
enabled = true
name = "catalog"

[federation.exposes.Alpha]
entry = "src/alpha.ts"
mode = "generic"

[federation.exposes.Beta]
entry = "src/beta.ts"
mode = "generic"
"#,
    );
    write(&root.join("src/main.ts"), "globalThis.__host = true;\n");
    write(
        &root.join("src/common.ts"),
        "export const common: string = 'COMMON_IMPLEMENTATION';\n",
    );
    write(
        &root.join("src/alpha.ts"),
        "import alphaImage from './alpha.png'; import sharedFont from './shared.woff2'; import { common } from './common'; export const alpha: string = 'A:' + common + alphaImage + sharedFont;\n",
    );
    write(
        &root.join("src/beta.ts"),
        "import betaImage from './beta.png'; import sharedFont from './shared.woff2'; import { common } from './common'; export const beta: string = 'B:' + common + betaImage + sharedFont;\n",
    );
    std::fs::write(root.join("src/alpha.png"), vec![1_u8; 5000]).unwrap();
    std::fs::write(root.join("src/beta.png"), vec![2_u8; 5000]).unwrap();
    std::fs::write(root.join("src/shared.woff2"), vec![3_u8; 5000]).unwrap();

    build_project(root, "dist", false);
    let manifest = read_manifest(root, "dist");
    let alpha = &manifest.exposes[&ExposeKey::from("./Alpha")];
    let beta = &manifest.exposes[&ExposeKey::from("./Beta")];
    assert_ne!(alpha.entry.url, beta.entry.url);
    assert!(!alpha.synchronous_assets.contains(&beta.entry));
    assert!(!beta.synchronous_assets.contains(&alpha.entry));
    assert!(!alpha.asynchronous_assets.contains(&beta.entry));
    assert!(!beta.asynchronous_assets.contains(&alpha.entry));

    let alpha_js = alpha
        .synchronous_assets
        .iter()
        .filter(|asset| asset.kind == AssetKind::JavaScript)
        .collect::<Vec<_>>();
    let beta_js = beta
        .synchronous_assets
        .iter()
        .filter(|asset| asset.kind == AssetKind::JavaScript)
        .collect::<Vec<_>>();
    let common = alpha_js
        .iter()
        .find(|asset| beta_js.iter().any(|candidate| candidate.url == asset.url))
        .expect("both expose closures must preload one common JavaScript chunk");
    let common_code =
        std::fs::read_to_string(root.join("dist").join(common.url.trim_start_matches("./")))
            .unwrap();
    assert!(common_code.contains("COMMON_IMPLEMENTATION"));
    let hidden_container_maps = files_under(&root.join(format!(
        ".wake/federation/source-maps/catalog/{}/container",
        manifest.build_id
    )));
    assert!(
        hidden_container_maps.iter().any(|path| {
            std::fs::read_to_string(path)
                .unwrap()
                .contains("src/common.ts")
        }),
        "the common shared chunk must have a hidden source map: {hidden_container_maps:?}"
    );

    let other_names = |expose: &ExposedModule| {
        expose
            .synchronous_assets
            .iter()
            .chain(&expose.asynchronous_assets)
            .filter(|asset| asset.kind == AssetKind::Other)
            .map(|asset| asset.url.rsplit('/').next().unwrap().to_owned())
            .collect::<BTreeSet<_>>()
    };
    let alpha_other = other_names(alpha);
    let beta_other = other_names(beta);
    assert!(
        alpha_other.iter().any(|name| name.starts_with("alpha.")),
        "{alpha_other:?}"
    );
    assert!(
        !alpha_other.iter().any(|name| name.starts_with("beta.")),
        "{alpha_other:?}"
    );
    assert!(
        beta_other.iter().any(|name| name.starts_with("beta.")),
        "{beta_other:?}"
    );
    assert!(
        !beta_other.iter().any(|name| name.starts_with("alpha.")),
        "{beta_other:?}"
    );
    let shared_alpha = alpha_other
        .iter()
        .find(|name| name.ends_with(".woff2"))
        .expect("alpha authorizes shared font");
    let shared_beta = beta_other
        .iter()
        .find(|name| name.ends_with(".woff2"))
        .expect("beta authorizes shared font");
    assert_eq!(shared_alpha, shared_beta);

    let remote_entry = std::fs::read_to_string(
        root.join("dist")
            .join(manifest.remote_entry.url.trim_start_matches("./")),
    )
    .unwrap();
    assert!(remote_entry.contains("loadFederatedAsset"));
    assert!(remote_entry.contains("'./__wake_container__'"));
    assert!(remote_entry.contains("[BUILD_ID]"));
}

#[test]
fn explicit_shared_package_becomes_host_provider_and_remote_fallback() {
    let project = tempfile::tempdir().unwrap();
    let root = project.path();
    write(
        &root.join("wake.config.toml"),
        r#"[federation]
enabled = true
name = "catalog"

[federation.exposes.Button]
entry = "src/button.ts"
mode = "generic"

[federation.shared.view]
required_version = "18.2.0"
singleton = true
strict = true
fallback = true
coherence_group = "view18"
owner = "catalog"

[define]
WAKE_SHARED_SENTINEL = '"configured-provider"'
"#,
    );
    write(
        &root.join("node_modules/view/package.json"),
        r#"{"name":"view","version":"18.2.0","module":"index.js","exports":{".":"./index.js"}}"#,
    );
    write(
        &root.join("node_modules/view/index.js"),
        "export const version = '18.2.0'; export const environment = process.env.NODE_ENV; export const sentinel = WAKE_SHARED_SENTINEL; export default { version, environment, sentinel };\n",
    );
    write(
        &root.join("src/main.ts"),
        "import View from 'view'; globalThis.__view = View;\n",
    );
    write(
        &root.join("src/button.ts"),
        "import View from 'view'; export const version: string = View.version;\n",
    );

    let build = build_project(root, "dist", false);
    let manifest = read_manifest(root, "dist");
    assert_eq!(manifest.shared.offers.len(), 1);
    assert_eq!(manifest.shared.requirements.len(), 1);
    assert_eq!(manifest.shared.offers[0].package.version, "18.2.0");
    assert!(manifest.shared.offers[0].asset.is_some());
    let provider = manifest.shared.offers[0].asset.as_ref().unwrap();
    let provider_code = std::fs::read_to_string(
        root.join("dist")
            .join(provider.url.trim_start_matches("./")),
    )
    .unwrap();
    assert!(provider_code.contains("production"), "{provider_code}");
    assert!(
        provider_code.contains("configured-provider"),
        "{provider_code}"
    );
    assert!(!provider_code.contains("development"), "{provider_code}");
    assert!(
        !provider_code.contains("sourceMappingURL"),
        "{provider_code}"
    );
    assert!(
        !root
            .join("dist")
            .join(format!("{}.map", provider.url.trim_start_matches("./")))
            .is_file(),
        "the default shared fallback map must not be publicly deployed"
    );
    let hidden_shared_maps = files_under(&root.join(format!(
        ".wake/federation/source-maps/catalog/{}/shared",
        manifest.build_id
    )));
    assert_eq!(hidden_shared_maps.len(), 1, "{hidden_shared_maps:?}");
    let shared_map = std::fs::read_to_string(&hidden_shared_maps[0]).unwrap();
    assert!(
        shared_map.contains("node_modules/view/index.js"),
        "{shared_map}"
    );
    assert!(shared_map.contains(&format!("wake://catalog@{}/", manifest.build_id)));
    assert!(
        build
            .files
            .iter()
            .all(|file| { file.kind != OutputFileKind::SourceMap && !file.path.ends_with(".map") })
    );
    let bootstrap = std::fs::read_to_string(root.join("dist").join(BOOTSTRAP_FILE)).unwrap();
    assert_csp_runtime_bootstrap(&bootstrap);
    assert!(bootstrap.contains("registerHostShared"));
    assert!(bootstrap.contains("__wake_resolved_shared__"));
    let expose = &manifest.exposes[&ExposeKey::from("./Button")];
    let code = std::fs::read_to_string(
        root.join("dist")
            .join(expose.entry.url.trim_start_matches("./")),
    )
    .unwrap();
    assert!(!code.contains("18.2.0"));
    let remote_entry = std::fs::read_to_string(
        root.join("dist")
            .join(manifest.remote_entry.url.trim_start_matches("./")),
    )
    .unwrap();
    assert!(remote_entry.contains("wake.federation.share-contexts.v1"));
}

#[test]
fn development_bootstrap_registers_remotes_before_a_shared_host_entry() {
    let project = tempfile::tempdir().unwrap();
    let root = project.path();
    write(
        &root.join("wake.config.toml"),
        r#"[federation]
enabled = true
name = "shell"

[federation.remotes.catalog]
manifest_url = "http://127.0.0.1:4201/wake-federation.json"
allowed_origins = ["http://127.0.0.1:4201"]

[federation.shared.view]
required_version = "18.2.0"
singleton = true
strict = true
fallback = true
coherence_group = "view18"
"#,
    );
    write(
        &root.join("node_modules/view/package.json"),
        r#"{"name":"view","version":"18.2.0","module":"index.js","exports":{".":"./index.js"}}"#,
    );
    write(
        &root.join("node_modules/view/index.js"),
        "export const version = '18.2.0'; export default { version };\n",
    );
    write(
        &root.join("src/main.ts"),
        "import View from 'view'; import('catalog/Button').then(value => globalThis.__remote = value); globalThis.__view = View;\n",
    );

    let options = BuildOptions {
        project: super::super::ProjectOptions {
            cwd: Some(root.to_path_buf()),
            config_path: None,
        },
        entry: Some(PathBuf::from("src/main.ts")),
        write: false,
        ..BuildOptions::default()
    };
    let prepared = super::super::prepare_build(&options).unwrap();
    let setup = prepare_dev(&prepared, &options, prepared.generation.file_system(), None).unwrap();
    let generated_fs = dev_setup_file_system(root, &setup);
    assert!(setup.build.enabled);
    assert_eq!(setup.build.remotes, ["catalog"]);
    assert_eq!(setup.build.entry_export, None);
    assert_eq!(
        setup.build.application_loader_export.as_deref(),
        Some(APPLICATION_LOADER_EXPORT)
    );
    assert!(setup.build.shared_fallback.is_some());
    let bootstrap = setup.build.bootstrap.as_deref().unwrap();
    assert_csp_runtime_bootstrap(bootstrap);
    assert!(bootstrap.contains("getFederationRuntime"));
    assert!(bootstrap.contains("\"mode\":\"development\""));
    assert!(bootstrap.contains("http://127.0.0.1:4201/wake-federation.json"));
    assert!(bootstrap.contains("../../wake-federation.json"));
    let container_entry = generated_fs.read_to_string(&setup.entry).unwrap();
    assert!(container_entry.contains("export const __wakeApp=()=>import("));
    assert!(!container_entry.contains("__wakeApp();"));
    let wrapper_path = &setup
        .aliases
        .iter()
        .find(|(alias, _)| alias == DEV_STANDALONE_ALIAS)
        .expect("standalone application wrapper alias")
        .1;
    let wrapper = generated_fs.read_to_string(wrapper_path).unwrap();
    assert!(wrapper.contains("registerHostShared"));
    assert!(wrapper.contains("resolveShared"));
    assert!(wrapper.contains("wake.federation.exposes.v1"));
    assert!(wrapper.contains("__wake_shared_loader__"));
    assert!(!wrapper.contains("import * as __wake_local_shared__"));
    assert!(wrapper.contains(DEV_APP_ALIAS));
    assert!(
        setup
            .aliases
            .iter()
            .all(|(_, path)| generated_fs.is_file(path))
    );
}

#[test]
fn development_shared_fallback_remains_one_self_contained_dynamic_root() {
    let project = tempfile::tempdir().unwrap();
    let root = project.path();
    write(
        &root.join("wake.config.toml"),
        r#"[federation]
enabled = true
name = "catalog"

[federation.exposes.Button]
entry = "src/button.ts"
mode = "generic"

[federation.shared.singleton-lib]
required_version = "1.0.0"
singleton = true
strict = true
fallback = true

[federation.shared.peer-lib]
required_version = "1.0.0"
singleton = true
strict = true
fallback = true
"#,
    );
    write(
        &root.join("node_modules/singleton-lib/package.json"),
        r#"{"name":"singleton-lib","version":"1.0.0","module":"index.js","exports":{".":"./index.js"}}"#,
    );
    write(
        &root.join("node_modules/singleton-lib/index.js"),
        "import {peer} from 'peer-lib'; export const value = 'local-provider-' + peer;\n",
    );
    write(
        &root.join("node_modules/peer-lib/package.json"),
        r#"{"name":"peer-lib","version":"1.0.0","module":"index.js","exports":{".":"./index.js"}}"#,
    );
    write(
        &root.join("node_modules/peer-lib/index.js"),
        "import * as singleton from 'singleton-lib'; export const peer = typeof singleton;\n",
    );
    write(
        &root.join("src/main.ts"),
        "import {value} from 'singleton-lib'; import {peer} from 'peer-lib'; globalThis.__hostValue = value + peer;\n",
    );
    write(
        &root.join("src/button.ts"),
        "import {value} from 'singleton-lib'; export const buttonValue = value;\n",
    );

    let options = BuildOptions {
        project: super::super::ProjectOptions {
            cwd: Some(root.to_path_buf()),
            config_path: None,
        },
        entry: Some(PathBuf::from("src/main.ts")),
        write: false,
        ..BuildOptions::default()
    };
    let prepared = super::super::prepare_build(&options).unwrap();
    let setup = prepare_dev(&prepared, &options, prepared.generation.file_system(), None).unwrap();
    let fallback = setup
        .build
        .shared_fallback
        .as_ref()
        .expect("configured shared fallback");
    let mut aliases = prepared.aliases.clone();
    aliases.extend(setup.aliases.clone());
    let bundler_options = BundlerBuildOptions {
        project_root: Some(prepared.root.clone()),
        resolve: ResolveOptions {
            alias: aliases,
            conditions: shared_resolution_conditions(true),
            ..ResolveOptions::default()
        },
        define: super::super::build_defines(&prepared.config, true),
        extract_css: true,
        public_path: prepared.config.public_path().to_owned(),
        source_map: true,
        css_in_js: true,
        code_splitting: true,
        jsx: JsxOptions {
            development: true,
            script: prepared.config.typescript.script.clone(),
            import_source: prepared.config.typescript.jsx_import_source.clone(),
        },
        federation: FederationBuildPlan {
            remotes: setup.build.remotes.clone(),
            shared: setup.build.shared.clone(),
            shared_fallback_roots: vec![
                setup
                    .build
                    .shared_fallback_root
                    .clone()
                    .expect("configured shared fallback root"),
            ],
            entry_export: Some(FederationEntryExport::build_scoped(
                &setup.build.container_name,
                CONTAINER_EXPOSE,
            )),
            expose_roots: setup
                .build
                .exposes
                .iter()
                .map(|expose| (expose.chunk_name.clone(), expose.key.as_str().to_owned()))
                .collect(),
        },
        target_env: super::super::resolve_target_env(&prepared.config, &prepared.root).unwrap(),
        ..BundlerBuildOptions::default()
    };
    let mut session = BuildSession::new(dev_setup_file_system(root, &setup), bundler_options);
    let output = session.build_entry(&setup.entry);

    assert!(!output.has_errors(), "{:?}", output.diagnostics);
    let fallback_chunk = output
        .chunks
        .iter()
        .find(|chunk| chunk.name == fallback.chunk_name)
        .expect("shared fallback retains its declared dynamic-root name");
    assert!(!fallback_chunk.is_entry);
    assert!(
        !fallback_chunk.code.contains("__wake_require__.shared("),
        "SharedFallback coherence members must resolve inside their own static closure: {}",
        fallback_chunk.code
    );
    assert!(
        output
            .chunks
            .iter()
            .filter(|chunk| chunk.name != fallback.chunk_name)
            .any(|chunk| chunk.code.contains("__wake_require__.shared(")),
        "the standalone application/expose must retain broker-owned shared imports"
    );
    assert!(
        fallback_chunk.imports.is_empty(),
        "fallback imports: {:?}",
        fallback_chunk.imports
    );
    assert!(
        fallback_chunk.dynamic_imports.is_empty(),
        "fallback dynamic imports: {:?}",
        fallback_chunk.dynamic_imports
    );
    assert!(
        fallback_chunk.styles.is_empty(),
        "fallback styles: {:?}",
        fallback_chunk.styles
    );
    assert!(
        output.chunks.iter().all(|chunk| chunk.name != "shared"),
        "the provider must not be reclassified as a multi-owner shared bucket: {:?}",
        output
            .chunks
            .iter()
            .map(|chunk| (&chunk.name, &chunk.file_name))
            .collect::<Vec<_>>()
    );
}

#[test]
fn remote_singleton_owner_is_prepared_after_host_offers_and_before_resolution() {
    let project = tempfile::tempdir().unwrap();
    let root = project.path();
    write(
        &root.join("wake.config.toml"),
        r#"[federation]
enabled = true
name = "shell"

[federation.remotes.catalog]
manifest_url = "http://127.0.0.1:4201/wake-federation.json"

[federation.shared.view]
required_version = "18.2.0"
singleton = true
strict = true
fallback = true
owner = "catalog"
"#,
    );
    write(
        &root.join("node_modules/view/package.json"),
        r#"{"name":"view","version":"18.2.0","module":"index.js","exports":{".":"./index.js"}}"#,
    );
    write(
        &root.join("node_modules/view/index.js"),
        "export const version = '18.2.0'; export default { version };\n",
    );
    write(
        &root.join("src/main.ts"),
        "import View from 'view'; globalThis.__view = View;\n",
    );
    let options = BuildOptions {
        project: super::super::ProjectOptions {
            cwd: Some(root.to_path_buf()),
            config_path: None,
        },
        entry: Some(PathBuf::from("src/main.ts")),
        write: false,
        ..BuildOptions::default()
    };
    let prepared = super::super::prepare_build(&options).unwrap();
    let setup = prepare_dev(&prepared, &options, prepared.generation.file_system(), None).unwrap();
    let generated_fs = dev_setup_file_system(root, &setup);
    let wrapper_path = &setup
        .aliases
        .iter()
        .find(|(alias, _)| alias == DEV_STANDALONE_ALIAS)
        .expect("standalone application wrapper alias")
        .1;
    let wrapper = generated_fs.read_to_string(wrapper_path).unwrap();
    let offers = wrapper.find("registerHostShared").unwrap();
    let prepare = wrapper.find("prepareRemote(\"catalog\")").unwrap();
    let resolve = wrapper.find("resolveShared").unwrap();
    assert!(offers < prepare && prepare < resolve, "{wrapper}");
}

#[test]
fn shared_build_variant_is_path_independent_and_changes_with_compiler_inputs() {
    let make = |root: &Path, define: Option<&str>| {
        let mut config = String::from("[federation]\nenabled = true\nname = \"shell\"\n");
        if let Some(value) = define {
            config.push_str("\n[define]\nFEATURE = ");
            config.push_str(&serde_json::to_string(value).unwrap());
            config.push('\n');
        }
        write(&root.join("wake.config.toml"), &config);
        write(&root.join("src/main.ts"), "export const value = 1;\n");
        let options = BuildOptions {
            project: super::super::ProjectOptions {
                cwd: Some(root.to_path_buf()),
                config_path: None,
            },
            entry: Some(PathBuf::from("src/main.ts")),
            write: false,
            ..BuildOptions::default()
        };
        let prepared = super::super::prepare_build(&options).unwrap();
        shared_build_variant(&prepared, false).unwrap()
    };
    let first = tempfile::tempdir().unwrap();
    let second = tempfile::tempdir().unwrap();
    let changed = tempfile::tempdir().unwrap();
    assert_eq!(make(first.path(), None), make(second.path(), None));
    assert_ne!(make(first.path(), None), make(changed.path(), Some("1")));
    let options = BuildOptions {
        project: super::super::ProjectOptions {
            cwd: Some(first.path().to_path_buf()),
            config_path: None,
        },
        entry: Some(PathBuf::from("src/main.ts")),
        write: false,
        ..BuildOptions::default()
    };
    let prepared = super::super::prepare_build(&options).unwrap();
    assert_ne!(
        shared_build_variant(&prepared, false).unwrap(),
        shared_build_variant(&prepared, true).unwrap(),
        "development resolution/JSX/minify variants must not reuse production providers"
    );
}

#[test]
fn embedded_browser_runtime_matches_the_public_npm_runtime() {
    assert_eq!(
        RUNTIME_SOURCE,
        include_str!("../../../../npm/wake/dist/federation.mjs")
    );
}
