use super::*;

fn fixture(source: &str) -> tempfile::TempDir {
    let fixture = tempfile::tempdir().unwrap();
    fs::write(fixture.path().join("package.json"), "{}").unwrap();
    fs::write(fixture.path().join("math.test.ts"), source).unwrap();
    fixture
}

fn options(root: &Path) -> TestOptions {
    TestOptions {
        root: Some(root.to_path_buf()),
        seed: Some("wake-seed".to_string()),
        serial: true,
        browser_path: std::env::var_os("WAKE_SYSTEM_BROWSER_PATH")
            .filter(|path| !path.is_empty())
            .map(Into::into),
        ..TestOptions::default()
    }
}

/// Keep the allowed-fetch endpoint alive for the browser run, including graph compilation
/// and browser startup. The case timeout bounds fetch; a separate wall-clock server timeout
/// would close the endpoint before slower hosts reach the case. Cancellation also joins the
/// server when setup or a test assertion unwinds before normal completion.
struct AllowedFetchServer {
    address: std::net::SocketAddr,
    cancellation: std::sync::mpsc::Sender<()>,
    worker: Option<std::thread::JoinHandle<bool>>,
}

impl AllowedFetchServer {
    fn start() -> Self {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        listener.set_nonblocking(true).unwrap();
        let (cancellation, cancelled) = std::sync::mpsc::channel();
        let worker = std::thread::spawn(move || {
            loop {
                match listener.accept() {
                    Ok((mut stream, _)) => {
                        stream
                            .set_read_timeout(Some(std::time::Duration::from_secs(2)))
                            .unwrap();
                        let mut request = [0_u8; 4096];
                        let read = std::io::Read::read(&mut stream, &mut request).unwrap();
                        let request = String::from_utf8_lossy(&request[..read]);
                        assert!(request.starts_with("GET /allowed "), "{request}");
                        std::io::Write::write_all(
                            &mut stream,
                            b"HTTP/1.1 200 OK\r\ncontent-type: text/plain\r\naccess-control-allow-origin: *\r\ncontent-length: 7\r\nconnection: close\r\n\r\nallowed",
                        )
                        .unwrap();
                        return true;
                    }
                    Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                        match cancelled.recv_timeout(std::time::Duration::from_millis(10)) {
                            Ok(()) | Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => {
                                return false;
                            }
                            Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {}
                        }
                    }
                    Err(error) => panic!("could not accept browser request: {error}"),
                }
            }
        });
        Self {
            address,
            cancellation,
            worker: Some(worker),
        }
    }

    fn url(&self) -> String {
        format!("http://{}/allowed", self.address)
    }

    fn finish(mut self) -> std::thread::Result<bool> {
        let _ = self.cancellation.send(());
        self.worker
            .take()
            .expect("server has not been joined")
            .join()
    }
}

impl Drop for AllowedFetchServer {
    fn drop(&mut self) {
        if let Some(worker) = self.worker.take() {
            let _ = self.cancellation.send(());
            let _ = worker.join();
        }
    }
}

#[test]
fn allowed_fetch_server_can_stop_without_a_request() {
    let server = AllowedFetchServer::start();
    assert!(!server.finish().unwrap());
}

#[test]
fn allowed_fetch_server_serves_one_real_request() {
    let server = AllowedFetchServer::start();
    let mut stream = std::net::TcpStream::connect(server.address).unwrap();
    stream
        .set_read_timeout(Some(std::time::Duration::from_secs(2)))
        .unwrap();
    std::io::Write::write_all(
        &mut stream,
        b"GET /allowed HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n",
    )
    .unwrap();
    let mut response = String::new();
    std::io::Read::read_to_string(&mut stream, &mut response).unwrap();
    let served = server.finish().unwrap();
    assert!(served);
    assert!(response.starts_with("HTTP/1.1 200 OK\r\n"), "{response}");
    assert!(response.ends_with("\r\n\r\nallowed"), "{response}");
}

fn stored_zip(entries: &[(&str, &str)]) -> Vec<u8> {
    struct Record {
        name: String,
        size: u32,
        local_offset: u32,
    }

    let mut archive = Vec::new();
    let mut records = Vec::new();
    for (name, contents) in entries {
        let name = name.as_bytes();
        let contents = contents.as_bytes();
        let local_offset = u32::try_from(archive.len()).unwrap();
        archive.extend_from_slice(&0x0403_4b50_u32.to_le_bytes());
        archive.extend_from_slice(&[0; 2]);
        archive.extend_from_slice(&[0; 2]);
        archive.extend_from_slice(&0_u16.to_le_bytes());
        archive.extend_from_slice(&[0; 4]);
        archive.extend_from_slice(&0_u32.to_le_bytes());
        archive.extend_from_slice(&u32::try_from(contents.len()).unwrap().to_le_bytes());
        archive.extend_from_slice(&u32::try_from(contents.len()).unwrap().to_le_bytes());
        archive.extend_from_slice(&u16::try_from(name.len()).unwrap().to_le_bytes());
        archive.extend_from_slice(&0_u16.to_le_bytes());
        archive.extend_from_slice(name);
        archive.extend_from_slice(contents);
        records.push(Record {
            name: String::from_utf8(name.to_vec()).unwrap(),
            size: u32::try_from(contents.len()).unwrap(),
            local_offset,
        });
    }

    let central_start = u32::try_from(archive.len()).unwrap();
    for record in &records {
        archive.extend_from_slice(&0x0201_4b50_u32.to_le_bytes());
        archive.extend_from_slice(&[0; 2]);
        archive.extend_from_slice(&[0; 2]);
        archive.extend_from_slice(&[0; 2]);
        archive.extend_from_slice(&0_u16.to_le_bytes());
        archive.extend_from_slice(&[0; 4]);
        archive.extend_from_slice(&0_u32.to_le_bytes());
        archive.extend_from_slice(&record.size.to_le_bytes());
        archive.extend_from_slice(&record.size.to_le_bytes());
        archive.extend_from_slice(&u16::try_from(record.name.len()).unwrap().to_le_bytes());
        archive.extend_from_slice(&0_u16.to_le_bytes());
        archive.extend_from_slice(&0_u16.to_le_bytes());
        archive.extend_from_slice(&[0; 2]);
        archive.extend_from_slice(&[0; 2]);
        archive.extend_from_slice(&[0; 4]);
        archive.extend_from_slice(&record.local_offset.to_le_bytes());
        archive.extend_from_slice(record.name.as_bytes());
    }
    let central_size = u32::try_from(archive.len()).unwrap() - central_start;
    archive.extend_from_slice(&0x0605_4b50_u32.to_le_bytes());
    archive.extend_from_slice(&[0; 2]);
    archive.extend_from_slice(&[0; 2]);
    let record_count = u16::try_from(records.len()).unwrap();
    archive.extend_from_slice(&record_count.to_le_bytes());
    archive.extend_from_slice(&record_count.to_le_bytes());
    archive.extend_from_slice(&central_size.to_le_bytes());
    archive.extend_from_slice(&central_start.to_le_bytes());
    archive.extend_from_slice(&0_u16.to_le_bytes());
    archive
}

#[test]
fn wake_globs_match_test_and_spec_files() {
    let matcher = Regex::new(
        &wake_glob_regex("**/*.{test,spec}.{js,mjs,cjs,jsx,ts,mts,cts,tsx}")
            .expect("valid Wake glob"),
    )
    .unwrap();
    assert!(matcher.is_match("src/value.test.tsx"));
    assert!(matcher.is_match("value.spec.js"));
    assert!(matcher.is_match("src/value.test.mjs"));
    assert!(matcher.is_match("value.spec.cjs"));
    assert!(matcher.is_match("src/value.test.mts"));
    assert!(matcher.is_match("value.spec.cts"));
    assert!(!matcher.is_match("src/value.ts"));
}

#[test]
fn discovery_supports_all_module_extensions_and_explicit_pattern_overrides() {
    let fixture = tempfile::tempdir().unwrap();
    fs::write(fixture.path().join("package.json"), "{}").unwrap();
    fs::write(fixture.path().join("default.test.mjs"), "").unwrap();
    fs::write(fixture.path().join("view.browser.spec.cts"), "").unwrap();
    fs::write(fixture.path().join("selected.mjs"), "").unwrap();
    fs::write(fixture.path().join("selected.txt"), "").unwrap();
    fs::create_dir(fixture.path().join("dist")).unwrap();
    fs::write(fixture.path().join("dist/selected.mjs"), "").unwrap();

    let config = wake_config::Test::default();
    let browser_pattern =
        Regex::new(&wake_glob_regex(&config.browser_include[0]).expect("valid browser include"))
            .unwrap();
    assert!(
        browser_pattern.is_match("view.browser.spec.cts"),
        "{}",
        browser_pattern.as_str()
    );
    let discovered = discover_tests(fixture.path(), &config, &[], &[], None).unwrap();
    assert_eq!(discovered.len(), 2);
    assert!(discovered.iter().any(|test| {
        test.path.ends_with("default.test.mjs")
            && test.environment == wake_config::TestEnvironment::Dom
    }));
    assert!(discovered.iter().any(|test| {
        test.path.ends_with("view.browser.spec.cts")
            && test.environment == wake_config::TestEnvironment::Browser
    }));

    let discovered = discover_tests(
        fixture.path(),
        &config,
        &[r"(?:^|/)selected(?:\.mjs|\.txt)$".to_string()],
        &[],
        None,
    )
    .unwrap();
    assert_eq!(discovered.len(), 1);
    assert!(discovered[0].path.ends_with("selected.mjs"));
}

#[test]
fn related_selection_uses_direct_and_shared_compiled_dependencies() {
    let fixture = tempfile::tempdir().unwrap();
    fs::write(fixture.path().join("package.json"), "{}").unwrap();
    fs::create_dir(fixture.path().join("src")).unwrap();
    let shared = fixture.path().join("src/shared.ts");
    let button = fixture.path().join("src/button.ts");
    fs::write(&shared, "export const shared = 1").unwrap();
    fs::write(&button, "export const button = 2").unwrap();
    fs::write(
            fixture.path().join("button.test.ts"),
            "import {test, expect} from '@crab-dev/wake/test'; import {button} from './src/button'; import {shared} from './src/shared'; test('button', () => expect(button + shared).toBe(3));",
        )
        .unwrap();
    fs::write(
            fixture.path().join("form.test.ts"),
            "import {test, expect} from '@crab-dev/wake/test'; import {shared} from './src/shared'; test('form', () => expect(shared).toBe(1));",
        )
        .unwrap();

    let mut direct = options(fixture.path());
    direct.related = vec![button];
    let direct = run_tests(direct).unwrap();
    assert!(direct.success, "{direct:#?}");
    assert_eq!(direct.suites.len(), 1);
    assert!(direct.suites[0].path.ends_with("button.test.ts"));

    let mut shared_options = options(fixture.path());
    shared_options.related = vec![shared];
    let shared_result = run_tests(shared_options).unwrap();
    assert!(shared_result.success, "{shared_result:#?}");
    assert_eq!(shared_result.suites.len(), 2);

    let mut unrelated = options(fixture.path());
    unrelated.related = vec![fixture.path().join("src/unrelated.ts")];
    let unrelated = run_tests(unrelated).unwrap();
    assert!(unrelated.success, "{unrelated:#?}");
    assert!(unrelated.suites.is_empty());
    assert!(unrelated.diagnostics.iter().any(|diagnostic| {
        diagnostic.code == "WAKE_TEST_DISCOVERY"
            && diagnostic.message.contains("No tests are related")
    }));
}

