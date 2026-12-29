//! Real-browser evidence for the app development server's reload and mount contracts.
//!
//! Run explicitly with a system Chromium browser and the workspace AOT DOM helpers:
//! `cargo test -p wake_test --test app_browser_conformance -- --ignored`

use std::fs;
use std::io::{Read, Write};
use std::net::TcpListener;
use std::panic::{AssertUnwindSafe, catch_unwind, resume_unwind};
use std::path::{Path, PathBuf};
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};
use std::thread;
use std::time::{Duration, Instant};

use serde_json::{Value, json};
use wake_app::{
    BuildOptions, CancellationToken, DevServer, DevServerEvent, DevServerOptions, ProjectOptions,
    build, start_dev_server,
};
use wake_test_browser::{BrowserDriver, BrowserLaunchOptions, BrowserPage};

const WAIT: Duration = Duration::from_secs(25);

#[path = "app_browser_conformance/isolated_chunks.rs"]
mod isolated_chunks;

#[cfg(feature = "experimental-isolated-chunks")]
#[path = "app_browser_conformance/delivery.rs"]
mod delivery;

fn workspace_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(Path::parent)
        .expect("wake_test is below the workspace root")
        .to_path_buf()
}

fn write(root: &Path, path: &str, contents: &str) {
    let path = root.join(path);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, contents).unwrap();
}

fn install_aot_dom(root: &Path) {
    let target = root.join("node_modules/@crab-dev/aot-dom");
    let source = workspace_root().join("npm/aot-dom");
    fs::create_dir_all(target.join("dist")).unwrap();
    fs::copy(source.join("package.json"), target.join("package.json")).unwrap();
    for entry in fs::read_dir(source.join("dist")).unwrap() {
        let entry = entry.unwrap();
        let path = entry.path();
        if path.extension().is_some_and(|ext| ext == "mjs") {
            fs::copy(path, target.join("dist").join(entry.file_name())).unwrap();
        }
    }
}

fn source(marker: &str, base_path: &str) -> String {
    format!(
        r#"import {{mount, useState, useEffect}} from '@crab-dev/aot-dom';
import './style.css';

const marker = {marker:?};
const basePath = {base_path:?};
globalThis.__wakeBootId = String(Date.now()) + ':' + String(Math.random());
globalThis.__mounts = 0;
globalThis.__cleanups = 0;
function Counter() {{
  const [count, setCount] = useState(0);
  const [lazy, setLazy] = useState('');
  useEffect(() => {{
    globalThis.__mounts++;
    import('./lazy.js').then(module => setLazy(module.value));
    return () => {{ globalThis.__cleanups++; }};
  }}, []);
  return <main class="status">
    <h1 id="marker">{{marker}}</h1>
    <output id="count">{{count}}</output>
    <button id="increment" onClick={{() => setCount(count + 1)}}>increment</button>
    <img id="badge" src={{basePath + 'badge.svg'}} />
    <output id="lazy">{{lazy}}</output>
    {{location.pathname.endsWith('/not-found') ? <p id="not-found">App route not found</p> : null}}
  </main>;
}}
const container = document.createElement('div');
container.id = 'app';
document.body.appendChild(container);
globalThis.__disposeApp = mount(container, <Counter />);
"#
    )
}

fn create_fixture(root: &Path, base_path: &str) {
    write(
        root,
        "package.json",
        &json!({"type": "module", "dependencies": {"@crab-dev/aot-dom": env!("CARGO_PKG_VERSION")}})
            .to_string(),
    );
    write(
        root,
        "wake.config.toml",
        &format!("public_path = {base_path:?}\n"),
    );
    write(root, "src/main.jsx", &source("before", base_path));
    write(
        root,
        "src/lazy.js",
        "export const value = 'lazy asset loaded';\n",
    );
    write(
        root,
        "src/style.css",
        ".status { color: rgb(12, 34, 56); }\n",
    );
    write(
        root,
        "public/badge.svg",
        r#"<svg xmlns="http://www.w3.org/2000/svg" width="4" height="4"><rect width="4" height="4" fill="red"/></svg>"#,
    );
    install_aot_dom(root);
}

fn reserve_port() -> u16 {
    let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
    listener.local_addr().unwrap().port()
}

struct RunningServer(DevServer);

impl RunningServer {
    fn start(root: &Path, port: u16) -> Self {
        let server = start_dev_server(DevServerOptions {
            define: Default::default(),
            project: ProjectOptions {
                cwd: Some(root.to_path_buf()),
                config_path: None,
            },
            entry: Some(PathBuf::from("src/main.jsx")),
            host: Some("127.0.0.1".to_owned()),
            port: Some(port),
            open: Some(false),
            worker_cache: false,
            federation: None,
        })
        .unwrap();
        let events = server.drain_events();
        assert!(
            events
                .iter()
                .any(|event| matches!(event, DevServerEvent::Rebuilt { initial: true, .. })),
            "initial app build did not succeed: {events:#?}"
        );
        assert!(
            !events
                .iter()
                .any(|event| matches!(event, DevServerEvent::Diagnostic { .. })),
            "initial app build reported diagnostics: {events:#?}"
        );
        Self(server)
    }

    fn await_rebuild(&self) {
        let deadline = Instant::now() + WAIT;
        let mut events = Vec::new();
        while Instant::now() < deadline {
            events.extend(self.0.drain_events());
            assert!(
                !events
                    .iter()
                    .any(|event| matches!(event, DevServerEvent::Diagnostic { .. })),
                "app rebuild reported diagnostics: {events:#?}"
            );
            if events
                .iter()
                .any(|event| matches!(event, DevServerEvent::Rebuilt { initial: false, .. }))
            {
                return;
            }
            thread::sleep(Duration::from_millis(20));
        }
        panic!("app rebuild timed out: {events:#?}");
    }
}

impl Drop for RunningServer {
    fn drop(&mut self) {
        let _ = self.0.close();
    }
}

fn browser() -> BrowserDriver {
    BrowserDriver::launch(BrowserLaunchOptions {
        sandbox: false,
        executable: std::env::var_os("WAKE_SYSTEM_BROWSER_PATH")
            .filter(|path| !path.is_empty())
            .map(PathBuf::from),
        ..BrowserLaunchOptions::default()
    })
    .unwrap()
}

#[derive(Default)]
struct Evidence {
    events: Vec<Value>,
}

impl Evidence {
    fn capture(&mut self, page: &BrowserPage) {
        for method in [
            "Network.requestWillBeSent",
            "Network.responseReceived",
            "Network.loadingFailed",
            "Network.webSocketHandshakeResponseReceived",
            "Runtime.consoleAPICalled",
            "Runtime.exceptionThrown",
        ] {
            while let Some(event) = page.take_event(method) {
                self.events.push(json!({"method": method, "event": event}));
            }
        }
    }

    fn document_requests(&self, url: &str) -> usize {
        self.events
            .iter()
            .filter(|item| {
                item["method"] == "Network.requestWillBeSent"
                    && item["event"]["params"]["type"] == "Document"
                    && item["event"]["params"]["request"]["url"] == url
            })
            .count()
    }