#[test]
fn yarn_pnp_zip_virtual_exports_execute_and_share_physical_selection_identity() {
    let fixture = tempfile::tempdir().unwrap();
    let root = fixture.path().canonicalize().unwrap();
    fs::create_dir_all(root.join(".yarn/cache")).unwrap();
    fs::write(root.join("package.json"), r#"{"private":true}"#).unwrap();

    let dom_archive = root.join(".yarn/cache/dom.zip");
    fs::write(
            &dom_archive,
            stored_zip(&[
                (
                    "node_modules/@crab-dev/aot-dom/package.json",
                    r#"{"name":"@crab-dev/aot-dom","version":"0.1.58","exports":{"./jsx-dev-runtime":"./jsx-dev-runtime.js"}}"#,
                ),
                (
                    "node_modules/@crab-dev/aot-dom/jsx-dev-runtime.js",
                    "const element = (type, props) => ({type, props}); exports.jsxDEV = element; exports.jsx = element; exports.jsxs = element; exports.Fragment = Symbol.for('wake.fragment');",
                ),
            ]),
        )
        .unwrap();
    let api_archive = root.join(".yarn/cache/wake-pnp-api.zip");
    fs::write(
            &api_archive,
            stored_zip(&[
                (
                    "node_modules/wake-pnp-api/package.json",
                    r#"{"name":"wake-pnp-api","version":"1.0.0","exports":{".":{"import":"./index.mjs","default":"./index.cjs"},"./feature":"./feature.ts"}}"#,
                ),
                (
                    "node_modules/wake-pnp-api/index.mjs",
                    "import data from './data.json'; import legacy from './legacy.cjs'; export const answer = data.answer; export const legacyKind = legacy.kind;",
                ),
                (
                    "node_modules/wake-pnp-api/index.cjs",
                    "module.exports = {answer: -1, legacyKind: 'wrong-condition'};",
                ),
                (
                    "node_modules/wake-pnp-api/data.json",
                    r#"{"answer":42}"#,
                ),
                (
                    "node_modules/wake-pnp-api/legacy.cjs",
                    "module.exports = {kind: 'zip-cjs'};",
                ),
                (
                    "node_modules/wake-pnp-api/feature.ts",
                    "export const typed: number = 42;",
                ),
            ]),
        )
        .unwrap();

    let pnp_data = serde_json::json!({
        "enableTopLevelFallback": false,
        "fallbackExclusionList": [],
        "fallbackPool": [],
        "packageRegistryData": [
            [serde_json::Value::Null, [[serde_json::Value::Null, {
                "packageLocation": "./",
                "packageDependencies": [
                    ["@crab-dev/aot-dom", "virtual:wake#npm:0.1.58"],
                    ["wake-pnp-api", "npm:1.0.0"]
                ],
                "linkType": "SOFT"
            }]]],
            ["@crab-dev/aot-dom", [["virtual:wake#npm:0.1.58", {
                "packageLocation": "./.yarn/__virtual__/dom-virtual/0/cache/dom.zip/node_modules/@crab-dev/aot-dom/",
                "packageDependencies": [["@crab-dev/aot-dom", "virtual:wake#npm:0.1.58"]],
                "linkType": "HARD"
            }]]],
            ["wake-pnp-api", [["npm:1.0.0", {
                "packageLocation": "./.yarn/cache/wake-pnp-api.zip/node_modules/wake-pnp-api/",
                "packageDependencies": [["wake-pnp-api", "npm:1.0.0"]],
                "linkType": "HARD"
            }]]]
        ]
    });
    let pnp_data_path = root.join(".pnp.data.json");
    fs::write(
        &pnp_data_path,
        serde_json::to_vec_pretty(&pnp_data).unwrap(),
    )
    .unwrap();
    fs::write(
        root.join(".pnp.cjs"),
        "module.exports = require('./.pnp.data.json'); // Wake parses data without executing Yarn",
    )
    .unwrap();
    fs::write(
        root.join("pnp-client.ts"),
        "import {answer} from 'wake-pnp-api'; export const loadAnswer = () => answer;",
    )
    .unwrap();

    let suite = root.join("pnp.test.tsx");
    fs::write(
        &suite,
        r#"import {expect, mock, test} from '@crab-dev/wake/test';
import {typed} from 'wake-pnp-api/feature';
const view = <section data-answer={typed}>PnP 🦀</section>;
test('executes the authoritative PnP graph', async () => {
  expect(view.type).toBe('section');
  expect(view.props['data-answer']).toBe(42);
  mock.module('wake-pnp-api', async () => { await Promise.resolve(); return {answer: 7}; });
  const mocked = await mock.import('wake-pnp-api');
  expect(mocked.answer).toBe(7);
  const client = await mock.import('./pnp-client');
  expect(client.loadAnswer()).toBe(7);
  const actual = await mock.actual('wake-pnp-api');
  expect(actual.answer).toBe(42);
  expect(actual.legacyKind).toBe('zip-cjs');
});"#,
    )
    .unwrap();

    let result = run_tests(options(&root)).unwrap();
    assert!(result.success, "{result:#?}");

    let config = wake_config::Test::default();
    let discovered = discover_tests(&root, &config, &[], &[], None).unwrap();
    let prepared = prepare_test(&root, discovered.into_iter().next().unwrap());
    let graph = prepared.graph().unwrap();
    let manifest = graph.module_graph();
    assert!(!manifest.opaque_dependencies, "{manifest:#?}");
    assert!(manifest.resolver_inputs.contains(&pnp_data_path));
    assert!(
        manifest
            .modules
            .iter()
            .any(|module| module.watch_paths.contains(&dom_archive))
    );
    assert!(manifest.modules.iter().any(|module| {
        module
            .dependencies
            .iter()
            .any(|dependency| dependency.specifier == "@crab-dev/aot-dom/jsx-dev-runtime")
    }));
    assert!(
        manifest
            .modules
            .iter()
            .any(|module| module.watch_paths.contains(&api_archive))
    );
    assert!(manifest.modules.iter().any(|module| {
        module.dependencies.iter().any(|dependency| {
            dependency.specifier == "wake-pnp-api"
                && dependency.kind == wake_js_runtime::ModuleGraphDependencyKind::WakeRuntime
        })
    }));
    let emitted = emit_commonjs_graph_script(graph, &prepared.entry_path, "", "");
    assert!(emitted.modules().iter().any(|module| {
        normalize_path(module.source_path()).contains("/.yarn/__virtual__/")
            && module.source_path().ends_with("jsx-dev-runtime.js")
    }));

    let missing = compile_commonjs_module_graph(
        &root.join("missing-entry.ts"),
        "import 'wake-pnp-api/missing-export';",
    )
    .unwrap_err();
    assert!(missing.recovery_watch_paths().contains(&api_archive));
    assert!(missing.recovery_watch_paths().contains(&pnp_data_path));

    let mut index = SuiteGraphIndex::default();
    index.record(&root, &suite, None, manifest);
    let suite_identity = SuiteIdentity::new(&root, &suite, None);
    for origin in [RelatedOrigin::Explicit, RelatedOrigin::Changed] {
        let selected = index.select(&root, std::slice::from_ref(&dom_archive), origin);
        assert_eq!(selected.suites, BTreeSet::from([suite_identity.clone()]));
        assert!(!selected.conservative, "{selected:#?}");
    }
    let structural = index.select(
        &root,
        std::slice::from_ref(&pnp_data_path),
        RelatedOrigin::Changed,
    );
    assert_eq!(structural.suites, BTreeSet::from([suite_identity]));
    assert!(structural.conservative);
}

#[test]
fn synthetic_setup_entry_preserves_the_real_suite_source_and_watch_identity() {
    let fixture = tempfile::tempdir().unwrap();
    let root = fixture.path().canonicalize().unwrap();
    fs::write(root.join("package.json"), "{}").unwrap();
    let setup = root.join("setup.ts");
    let suite = root.join("view.test.tsx");
    fs::write(&setup, "globalThis.ready = true").unwrap();
    fs::create_dir_all(root.join("node_modules/@crab-dev/aot-dom")).unwrap();
    fs::write(
        root.join("node_modules/@crab-dev/aot-dom/package.json"),
        r#"{"exports":{"./jsx-dev-runtime":"./jsx-dev-runtime.js"}}"#,
    )
    .unwrap();
    fs::write(
        root.join("node_modules/@crab-dev/aot-dom/jsx-dev-runtime.js"),
        "exports.jsxDEV = (type, props) => ({type, props});",
    )
    .unwrap();
    let source = "const lineOne = 1;\nconst lineTwo = <div />;\nexport {lineTwo};\n";
    fs::write(&suite, source).unwrap();
    let config = wake_config::Test {
        environment: wake_config::TestEnvironment::Browser,
        setup: vec![normalize_path(&setup)],
        ..wake_config::Test::default()
    };
    let prepared = prepare_test(
        &root,
        DiscoveredTest {
            path: suite.clone(),
            project_root: root.clone(),
            config,
            project: None,
            environment: wake_config::TestEnvironment::Browser,
        },
    );
    let emitted =
        emit_commonjs_graph_script(prepared.graph().unwrap(), &prepared.entry_path, "", "");
    let real = emitted
        .modules()
        .iter()
        .find(|module| module.source_path() == suite)
        .expect("real suite module");
    assert_eq!(real.original_source(), source);
    assert!(!real.is_synthetic());
    assert!(emitted.modules().iter().any(|module| module.is_synthetic()));
    assert!(
        emitted
            .module_graph()
            .modules
            .iter()
            .any(|module| { module.watch_paths.iter().any(|path| path == &suite) })
    );
    assert!(
        emitted
            .module_graph()
            .modules
            .iter()
            .any(|module| { module.watch_paths.iter().any(|path| path == &setup) })
    );
}

#[test]
fn watch_session_recompiles_affected_graphs_and_reuses_unaffected_graphs() {
    let fixture = tempfile::tempdir().unwrap();
    fs::write(fixture.path().join("package.json"), "{}").unwrap();
    let a_source = fixture.path().join("a.ts");
    let b_source = fixture.path().join("b.ts");
    fs::write(&a_source, "export const value = 1").unwrap();
    fs::write(&b_source, "export const value = 1").unwrap();
    for name in ["a", "b"] {
        fs::write(
                fixture.path().join(format!("{name}.test.ts")),
                format!(
                    "import {{test, expect}} from '@crab-dev/wake/test'; import {{value}} from './{name}'; test('{name}', () => expect(value).toBe(1));"
                ),
            )
            .unwrap();
    }
    let run_options = options(fixture.path());
    let mut session = TestWorkspaceSession::new(run_options.clone());
    let first = session
        .run(run_options.clone(), TestCancellationToken::default())
        .unwrap();
    assert!(first.success, "{first:#?}");
    let a_suite = fixture.path().join("a.test.ts").canonicalize().unwrap();
    let b_suite = fixture.path().join("b.test.ts").canonicalize().unwrap();
    let a_identity = SuiteIdentity::new(fixture.path(), &a_suite, None);
    let b_identity = SuiteIdentity::new(fixture.path(), &b_suite, None);
    let a_before = Arc::as_ptr(session.cache.prepared[&a_identity].graph.as_ref().unwrap());
    let b_before = Arc::as_ptr(session.cache.prepared[&b_identity].graph.as_ref().unwrap());

    fs::write(&a_source, "export const value = 2").unwrap();
    let rerun = session
        .run_watch(
            run_options,
            TestWatchRequest {
                invalidated_paths: vec![a_source],
                selection: TestWatchSelection::Affected,
                rediscover: false,
            },
            TestCancellationToken::default(),
        )
        .unwrap();
    assert!(
        !rerun.success,
        "the affected suite must observe the new module"
    );
    assert_eq!(rerun.suites.len(), 1);
    let a_after = Arc::as_ptr(session.cache.prepared[&a_identity].graph.as_ref().unwrap());
    let b_after = Arc::as_ptr(session.cache.prepared[&b_identity].graph.as_ref().unwrap());
    assert_ne!(a_before, a_after);
    assert_eq!(b_before, b_after);
}

#[test]
fn warm_empty_and_manual_sessions_rediscover_test_topology() {
    let fixture = tempfile::tempdir().unwrap();
    fs::write(fixture.path().join("package.json"), "{}").unwrap();
    let mut run_options = options(fixture.path());
    run_options.allow_no_tests = true;
    let mut watch_session = TestWorkspaceSession::new(run_options.clone());
    let empty = watch_session
        .run(run_options.clone(), TestCancellationToken::default())
        .unwrap();
    assert_eq!(empty.counts.suites.total, 0);

    let suite = fixture.path().join("created.test.ts");
    fs::write(
            &suite,
            "import {test, expect} from '@crab-dev/wake/test'; test('created', () => expect(1).toBe(1));",
        )
        .unwrap();
    let watched = watch_session
        .run_watch(
            run_options.clone(),
            TestWatchRequest {
                invalidated_paths: vec![suite.clone()],
                selection: TestWatchSelection::Affected,
                rediscover: false,
            },
            TestCancellationToken::default(),
        )
        .unwrap();
    assert_eq!(watched.counts.suites.total, 1);

    fs::remove_file(&suite).unwrap();
    let removed = watch_session
        .run(run_options.clone(), TestCancellationToken::default())
        .unwrap();
    assert_eq!(removed.counts.suites.total, 0);
    fs::write(
        &suite,
        "import {test} from '@crab-dev/wake/test'; test('manual', () => {});",
    )
    .unwrap();
    let manual = watch_session
        .run(run_options, TestCancellationToken::default())
        .unwrap();
    assert_eq!(manual.counts.suites.total, 1);
}

#[test]
fn overlapping_projects_keep_distinct_cache_result_and_snapshot_identities() {
    let fixture = fixture(
        "import {test, expect} from '@crab-dev/wake/test'; test('same', () => expect({answer: 42}).toMatchSnapshot());",
    );
    fs::write(
        fixture.path().join("wake.config.toml"),
        r#"
[[test.projects]]
name = "alpha"
root = "."
environment = "dom"

[[test.projects]]
name = "beta"
root = "."
environment = "dom"
"#,
    )
    .unwrap();
    let mut run_options = options(fixture.path());
    run_options.serial = false;
    run_options.workers = Some(WorkerOverride::Count(2));
    let mut session = TestWorkspaceSession::new(run_options.clone());
    let result = session
        .run(run_options.clone(), TestCancellationToken::default())
        .unwrap();
    assert!(result.success, "{result:#?}");
    assert_eq!(result.suites.len(), 2);
    assert_eq!(session.cache.prepared.len(), 2);
    assert_ne!(result.suites[0].id, result.suites[1].id);
    assert_eq!(
        result
            .suites
            .iter()
            .filter_map(|suite| suite.project.as_deref())
            .collect::<BTreeSet<_>>(),
        BTreeSet::from(["alpha", "beta"])
    );

    let suite = fixture.path().join("math.test.ts");
    let alpha_snapshot = snapshot_path(&suite, "__snapshots__", Some("alpha"));
    let beta_snapshot = snapshot_path(&suite, "__snapshots__", Some("beta"));
    assert_ne!(alpha_snapshot, beta_snapshot);
    assert!(alpha_snapshot.is_file(), "{}", alpha_snapshot.display());
    assert!(beta_snapshot.is_file(), "{}", beta_snapshot.display());
    assert!(
        alpha_snapshot
            .file_name()
            .is_some_and(|name| name.to_string_lossy().contains("project-"))
    );

    run_options.update_snapshots = Some("none".to_string());
    let warm = session
        .run(run_options, TestCancellationToken::default())
        .unwrap();
    assert!(warm.success, "{warm:#?}");
}

#[test]
fn invalid_project_names_surface_as_test_configuration_errors() {
    let fixture = fixture("");
    fs::write(
        fixture.path().join("wake.config.toml"),
        concat!(
            "[[test.projects]]\nname = \"client\"\nroot = \".\"\n",
            "[[test.projects]]\nname = \"client\"\nroot = \"packages/client\"\n",
        ),
    )
    .unwrap();
    let error = run_tests(options(fixture.path())).unwrap_err();
    assert_eq!(error.code(), "WAKE_TEST_CONFIG");
    assert!(error.to_string().contains("must be unique"), "{error}");
}

#[test]
fn workspace_watch_paths_union_project_tree_and_baseline_roles() {
    let fixture =
        fixture("import {test} from '@crab-dev/wake/test'; test('watch roles', () => {});");
    fs::write(
        fixture.path().join("wake.config.toml"),
        "[test.snapshot]\nscreenshot_directory = \".\"\n",
    )
    .unwrap();
    let run_options = options(fixture.path());
    let mut session = TestWorkspaceSession::new(run_options.clone());
    let result = session
        .run(run_options, TestCancellationToken::default())
        .unwrap();
    assert!(result.success, "{result:#?}");

    let root = fixture.path().canonicalize().unwrap();
    let registration = session
        .watch_paths()
        .into_iter()
        .find(|registration| registration.path == root)
        .expect("project root registration");
    assert!(registration.recursive);
    assert!(
        registration
            .roles
            .contains(TestWatchPathRoles::PROJECT_TREE)
    );
    assert!(
        registration
            .roles
            .contains(TestWatchPathRoles::BASELINE_INPUT)
    );
}

#[test]
fn workspace_watch_paths_include_external_modules_and_failure_witnesses() {
    let workspace = tempfile::tempdir().unwrap();
    let root = workspace.path().join("app");
    fs::create_dir_all(&root).unwrap();
    fs::write(root.join("package.json"), "{}").unwrap();
    let shared = workspace.path().join("shared.ts");
    fs::write(&shared, "export const value = 1;").unwrap();
    fs::write(
            root.join("external.test.ts"),
            "import {test, expect} from '@crab-dev/wake/test'; import {value} from '../shared'; test('external', () => expect(value).toBe(1));",
        )
        .unwrap();
    let run_options = options(&root);
    let mut session = TestWorkspaceSession::new(run_options.clone());
    session
        .run(run_options.clone(), TestCancellationToken::default())
        .unwrap();
    let shared = shared.canonicalize().unwrap();
    assert!(session.watch_paths().iter().any(|input| {
        input.path == shared && input.roles.contains(TestWatchPathRoles::COMPILER_INPUT)
    }));

    fs::write(
        root.join("external.test.ts"),
        "import '../missing-recovery';",
    )
    .unwrap();
    let result = session
        .run(run_options, TestCancellationToken::default())
        .unwrap();
    assert!(!result.success, "{result:#?}");
    assert_eq!(result.suites.len(), 1);
    assert_eq!(result.suites[0].status, TestSuiteStatus::Failed);
    assert_eq!(result.suites[0].failures.len(), 1);
    assert_eq!(
        result.suites[0].failures[0].code.as_deref(),
        Some("WAKE_TEST_RUNTIME")
    );
    assert!(session.watch_paths().iter().any(|input| {
        input.roles.contains(TestWatchPathRoles::COMPILER_INPUT)
            && normalize_path(&input.path).contains("missing-recovery")
    }));
}

#[test]
fn private_runtime_result_v1_is_strict() {
    let value = serde_json::json!({
        "schemaVersion": RUNTIME_RESULT_SCHEMA,
        "status": "passed",
        "cases": [],
        "failures": [],
        "snapshots": [],
    });
    let result: RuntimeSuiteResult = serde_json::from_value(value.clone()).unwrap();
    assert_eq!(result.schema_version, RUNTIME_RESULT_SCHEMA);

    let mut invalid_status = value.clone();
    invalid_status["status"] = serde_json::json!("todo");
    assert!(serde_json::from_value::<RuntimeSuiteResult>(invalid_status).is_err());

    let mut invalid_leak = value.clone();
    invalid_leak["leaks"] = serde_json::json!([{
        "kind": "handle",
        "description": "unknown leak",
        "stack": null
    }]);
    assert!(serde_json::from_value::<RuntimeSuiteResult>(invalid_leak).is_err());

    let mut invalid = value;
    invalid["unexpected"] = serde_json::Value::Bool(true);
    assert!(serde_json::from_value::<RuntimeSuiteResult>(invalid).is_err());
}

#[test]
fn browser_scheduler_ack_distinguishes_deadlines_from_normal_completion() {
    let completed = serde_json::json!({
        "schemaVersion": RUNTIME_SCHEDULER_SCHEMA,
        "stepId": "step-1",
        "timedOut": false,
    });
    let timed_out = serde_json::json!({
        "schemaVersion": RUNTIME_SCHEDULER_SCHEMA,
        "stepId": "step-1",
        "timedOut": true,
    });

    assert!(!parse_scheduler_ack(&completed.to_string(), "step-1").unwrap());
    assert!(parse_scheduler_ack(&timed_out.to_string(), "step-1").unwrap());

    let mut ambiguous = completed;
    ambiguous.as_object_mut().unwrap().remove("timedOut");
    assert!(parse_scheduler_ack(&ambiguous.to_string(), "step-1").is_err());
}

#[test]
fn browser_realm_initializes_host_before_runtime_bootstrap() {
    let prelude = format!("{BROWSER_HOST_PRELUDE}\n{WAKE_TEST_RUNTIME}");
    assert!(
        prelude.find("globalThis.__wakeHostCall =").unwrap()
            < prelude.find("const runtimeResultSchema").unwrap()
    );
}

#[test]
fn browser_infrastructure_errors_never_become_case_timeouts() {
    let error = browser_infrastructure_error(
        BrowserSchedulerError::Browser(BrowserError {
            code: "WAKE_TEST_BROWSER",
            message: "CDP dispatcher disconnected".to_string(),
            path: None,
        }),
        Path::new("math.browser.test.ts"),
    );

    assert_eq!(error.code(), "WAKE_TEST_BROWSER");
    assert!(error.to_string().contains("CDP dispatcher disconnected"));
    assert!(!error.to_string().contains("WAKE_TEST_TIMEOUT"));
}

#[test]
fn private_browser_operation_v1_is_strict_and_owned() {
    let payload = serde_json::json!({
        "schemaVersion": BROWSER_OPERATION_SCHEMA,
        "id": "7",
        "action": "upload",
        "target": {"x": 12.5, "y": 24.0},
        "selector": "[data-wake-browser-input=\"7\"]",
        "files": [{"name": "wake.txt", "bytes": [87, 97, 107, 101]}],
    });
    let command: BrowserOperationCommand = serde_json::from_value(payload.clone()).unwrap();
    assert_eq!(command.schema_version(), BROWSER_OPERATION_SCHEMA);
    assert_eq!(command.id(), "7");
    let BrowserOperationCommand::Upload { files, .. } = command else {
        panic!("upload payload decoded as a different command")
    };
    assert_eq!(files[0].name, "wake.txt");
    assert_eq!(files[0].bytes, b"Wake");

    let mut invalid = payload;
    invalid["unexpected"] = serde_json::Value::Bool(true);
    assert!(serde_json::from_value::<BrowserOperationCommand>(invalid).is_err());

    let failure = Err(BrowserOperationFailure::browser("target is obscured"));
    let expression = browser_operation_completion_expression("7", &failure).unwrap();
    assert!(expression.contains("__wakeCompleteBrowserOperation"));
    assert!(expression.contains("wake.browser.operation.v1"));
    assert!(expression.contains("target is obscured"));
}

#[test]
fn screenshot_profile_hash_includes_fixed_reduced_motion() {
    let options = BrowserLaunchOptions {
        color_scheme: "dark".to_string(),
        ..BrowserLaunchOptions::default()
    };
    let profile = browser_screenshot_profile(
        "windows",
        "x86_64",
        BrowserKind::Chrome,
        "Google Chrome 140.2.1",
        &options,
    );
    let mut profile_value: serde_json::Value = serde_json::from_str(&profile).unwrap();
    assert_eq!(profile_value["reducedMotion"], REDUCED_MOTION);
    assert_eq!(profile_value["browserMajor"], "140");

    let profiled_hash = stable_id("screenshot-profile", &profile);
    profile_value
        .as_object_mut()
        .unwrap()
        .remove("reducedMotion");
    let unprofiled_hash = stable_id("screenshot-profile", &profile_value.to_string());
    assert_ne!(profiled_hash, unprofiled_hash);
}

#[test]
fn screenshot_baselines_are_profiled_atomic_and_emit_owned_diffs() {
    let fixture = tempfile::tempdir().unwrap();
    let directory = fixture.path().join("__screenshots__");
    let policy = |update| BrowserScreenshotPolicy {
        difference_directory: directory.join("__diffs__"),
        directory: directory.clone(),
        suite_id: "suite-wake".to_string(),
        suite_path: "view.browser.test.tsx".to_string(),
        baseline_prefix: "wake-v1--suite--profile--".to_string(),
        profile_hash: "profile-wake".to_string(),
        update,
        seen: BTreeSet::new(),
    };
    let key = "visual card 1";
    let test_name = "visual card";

    let mut created_policy = policy(SnapshotUpdate::New);
    let mut created = BrowserOperationOutput::default();
    let outcome = created_policy
        .compare_png(key, test_name, b"png-one", &mut created)
        .unwrap();
    assert_eq!(outcome["pass"], true);
    assert_eq!(created.snapshot.added, 1);
    assert_eq!(created.artifacts.len(), 1);
    assert_eq!(
        created.artifacts[0].metadata["reducedMotion"],
        REDUCED_MOTION
    );
    let baseline_name = created_policy.baseline_file_name(key);
    let baseline = directory.join(&baseline_name);
    assert_eq!(fs::read(&baseline).unwrap(), b"png-one");

    let mut matched_policy = policy(SnapshotUpdate::New);
    let mut matched = BrowserOperationOutput::default();
    assert_eq!(
        matched_policy
            .compare_png(key, test_name, b"png-one", &mut matched)
            .unwrap()["pass"],
        true
    );
    assert_eq!(matched.snapshot.matched, 1);

    let mut changed_policy = policy(SnapshotUpdate::New);
    let mut changed = BrowserOperationOutput::default();
    let outcome = changed_policy
        .compare_png(key, test_name, b"png-two", &mut changed)
        .unwrap();
    assert_eq!(outcome["pass"], false);
    assert_eq!(changed.snapshot.unmatched, 1);
    assert_eq!(
        changed
            .artifacts
            .iter()
            .map(|artifact| artifact.kind.as_str())
            .collect::<Vec<_>>(),
        [
            "screenshot-baseline",
            "screenshot-received",
            "screenshot-diff"
        ]
    );
    assert!(
        changed
            .artifacts
            .iter()
            .all(|artifact| artifact.metadata["reducedMotion"] == REDUCED_MOTION)
    );
    let diff = changed
        .artifacts
        .iter()
        .find(|artifact| artifact.kind == "screenshot-diff")
        .unwrap();
    let diff_html = fs::read_to_string(&diff.path).unwrap();
    assert!(diff_html.contains("data:image/png;base64"));
    assert!(diff_html.contains("Difference overlay"));

    let mut updated_policy = policy(SnapshotUpdate::All);
    let mut updated = BrowserOperationOutput::default();
    assert_eq!(
        updated_policy
            .compare_png(key, test_name, b"png-two", &mut updated)
            .unwrap()["pass"],
        true
    );
    assert_eq!(updated.snapshot.updated, 1);
    assert_eq!(fs::read(&baseline).unwrap(), b"png-two");
    assert!(
        !directory
            .join("__diffs__")
            .join(format!(
                "{}.received.png",
                baseline_name.trim_end_matches(".png")
            ))
            .exists()
    );

    let obsolete = directory.join(format!(
        "{}obsolete--snapshot-deadbeef.png",
        updated_policy.baseline_prefix
    ));
    fs::write(&obsolete, b"old").unwrap();

    let mut stale_policy = policy(SnapshotUpdate::New);
    let mut stale = BrowserOperationOutput::default();
    stale_policy
        .compare_png(key, test_name, b"png-two", &mut stale)
        .unwrap();
    stale_policy.finish(&mut stale).unwrap();
    assert_eq!(stale.snapshot.obsolete, 1);
    assert_eq!(stale.failures.len(), 1);
    assert!(obsolete.exists());

    let mut cleanup_policy = policy(SnapshotUpdate::All);
    let mut cleanup = BrowserOperationOutput::default();
    cleanup_policy
        .compare_png(key, test_name, b"png-two", &mut cleanup)
        .unwrap();
    cleanup_policy.finish(&mut cleanup).unwrap();
    assert_eq!(cleanup.snapshot.files_removed, 1);
    assert!(!obsolete.exists());
}

#[test]
fn runs_named_wake_imports_hooks_async_tests_and_skips() {
    let fixture = fixture(
        r#"
                import {beforeEach, describe, expect, test} from '@crab-dev/wake/test'
                let value: number = 0
                beforeEach(() => { value += 1 })
                describe('math', () => {
                    test('adds', async () => {
                        await Promise.resolve()
                        expect(value + 1).toBe(2)
                    })
                    test.skip('later', () => {})
                })
            "#,
    );
    let result = run_tests(options(fixture.path())).unwrap();
    assert!(result.success, "{result:#?}");
    assert_eq!(result.schema_version, "wake.test.v1");
    assert_eq!(result.counts.tests.total, 2);
    assert_eq!(result.counts.tests.passed, 1);
    assert_eq!(result.counts.tests.skipped, 1);
    assert_eq!(result.seed, "wake-seed");
}

#[test]
fn assertion_failure_resolves_to_a_structured_result() {
    let fixture = fixture(concat!(
        "import {expect, test} from '@crab-dev/wake/test'\n",
        "test('fails', async () => {\n",
        "  await Promise.resolve()\n",
        "  const marker = '🦀'; expect(marker).toBe('other')\n",
        "})\n",
    ));
    let result = run_tests(options(fixture.path())).unwrap();
    assert!(!result.success);
    assert_eq!(result.counts.tests.failed, 1);
    assert!(
        result.suites[0].tests[0].failures[0]
            .message
            .contains("Expected \"🦀\" to be \"other\"")
    );
    let failure = &result.suites[0].tests[0].failures[0];
    assert_eq!(failure.code.as_deref(), Some("WAKE_TEST_ASSERTION"));
    assert_eq!(
        failure
            .diff
            .as_ref()
            .and_then(|diff| diff.expected.as_deref()),
        Some("\"other\"")
    );
    assert_eq!(
        failure
            .diff
            .as_ref()
            .and_then(|diff| diff.received.as_deref()),
        Some("\"🦀\"")
    );
    assert!(
        failure
            .diff
            .as_ref()
            .and_then(|diff| diff.unified.as_deref())
            .is_some_and(|diff| diff.contains("--- Expected"))
    );
    assert!(
        failure
            .stack
            .as_deref()
            .is_some_and(|stack| stack.contains(".wake-test-entry-")),
        "{:?}",
        failure.stack
    );
    let failure_location = failure.location.as_ref().expect("failure source location");
    assert_eq!(failure_location.path, "math.test.ts");
    assert_eq!(failure_location.line, 4);
    assert_eq!(failure_location.column, 31, "{failure_location:#?}");
    let case_location = result.suites[0].tests[0]
        .location
        .as_ref()
        .expect("test registration source location");
    assert_eq!(case_location.path, "math.test.ts");
    assert_eq!(case_location.line, 2);
    assert_eq!(case_location.column, 1, "{case_location:#?}");
}

#[test]
fn suite_compile_and_top_level_errors_resolve_without_aborting_other_suites() {
    let fixture = tempfile::tempdir().unwrap();
    fs::write(fixture.path().join("package.json"), "{}").unwrap();
    fs::write(
        fixture.path().join("syntax.test.ts"),
        "export const broken: = 1",
    )
    .unwrap();
    fs::write(
        fixture.path().join("missing.test.ts"),
        "import './missing-module';",
    )
    .unwrap();
    fs::write(
        fixture.path().join("top-level.test.ts"),
        "throw new Error('top-level boom')",
    )
    .unwrap();
    fs::write(
        fixture.path().join("passing.test.ts"),
        concat!(
            "import {expect, test} from '@crab-dev/wake/test'\n",
            "test('still executes', () => expect(6 * 7).toBe(42))\n",
        ),
    )
    .unwrap();

    for serial in [true, false] {
        let mut run_options = options(fixture.path());
        run_options.serial = serial;
        if !serial {
            run_options.workers = Some(WorkerOverride::Count(2));
        }
        let result = run_tests(run_options).expect("suite-owned failures resolve as a result");
        assert!(!result.success, "{result:#?}");
        assert_eq!(result.counts.suites.total, 4, "{result:#?}");
        assert_eq!(result.counts.suites.failed, 3, "{result:#?}");
        assert_eq!(result.counts.suites.passed, 1, "{result:#?}");
        assert_eq!(result.counts.tests.passed, 1, "{result:#?}");
        for path in ["syntax.test.ts", "missing.test.ts"] {
            let suite = result
                .suites
                .iter()
                .find(|suite| suite.path == path)
                .expect("compiled failing suite is present");
            assert_eq!(suite.status, TestSuiteStatus::Failed, "{suite:#?}");
            assert_eq!(
                suite.failures[0].code.as_deref(),
                Some("WAKE_TEST_RUNTIME"),
                "{suite:#?}"
            );
        }
        let top_level = result
            .suites
            .iter()
            .find(|suite| suite.path == "top-level.test.ts")
            .expect("top-level failing suite is present");
        assert_eq!(top_level.status, TestSuiteStatus::Failed, "{top_level:#?}");
        assert!(
            top_level.failures[0].message.contains("top-level boom"),
            "{top_level:#?}"
        );
    }
}

#[test]
fn watch_session_recovers_after_a_suite_compile_error() {
    let fixture = fixture("export const broken: = 1");
    let test_path = fixture.path().join("math.test.ts");
    let run_options = options(fixture.path());
    let mut session = TestWorkspaceSession::new(run_options.clone());
    let first = session
        .run_watch(
            run_options.clone(),
            TestWatchRequest {
                invalidated_paths: Vec::new(),
                selection: TestWatchSelection::All,
                rediscover: false,
            },
            TestCancellationToken::default(),
        )
        .expect("compile failure resolves as a watch result");
    assert!(!first.success, "{first:#?}");
    assert_eq!(first.suites[0].status, TestSuiteStatus::Failed);
    let canonical_test_path = test_path.canonicalize().unwrap();
    assert!(session.watch_paths().iter().any(|entry| {
        entry.path == canonical_test_path
            && entry.roles.contains(TestWatchPathRoles::COMPILER_INPUT)
    }));

    fs::write(
        &test_path,
        concat!(
            "import {expect, test} from '@crab-dev/wake/test'\n",
            "test('fixed', () => expect(true).toBe(true))\n",
        ),
    )
    .unwrap();
    let recovered = session
        .run_watch(
            run_options,
            TestWatchRequest {
                invalidated_paths: vec![test_path],
                selection: TestWatchSelection::Affected,
                rediscover: false,
            },
            TestCancellationToken::default(),
        )
        .expect("watch remains reusable after a compile failure");
    assert!(recovered.success, "{recovered:#?}");
    assert_eq!(recovered.counts.tests.passed, 1, "{recovered:#?}");
}

#[test]
fn async_dependency_failure_prefers_the_suite_frame_over_node_modules() {
    let fixture = fixture(concat!(
        "import {test} from '@crab-dev/wake/test'\n",
        "import {explode} from './node_modules/wake-boom/index.ts'\n",
        "test('dependency failure', async () => {\n",
        "  await explode()\n",
        "})\n",
    ));
    let dependency = fixture.path().join("node_modules/wake-boom");
    fs::create_dir_all(&dependency).unwrap();
    fs::write(
        dependency.join("index.ts"),
        concat!(
            "export async function explode() {\n",
            "  await Promise.resolve()\n",
            "  throw new Error('dependency boom')\n",
            "}\n",
        ),
    )
    .unwrap();

    let result = run_tests(options(fixture.path())).unwrap();
    assert!(!result.success, "{result:#?}");
    let case = &result.suites[0].tests[0];
    let failure = &case.failures[0];
    assert!(
        failure
            .stack
            .as_deref()
            .is_some_and(|stack| stack.contains("explode")),
        "{:?}",
        failure.stack
    );
    assert_eq!(
        failure.location,
        Some(TestLocation {
            path: "math.test.ts".to_string(),
            line: 4,
            column: 3,
            end_line: None,
            end_column: None,
        })
    );
    assert_eq!(
        case.location,
        Some(TestLocation {
            path: "math.test.ts".to_string(),
            line: 3,
            column: 1,
            end_line: None,
            end_column: None,
        })
    );
}

#[test]
fn setup_failure_maps_to_setup_source_without_synthetic_wrapper_leakage() {
    let fixture =
        fixture("import {test} from '@crab-dev/wake/test'\ntest('unreached', () => {})\n");
    fs::write(
        fixture.path().join("wake.config.toml"),
        "[test]\nsetup = [\"<rootDir>/setup.ts\"]\n",
    )
    .unwrap();
    fs::write(
        fixture.path().join("setup.ts"),
        "throw new Error('setup boom')\n",
    )
    .unwrap();

    let result = run_tests(options(fixture.path())).unwrap();
    assert!(!result.success, "{result:#?}");
    let failure = &result.suites[0].failures[0];
    let location = failure.location.as_ref().expect("setup source location");
    assert_eq!(location.path, "setup.ts");
    assert_eq!(location.line, 1);
    assert!(!location.path.contains(".wake-test-entry-"));
    assert!(
        failure
            .stack
            .as_deref()
            .is_some_and(|stack| stack.contains(".wake-test-entry-"))
    );
}

#[test]
fn host_hashes_use_standard_algorithms_and_reject_unsupported_semantics() {
    let fixture = fixture(
        r#"
            import {expect, test} from '@crab-dev/wake/test'
            import {createHash} from 'node:crypto'
            test('standard digests', () => {
                expect(createHash('sha256').update('a').update('bc').digest('hex')).toBe('ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad')
                expect(createHash('SHA-256').update('\ud800').digest('hex')).toBe('83d544ccc223c057d2bf80d3f2a32982c32c3c0db8e2674820da5064783fb097')
                expect(createHash('sha1').update('616263', 'hex').digest('hex')).toBe('a9993e364706816aba3e25717850c26c9cd0d89d')
                expect(createHash('sha256').update(new Uint8Array([97, 98, 99]).subarray(1)).digest('base64')).toBe('Hgu9bGhroFC46wP/7txk/cnYCUf86CGrvl1tyNJSxaw=')
                expect(createHash('sha512').update('').digest().length).toBe(64)
                expect(createHash('sha384').update('').digest().length).toBe(48)
                const hash = createHash('sha256').update('abc')
                hash.digest()
                expect(() => hash.update('d')).toThrow()
                expect(() => hash.digest()).toThrow()
                for (const algorithm of ['unknown', 'md5', 's-h-a-256']) {
                    try { createHash(algorithm); throw new Error('must reject unsupported algorithm') }
                    catch (error) { expect(error.code).toBe('WAKE_TEST_UNSUPPORTED') }
                }
                expect(() => createHash('sha256').update('abc', 'unknown')).toThrow()
                expect(() => createHash('sha256').digest('unknown')).toThrow()
            })
        "#,
    );
    let result = run_tests(options(fixture.path())).unwrap();
    assert!(result.success, "{result:#?}");
}

#[test]
fn cached_dom_modules_do_not_share_suite_or_session_state() {
    let source = r#"
        import {expect, test} from '@crab-dev/wake/test'
        test('fresh DOM', () => {
            expect(window.__wakeSeen).toBe(undefined)
            expect(document.getElementById('previous')).toBe(null)
            expect(HTMLElement.prototype.__wakeSeen).toBe(undefined)
            window.__wakeSeen = true
            HTMLElement.prototype.__wakeSeen = true
            const node = document.createElement('main')
            node.id = 'previous'
            document.body.appendChild(node)
        })
    "#;
    let fixture = fixture(source);
    fs::write(fixture.path().join("other.test.ts"), source).unwrap();
    let request = options(fixture.path());
    let mut session = TestWorkspaceSession::new(request.clone());
    for _ in 0..2 {
        let result = session
            .run(request.clone(), TestCancellationToken::default())
            .unwrap();
        assert!(result.success, "{result:#?}");
        assert_eq!(result.suites.len(), 2);
    }
}

#[test]
fn fast_dom_uses_the_npm_locked_same_realm_window() {
    let fixture = fixture(
        r#"
                import {expect, test} from '@crab-dev/wake/test'
                test('DOM', () => {
                    const root = document.createElement('main')
                    root.innerHTML = '<button aria-label="Wake">Run</button>'
                    document.body.appendChild(root)
                    expect(globalThis === window && window === self).toBe(true)
                    expect(document.defaultView === globalThis).toBe(true)
                    expect(root.querySelector('[aria-label="Wake"]').textContent).toBe('Run')
                })
            "#,
    );
    let result = run_tests(options(fixture.path())).unwrap();
    assert!(result.success, "{result:#?}");
}

#[test]
fn external_snapshots_use_the_wake_v1_header() {
    let fixture = fixture(
        "import {expect, test} from '@crab-dev/wake/test'; test('snapshot', () => expect({answer: 42}).toMatchSnapshot())",
    );
    let created = run_tests(options(fixture.path())).unwrap();
    assert!(created.success, "{created:#?}");
    assert_eq!(created.snapshot.added, 1);
    let snapshot = snapshot_path(&fixture.path().join("math.test.ts"), "__snapshots__", None);
    assert!(
        fs::read_to_string(snapshot)
            .unwrap()
            .starts_with("// Wake Snapshot v1")
    );
}

#[test]
fn screenshot_matcher_rejects_the_fast_dom_with_a_stable_browser_code() {
    let fixture = fixture(
        r#"
                import {expect, test} from '@crab-dev/wake/test'
                test('browser evidence only', async () => {
                    let failure
                    try { await expect(document).toMatchScreenshot('dom') } catch (error) { failure = error }
                    expect(failure.code).toBe('WAKE_TEST_BROWSER')
                    expect(failure.message).toContain('requires the browser environment')
                })
            "#,
    );
    let result = run_tests(options(fixture.path())).unwrap();
    assert!(result.success, "{result:#?}");
    assert!(result.artifacts.is_empty());
}

#[test]
fn snapshots_canonicalize_dom_and_replace_property_matchers() {
    let fixture = fixture(
        r#"
                import {expect, test} from '@crab-dev/wake/test'
                test('canonical DOM', () => {
                    const element = document.createElement('div')
                    element.setAttribute('z-last', '2')
                    element.setAttribute('a-first', '1')
                    element.appendChild(document.createTextNode('Wake < DOM'))
                    expect({element, requestId: 'run-specific-value'}).toMatchSnapshot({
                        requestId: expect.any(String),
                    })
                })
            "#,
    );

    let result = run_tests(options(fixture.path())).unwrap();
    assert!(result.success, "{result:#?}");
    let snapshot = fs::read_to_string(snapshot_path(
        &fixture.path().join("math.test.ts"),
        "__snapshots__",
        None,
    ))
    .unwrap();
    assert!(
        snapshot.contains("<div a-first=\\\"1\\\" z-last=\\\"2\\\">Wake &lt; DOM</div>"),
        "{snapshot}"
    );
    assert!(snapshot.contains("Any<[Function String]>"), "{snapshot}");
    assert!(!snapshot.contains("run-specific-value"), "{snapshot}");
}

#[test]
fn custom_matchers_equality_testers_and_snapshot_serializers_are_executed() {
    let fixture = fixture(
        r#"
                import {expect, test} from '@crab-dev/wake/test'

                expect.extend({
                    toBeEven(received) {
                        return {pass: typeof received === 'number' && received % 2 === 0, message: () => 'Expected an even number'}
                    },
                })
                expect.addEqualityTesters([
                    (left, right) => left?.kind === 'token' && right?.kind === 'token'
                        ? left.value.toLowerCase() === right.value.toLowerCase()
                        : undefined,
                ])
                expect.addSnapshotSerializer({
                    test: value => value?.kind === 'token',
                    print: value => `Token<${value.value}>`,
                })

                test('extensions', () => {
                    expect(4).toBeEven()
                    expect({kind: 'token', value: 'Wake'}).toEqual({kind: 'token', value: 'WAKE'})
                    expect({kind: 'token', value: 'serialized'}).toMatchSnapshot()
                })
            "#,
    );

    let result = run_tests(options(fixture.path())).unwrap();
    assert!(result.success, "{result:#?}");
    let snapshot = fs::read_to_string(snapshot_path(
        &fixture.path().join("math.test.ts"),
        "__snapshots__",
        None,
    ))
    .unwrap();
    assert!(snapshot.contains("Token<serialized>"), "{snapshot}");
}

#[test]
fn test_entry_exports_only_wake_owned_apis() {
    let repository = Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(Path::parent)
        .unwrap();
    let fixture = tempfile::Builder::new()
        .prefix("wake-test-entry-exports-")
        .tempdir_in(repository.join("target"))
        .unwrap();
    fs::write(fixture.path().join("package.json"), "{}").unwrap();
    fs::write(
            fixture.path().join("math.test.ts"),
            "import * as wake from '@crab-dev/wake/test'; import * as domEntry from '@crab-dev/wake/test/dom'; import {clock, expect, mock, network, test} from '@crab-dev/wake/test'; test('surface', () => { expect(Object.keys(wake).sort()).toEqual(['afterAll','afterEach','beforeAll','beforeEach','clock','describe','expect','it','mock','network','test']); expect(Object.keys(domEntry).sort()).toEqual(['afterAll','afterEach','beforeAll','beforeEach','cleanup','clock','describe','expect','fireEvent','it','mock','network','prettyDOM','render','renderComponent','renderHook','screen','test','userEvent','waitFor','waitForElementToBeRemoved','within']); expect(Object.keys(wake.test).sort()).toEqual(['each','failing','only','skip','todo']); expect(Object.keys(mock).sort()).toEqual(['actual','clearAll','fn','import','isolate','module','replaceProperty','resetAll','restoreAll','spyOn']); expect(Object.keys(clock).sort()).toEqual(['advanceBy','advanceTo','fake','flushMicrotasks','restore','runAll','runNext']); expect(Object.keys(network).sort()).toEqual(['allow','requests','reset','route']) })",
        )
        .unwrap();
    let result = run_tests(options(fixture.path())).unwrap();
    assert!(result.success, "{result:#?}");
}

#[test]
fn modern_clock_controls_animation_idle_and_async_timeouts() {
    let fixture = fixture(
        r#"
                import {clock, expect, test} from '@crab-dev/wake/test'
                test('clock', async () => {
                    await clock.fake({now: 100})
                    const values = []
                    requestAnimationFrame(now => values.push(['frame', now]))
                    requestIdleCallback(deadline => values.push(['idle', deadline.didTimeout]))
                    await clock.advanceBy(16)
                    expect(values).toEqual([['idle', false], ['frame', 116]])

                    const order = []
                    queueMicrotask(() => order.push('standalone microtask'))
                    await clock.flushMicrotasks()
                    expect(order).toEqual(['standalone microtask'])

                    setTimeout(() => {
                        order.push('timer')
                        queueMicrotask(() => order.push('timer microtask'))
                    }, 0)
                    await clock.runNext()
                    expect(order).toEqual(['standalone microtask', 'timer', 'timer microtask'])

                    let intervalCalls = 0
                    const interval = setInterval(() => {
                        intervalCalls += 1
                        clearTimeout(interval)
                    }, 0)
                    expect(await clock.runNext()).toBe(true)
                    expect(intervalCalls).toBe(1)
                    expect(await clock.runNext()).toBe(false)
                })
                test('timeout', async () => {
                    await new Promise(resolve => setTimeout(resolve, 5))
                    expect(true).toBe(true)
                }, {timeout: 100})
            "#,
    );
    let result = run_tests(options(fixture.path())).unwrap();
    assert!(result.success, "{result:#?}");
}

#[test]
fn per_case_deadline_terminates_sync_code_and_continues_the_dom_realm() {
    let fixture = fixture(
        r#"
                import {afterEach, beforeEach, expect, test} from '@crab-dev/wake/test'
                const events = []
                let caseNumber = 0
                beforeEach(() => { caseNumber += 1; events.push(`before:${caseNumber}`) }, {timeout: 100})
                afterEach(() => { events.push(`after:${caseNumber}`) }, {timeout: 100})
                test('sync timeout', () => {
                    events.push('test:1')
                    Promise.resolve().then(() => events.push('stale-job'))
                    while (true) {}
                }, {timeout: 25})
                test('same realm continues', () => {
                    expect(events).toEqual(['before:1', 'test:1', 'after:1', 'before:2'])
                }, {timeout: 250})
            "#,
    );
    let result = run_tests(options(fixture.path())).unwrap();

    assert!(!result.success, "{result:#?}");
    let cases = &result.suites[0].tests;
    assert_eq!(cases.len(), 2, "{result:#?}");
    assert_eq!(cases[0].status, TestStatus::Failed);
    assert_eq!(cases[1].status, TestStatus::Passed, "{result:#?}");
    assert_eq!(
        cases[0].failures[0].code.as_deref(),
        Some("WAKE_TEST_TIMEOUT")
    );
    assert!(cases[0].failures[0].message.contains("25 ms"));
}

#[test]
fn async_never_settling_case_uses_the_same_engine_deadline() {
    let fixture = fixture(
        r#"
                import {expect, test} from '@crab-dev/wake/test'
                test('never settles', () => new Promise(() => {}), {timeout: 30})
                test('continues after async termination', () => expect(true).toBe(true))
            "#,
    );
    let result = run_tests(options(fixture.path())).unwrap();

    assert!(!result.success, "{result:#?}");
    assert_eq!(result.suites.len(), 1, "{result:#?}");
    assert_eq!(result.suites[0].tests.len(), 2, "{result:#?}");
    assert_eq!(
        result.suites[0].tests[0].status,
        TestStatus::Failed,
        "{result:#?}"
    );
    assert_eq!(
        result.suites[0].tests[1].status,
        TestStatus::Passed,
        "{result:#?}"
    );
    assert_eq!(
        result.suites[0].tests[0].failures[0].code.as_deref(),
        Some("WAKE_TEST_TIMEOUT")
    );
    assert!(result.suites[0].tests[0].duration_ms < 1_000);
}

#[test]
fn hook_deadlines_are_phase_scoped_and_before_all_blocks_only_its_suite() {
    let fixture = fixture(
        r#"
                import {afterAll, afterEach, beforeAll, beforeEach, describe, expect, test} from '@crab-dev/wake/test'
                const events = []
                let beforeEachCalls = 0
                let afterEachCalls = 0

                describe('case hooks', () => {
                    beforeEach(() => {
                        beforeEachCalls += 1
                        events.push(`beforeEach:${beforeEachCalls}`)
                        if (beforeEachCalls === 1) while (true) {}
                    }, {timeout: 20})
                    afterEach(() => {
                        afterEachCalls += 1
                        events.push(`afterEach:${afterEachCalls}`)
                        if (afterEachCalls === 2) while (true) {}
                    }, {timeout: 20})
                    test('beforeEach timeout skips callback', () => events.push('must-not-run'))
                    test('afterEach timeout belongs to this case', () => events.push('second-test'))
                    test('later case still runs', () => {
                        expect(events).toEqual([
                            'beforeEach:1', 'afterEach:1',
                            'beforeEach:2', 'second-test', 'afterEach:2',
                            'beforeEach:3',
                        ])
                    })
                })

                describe('blocked suite', () => {
                    beforeAll(() => { while (true) {} }, {timeout: 20})
                    afterAll(() => events.push('blocked-afterAll'), {timeout: 100})
                    test('is skipped', () => events.push('blocked-test'))
                })

                describe('healthy sibling', () => {
                    test('runs after blocked suite', () => {
                        expect(events.includes('blocked-test')).toBe(false)
                        expect(events.includes('blocked-afterAll')).toBe(true)
                    })
                })
            "#,
    );
    let result = run_tests(options(fixture.path())).unwrap();

    assert!(!result.success, "{result:#?}");
    let cases = &result.suites[0].tests;
    assert_eq!(cases.len(), 5, "{result:#?}");
    assert_eq!(cases[0].status, TestStatus::Failed);
    assert_eq!(cases[1].status, TestStatus::Failed);
    assert_eq!(cases[2].status, TestStatus::Passed, "{result:#?}");
    assert_eq!(cases[3].status, TestStatus::Skipped);
    assert_eq!(cases[4].status, TestStatus::Passed, "{result:#?}");
    assert!(
        cases[0].failures[0].message.contains("beforeEach phase")
            && cases[1].failures[0].message.contains("afterEach phase")
    );
    assert!(
        result.suites[0].failures.iter().any(|failure| {
            failure.code.as_deref() == Some("WAKE_TEST_TIMEOUT")
                && failure.message.contains("beforeAll phase")
        }),
        "{result:#?}"
    );
}

#[test]
fn timed_out_dom_cleanup_detaches_owned_roots_before_the_next_case() {
    let repository = Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(Path::parent)
        .unwrap();
    let fixture = tempfile::Builder::new()
        .prefix("wake-dom-cleanup-timeout-")
        .tempdir_in(repository.join("target"))
        .unwrap();
    fs::write(fixture.path().join("package.json"), "{}").unwrap();
    fs::write(
            fixture.path().join("math.test.tsx"),
            r#"
                import {useEffect, useState} from '@crab-dev/aot-dom'
                import {expect, test} from '@crab-dev/wake/test'
                import {render, screen, userEvent} from '@crab-dev/wake/test/dom'

                function BlockingCleanup() {
                    useEffect(() => () => { while (true) {} }, [])
                    return <div>blocking root</div>
                }

                function HealthyCounter() {
                    const [count, setCount] = useState(0)
                    return <button onClick={() => setCount(value => value + 1)}>healthy {count}</button>
                }

                test('cleanup timeout belongs to this case', async () => {
                    await render(<BlockingCleanup />)
                    expect(screen.getByText('blocking root')).toBeInTheDocument()
                })

                test('next case gets a usable detached DOM', async () => {
                    expect(document.body.textContent).not.toContain('blocking root')
                    await render(<HealthyCounter />)
                    await userEvent.setup().click(screen.getByRole('button', {name: 'healthy 0'}))
                    expect(screen.getByRole('button', {name: 'healthy 1'})).toBeInTheDocument()
                })
            "#,
        )
        .unwrap();
    fs::write(
        fixture.path().join("wake.config.toml"),
        "[test]\ntimeout_ms = 1000\n",
    )
    .unwrap();
    let result = run_tests(options(fixture.path())).unwrap();

    assert!(!result.success, "{result:#?}");
    assert_eq!(result.suites[0].tests.len(), 2, "{result:#?}");
    assert_eq!(
        result.suites[0].tests[0].status,
        TestStatus::Failed,
        "{result:#?}"
    );
    assert_eq!(
        result.suites[0].tests[1].status,
        TestStatus::Passed,
        "{result:#?}"
    );
    assert!(result.suites[0].tests[0].failures.iter().any(|failure| {
        failure.code.as_deref() == Some("WAKE_TEST_TIMEOUT")
            && failure.message.contains("cleanup phase")
    }));
}

#[test]
fn timer_leaks_are_cancelled_and_follow_the_configured_policy() {
    let fixture = fixture(
        r#"
                import {afterEach, clock, expect, test} from '@crab-dev/wake/test'

                let cleanupHandle
                afterEach(() => {
                    if (cleanupHandle !== undefined) clearInterval(cleanupHandle)
                    cleanupHandle = undefined
                })

                test('real timer leak', () => {
                    setInterval(() => {}, 60_000)
                    expect(true).toBe(true)
                })

                test('fake timer leak', async () => {
                    await clock.fake()
                    setTimeout(() => {}, 60_000)
                    expect(true).toBe(true)
                })

                test('afterEach can clear a timer from the callback phase', () => {
                    cleanupHandle = setInterval(() => {}, 60_000)
                    expect(true).toBe(true)
                })
            "#,
    );

    let warned = run_tests(options(fixture.path())).unwrap();
    assert!(warned.success, "{warned:#?}");
    assert_eq!(warned.leaks.len(), 2, "{warned:#?}");
    assert!(
        warned
            .diagnostics
            .iter()
            .all(|diagnostic| diagnostic.severity == DiagnosticSeverity::Warning)
    );
    assert!(
        warned
            .leaks
            .iter()
            .any(|leak| leak.description.contains("pending interval"))
    );
    assert!(
        warned
            .leaks
            .iter()
            .any(|leak| leak.description.contains("pending fake timeout"))
    );

    fs::write(
        fixture.path().join("wake.config.toml"),
        "[test]\nleaks = \"error\"\n",
    )
    .unwrap();
    let errored = run_tests(options(fixture.path())).unwrap();
    assert!(!errored.success, "{errored:#?}");
    assert_eq!(errored.leaks.len(), 2, "{errored:#?}");
    assert!(
        errored.suites[0]
            .failures
            .iter()
            .all(|failure| failure.code.as_deref() == Some("WAKE_TEST_LEAK"))
    );

    fs::write(
        fixture.path().join("wake.config.toml"),
        "[test]\nleaks = \"off\"\n",
    )
    .unwrap();
    let ignored = run_tests(options(fixture.path())).unwrap();
    assert!(ignored.success, "{ignored:#?}");
    assert!(ignored.leaks.is_empty(), "{ignored:#?}");
    assert!(
        ignored
            .diagnostics
            .iter()
            .all(|diagnostic| diagnostic.code != "WAKE_TEST_LEAK")
    );
}

#[test]
fn cancellation_terminates_an_active_v8_instruction_stream() {
    let fixture = fixture(
        "import {test} from '@crab-dev/wake/test'; test('loop', () => { while (true) {} })",
    );
    let cancellation = TestCancellationToken::default();
    let worker_cancellation = cancellation.clone();
    let worker_options = options(fixture.path());
    let (sender, receiver) = std::sync::mpsc::channel();
    let worker = std::thread::spawn(move || {
        let _ = sender.send(run_tests_with_cancellation(
            worker_options,
            worker_cancellation,
        ));
    });

    std::thread::sleep(std::time::Duration::from_millis(50));
    assert!(cancellation.cancel());
    let result = receiver
        .recv_timeout(std::time::Duration::from_secs(2))
        .expect("cancellation must stop V8 before the suite timeout")
        .unwrap();
    worker.join().unwrap();

    assert!(!result.success, "{result:#?}");
    assert_eq!(result.termination_reason, TestTerminationReason::Cancelled);
    assert!(result.duration_ms < 2_000, "{result:#?}");
}

#[test]
fn network_routes_receive_owned_requests_and_return_web_responses() {
    let fixture = fixture(
        r#"
                import {expect, network, test} from '@crab-dev/wake/test'

                test('route', async () => {
                    const dispose = network.route({method: 'POST', url: /\/users$/}, async request => {
                        expect(request.id).toMatch(/^wake-request-/)
                        expect(request.url).toBeInstanceOf(URL)
                        expect(request.url.href).toBe('http://api.test/users')
                        expect(request.method).toBe('POST')
                        expect(request.headers).toBeInstanceOf(Headers)
                        expect(request.headers.get('x-source')).toBe('wake')
                        expect(new TextDecoder().decode(request.body)).toBe('payload')
                        return {status: 201, headers: {'x-wake': 'yes'}, body: {ok: true}}
                    })
                    const response = await fetch('http://api.test/users', {
                        method: 'POST', headers: {'x-source': 'wake'}, body: 'payload'
                    })
                    expect(response).toBeInstanceOf(Response)
                    expect(response.status).toBe(201)
                    expect(response.headers.get('x-wake')).toBe('yes')
                    expect(await response.json()).toEqual({ok: true})
                    expect(network.requests()).toHaveLength(1)
                    dispose()
                    await expect(fetch('http://api.test/users')).rejects.toThrow(/denied/)
                })
            "#,
    );

    let result = run_tests(options(fixture.path())).unwrap();
    assert!(result.success, "{result:#?}");
}

#[test]
fn dom_network_allow_uses_the_bounded_rust_transport_and_rechecks_redirects() {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap();
    let (sender, receiver) = std::sync::mpsc::channel();
    let server = std::thread::spawn(move || {
        let mut observed = Vec::new();
        for index in 0..2 {
            let (mut socket, _) = listener.accept().unwrap();
            socket
                .set_read_timeout(Some(std::time::Duration::from_secs(2)))
                .unwrap();
            let mut request = Vec::new();
            let mut chunk = [0_u8; 1024];
            loop {
                let count = std::io::Read::read(&mut socket, &mut chunk).unwrap();
                if count == 0 {
                    break;
                }
                request.extend_from_slice(&chunk[..count]);
                let Some(header_end) = request.windows(4).position(|value| value == b"\r\n\r\n")
                else {
                    continue;
                };
                let header_text = String::from_utf8_lossy(&request[..header_end]);
                let content_length = header_text
                    .lines()
                    .find_map(|line| line.split_once(':'))
                    .filter(|(name, _)| name.eq_ignore_ascii_case("content-length"))
                    .and_then(|(_, value)| value.trim().parse::<usize>().ok())
                    .unwrap_or(0);
                if request.len() >= header_end + 4 + content_length {
                    break;
                }
            }
            observed.push(String::from_utf8_lossy(&request).into_owned());
            let response = if index == 0 {
                "HTTP/1.1 302 Found\r\nLocation: /final\r\nContent-Length: 0\r\nConnection: close\r\n\r\n".to_string()
            } else {
                let body = "transport-ok";
                format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: text/plain\r\nX-Wake: dom\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                )
            };
            std::io::Write::write_all(&mut socket, response.as_bytes()).unwrap();
        }
        sender.send(observed).unwrap();
    });
    let origin = format!("http://{address}");
    let fixture = fixture(
            &r#"
                import {expect, network, test} from '@crab-dev/wake/test'
                test('allowed transport', async () => {
                    const dispose = network.allow('__ORIGIN__/*')
                    const response = await fetch('__ORIGIN__/start', {method: 'POST', body: 'payload'})
                    expect(response.status).toBe(200)
                    expect(response.headers.get('x-wake')).toBe('dom')
                    expect(response.redirected).toBe(true)
                    expect(response.url).toBe('__ORIGIN__/final')
                    expect(await response.text()).toBe('transport-ok')
                    expect(network.requests()).toHaveLength(2)
                    expect(network.requests()[0].method).toBe('POST')
                    expect(network.requests()[1].method).toBe('GET')
                    dispose()
                })
            "#
            .replace("__ORIGIN__", &origin),
        );

    let result = run_tests(options(fixture.path())).unwrap();
    let observed = receiver
        .recv_timeout(std::time::Duration::from_secs(2))
        .unwrap();
    server.join().unwrap();
    assert!(result.success, "{result:#?}");
    assert!(observed[0].starts_with("POST /start HTTP/1.1"));
    assert!(observed[0].ends_with("payload"));
    assert!(observed[1].starts_with("GET /final HTTP/1.1"));
}

#[test]
fn explicit_module_mocks_await_factories_and_isolate_module_graphs() {
    let fixture = fixture(
        r#"
                import {expect, mock, test} from '@crab-dev/wake/test'

                test('explicit module graph', async () => {
                    let factoryCalls = 0
                    mock.module('./api', async () => {
                        await Promise.resolve()
                        factoryCalls += 1
                        return {loadUser: mock.fn().resolve({name: 'mocked'})}
                    })

                    const app = await mock.import('./app')
                    expect(await app.loadName()).toBe('mocked')
                    expect(factoryCalls).toBe(1)

                    const actual = await mock.actual('./api')
                    expect(await actual.loadUser()).toEqual({name: 'real'})

                    await mock.isolate(async () => {
                        const isolated = await mock.import('./app')
                        expect(await isolated.loadName()).toBe('mocked')
                    })
                    expect(factoryCalls).toBe(2)

                    const cached = await mock.import('./app')
                    expect(await cached.loadName()).toBe('mocked')
                    expect(factoryCalls).toBe(2)
                })
            "#,
    );
    fs::write(
        fixture.path().join("api.ts"),
        "export async function loadUser() { return {name: 'real'} }",
    )
    .unwrap();
    fs::write(
            fixture.path().join("app.ts"),
            "import {loadUser} from './api'; export async function loadName() { return (await loadUser()).name }",
        )
        .unwrap();

    let result = run_tests(options(fixture.path())).unwrap();
    assert!(result.success, "{result:#?}");
}