    fn wait_for_socket(&mut self, page: &BrowserPage, since: usize) {
        let deadline = Instant::now() + WAIT;
        while Instant::now() < deadline {
            self.capture(page);
            if self.events[since..].iter().any(|item| {
                item["method"] == "Network.webSocketHandshakeResponseReceived"
                    && item["event"]["params"]["response"]["status"] == 101
            }) {
                return;
            }
            thread::sleep(Duration::from_millis(20));
        }
        panic!("live reload WebSocket did not connect");
    }

    fn save_failure(&mut self, page: &BrowserPage, name: &str) {
        self.capture(page);
        let root = std::env::var_os("CARGO_TARGET_DIR")
            .map(PathBuf::from)
            .unwrap_or_else(|| workspace_root().join("target"))
            .join("browser-artifacts/app-conformance")
            .join(name);
        if let Err(error) = fs::create_dir_all(&root) {
            eprintln!("could not create browser evidence directory: {error}");
            return;
        }
        let events = serde_json::to_vec_pretty(&self.events).unwrap();
        let _ = fs::write(root.join("console-network.json"), events);
        let state = page.evaluate(
            "({href: location.href, readyState: document.readyState, body: document.body?.innerText})",
        );
        let _ = fs::write(root.join("page-state.txt"), format!("{state:#?}"));
        match page.screenshot_png() {
            Ok(png) => {
                let _ = fs::write(root.join("failure.png"), png);
            }
            Err(error) => {
                let _ = fs::write(root.join("screenshot-error.txt"), error.to_string());
            }
        }
        eprintln!("browser failure evidence: {}", root.display());
    }
}

fn with_evidence(name: &str, page: &BrowserPage, test: impl FnOnce(&mut Evidence)) {
    let mut evidence = Evidence::default();
    let result = catch_unwind(AssertUnwindSafe(|| test(&mut evidence)));
    if let Err(panic) = result {
        evidence.save_failure(page, name);
        resume_unwind(panic);
    }
}

fn page_state(page: &BrowserPage) -> Result<Value, String> {
    page.evaluate(
        r#"({
            href: location.href,
            marker: document.getElementById('marker')?.textContent ?? null,
            count: document.getElementById('count')?.textContent ?? null,
            boot: globalThis.__wakeBootId ?? null,
            lazy: document.getElementById('lazy')?.textContent ?? null,
            styled: document.querySelector('.status') ? getComputedStyle(document.querySelector('.status')).color : null,
            heldStyle: window.heldStyle?.link.isConnected ?? null,
            imageLoaded: (document.getElementById('badge')?.naturalWidth ?? 0) > 0,
            notFound: document.getElementById('not-found')?.textContent ?? null
        })"#,
    )
    .map_err(|error| error.to_string())
}

fn wait_for_page(page: &BrowserPage, expected_url: &str, ready: impl Fn(&Value) -> bool) -> Value {
    let deadline = Instant::now() + WAIT;
    let mut last = String::new();
    while Instant::now() < deadline {
        match page_state(page) {
            Ok(state) if state["href"] == expected_url && ready(&state) => return state,
            Ok(state) => last = state.to_string(),
            Err(error) => last = error,
        }
        thread::sleep(Duration::from_millis(20));
    }
    panic!("browser page did not reach {expected_url}: {last}");
}

fn navigate_ready(page: &BrowserPage, url: &str) -> Value {
    page.navigate(url).unwrap();
    wait_for_page(page, url, |state| {
        state["marker"] == "before"
            && state["lazy"] == "lazy asset loaded"
            && state["styled"] == "rgb(12, 34, 56)"
            && state["imageLoaded"] == true
    })
}

#[test]
#[ignore = "requires an installed system Chromium browser"]
fn chromium_reloads_an_aot_dom_app_once_and_resets_state() {
    let fixture = tempfile::Builder::new()
        .prefix("wake-app-browser-reload-")
        .tempdir()
        .unwrap();
    create_fixture(fixture.path(), "/");
    let port = reserve_port();
    let server = RunningServer::start(fixture.path(), port);
    let driver = browser();
    let context = driver.create_context().unwrap();
    let page = context.new_page("about:blank").unwrap();
    page.command("Network.enable", json!({})).unwrap();
    let url = format!("http://127.0.0.1:{port}/");

    with_evidence("reload", &page, |evidence| {
        let initial = navigate_ready(&page, &url);
        page.evaluate("document.getElementById('increment').click()")
            .unwrap();
        let changed = wait_for_page(&page, &url, |state| state["count"] == "1");
        assert_eq!(changed["boot"], initial["boot"]);
        // Count browser-observed writes, avoiding a machine-dependent timing threshold.
        let burst = page
            .evaluate(
                r#"(async () => {
                    const output = document.getElementById('count');
                    const button = document.getElementById('increment');
                    const text = output.firstChild;
                    const records = [];
                    const observer = new MutationObserver(batch => records.push(...batch));
                    observer.observe(output, { subtree:true, childList:true, characterData:true });
                    for (let i = 0; i < 512; i++) button.click();
                    const before = output.textContent;
                    await Promise.resolve();
                    records.push(...observer.takeRecords());
                    observer.disconnect();
                    return [before, output.textContent, records.length, text === output.firstChild,
                            button === document.getElementById('increment'), globalThis.__mounts];
                })()"#,
            )
            .unwrap();
        assert_eq!(burst, json!(["1", "513", 1, true, true, 1]));

        evidence.wait_for_socket(&page, 0);
        let previous_requests = evidence.document_requests(&url);
        assert_eq!(
            previous_requests, 1,
            "initial navigation requested more than one document"
        );

        // Run with WAKE_DEV_CSS_HOT=1 to exercise the opted-in application
        // profile, followed by the same full JS reload contract.
        let hot_css = std::env::var("WAKE_DEV_CSS_HOT").as_deref() == Ok("1");
        if hot_css {
            page.evaluate(
                "window.savedButton = document.getElementById('increment'); savedButton.focus()",
            )
            .unwrap();
            for color in ["rgb(80, 90, 100)", "rgb(11, 22, 33)"] {
                write(
                    fixture.path(),
                    "src/style.css",
                    &format!(".status {{ color: {color}; }}"),
                );
                server.await_rebuild();
                let styled = wait_for_page(&page, &url, |state| state["styled"] == color);
                assert_eq!(styled["boot"], initial["boot"]);
                assert_eq!(styled["count"], "513");
                assert_eq!(
                    page.evaluate("window.savedButton === document.activeElement && document.querySelectorAll('link[rel=stylesheet]').length === 1").unwrap(),
                    json!(true)
                );
            }
            // Hold B's load event. A -> B -> A must keep the original link,
            // whereas A -> B -> C must activate a new one.
            let original = "rgb(11, 22, 33)";
            for color in [original, "rgb(9, 8, 7)"] {
                page.evaluate(r#"window.heldStyle = null;
                    window.originalLink = document.querySelector('link[rel=stylesheet]');
                    document.addEventListener('load', function hold(e) {
                        if (e.target.rel !== 'stylesheet') return;
                        document.removeEventListener('load', hold, true);
                        e.stopImmediatePropagation();
                        window.heldStyle = { link: e.target, load: e.target.onload, error: e.target.onerror };
                    }, true)"#).unwrap();
                write(fixture.path(), "src/style.css", ".status { color: red; }");
                server.await_rebuild();
                let held = wait_for_page(&page, &url, |state| state["heldStyle"] == true);
                assert_eq!(held["styled"], original);
                write(
                    fixture.path(),
                    "src/style.css",
                    &format!(".status {{ color: {color}; }}"),
                );
                server.await_rebuild();
                let styled = wait_for_page(&page, &url, |state| {
                    state["heldStyle"] == false && state["styled"] == color
                });
                assert_eq!(styled["boot"], initial["boot"]);
                assert_eq!(styled["count"], "513");
                let late = page.evaluate(r#"(() => {
                    const stale = window.heldStyle;
                    stale.load.call(stale.link);
                    stale.error.call(stale.link);
                    return [window.originalLink.isConnected, document.querySelectorAll('link[rel=stylesheet]').length,
                            document.activeElement === window.savedButton, getComputedStyle(document.querySelector('.status')).color];
                })()"#).unwrap();
                assert_eq!(late, json!([color == original, 1, true, color]));
            }
        }
        let mut since = evidence.events.len();
        write(fixture.path(), "src/main.jsx", &source("after", "/"));
        server.await_rebuild();
        let reloaded = wait_for_page(&page, &url, |state| {
            state["marker"] == "after" && state["count"] == "0"
        });
        assert_ne!(
            reloaded["boot"], initial["boot"],
            "the AOT DOM page did not reload"
        );
        thread::sleep(Duration::from_millis(750));
        evidence.capture(&page);
        assert_eq!(
            evidence.document_requests(&url) - previous_requests,
            1,
            "one source edit must request exactly one new document"
        );
        if hot_css {
            // Change the DOM between discovery and activation, then simulate an
            // error on the latest candidate. Neither case may commit a partial swap.
            let mut boot = reloaded["boot"].clone();
            for (color, action) in [
                ("rgb(4, 5, 6)", "link.after(link.cloneNode(false))"),
                (
                    "rgb(7, 8, 9)",
                    "e.stopImmediatePropagation(); link.dispatchEvent(new Event('error'))",
                ),
            ] {
                evidence.wait_for_socket(&page, since);
                since = evidence.events.len();
                page.evaluate(&format!(
                    r#"document.addEventListener('load', function intercept(e) {{
                    const link = e.target;
                    if (link.rel !== 'stylesheet') return;
                    document.removeEventListener('load', intercept, true);
                    {action};
                }}, true)"#
                ))
                .unwrap();
                write(
                    fixture.path(),
                    "src/style.css",
                    &format!(".status {{ color: {color}; }}"),
                );
                server.await_rebuild();
                let restored = wait_for_page(&page, &url, |state| {
                    state["marker"] == "after" && state["styled"] == color
                });
                assert_ne!(
                    restored["boot"], boot,
                    "ambiguous or failed link was accepted"
                );
                boot = restored["boot"].clone();
            }
        }
        let cleanup = page
            .evaluate(
                r#"(async () => {
                    const button = document.getElementById('increment');
                    button.click();
                    globalThis.__disposeApp();
                    globalThis.__disposeApp();
                    await Promise.resolve();
                    return [globalThis.__cleanups, button.isConnected,
                            document.getElementById('app').childNodes.length];
                })()"#,
            )
            .unwrap();
        assert_eq!(cleanup, json!([1, false, 0]));
    });
}