#[test]
fn module_mocks_use_public_specifiers_for_import_and_require_edges() {
    let fixture = fixture(
        r#"
                import {expect, mock, test} from '@crab-dev/wake/test'

                test('canonical module request identity', async () => {
                    let relativeFactoryCalls = 0
                    mock.module('./relative-api.cjs', async () => {
                        await Promise.resolve()
                        relativeFactoryCalls += 1
                        return {kind: 'relative-mocked'}
                    })
                    const relativeImport = await mock.import('./relative-import')
                    const relativeRequire = await mock.import('./relative-require.cjs')
                    expect(relativeImport.kind).toBe('relative-mocked')
                    expect(relativeRequire.kind).toBe('relative-mocked')
                    expect(relativeFactoryCalls).toBe(1)

                    let bareFactoryCalls = 0
                    mock.module('wake-mock-target', () => {
                        bareFactoryCalls += 1
                        return {kind: 'bare-mocked'}
                    })
                    const bareImport = await mock.import('./bare-import')
                    const bareRequire = await mock.import('./bare-require.cjs')
                    expect(bareImport.kind).toBe('bare-mocked')
                    expect(bareRequire.kind).toBe('bare-mocked')
                    expect(bareFactoryCalls).toBe(1)

                    const actual = await mock.actual('wake-mock-target')
                    expect(actual.kind).toBe('import-real')
                })
            "#,
    );
    fs::write(
        fixture.path().join("relative-api.cjs"),
        "module.exports = {kind: 'relative-real'};",
    )
    .unwrap();
    fs::write(
        fixture.path().join("relative-import.ts"),
        "import {kind} from './relative-api.cjs'; export {kind};",
    )
    .unwrap();
    fs::write(
        fixture.path().join("relative-require.cjs"),
        "module.exports = {kind: require('./relative-api.cjs').kind};",
    )
    .unwrap();
    fs::create_dir_all(fixture.path().join("node_modules/wake-mock-target")).unwrap();
    fs::write(
            fixture
                .path()
                .join("node_modules/wake-mock-target/package.json"),
            r#"{"name":"wake-mock-target","type":"module","exports":{".":{"import":"./import.js","require":"./require.cjs"}}}"#,
        )
        .unwrap();
    fs::write(
        fixture
            .path()
            .join("node_modules/wake-mock-target/import.js"),
        "export const kind = 'import-real';",
    )
    .unwrap();
    fs::write(
        fixture
            .path()
            .join("node_modules/wake-mock-target/require.cjs"),
        "module.exports = {kind: 'require-real'};",
    )
    .unwrap();
    fs::write(
        fixture.path().join("bare-import.ts"),
        "import {kind} from 'wake-mock-target'; export {kind};",
    )
    .unwrap();
    fs::write(
        fixture.path().join("bare-require.cjs"),
        "module.exports = {kind: require('wake-mock-target').kind};",
    )
    .unwrap();

    let result = run_tests(options(fixture.path())).unwrap();
    assert!(result.success, "{result:#?}");
}