#[test]
#[ignore = "requires an installed system Chromium browser"]
fn chromium_loads_root_and_nested_app_routes_with_resources_and_404s() {
    for (label, base_path) in [("root", "/"), ("portal", "/portal/")] {
        let fixture = tempfile::Builder::new()
            .prefix("wake-app-browser-routes-")
            .tempdir()
            .unwrap();
        create_fixture(fixture.path(), base_path);
        let port = reserve_port();
        let _server = RunningServer::start(fixture.path(), port);
        let driver = browser();
        let context = driver.create_context().unwrap();
        let page = context.new_page("about:blank").unwrap();
        page.command("Network.enable", json!({})).unwrap();
        let origin = format!("http://127.0.0.1:{port}");

        with_evidence(label, &page, |evidence| {
            let home = format!("{origin}{base_path}");
            navigate_ready(&page, &home);
            let route = format!("{origin}{base_path}nested/item");
            let first_route = navigate_ready(&page, &route);
            page.command("Page.reload", json!({"ignoreCache": true}))
                .unwrap();
            let refreshed = wait_for_page(&page, &route, |state| {
                state["marker"] == "before"
                    && state["lazy"] == "lazy asset loaded"
                    && state["imageLoaded"] == true
                    && state["boot"] != first_route["boot"]
            });
            assert_eq!(refreshed["styled"], "rgb(12, 34, 56)");

            let not_found_route = format!("{origin}{base_path}not-found");
            navigate_ready(&page, &not_found_route);
            let shell = page_state(&page).unwrap();
            assert_eq!(shell["notFound"], "App route not found");
            let missing_asset = format!("{base_path}missing.js");
            let outside_mount = if base_path == "/portal/" {
                "/"
            } else {
                "/outside.png"
            };
            let checks = page
                .evaluate(&format!(
                    "Promise.all([{missing_asset:?}, {outside_mount:?}].map(async path => {{ const response = await fetch(path); return {{status: response.status, contentType: response.headers.get('content-type')}}; }}))"
                ))
                .unwrap();
            assert_eq!(
                checks[0]["status"], 404,
                "missing JS asset must remain a 404"
            );
            assert_eq!(
                checks[1]["status"], 404,
                "request outside the mount must be a 404"
            );
            assert_ne!(checks[0]["contentType"], "text/html; charset=utf-8");
            evidence.capture(&page);
            assert!(
                evidence.document_requests(&route) >= 2,
                "direct navigation and refresh must each request the nested route"
            );
        });
    }
}

// These pages have exclusive JS dependencies and styles. No framework or package installation is
// needed: the entry represents a menu/router which only reads metadata and captures the loaders.
fn scan_page(name: &str, route: &str) -> String {
    format!(
        r#"/*
path = {route:?}
layout = "emptyLayout"
*/
import {{ dependency }} from '../{name}-dependency.js';
import '../{name}.css';
(globalThis.__scanExecutions ||= []).push('scan-{name}-executed');
export default {{ name: {name:?}, dependency }};
"#
    )
}

fn create_scan_fixture(root: &Path, generate_source: bool) {
    write(root, "package.json", r#"{"type":"module"}"#);
    write(
        root,
        "wake.config.toml",
        &format!(
            r#"[html]
entry = "src/main.jsx"

[[component_scan]]
namespace = "pages"
cwd = "src/pages"
include = '\.page\.ts$'
generate_source = {generate_source}
"#
        ),
    );
    write(
        root,
        "src/main.jsx",
        r#"import pages from '@@@/pages';
globalThis.__scanBoot = String(Math.random());
globalThis.__scanMenu = pages.map(page => page.frontmatter?.path);
globalThis.__scanMetadata = pages.map(({ name, path, frontmatter, source, component }) => ({
  name, path, frontmatter, source, loaderType: typeof component
}));
// Capturing/destructuring a loader must be as inert as reading the menu.
globalThis.__scanLoaders = pages.map(({ component }) => component);
"#,
    );
    for (name, route, color) in [
        ("Login", "/user/login", "red"),
        ("Editor", "/editor", "blue"),
    ] {
        write(
            root,
            &format!("src/pages/{name}.page.ts"),
            &scan_page(name, route),
        );
        write(
            root,
            &format!("src/{name}-dependency.js"),
            &format!(
                "(globalThis.__scanExecutions ||= []).push('scan-{name}-dependency'); export const dependency = '{name}-dependency';\n"
            ),
        );
        write(
            root,
            &format!("src/{name}.css"),
            &format!(":root {{ --scan-{name}: {color}; }}\n"),
        );
    }
    // The include filter still excludes unrelated files from the metadata list.
    write(
        root,
        "src/pages/ignored.ts",
        "throw new Error('excluded scan file');",
    );
}

fn scan_state(page: &BrowserPage) -> Result<Value, String> {
    page.evaluate(r#"({
      boot: globalThis.__scanBoot,
      menu: globalThis.__scanMenu,
      metadata: globalThis.__scanMetadata,
      executions: globalThis.__scanExecutions || [],
      loginStyle: getComputedStyle(document.documentElement).getPropertyValue('--scan-Login').trim(),
      editorStyle: getComputedStyle(document.documentElement).getPropertyValue('--scan-Editor').trim(),
      styles: Array.from(document.styleSheets, sheet => ({href: sheet.href, rules: Array.from(sheet.cssRules, rule => rule.cssText)}))
    })"#).map_err(|error| error.to_string())
}

fn wait_for_scan(page: &BrowserPage, ready: impl Fn(&Value) -> bool) -> Value {
    let deadline = Instant::now() + WAIT;
    let mut last = String::new();
    while Instant::now() < deadline {
        match scan_state(page) {
            Ok(state) if ready(&state) => return state,
            Ok(state) => last = state.to_string(),
            Err(error) => last = error,
        }
        thread::sleep(Duration::from_millis(20));
    }
    panic!("scan page did not become ready: {last}");
}

fn wait_for_scan_update(page: &BrowserPage, previous_boot: &Value, menu: Value) -> Value {
    let deadline = Instant::now() + WAIT;
    let mut boot = Value::Null;
    let mut stable_since = Instant::now();
    let mut last = String::new();
    // File creation/deletion can deliver separate watcher batches. Exercise the final document,
    // after the reload burst settles, rather than racing a loader call against another navigation.
    while Instant::now() < deadline {
        match scan_state(page) {
            Ok(state) if state["boot"] != *previous_boot && state["menu"] == menu => {
                if state["boot"] != boot {
                    boot = state["boot"].clone();
                    stable_since = Instant::now();
                } else if stable_since.elapsed() >= Duration::from_millis(750) {
                    return state;
                }
                last = state.to_string();
            }
            other => {
                boot = Value::Null;
                stable_since = Instant::now();
                last = format!("{other:?}");
            }
        }
        thread::sleep(Duration::from_millis(20));
    }
    panic!("scan update did not settle: {last}");
}

fn scan_requests(evidence: &mut Evidence, page: &BrowserPage) -> Vec<String> {
    evidence.capture(page);
    evidence
        .events
        .iter()
        .filter(|item| {
            item["method"] == "Network.requestWillBeSent"
                && matches!(
                    item["event"]["params"]["type"].as_str(),
                    Some("Script" | "Stylesheet")
                )
        })
        .map(|item| {
            item["event"]["params"]["request"]["url"]
                .as_str()
                .unwrap()
                .to_owned()
        })
        .collect()
}

fn assert_scan_is_idle(page: &BrowserPage, generate_source: bool) -> Value {
    wait_for_scan(page, |state| {
        state["metadata"]
            .as_array()
            .is_some_and(|items| items.len() == 2)
    });
    // Give an accidentally eager import time to complete even though the entry has finished.
    page.evaluate("new Promise(resolve => setTimeout(resolve, 250))")
        .unwrap();
    let state = scan_state(page).unwrap();
    assert_eq!(
        state["executions"],
        json!([]),
        "metadata import executed pages: {state}"
    );
    assert_eq!(state["loginStyle"], "");
    assert_eq!(state["editorStyle"], "");
    assert_eq!(state["menu"], json!(["/editor", "/user/login"]));
    for (index, name, route) in [(0, "Editor", "/editor"), (1, "Login", "/user/login")] {
        let metadata = &state["metadata"][index];
        assert_eq!(metadata["loaderType"], "function");
        assert_eq!(metadata["name"], format!("___src_pages_{name}_page_ts"));
        assert_eq!(metadata["path"], format!("/src/pages/{name}.page.ts"));
        assert_eq!(
            metadata["frontmatter"],
            json!({"path": route, "layout": "emptyLayout"})
        );
        assert_eq!(
            metadata["source"],
            if generate_source {
                json!(scan_page(name, route))
            } else {
                Value::Null
            }
        );
    }
    state
}

fn assert_scan_loads_on_call(
    page: &BrowserPage,
    evidence: &mut Evidence,
    generate_source: bool,
    production: bool,
) {
    assert_scan_is_idle(page, generate_source);
    let initial = scan_requests(evidence, page);
    assert_eq!(
        initial.len(),
        if production && cfg!(feature = "experimental-isolated-chunks") {
            assert!(initial.iter().any(|url| url.contains("/runtime.")));
            3
        } else {
            2
        },
        "metadata-only entry requested page assets: {initial:?}"
    );
    let initial_files = initial
        .iter()
        .map(|url| url.rsplit('/').next().unwrap().split('?').next().unwrap())
        .collect::<Vec<_>>();
    if production {
        assert!(
            initial_files
                .iter()
                .any(|file| file.starts_with("entry.") && file.ends_with(".js"))
        );
        assert!(
            initial_files
                .iter()
                .any(|file| file.starts_with("main.") && file.ends_with(".js"))
        );
    } else {
        assert!(initial.iter().any(|url| url.ends_with("/__wake/client.js")));
        assert!(initial_files.contains(&"bundle.js"));
    }

    let loaded = page
        .evaluate("__scanLoaders[1]().then(module => module.default)")
        .unwrap();
    assert_eq!(
        loaded,
        json!({"name": "Login", "dependency": "Login-dependency"})
    );
    let login = scan_state(page).unwrap();
    assert_eq!(
        login["executions"],
        json!(["scan-Login-dependency", "scan-Login-executed"])
    );
    assert_eq!(login["loginStyle"], "red", "login style state: {login}");
    assert_eq!(login["editorStyle"], "");
    let after_login = scan_requests(evidence, page);
    assert!(after_login.len() > initial.len());
    assert_eq!(
        after_login
            .iter()
            .filter(|url| url.split('?').next().unwrap().ends_with(".css"))
            .count(),
        usize::from(production)
    );

    // The other page's exclusive code must not even have been downloaded. Source inlining
    // intentionally puts page text into the metadata entry, so only that case excludes the entry.
    for event in &evidence.events {
        if event["method"] == "Network.responseReceived"
            && matches!(
                event["event"]["params"]["type"].as_str(),
                Some("Script" | "Stylesheet")
            )
            && (!generate_source
                || !initial
                    .iter()
                    .any(|url| event["event"]["params"]["response"]["url"] == *url))
        {
            let body = page
                .command(
                    "Network.getResponseBody",
                    json!({"requestId": event["event"]["params"]["requestId"]}),
                )
                .unwrap();
            let text = body["body"].as_str().unwrap();
            assert!(
                !text.contains("scan-Editor"),
                "downloaded unvisited Editor code/style: {text}"
            );
        }
    }

    page.evaluate("Promise.all([__scanLoaders[1](), __scanLoaders[1]()])")
        .unwrap();
    assert_eq!(scan_state(page).unwrap()["executions"], login["executions"]);
    assert_eq!(
        scan_requests(evidence, page),
        after_login,
        "repeat loading requested duplicate assets"
    );

    let loaded = page
        .evaluate("__scanLoaders[0]().then(module => module.default)")
        .unwrap();
    assert_eq!(
        loaded,
        json!({"name": "Editor", "dependency": "Editor-dependency"})
    );
    let editor = scan_state(page).unwrap();
    assert_eq!(
        editor["executions"],
        json!([
            "scan-Login-dependency",
            "scan-Login-executed",
            "scan-Editor-dependency",
            "scan-Editor-executed"
        ])
    );
    assert_eq!(editor["editorStyle"], "blue");
    let after_editor = scan_requests(evidence, page);
    assert!(after_editor.len() > after_login.len());
    assert_eq!(
        after_editor
            .iter()
            .filter(|url| url.split('?').next().unwrap().ends_with(".css"))
            .count(),
        if production { 2 } else { 0 }
    );
    eprintln!(
        "component scan production={production} source={generate_source}: asset requests {}/{}/{}, executions {}",
        initial.len(),
        after_login.len(),
        after_editor.len(),
        editor["executions"]
    );
}