#[test]
fn function_spy_and_property_mocks_record_and_restore_owned_state() {
    let fixture = fixture(
        r#"
                import {expect, mock, test} from '@crab-dev/wake/test'

                const target = {value: 1, multiply(value) { return value * 2 }}

                test('records', async () => {
                    const operation = mock.fn(value => value + 1)
                        .implementOnce(value => value + 10)
                        .named('operation')
                    expect(operation(2)).toBe(12)
                    expect(operation(2)).toBe(3)
                    expect(operation).toHaveBeenCalledTimes(2)
                    expect(operation).toHaveBeenNthCalledWith(1, 2)
                    expect(operation).toHaveLastReturnedWith(3)
                    expect(operation.name).toBe('operation')

                    const resolved = mock.fn().resolve('ready')
                    await expect(resolved()).resolves.toBe('ready')
                    const rejected = mock.fn().reject(new Error('offline'))
                    await expect(rejected()).rejects.toThrow('offline')

                    const spy = mock.spyOn(target, 'multiply')
                    expect(target.multiply(4)).toBe(8)
                    expect(spy).toHaveBeenCalledWith(4)
                    const replaced = mock.replaceProperty(target, 'value', 9)
                    expect(target.value).toBe(9)
                    replaced.replace(11)
                    expect(target.value).toBe(11)
                })

                test('automatic restore', () => {
                    expect(target.multiply(4)).toBe(8)
                    expect(target.value).toBe(1)
                })
            "#,
    );

    let result = run_tests(options(fixture.path())).unwrap();
    assert!(result.success, "{result:#?}");
}