// A small static host serves the actual production output; it never compiles or injects dev code.
struct ScanStaticServer {
    gets: Arc<std::sync::Mutex<Vec<String>>>,
    origin: String,
    stop: Arc<AtomicBool>,
    join: Option<thread::JoinHandle<()>>,
}

impl ScanStaticServer {
    fn start(root: PathBuf) -> Self {
        Self::with_failures(root, Default::default())
    }

    fn with_failures(root: PathBuf, mut fail_once: std::collections::BTreeSet<String>) -> Self {
        let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let origin = format!("http://{}", listener.local_addr().unwrap());
        listener.set_nonblocking(true).unwrap();
        let stop = Arc::new(AtomicBool::new(false));
        let worker_stop = Arc::clone(&stop);
        let gets = Arc::new(std::sync::Mutex::new(Vec::new()));
        let requests = Arc::clone(&gets);
        let join = thread::spawn(move || {
            while !worker_stop.load(Ordering::Acquire) {
                let (mut stream, _) = match listener.accept() {
                    Ok(connection) => connection,
                    Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                        thread::sleep(Duration::from_millis(2));
                        continue;
                    }
                    Err(error) => panic!("scan static host failed: {error}"),
                };
                // Windows can inherit the listener's nonblocking mode. Partial writes would
                // corrupt the JS/CSS evidence, so serve complete requests and responses.
                stream.set_nonblocking(false).unwrap();
                stream
                    .set_read_timeout(Some(Duration::from_secs(2)))
                    .unwrap();
                let mut request = Vec::new();
                let mut chunk = [0_u8; 2048];
                while request.len() < 64 * 1024
                    && !request.windows(4).any(|part| part == b"\r\n\r\n")
                {
                    match stream.read(&mut chunk) {
                        Ok(0) | Err(_) => break,
                        Ok(read) => request.extend_from_slice(&chunk[..read]),
                    }
                }
                if !request.windows(4).any(|part| part == b"\r\n\r\n") {
                    continue;
                }
                let head = String::from_utf8_lossy(&request);
                let path = head
                    .lines()
                    .next()
                    .unwrap_or("")
                    .split_whitespace()
                    .nth(1)
                    .unwrap_or("/");
                let relative = path.trim_start_matches('/');
                let relative = relative.split('?').next().unwrap();
                if head.starts_with("GET ") {
                    requests.lock().unwrap().push(relative.to_owned());
                }
                let safe = !relative.contains(['\\', ':'])
                    && !relative.split('/').any(|part| part == ".." || part == ".");
                let file = root.join(if relative.is_empty() {
                    "index.html"
                } else {
                    relative
                });
                let found = safe.then(|| fs::read(&file).ok()).flatten();
                let (status, bytes) = match found {
                    Some(_) if fail_once.remove(relative) => {
                        ("503 Service Unavailable", Vec::new())
                    }
                    Some(bytes) => ("200 OK", bytes),
                    None if matches!(relative, "unavailable.css" | "unavailable.js") => {
                        ("503 Service Unavailable", b"offline".to_vec())
                    }
                    None => ("404 Not Found", b"not found".to_vec()),
                };
                let mime = match file.extension().and_then(|ext| ext.to_str()) {
                    Some("html") => "text/html",
                    Some("js") => "text/javascript",
                    Some("css") => "text/css",
                    _ => "application/octet-stream",
                };
                let _ = write!(
                    stream,
                    "HTTP/1.1 {status}\r\nContent-Type: {mime}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    bytes.len()
                );
                let _ = stream.write_all(&bytes);
            }
        });
        Self {
            gets,
            origin,
            stop,
            join: Some(join),
        }
    }
}

impl Drop for ScanStaticServer {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        self.join.take().unwrap().join().unwrap();
    }
}

#[test]
#[ignore = "requires an installed system Chromium browser"]
fn chromium_component_scan_production_loads_only_called_pages_and_css() {
    let driver = browser();
    eprintln!("component scan browser: {:?}", driver.installation);
    for generate_source in [false, true] {
        let fixture = tempfile::Builder::new()
            .prefix("wake-scan-production-")
            .tempdir()
            .unwrap();
        create_scan_fixture(fixture.path(), generate_source);
        let result = build(
            BuildOptions {
                project: ProjectOptions {
                    cwd: Some(fixture.path().to_path_buf()),
                    config_path: None,
                },
                outdir: Some(PathBuf::from("dist")),
                ..BuildOptions::default()
            },
            &CancellationToken::default(),
        )
        .unwrap();
        assert!(result.success, "{:?}", result.diagnostics);
        let server = ScanStaticServer::start(fixture.path().join("dist"));
        let context = driver.create_context().unwrap();
        let page = context.new_page("about:blank").unwrap();
        page.command("Network.enable", json!({})).unwrap();
        page.command("Network.setCacheDisabled", json!({"cacheDisabled": true}))
            .unwrap();
        with_evidence("component-scan-production", &page, |evidence| {
            page.navigate(&format!("{}/", server.origin)).unwrap();
            assert_scan_loads_on_call(&page, evidence, generate_source, true);
        });
    }
}

#[test]
#[ignore = "requires an installed system Chromium browser"]
fn chromium_component_scan_development_loads_on_call_and_refreshes_metadata() {
    let driver = browser();
    eprintln!("component scan browser: {:?}", driver.installation);
    for generate_source in [false, true] {
        let fixture = tempfile::Builder::new()
            .prefix("wake-scan-development-")
            .tempdir()
            .unwrap();
        create_scan_fixture(fixture.path(), generate_source);
        let port = reserve_port();
        let server = RunningServer::start(fixture.path(), port);
        let context = driver.create_context().unwrap();
        let page = context.new_page("about:blank").unwrap();
        page.command("Network.enable", json!({})).unwrap();
        page.command("Network.setCacheDisabled", json!({"cacheDisabled": true}))
            .unwrap();
        with_evidence("component-scan-development", &page, |evidence| {
            page.navigate(&format!("http://127.0.0.1:{port}/")).unwrap();
            assert_scan_loads_on_call(&page, evidence, generate_source, false);
            evidence.wait_for_socket(&page, 0);

            let initial = scan_state(&page).unwrap();
            write(
                fixture.path(),
                "src/pages/Login.page.ts",
                &scan_page("Login", "/sign-in"),
            );
            server.await_rebuild();
            let edited =
                wait_for_scan_update(&page, &initial["boot"], json!(["/editor", "/sign-in"]));
            assert_eq!(edited["executions"], json!([]));
            assert_eq!(
                edited["metadata"][1]["source"],
                if generate_source {
                    json!(scan_page("Login", "/sign-in"))
                } else {
                    Value::Null
                }
            );

            write(
                fixture.path(),
                "src/pages/New.page.ts",
                "/* path = '/new' */\n(globalThis.__scanExecutions ||= []).push('new'); export default 'new';\n",
            );
            server.await_rebuild();
            let added = wait_for_scan_update(
                &page,
                &edited["boot"],
                json!(["/editor", "/sign-in", "/new"]),
            );
            assert_eq!(added["executions"], json!([]));
            assert_eq!(
                page.evaluate("__scanLoaders[2]().then(module => module.default)")
                    .unwrap(),
                "new"
            );
            assert_eq!(scan_state(&page).unwrap()["executions"], json!(["new"]));

            fs::remove_file(fixture.path().join("src/pages/Editor.page.ts")).unwrap();
            server.await_rebuild();
            let removed = wait_for_scan_update(&page, &added["boot"], json!(["/sign-in", "/new"]));
            assert_eq!(removed["executions"], json!([]));
            assert_eq!(removed["loginStyle"], "");
            assert_eq!(removed["editorStyle"], "");
            assert_eq!(removed["metadata"][0]["path"], "/src/pages/Login.page.ts");
            assert_eq!(
                page.evaluate("__scanLoaders[0]().then(module => module.default.name)")
                    .unwrap(),
                "Login"
            );
            eprintln!(
                "component scan source={generate_source}: frontmatter edit, addition, deletion reloaded successfully"
            );
        });
    }
}

#[test]
#[ignore = "requires an installed system Chromium browser"]
fn automatic_resource_retry() {
    let driver = browser();
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    write(
        root,
        "src/index.js",
        "import './app.css'; window.starts=(window.starts||0)+1; window.openLazy=()=>import('./lazy.js');",
    );
    write(root, "src/app.css", "body{--boot:ready}");
    write(
        root,
        "src/lazy.js",
        "import './lazy.css'; window.runs=(window.runs||0)+1; export const ok=1;",
    );
    write(root, "src/lazy.css", "body{--lazy:ready}");
    let dist = root.join("dist");
    let resources = isolated_chunks::build_project(root)
        .into_iter()
        .filter(|p| p.ends_with(".css") || p.ends_with(".js") && p != "wake-sw.js")
        .collect::<std::collections::BTreeSet<_>>();
    assert!(resources.len() >= 4);
    let host = ScanStaticServer::with_failures(dist, resources.clone());
    let ctx = driver.create_context().unwrap();
    let page = ctx.new_page("about:blank").unwrap();
    let url = format!("{}/", host.origin);
    page.navigate(&url).unwrap();
    page.wait_until_loaded(&url, WAIT).unwrap();
    let result=page.evaluate_with_timeout(r#"(async()=>{
        const css=k=>getComputedStyle(document.body).getPropertyValue(k).trim();
        for(let i=0;i<120 && (!window.openLazy || !css('--boot'));i++) await new Promise(r=>setTimeout(r,25));
        if(!window.openLazy)return "entry failed";
        await Promise.all([openLazy(),openLazy()]);
        return [starts,runs,css('--boot'),css('--lazy'),document.styleSheets.length];
    })()"#,Some(10000)).unwrap();
    // Resource Timing also includes metadata probes. Count actual GETs.
    let requests = host.gets.lock().unwrap();
    assert_eq!(result, json!([1, 1, "ready", "ready", 2]), "{requests:?}");
    for file in resources {
        assert_eq!(
            requests.iter().filter(|p| *p == &file).count(),
            2,
            "{file}: {requests:?}"
        );
    }
}

#[test]
#[ignore = "requires an installed system Chromium browser"]
fn sharded_asset_delivery() {
    let driver = browser();
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    write(root, "wake.config.toml", "[html]\nentry='main.js'");
    write(
        root,
        "main.js",
        "window.routes=[()=>import('./a.js'),()=>import('./b.js')];",
    );
    write(
        root,
        "shared.js",
        "import './shared.css';window.runs=(window.runs||0)+1",
    );
    write(root, "shared.css", "body{--route:shared}");
    write(
        root,
        "a.js",
        "import './shared.js';import './a.css';export const ok=1;",
    );
    write(root, "a.css", "body{--route:a}");
    write(root, "b.js", "import './shared.js';window.unwanted=true;");
    let options = BuildOptions {
        project: ProjectOptions {
            cwd: Some(root.to_owned()),
            config_path: None,
        },
        ..Default::default()
    };
    let build_app = || {
        let result = build(options.clone(), &CancellationToken::default()).unwrap();
        assert!(result.success, "{:?}", result.diagnostics);
        result
    };
    let result = build_app();
    assert!(!root.join("dist/manifest.json").exists());
    let tables = result
        .files
        .iter()
        .filter(|f| f.path.ends_with("/m.bin"))
        .map(|f| f.path.clone())
        .collect::<Vec<_>>();
    assert_eq!(tables.len(), 2);
    for path in [
        "dist/outside.js",
        "dist/assets/public/example.js",
        "dist/assets/startup/plain.js",
    ] {
        write(root, path, "window.unmanaged=(window.unmanaged||0)+1;");
    }
    let host = ScanStaticServer::with_failures(root.join("dist"), [tables[0].clone()].into());
    let ctx = driver.create_context().unwrap();
    for pass in 0..4 {
        if pass == 3 {
            write(root, "a.css", "body{--route:updated}");
            build_app();
        }
        host.gets.lock().unwrap().clear();
        let url = format!("{}/", host.origin);
        let page = ctx.new_page("about:blank").unwrap();
        page.navigate(&url).unwrap();
        page.wait_until_loaded(&url, WAIT).unwrap();
        let controlled = page
            .evaluate_with_timeout(
                r#"(async()=>{
          await navigator.serviceWorker.ready;
          while(!window.routes)await new Promise(r=>setTimeout(r,10));
          return !!navigator.serviceWorker.controller;
        })()"#,
                Some(10000),
            )
            .unwrap();
        assert_eq!(controlled, json!(pass > 0));
        assert!(
            !host
                .gets
                .lock()
                .unwrap()
                .iter()
                .any(|p| p.ends_with("m.bin"))
        );
        let state=page.evaluate_with_timeout(r#"(async()=>{
            const [a]=await Promise.all([routes[0](),routes[0]()]);
            return [a.ok,runs,!!window.unwanted,getComputedStyle(document.body).getPropertyValue("--route").trim()];
        })()"#,Some(10000)).unwrap();
        if pass == 2 {
            let checks=page.evaluate_with_timeout(r#"(async()=>{
                const query="?wake="+"0".repeat(32);
                for (const src of ["/outside.js"+query,"/assets/public/example.js"+query,"/assets/startup/plain.js"]) {
                    await new Promise((ok,bad)=>{const s=document.createElement("script");s.src=src;s.onload=ok;s.onerror=bad;document.head.appendChild(s)});
                }
                const keys=await (await caches.open("wake-v84:"+location.origin+"/")).keys();
                return [window.unmanaged,keys.length,keys.every(r=>r.url.startsWith(location.origin+"/assets/") && !r.url.includes("plain.js") && !r.url.includes("example.js"))];
            })()"#,Some(10000)).unwrap();
            assert_eq!(checks, json!([3, 8, true]));
        }
        let gets = host.gets.lock().unwrap();
        let css = if pass == 3 { "updated" } else { "a" };
        assert_eq!(state, json!([1, 1, false, css]), "{gets:?}");
        assert!(!gets.iter().any(|p| p.ends_with("/b.js")));
        let dynamic = gets
            .iter()
            .filter(|p| p.starts_with("assets/chunks/"))
            .collect::<Vec<_>>();
        match pass {
            0 => {
                // Direct route preloads may reach the server before either table.
                // Both tables must start before any resource that needs their selectors.
                let first = dynamic
                    .iter()
                    .copied()
                    .filter(|p| !p.ends_with("/a.js") && !p.ends_with("/a.css"))
                    .take(2)
                    .collect::<Vec<_>>();
                assert!(tables.iter().all(|p| first.contains(&p)), "{gets:?}");
                for name in ["/a.js", "/a.css"] {
                    assert_eq!(
                        dynamic.iter().filter(|p| p.ends_with(name)).count(),
                        1,
                        "{gets:?}"
                    );
                }
                assert_eq!(dynamic.iter().filter(|p| ***p == tables[0]).count(), 2);
            }
            1 => assert_eq!(dynamic.len(), 6, "{gets:?}"),
            2 => assert!(dynamic.is_empty(), "{gets:?}"),
            _ => {
                assert_eq!(
                    dynamic.iter().filter(|p| p.ends_with("m.bin")).count(),
                    1,
                    "{gets:?}"
                );
                assert_eq!(
                    dynamic.iter().filter(|p| p.ends_with("a.css")).count(),
                    1,
                    "{gets:?}"
                );
                assert_eq!(dynamic.len(), 2, "{gets:?}");
            }
        }
    }
}