#[test]
#[ignore = "requires an installed system Chromium browser"]
fn browser_network_bridge_waits_for_runtime_installation_and_times_out_when_absent() {
    let browser = BrowserDriver::launch(BrowserLaunchOptions {
        executable: std::env::var_os("WAKE_SYSTEM_BROWSER_PATH").map(Into::into),
        sandbox: false,
        ..BrowserLaunchOptions::default()
    })
    .unwrap();
    for install in [true, false] {
        let context = browser.create_context().unwrap();
        let page = Arc::new(context.new_page("about:blank").unwrap());
        page.evaluate(
            "globalThis.bridgeReads = 0; globalThis.bridgeCalls = 0; \
                 globalThis.requestSettled = false; \
                 Object.defineProperty(globalThis, '__wakeHandleBrowserNetworkRequest', { \
                   configurable: true, get() { globalThis.bridgeReads++; return undefined; } \
                 }); true;",
        )
        .unwrap();
        let interception =
            BrowserNetworkInterception::start(Arc::clone(&page), if install { 3_000 } else { 100 })
                .unwrap();
        let started = Instant::now();
        page.evaluate(
            "void fetch('https://wake-bridge.test/early', {mode:'no-cors'}) \
                 .then(() => { globalThis.requestSettled = true; }, \
                       () => { globalThis.requestSettled = true; });",
        )
        .unwrap();
        // The getter is a handshake: the worker must actually observe the missing bridge
        // before installation. No sleep or scheduling assumption can hide the startup race.
        page.evaluate_with_timeout(
            "(async () => { while (globalThis.bridgeReads === 0) \
                   await new Promise(resolve => setTimeout(resolve, 1)); return true; })()",
            Some(3_000),
        )
        .unwrap();
        if install {
            page.evaluate(
                "Object.defineProperty(globalThis, '__wakeHandleBrowserNetworkRequest', { \
                       value() { globalThis.bridgeCalls++; \
                         return JSON.stringify({action:'fail',errorReason:'BlockedByClient'}); } \
                     }); true;",
            )
            .unwrap();
        }
        page.evaluate_with_timeout(
            "(async () => { while (!globalThis.requestSettled) \
                   await new Promise(resolve => setTimeout(resolve, 1)); return true; })()",
            Some(3_000),
        )
        .unwrap();
        let result = interception.finish(BrowserCleanup::Finalize);
        if install {
            result.unwrap();
            assert_eq!(page.evaluate("globalThis.bridgeCalls").unwrap(), 1);
        } else {
            assert!(result.unwrap_err().contains("network bridge was not ready"));
            assert!(started.elapsed() < Duration::from_secs(2));
            assert_eq!(page.evaluate("globalThis.bridgeCalls").unwrap(), 0);
        }
    }
}

#[test]
fn browser_network_bridge_serializes_one_owned_decision_per_request() {
    let fixture = fixture(
        r#"
                import {expect, network, test} from '@crab-dev/wake/test'

                test('owned bridge', async () => {
                    let calls = 0
                    const dispose = network.route({method: 'POST', url: 'https://assets.test/data'}, request => {
                        calls += 1
                        expect(request.id).toBe('wake-request-1')
                        expect(request.url.href).toBe('https://assets.test/data')
                        expect(request.headers.get('x-a')).toBe('first')
                        expect(new TextDecoder().decode(request.body)).toBe('payload')
                        return new Response(new Uint8Array([0, 1, 255]), {
                            status: 206,
                            statusText: 'Partial Content',
                            headers: {'x-z': 'last', 'x-a': 'first'},
                        })
                    })
                    const decision = JSON.parse(await globalThis.__wakeHandleBrowserNetworkRequest({
                        url: 'https://assets.test/data',
                        method: 'post',
                        headers: [{name: 'x-z', value: 'last'}, {name: 'x-a', value: 'first'}],
                        body: [112, 97, 121, 108, 111, 97, 100],
                        resourceType: 'Fetch',
                    }))
                    expect(decision).toEqual({
                        action: 'fulfill',
                        status: 206,
                        statusText: 'Partial Content',
                        headers: [{name: 'x-a', value: 'first'}, {name: 'x-z', value: 'last'}],
                        body: [0, 1, 255],
                    })
                    expect(calls).toBe(1)
                    expect(network.requests()).toHaveLength(1)
                    dispose()
                    const denied = JSON.parse(await globalThis.__wakeHandleBrowserNetworkRequest({
                        url: 'https://assets.test/denied', method: 'GET', headers: [], body: null,
                        resourceType: 'Image',
                    }))
                    expect(denied).toEqual({action: 'fail', errorReason: 'BlockedByClient'})
                    const configured = JSON.parse(await globalThis.__wakeHandleBrowserNetworkRequest({
                        url: 'https://allowed.test/configured', method: 'GET', headers: [], body: null,
                        resourceType: 'Stylesheet',
                    }))
                    expect(configured).toEqual({action: 'continue'})
                    expect(network.requests()).toHaveLength(3)
                })
            "#,
    );
    fs::write(
        fixture.path().join("wake.config.toml"),
        "[test.network]\nallow_hosts = ['allowed.test']\n",
    )
    .unwrap();

    let result = run_tests(options(fixture.path())).unwrap();
    assert!(result.success, "{result:#?}");
}