#[test]
#[ignore = "requires an installed system Chromium browser"]
fn sharded_scope_respects_existing_worker() {
    let driver = browser();
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    write(
        root,
        "wake.config.toml",
        "public_path='/shop/'\n[html]\nentry='main.js'",
    );
    write(root, "main.js", "window.ready=true;");
    build(
        BuildOptions {
            project: ProjectOptions {
                cwd: Some(root.into()),
                config_path: None,
            },
            outdir: Some("site/shop".into()),
            ..Default::default()
        },
        &CancellationToken::default(),
    )
    .unwrap();
    write(
        root,
        "site/shop/existing.js",
        "self.addEventListener('fetch',()=>{});",
    );
    write(
        root,
        "site/setup.html",
        "<!doctype html><title>setup</title>",
    );
    let host = ScanStaticServer::start(root.join("site"));
    for existing in [false, true] {
        let ctx = driver.create_context().unwrap();
        let page = ctx.new_page("about:blank").unwrap();
        if existing {
            let setup = format!("{}/setup.html", host.origin);
            page.navigate(&setup).unwrap();
            page.wait_until_loaded(&setup, WAIT).unwrap();
            page.evaluate("navigator.serviceWorker.register('/shop/existing.js').then(()=>true)")
                .unwrap();
        }
        let url = format!("{}/shop/index.html", host.origin);
        page.navigate(&url).unwrap();
        page.wait_until_loaded(&url, WAIT).unwrap();
        let state = page
            .evaluate_with_timeout(
                r#"(async()=>{
          const reg=await navigator.serviceWorker.ready;
          await new Promise(r=>setTimeout(r,100));
          return [window.ready,new URL(reg.scope).pathname,new URL(reg.active.scriptURL).pathname,
            !!reg.waiting,!!reg.installing,!!await navigator.serviceWorker.getRegistration('/')];
        })()"#,
                Some(10000),
            )
            .unwrap();
        let expected = if existing {
            "/shop/existing.js"
        } else {
            "/shop/wake-sw.js"
        };
        assert_eq!(
            state,
            json!([true, "/shop/", expected, false, false, false])
        );
    }
}

#[test]
#[ignore = "requires an installed system Chromium browser"]
fn sharded_idle_budget_and_parallel_downloads() {
    let driver = browser();
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    write(
        root,
        "wake.config.toml",
        "[html]\nentry='main.js'\nservice_worker=false",
    );
    write(
        root,
        "main.js",
        r#"
        window.routes=[()=>import('./a.js'),()=>import('./b.js'),()=>import('./c.js')];
        window.requestIdleCallback=callback=>{ window.idle=callback };
        window.tables=[];
        const network=window.fetch;
        window.fetch=async (url,opts)=>{
            tables.push(opts.priority);
            if (window.blockLocal && url.includes('chunks/01/')) await new Promise(resolve=>{window.localReady=resolve});
            if (url.includes('/02/')) await new Promise(resolve=>{window.unblock=resolve});
            return network(url,opts);
        };
    "#,
    );
    for name in ["a", "b", "c"] {
        write(
            root,
            &format!("{name}.js"),
            &format!("import './shared.js';export const value='{name}';"),
        );
    }
    write(root, "a.css", "body{--early:loaded}");
    write(
        root,
        "a.js",
        "import './shared.js';import './a.css';export const value='a';",
    );
    write(root, "shared.js", "window.shared=true;");
    let result = build(
        BuildOptions {
            project: ProjectOptions {
                cwd: Some(root.into()),
                config_path: None,
            },
            ..Default::default()
        },
        &CancellationToken::default(),
    )
    .unwrap();
    assert!(result.success, "{:?}", result.diagnostics);
    let host = ScanStaticServer::start(root.join("dist"));
    for setting in [
        "{saveData:true}",
        "{effectiveType:'3g'}",
        "{effectiveType:'4g'}",
    ] {
        let ctx = driver.create_context().unwrap();
        let page = ctx.new_page("about:blank").unwrap();
        let url = format!("{}/", host.origin);
        page.navigate(&url).unwrap();
        page.wait_until_loaded(&url, WAIT).unwrap();
        let state=page.evaluate_with_timeout(r#"(async()=>{
            Object.defineProperty(navigator,'connection',{value:SETTING});
            while (!window.idle) await new Promise(r=>setTimeout(r,10));
            idle();
            const before=tables.slice();
            window.blockLocal = navigator.connection.effectiveType === '4g';
            const result=routes[0]();
            if (window.blockLocal) {
                while (!window.localReady || !['a.js','a.css'].every(name=>
                    performance.getEntriesByType('resource').some(e=>e.name.includes('/'+name+'?wake='))))
                    await new Promise(r=>setTimeout(r,10));
                if (getComputedStyle(document.body).getPropertyValue('--early')) throw Error('CSS applied before validation');
                localReady();
            }
            while (!window.unblock || !performance.getEntriesByType('resource').some(e=>e.name.includes('/a.js?wake=')))
                await new Promise(r=>setTimeout(r,10));
            const speculative=!!document.querySelector('link[rel="preload"][href*="/shared.js?"]');
            unblock();
            return [before,tables.length,speculative,(await result).value,window.shared];
        })()"#.replace("SETTING",setting).as_str(),Some(10000)).unwrap();
        let healthy = setting.contains("4g");
        let idle = if healthy { json!(["low"]) } else { json!([]) };
        assert_eq!(state, json!([idle, 2, healthy, "a", true]));
    }
}