#[test]
fn precise_coverage_tracks_dependency_modules_and_writes_owned_reports() {
    let fixture = fixture(
        r#"
                import {expect, test} from '@crab-dev/wake/test'
                import {classify} from './value'
                test('covered branch', () => expect(classify(2)).toBe('🦀'))
            "#,
    );
    fs::write(
            fixture.path().join("value.ts"),
            "export function classify(value: number) {\n    const marker: string = '🦀'\n    if (value > 0) {\n        return marker\n    }\n    return 'other'\n}\n",
        )
        .unwrap();
    fs::write(
        fixture.path().join("wake.config.toml"),
        "[test.coverage]\nenabled = true\nreporters = ['text', 'json', 'lcov', 'html']\n",
    )
    .unwrap();

    let result = run_tests(options(fixture.path())).unwrap();
    assert!(result.success, "{result:#?}");
    let coverage = result.coverage.as_ref().expect("coverage result");
    assert_eq!(coverage.files.len(), 1, "{coverage:#?}");
    assert_eq!(coverage.files[0].path, "value.ts");
    assert_eq!(coverage.files[0].metrics.lines.total, 5, "{coverage:#?}");
    assert_eq!(coverage.files[0].metrics.lines.covered, 4, "{coverage:#?}");
    assert_eq!(
        coverage.files[0].metrics.functions.total, 1,
        "{coverage:#?}"
    );
    assert_eq!(
        coverage.files[0].metrics.functions.covered, 1,
        "{coverage:#?}"
    );
    assert_eq!(coverage.files[0].metrics.blocks.total, 1, "{coverage:#?}");
    assert_eq!(coverage.files[0].metrics.blocks.covered, 0, "{coverage:#?}");
    assert_eq!(result.artifacts.len(), 4, "{result:#?}");
    let text = fs::read_to_string(fixture.path().join("coverage/coverage.txt")).unwrap();
    assert!(text.contains("All files"), "{text}");
    assert!(text.contains("value.ts"), "{text}");
    let report = fixture.path().join("coverage/wake-coverage.json");
    assert!(report.is_file());
    let report: CoverageResult =
        serde_json::from_str(&fs::read_to_string(report).unwrap()).unwrap();
    assert_eq!(report.files[0].path, "value.ts");
    let lcov = fs::read_to_string(fixture.path().join("coverage/lcov.info")).unwrap();
    assert!(lcov.contains("SF:value.ts\n"), "{lcov}");
    assert!(lcov.contains("FNDA:1,wake_fn_0\n"), "{lcov}");
    assert!(lcov.contains("BRDA:"), "{lcov}");
    assert!(lcov.contains("DA:3,"), "{lcov}");
    let html = fs::read_to_string(fixture.path().join("coverage/index.html")).unwrap();
    assert!(html.contains("<title>Wake coverage</title>"), "{html}");
    assert!(html.contains("const marker"), "{html}");
    assert!(html.contains("class=\"line uncovered\""), "{html}");
}

#[test]
fn coverage_excludes_generated_export_getters_and_keeps_empty_source_functions() {
    let fixture = fixture(
        r#"
                import {expect, test} from '@crab-dev/wake/test'
                import {empty, object} from './value'
                test('source functions', () => {
                    empty()
                    object.method()
                    expect(true).toBe(true)
                })
            "#,
    );
    fs::write(
        fixture.path().join("value.ts"),
        "export const empty = () => {};\nexport const object = { method() {} };\n",
    )
    .unwrap();
    fs::write(
        fixture.path().join("wake.config.toml"),
        "[test.coverage]\nenabled = true\nreporters = ['json']\n",
    )
    .unwrap();

    let result = run_tests(options(fixture.path())).unwrap();
    assert!(result.success, "{result:#?}");
    let coverage = result.coverage.as_ref().expect("coverage result");
    assert_eq!(coverage.files.len(), 1, "{coverage:#?}");
    assert_eq!(coverage.files[0].path, "value.ts");
    assert_eq!(
        (
            coverage.files[0].metrics.functions.covered,
            coverage.files[0].metrics.functions.total,
        ),
        (2, 2),
        "{coverage:#?}"
    );
}

fn branch_coverage_fixture(second_branch: bool) -> tempfile::TempDir {
    let fixture = fixture(
        r#"
                import {expect, test} from '@crab-dev/wake/test'
                import {choose} from './value'
                test('first branch', () => expect(choose(true).props.children).toBe('🦀'))
            "#,
    );
    fs::write(
            fixture.path().join("other.test.ts"),
            format!(
                r#"
                    import {{expect, test}} from '@crab-dev/wake/test'
                    import {{choose}} from './value'
                    test('second branch', () => expect(choose({second_branch}).props.children).toBe({expected:?}))
                "#,
                expected = if second_branch { "🦀" } else { "other" },
            ),
        )
        .unwrap();
    fs::write(
            fixture.path().join("value.tsx"),
            "export function choose(flag: boolean) {\n    const marker: string = '🦀'\n    if (flag) {\n        return <span>{marker}</span>\n    }\n    return <span>other</span>\n}\n",
        )
        .unwrap();
    let dom = fixture.path().join("node_modules/@crab-dev/aot-dom");
    fs::create_dir_all(&dom).unwrap();
    fs::write(
        dom.join("package.json"),
        r#"{"name":"@crab-dev/aot-dom","exports":{"./jsx-dev-runtime":"./jsx-dev-runtime.js"}}"#,
    )
    .unwrap();
    fs::write(
            dom.join("jsx-dev-runtime.js"),
            "export function jsxDEV(type, props) { return {type, props} } export const Fragment = Symbol.for('wake.fragment')",
        )
        .unwrap();
    fs::write(
        fixture.path().join("wake.config.toml"),
        r#"
                [test.coverage]
                enabled = true
                reporters = ["json"]

                [test.coverage.threshold]
                lines = 100
                blocks = 100
            "#,
    )
    .unwrap();
    fixture
}

#[test]
fn coverage_identity_deduplicates_the_same_tsx_branch_across_suites() {
    let fixture = branch_coverage_fixture(true);
    let result = run_tests(options(fixture.path())).unwrap();
    assert!(!result.success, "{result:#?}");
    let coverage = result.coverage.as_ref().expect("coverage result");
    assert_eq!(coverage.files.len(), 1, "{coverage:#?}");
    let metrics = &coverage.files[0].metrics;
    assert_eq!((metrics.lines.covered, metrics.lines.total), (4, 5));
    assert_eq!((metrics.functions.covered, metrics.functions.total), (1, 1));
    assert_eq!((metrics.blocks.covered, metrics.blocks.total), (0, 1));
    assert!(
        result
            .diagnostics
            .iter()
            .any(|diagnostic| diagnostic.message.contains("global lines coverage"))
    );
}

#[test]
fn coverage_identity_unions_different_tsx_branches_before_reports_and_thresholds() {
    let fixture = branch_coverage_fixture(false);
    let result = run_tests(options(fixture.path())).unwrap();
    assert!(result.success, "{result:#?}");
    let coverage = result.coverage.as_ref().expect("coverage result");
    assert_eq!(coverage.files.len(), 1, "{coverage:#?}");
    assert_eq!(coverage.files[0].path, "value.tsx");
    let metrics = &coverage.files[0].metrics;
    assert_eq!((metrics.lines.covered, metrics.lines.total), (5, 5));
    assert_eq!((metrics.functions.covered, metrics.functions.total), (1, 1));
    assert_eq!((metrics.blocks.covered, metrics.blocks.total), (2, 2));
    assert!(result.diagnostics.is_empty(), "{result:#?}");

    let report: CoverageResult = serde_json::from_str(
        &fs::read_to_string(fixture.path().join("coverage/wake-coverage.json")).unwrap(),
    )
    .unwrap();
    assert_eq!(report.summary, coverage.summary);
    assert_eq!(report.files, coverage.files);
}

#[test]
fn coverage_thresholds_fail_the_run_without_rejecting_execution() {
    let fixture = fixture(
        r#"
                import {expect, test} from '@crab-dev/wake/test'
                import {classify} from './value'
                test('covered branch', () => expect(classify(2)).toBe('positive'))
            "#,
    );
    fs::write(
        fixture.path().join("value.ts"),
        "export function classify(value: number) { return value > 0 ? 'positive' : 'other' }",
    )
    .unwrap();
    fs::write(
        fixture.path().join("wake.config.toml"),
        r#"
                [test.coverage]
                enabled = true

                [test.coverage.threshold]
                blocks = 100

                [[test.coverage.per_file]]
                pattern = "value.ts"
                blocks = 100
            "#,
    )
    .unwrap();

    let result = run_tests(options(fixture.path())).unwrap();
    assert!(!result.success, "{result:#?}");
    assert_eq!(result.counts.suites.failed, 0, "{result:#?}");
    assert!(result.coverage.is_some());
    let diagnostics = result
        .diagnostics
        .iter()
        .filter(|diagnostic| diagnostic.code == "WAKE_TEST_COVERAGE")
        .collect::<Vec<_>>();
    assert_eq!(diagnostics.len(), 2, "{diagnostics:#?}");
    assert!(diagnostics[0].message.contains("global blocks coverage"));
    assert!(diagnostics[1].message.contains("value.ts blocks coverage"));
}

#[test]
fn forbid_only_and_dom_test_id_configuration_are_enforced() {
    let focused =
        fixture("import {test} from '@crab-dev/wake/test'; test.only('focused', () => {})");
    fs::write(
        focused.path().join("wake.config.toml"),
        "[test]\nforbid_only = true\n",
    )
    .unwrap();
    let focused_result = run_tests(options(focused.path())).unwrap();
    assert!(!focused_result.success);
    assert!(
        focused_result.suites[0].failures[0]
            .message
            .contains("Focused tests are forbidden")
    );

    let repository = Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(Path::parent)
        .unwrap();
    let dom = tempfile::Builder::new()
        .prefix("wake-dom-config-")
        .tempdir_in(repository.join("target"))
        .unwrap();
    fs::write(dom.path().join("package.json"), "{}").unwrap();
    fs::write(
        dom.path().join("wake.config.toml"),
        "[test.dom]\ntest_id_attribute = \"data-wake-id\"\n",
    )
    .unwrap();
    fs::write(
        dom.path().join("dom.test.tsx"),
        r#"
                import {expect, render, screen, test} from '@crab-dev/wake/test/dom'
                test('custom id', async () => {
                    await render(<div data-wake-id="answer">42</div>)
                    expect(screen.getByTestId('answer')).toHaveTextContent('42')
                })
            "#,
    )
    .unwrap();
    let result = run_tests(options(dom.path())).unwrap();
    assert!(result.success, "{result:#?}");
}

#[test]
fn manual_dom_cleanup_remains_available_when_automatic_cleanup_is_disabled() {
    let repository = Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(Path::parent)
        .unwrap();
    let fixture = tempfile::Builder::new()
        .prefix("wake-dom-entry-")
        .tempdir_in(repository.join("target"))
        .unwrap();
    fs::write(fixture.path().join("package.json"), "{}").unwrap();
    fs::write(
        fixture.path().join("wake.config.toml"),
        "[test.dom]\ncleanup = false\n",
    )
    .unwrap();
    fs::write(
        fixture.path().join("view.test.tsx"),
        r#"
            import {cleanup, expect, render, screen, test} from '@crab-dev/wake/test/dom'
            test('leave a mount', async () => {
                await render(<button>Save</button>)
            })
            test('manual cleanup', async () => {
                expect(screen.getByRole('button', {name:'Save'})).toBeInTheDocument()
                await cleanup()
                expect(screen.queryByRole('button')).toBe(null)
            })
        "#,
    )
    .unwrap();
    let result = run_tests(options(fixture.path())).unwrap();
    assert!(result.success, "{result:#?}");
}

#[test]
#[ignore = "requires an installed system Chromium browser"]
fn chromium_and_dom_map_the_same_failure_to_the_same_original_ts_source() {
    let fixture = fixture(concat!(
        "import {expect, test} from '@crab-dev/wake/test'\n",
        "test('same source', async () => {\n",
        "  await Promise.resolve()\n",
        "  const marker: string = '🦀'; expect(marker).toBe('other')\n",
        "})\n",
    ));
    let mut dom_options = options(fixture.path());
    dom_options.environment = Some("dom".to_string());
    let dom = run_tests(dom_options).unwrap();

    let mut browser_options = options(fixture.path());
    browser_options.environment = Some("browser".to_string());
    let browser = run_tests(browser_options).unwrap();

    let dom_case = &dom.suites[0].tests[0];
    let browser_case = &browser.suites[0].tests[0];
    let dom_failure = &dom_case.failures[0];
    let browser_failure = &browser_case.failures[0];
    assert_eq!(
        dom_failure.location,
        Some(TestLocation {
            path: "math.test.ts".to_string(),
            line: 4,
            column: 39,
            end_line: None,
            end_column: None,
        })
    );
    assert_eq!(browser_failure.location, dom_failure.location);
    assert_eq!(browser_case.location, dom_case.location);
    assert_eq!(browser_failure.code, dom_failure.code);
    assert_eq!(browser_failure.diff, dom_failure.diff);
}