#[test]
#[ignore = "requires an installed system Chromium browser"]
fn sharded_heterogeneous_imports_issue_both_tables_before_either_response() {
    let driver = browser();
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    write(
        root,
        "wake.config.toml",
        "[html]\nentry='main.js'\nservice_worker=false",
    );
    // 160 different shared chunks. The old per-root JSON budget covered
    // only 78 of these 320 imports. Each dependency has two consumers,
    // so idle prefetch cannot mask a discovery waterfall.
    let mut source = String::from("window.pages=[");
    for i in 0..320 {
        source += &format!("()=>import('./p{i}.js'),");
        write(
            root,
            &format!("p{i}.js"),
            &format!("import './s{}.js';export const value={i}", i / 2),
        );
        if i % 2 == 0 {
            write(
                root,
                &format!("s{}.js", i / 2),
                &format!("window.s={}", i / 2),
            );
        }
    }
    write(root, "main.js", &(source + "];"));
    let result = build(
        BuildOptions {
            project: ProjectOptions {
                cwd: Some(root.into()),
                config_path: None,
            },
            ..Default::default()
        },
        &CancellationToken::default(),
    )
    .unwrap();
    assert!(result.success, "{:?}", result.diagnostics);
    let dist = root.join("dist");
    let entry = fs::read_to_string(dist.join("assets/startup/entry.js")).unwrap();
    let plan = entry
        .lines()
        .find_map(|l| l.strip_prefix("__wake__.plan = "))
        .unwrap();
    assert!(plan.len() <= 4096);
    assert!(!dist.join("assets/plans").exists());
    let main = fs::read_to_string(dist.join("assets/startup/main.js")).unwrap();
    let hint = main
        .lines()
        .find(|line| line.starts_with("__wake__.routes("))
        .unwrap();
    assert!(
        hint.len() <= 700,
        "caller hints regressed to {} bytes",
        hint.len()
    );
    let host = ScanStaticServer::start(dist);
    for index in [0, 319] {
        let ctx = driver.create_context().unwrap();
        let page = ctx.new_page("about:blank").unwrap();
        let url = format!("{}/", host.origin);
        page.navigate(&url).unwrap();
        page.wait_until_loaded(&url, WAIT).unwrap();
        let state = page
            .evaluate_with_timeout(
                r#"(async()=>{
            while (!window.pages) await new Promise(r=>setTimeout(r,10));
            const network=window.fetch, seen=[];
            let release;
            const gate=new Promise(r=>release=r);
            window.fetch=async (url,opts)=>{
                seen.push(url.split('/chunks/')[1].slice(0,2));
                await gate;
                return network(url,opts);
            };
            const both=Promise.all([pages[INDEX](),pages[INDEX]()]);
            const initial=seen.slice().sort();
            release();
            const [a,b]=await both;
            return [initial,seen.length,a.value,b.value,window.s];
        })()"#
                    .replace("INDEX", &index.to_string())
                    .as_str(),
                Some(10000),
            )
            .unwrap();
        assert_eq!(state, json!([["01", "02"], 2, index, index, index / 2]));
    }
}

#[test]
#[ignore = "requires an installed system Chromium browser"]
fn sharded_overflow_starts_shared_scripts_while_page_table_is_blocked() {
    let driver = browser();
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    write(
        root,
        "wake.config.toml",
        "[html]\nentry='main.js'\nservice_worker=false",
    );
    let mut source = String::from("window.requestIdleCallback=()=>0;window.pages=[");
    // Every page has 16 overlapping imports. Each shared module has a
    // distinct consumer set, so the bundler cannot collapse them together.
    for i in 0..320 {
        source += &format!("()=>import('./p{i}.js'),");
        let mut imports = String::new();
        for k in 0..16 {
            imports += &format!("import './s{}.js';", (i + 17 * k) % 320);
        }
        write(
            root,
            &format!("p{i}.js"),
            &format!("{imports}export const value={i}"),
        );
        write(
            root,
            &format!("s{i}.js"),
            &format!("(window.used??=[]).push({i});"),
        );
    }
    write(root, "main.js", &(source + "];"));
    let result = build(
        BuildOptions {
            project: ProjectOptions {
                cwd: Some(root.into()),
                config_path: None,
            },
            ..Default::default()
        },
        &CancellationToken::default(),
    )
    .unwrap();
    assert!(result.success, "{:?}", result.diagnostics);
    let dist = root.join("dist");
    let main = fs::read_to_string(dist.join("assets/startup/main.js")).unwrap();
    let registration = main
        .lines()
        .find(|line| line.starts_with("__wake__.routes("))
        .unwrap();
    assert!(registration.len() < 2048);
    assert!(
        fs::read_to_string(dist.join("assets/startup/entry.js"))
            .unwrap()
            .contains("__wake__.slot=")
    );
    assert!(
        !fs::read_to_string(dist.join("index.html"))
            .unwrap()
            .contains("wake-routes")
    );
    let host = ScanStaticServer::start(dist);
    let ctx = driver.create_context().unwrap();
    let page = ctx.new_page("about:blank").unwrap();
    let url = format!("{}/", host.origin);
    page.navigate(&url).unwrap();
    page.wait_until_loaded(&url, WAIT).unwrap();
    let state=page.evaluate_with_timeout(r#"(async()=>{
        while(!window.pages) await new Promise(r=>setTimeout(r,10));
        Object.defineProperty(navigator,'connection',{value:{saveData:true}});
        const network=window.fetch,seen=[];
        let release;
        const blocked=new Promise(r=>release=r);
        window.fetch=async (url,opts)=>{
          seen.push(url.split('/m.bin')[0]);
          if(url.includes('/01/'))await blocked;
          return network(url,opts);
        };
        const result=Promise.all([pages[0](),pages[0]()]);
        const initial=seen.slice(),shared=initial.filter(x=>x.includes('/02/'));
        while(!shared.every(path=>performance.getEntriesByType("resource").some(e=>
          e.name.includes(path+"/")&&e.name.includes(".js?wake="))))await new Promise(r=>setTimeout(r,10));
        release();
        const [a,b]=await result;
        return [initial.length>2,initial.length===seen.length,new Set(seen).size===seen.length,
                a.value,b.value,used.sort((a,b)=>a-b)];
    })()"#,Some(15000)).unwrap();
    assert_eq!(
        state,
        json!([
            true,
            true,
            true,
            0,
            0,
            (0..16).map(|k| 17 * k).collect::<Vec<_>>()
        ])
    );
}