#[test]
#[ignore = "requires an installed system Chromium browser"]
fn chromium_executes_the_same_wake_graph_and_returns_browser_metadata() {
    let server = AllowedFetchServer::start();
    let allow_url = server.url();
    let repository = Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(Path::parent)
        .unwrap();
    let fixture = tempfile::Builder::new()
        .prefix("wake-browser-conformance-")
        .tempdir_in(repository.join("target"))
        .unwrap();
    fs::write(fixture.path().join("package.json"), "{}").unwrap();
    fs::write(
        fixture.path().join("value.ts"),
        "export const answer: number = 6 * 7",
    )
    .unwrap();
    let source = r#"
                import {useState} from '@crab-dev/aot-dom'
                import {expect, network, test} from '@crab-dev/wake/test'
                import {render, screen, userEvent} from '@crab-dev/wake/test/dom'
                import {answer} from './value'
                globalThis.__wakeInputSuite = 'first'

                function InteractiveForm() {
                    const [value, setValue] = useState('')
                    const [clicks, setClicks] = useState(0)
                    const [doubleClicks, setDoubleClicks] = useState(0)
                    const [hovered, setHovered] = useState(false)
                    const [checked, setChecked] = useState(false)
                    const [selected, setSelected] = useState('alpha')
                    const [fileName, setFileName] = useState('')
                    const trusted = event => globalThis.__wakeTrustedEvents.push(event.isTrusted)
                    return <main>
                        <button type="button"
                            onClick={event => { trusted(event); setClicks(count => count + 1) }}
                            onDblClick={event => { trusted(event); setDoubleClicks(count => count + 1) }}
                            onPointerDown={trusted}
                            onMouseOver={event => { trusted(event); setHovered(true) }}>
                            {`Clicks ${clicks}; doubles ${doubleClicks}; hovered ${hovered}`}
                        </button>
                        <input aria-label="Primary" value={value} onFocus={trusted} onKeyDown={trusted}
                            onInput={event => { trusted(event); setValue(event.target.value) }} />
                        <input aria-label="Secondary" />
                        <input type="checkbox" aria-label="Enabled" checked={checked} onChange={event => setChecked(event.target.checked)} />
                        <select aria-label="Choice" value={selected}
                            onInput={event => globalThis.__wakeSelectEvents.push(event.type)}
                            onChange={event => { globalThis.__wakeSelectEvents.push(event.type); setSelected(event.target.value) }}>
                            <option value="alpha">Alpha</option>
                            <option value="beta">Beta</option>
                        </select>
                        <input type="file" aria-label="Upload" onChange={event => setFileName(event.target.files[0]?.name || '')} />
                        <output>{`${value}|${checked}|${selected}|${fileName}`}</output>
                    </main>
                }

                test('browser graph and network', async () => {
                    const button = document.createElement('button')
                    button.textContent = 'Wake'
                    document.body.appendChild(button)
                    expect(answer).toBe(42)
                    expect(document.querySelector('button').textContent).toBe('Wake')

                    let handlerCalls = 0
                    network.route({method: 'POST', url: 'https://wake.test/api'}, request => {
                        handlerCalls += 1
                        expect(new TextDecoder().decode(request.body)).toBe('payload')
                        return new Response(JSON.stringify({ok: true}), {
                            status: 201,
                            statusText: 'Created',
                            headers: {
                                'access-control-allow-origin': '*',
                                'access-control-expose-headers': 'x-wake',
                                'content-type': 'application/json',
                                'x-wake': 'route',
                            },
                        })
                    })
                    const response = await fetch('https://wake.test/api', {method: 'POST', body: 'payload'})
                    expect(response.status).toBe(201)
                    expect(response.statusText).toBe('Created')
                    expect(response.headers.get('x-wake')).toBe('route')
                    expect(await response.json()).toEqual({ok: true})

                    network.route('https://wake.test/pixel.png', () => {
                        handlerCalls += 1
                        const bytes = Uint8Array.from(atob('iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mNk+A8AAQUBAScY42YAAAAASUVORK5CYII='), value => value.charCodeAt(0))
                        return {status: 200, headers: {'content-type': 'image/png'}, body: bytes}
                    })
                    const image = new Image()
                    const loaded = new Promise((resolve, reject) => {
                        image.onload = resolve
                        image.onerror = () => reject(new Error('mock image did not load'))
                    })
                    image.src = 'https://wake.test/pixel.png'
                    document.body.appendChild(image)
                    await loaded
                    expect(image.complete).toBe(true)

                    network.route('https://wake.test/theme.css', () => {
                        handlerCalls += 1
                        return {
                            headers: {'content-type': 'text/css'},
                            body: '.wake-network-style { color: rgb(1, 2, 3); }',
                        }
                    })
                    const stylesheet = document.createElement('link')
                    stylesheet.rel = 'stylesheet'
                    const styled = document.createElement('div')
                    styled.className = 'wake-network-style'
                    document.body.append(stylesheet, styled)
                    const stylesheetLoaded = new Promise((resolve, reject) => {
                        stylesheet.onload = resolve
                        stylesheet.onerror = () => reject(new Error('mock stylesheet did not load'))
                    })
                    stylesheet.href = 'https://wake.test/theme.css'
                    await stylesheetLoaded
                    expect(getComputedStyle(styled).color).toBe('rgb(1, 2, 3)')

                    await expect(fetch('https://wake.test/denied')).rejects.toThrow()
                    network.allow('__ALLOW_URL__')
                    const allowed = await fetch('__ALLOW_URL__')
                    expect(await allowed.text()).toBe('allowed')
                    expect(handlerCalls).toBe(3)
                    expect(network.requests()).toHaveLength(5)
                    expect(network.requests().filter(request => request.url.href === 'https://wake.test/api')).toHaveLength(1)
                    button.remove()
                })

                test('typed CDP user input drives DOM bindings and browser defaults', async () => {
                    globalThis.__wakeTrustedEvents = []
                    globalThis.__wakeSelectEvents = []
                    await render(<InteractiveForm />)
                    const user = userEvent.setup()
                    const button = screen.getByRole('button', {name: 'Clicks 0; doubles 0; hovered false'})
                    expect(button).toBeVisible()
                    const primary = screen.getByLabelText('Primary')
                    const secondary = screen.getByLabelText('Secondary')
                    const checkbox = screen.getByLabelText('Enabled')
                    const select = screen.getByLabelText('Choice')
                    const upload = screen.getByLabelText('Upload')

                    await user.click(button)
                    expect(button).toHaveTextContent('Clicks 1')
                    await user.dblClick(button)
                    expect(button).toHaveTextContent('Clicks 3')
                    expect(button).toHaveTextContent('doubles 1')
                    await user.hover(button)
                    expect(button).toHaveTextContent('hovered true')

                    network.route('https://wake.test/input-overlap', () => new Response('overlap', {
                        headers: {'access-control-allow-origin': '*'},
                    }))
                    const [overlap] = await Promise.all([
                        fetch('https://wake.test/input-overlap'),
                        user.click(button),
                    ])
                    expect(await overlap.text()).toBe('overlap')
                    expect(button).toHaveTextContent('Clicks 4')

                    await user.type(primary, 'ab🦀')
                    expect(primary).toHaveValue('ab🦀')
                    await user.clear(primary)
                    expect(primary).toHaveValue('')
                    await user.type(primary, 'x')
                    await user.keyboard('{Backspace}q')
                    expect(primary).toHaveValue('q')
                    await user.tab()
                    expect(secondary).toHaveFocus()

                    await user.click(checkbox)
                    expect(checkbox).toBeChecked()
                    await user.selectOptions(select, 'beta')
                    expect(select).toHaveValue('beta')
                    expect(globalThis.__wakeSelectEvents).toEqual(['input', 'change'])
                    await user.upload(upload, new File(['Wake'], 'wake.txt', {type: 'text/plain'}))
                    expect(upload.files[0].name).toBe('wake.txt')
                    expect(await upload.files[0].text()).toBe('Wake')
                    expect(document.querySelector('output')).toHaveTextContent('q|true|beta|wake.txt')

                    expect(globalThis.__wakeTrustedEvents.length > 0).toBe(true)
                    expect(globalThis.__wakeTrustedEvents.every(Boolean)).toBe(true)

                    const hidden = document.createElement('button')
                    hidden.hidden = true
                    document.body.appendChild(hidden)
                    let hiddenFailure
                    try { await user.click(hidden) } catch (error) { hiddenFailure = error }
                    expect(hiddenFailure.code).toBe('WAKE_TEST_BROWSER')
                    expect(hiddenFailure.message).toContain('not visible')

                    const detached = document.createElement('button')
                    let detachedFailure
                    try { await user.click(detached) } catch (error) { detachedFailure = error }
                    expect(detachedFailure.code).toBe('WAKE_TEST_BROWSER')
                    expect(detachedFailure.message).toContain('detached')

                    const noLayout = document.createElement('button')
                    noLayout.style.cssText = 'position:fixed;width:0;height:0;padding:0;border:0'
                    document.body.appendChild(noLayout)
                    let layoutFailure
                    try { await user.click(noLayout) } catch (error) { layoutFailure = error }
                    expect(layoutFailure.code).toBe('WAKE_TEST_BROWSER')
                    expect(layoutFailure.message).toContain('layout box')
                }, {timeout: 20_000})
            "#
        .replace("__ALLOW_URL__", &allow_url);
    fs::write(fixture.path().join("math.browser.test.tsx"), source).unwrap();
    fs::write(
        fixture.path().join("isolation.browser.test.ts"),
        r#"
                import {expect, test} from '@crab-dev/wake/test'
                test('browser suite owns a fresh context and realm', () => {
                    expect(globalThis.__wakeInputSuite).toBe(undefined)
                    expect(document.body.childElementCount).toBe(0)
                })
            "#,
    )
    .unwrap();

    let result = run_tests(options(fixture.path()));
    let served = server.finish().unwrap();
    let result = result.unwrap();
    assert!(result.success, "{result:#?}");
    assert!(served, "browser never continued allowed fetch");
    assert_eq!(result.environment.kind, TestEnvironmentKind::Browser);
    let browser = result.environment.browser.expect("browser metadata");
    assert!(!browser.version.is_empty());
    assert!(browser.headless);
}

#[test]
#[ignore = "requires an installed system Chromium browser"]
fn chromium_discarded_context_does_not_require_a_live_renderer_for_cleanup() {
    let browser = BrowserDriver::launch(BrowserLaunchOptions {
        executable: std::env::var_os("WAKE_SYSTEM_BROWSER_PATH").map(Into::into),
        sandbox: false,
        ..BrowserLaunchOptions::default()
    })
    .unwrap();
    let context = browser.create_context().unwrap();
    let page = Arc::new(context.new_page("about:blank").unwrap());
    let network = BrowserNetworkInterception::start(Arc::clone(&page), 3_000).unwrap();
    let directory = tempfile::tempdir().unwrap();
    let policy = BrowserScreenshotPolicy::new(
        &directory.path().join("discard.browser.test.ts"),
        "discard",
        "__screenshots__",
        SnapshotUpdate::New,
        &browser,
    );
    let operations = BrowserOperationDispatcher::start(page, 3_000, policy).unwrap();

    // Make renderer commands fail deterministically instead of racing the timeout watchdog.
    context.dispose().unwrap();
    operations.finish(BrowserCleanup::DiscardContext).unwrap();
    network.finish(BrowserCleanup::DiscardContext).unwrap();
}

#[test]
#[ignore = "requires an installed system Chromium browser"]
fn chromium_timeout_is_case_scoped_and_skips_the_contaminated_context() {
    let repository = Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(Path::parent)
        .unwrap();
    let fixture = tempfile::Builder::new()
        .prefix("wake-browser-timeout-")
        .tempdir_in(repository.join("target"))
        .unwrap();
    fs::write(fixture.path().join("package.json"), "{}").unwrap();
    fs::write(
        fixture.path().join("timeout.browser.test.ts"),
        r#"
                import {expect, test} from '@crab-dev/wake/test'
                test('completed before timeout', () => expect(6 * 7).toBe(42))
                test('sync browser timeout', () => {
                    Promise.resolve().then(() => { globalThis.__wakeStaleBrowserJob = true })
                    while (true) {}
                }, {timeout: 50})
                test('must be skipped with the context', () => {
                    throw new Error('the contaminated BrowserContext was reused')
                })
            "#,
    )
    .unwrap();

    let result = run_tests(options(fixture.path())).unwrap();
    assert!(!result.success, "{result:#?}");
    let cases = &result.suites[0].tests;
    assert_eq!(cases.len(), 3, "{result:#?}");
    assert_eq!(cases[0].status, TestStatus::Passed, "{result:#?}");
    assert_eq!(cases[1].status, TestStatus::Failed, "{result:#?}");
    assert_eq!(cases[2].status, TestStatus::Skipped, "{result:#?}");
    assert_eq!(
        cases[1].failures[0].code.as_deref(),
        Some("WAKE_TEST_TIMEOUT")
    );
    assert!(cases[1].failures[0].message.contains("50 ms"));
    assert!(result.suites[0].failures.is_empty(), "{result:#?}");
}

#[test]
#[ignore = "requires an installed system Chromium browser"]
fn chromium_screenshot_matcher_adds_matches_diffs_and_updates_profiled_baselines() {
    let repository = Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(Path::parent)
        .unwrap();
    let fixture = tempfile::Builder::new()
        .prefix("wake-screenshot-conformance-")
        .tempdir_in(repository.join("target"))
        .unwrap();
    fs::write(fixture.path().join("package.json"), "{}").unwrap();
    let path = fixture.path().join("visual.browser.test.tsx");
    let source = |color: &str| {
        format!(
            r#"
                    import {{expect, test}} from '@crab-dev/wake/test'
                    import {{render, screen}} from '@crab-dev/wake/test/dom'
                    test('visual card', async () => {{
                        await render(<div data-testid="card"
                            style={{{{position: 'fixed', left: '20px', top: '20px', width: '40px', height: '90px', background: '{color}'}}}} />)
                        const card = screen.getByTestId('card')
                        requestAnimationFrame(() => requestAnimationFrame(() => {{ card.style.width = '160px' }}))
                        await expect(card).toMatchScreenshot('card')
                    }})
                "#
        )
    };
    fs::write(&path, source("rgb(200, 10, 20)")).unwrap();

    let added = run_tests(options(fixture.path())).unwrap();
    assert!(added.success, "{added:#?}");
    assert_eq!(added.snapshot.added, 1);
    let baseline = added
        .artifacts
        .iter()
        .find(|artifact| artifact.kind == "screenshot-baseline")
        .unwrap();
    assert!(Path::new(&baseline.path).is_file());
    let baseline_png = fs::read(&baseline.path).unwrap();
    assert_eq!(&baseline_png[..8], b"\x89PNG\r\n\x1a\n");
    assert_eq!(
        u32::from_be_bytes(baseline_png[16..20].try_into().unwrap()),
        160,
        "the element clip must be measured after the second animation frame"
    );
    assert_eq!(
        u32::from_be_bytes(baseline_png[20..24].try_into().unwrap()),
        90
    );
    let profile_hash = baseline.metadata["profileHash"].clone();
    assert_eq!(baseline.metadata["reducedMotion"], REDUCED_MOTION);

    let matched = run_tests(options(fixture.path())).unwrap();
    assert!(matched.success, "{matched:#?}");
    assert_eq!(matched.snapshot.matched, 1);
    assert_eq!(matched.artifacts[0].metadata["profileHash"], profile_hash);
    assert_eq!(
        matched.artifacts[0].metadata["reducedMotion"],
        REDUCED_MOTION
    );

    fs::write(&path, source("rgb(10, 20, 200)")).unwrap();
    let mut mismatch_options = options(fixture.path());
    mismatch_options.update_snapshots = Some("none".to_string());
    let mismatched = run_tests(mismatch_options).unwrap();
    assert!(!mismatched.success, "{mismatched:#?}");
    assert_eq!(mismatched.snapshot.unmatched, 1);
    assert_eq!(
        mismatched.suites[0].tests[0].failures[0].code.as_deref(),
        Some("WAKE_TEST_SNAPSHOT")
    );
    let visual_diff = mismatched.suites[0].tests[0].failures[0]
        .diff
        .as_ref()
        .unwrap();
    assert!(
        visual_diff
            .received
            .as_deref()
            .is_some_and(|path| path.ends_with(".received.png"))
    );
    assert!(
        visual_diff
            .unified
            .as_deref()
            .is_some_and(|path| path.contains(".diff.html"))
    );
    for kind in [
        "screenshot-baseline",
        "screenshot-received",
        "screenshot-diff",
    ] {
        let artifact = mismatched
            .artifacts
            .iter()
            .find(|artifact| artifact.kind == kind)
            .unwrap_or_else(|| panic!("missing {kind} artifact: {mismatched:#?}"));
        assert!(Path::new(&artifact.path).is_file());
    }

    let mut update_options = options(fixture.path());
    update_options.update_snapshots = Some("all".to_string());
    let updated = run_tests(update_options).unwrap();
    assert!(updated.success, "{updated:#?}");
    assert_eq!(updated.snapshot.updated, 1);
    assert_eq!(updated.artifacts.len(), 1);
    assert_eq!(updated.artifacts[0].kind, "screenshot-baseline");
}
