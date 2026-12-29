//! ADR 0094 P2. Exercise the actual deployment files and observe HTTP requests at the host.
use super::*;
use std::collections::{BTreeMap, BTreeSet};
use std::sync::Mutex;
use wake_app::{BrowserDelivery, build_experimental_browser};

#[path = "components.rs"]
mod components;
#[path = "progressive.rs"]
mod progressive;

#[derive(Default)]
struct State {
    requests: Vec<String>,
    with_cookie: BTreeSet<String>,
    metadata: Vec<String>,
    deny: BTreeSet<String>,
    fail_once: BTreeSet<String>,
    failures: BTreeMap<String, u16>,
    hold: Option<String>,
    held: BTreeSet<String>,
    hold_layers: bool,
    nonce: String,
    cors: Option<String>,
}

struct Host {
    origin: String,
    state: Arc<Mutex<State>>,
    stop: Arc<AtomicBool>,
}

impl Host {
    fn start(root: &Path) -> Self {
        let root = root.to_owned();
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let origin = format!("http://{}", listener.local_addr().unwrap());
        let state = Arc::new(Mutex::new(State::default()));
        let stop = Arc::new(AtomicBool::new(false));
        let host = Self {
            origin,
            state: state.clone(),
            stop: stop.clone(),
        };
        thread::spawn(move || {
            for stream in listener.incoming() {
                if stop.load(Ordering::Acquire) {
                    break;
                }
                let (state, root) = (state.clone(), root.clone());
                thread::spawn(move || {
                    let mut s = stream.unwrap();
                    s.set_read_timeout(Some(Duration::from_secs(3))).unwrap();
                    let mut buf = [0; 4096];
                    let mut request = Vec::new();
                    while request.len() < 65536 && !request.windows(4).any(|p| p == b"\r\n\r\n") {
                        let Ok(n) = s.read(&mut buf) else {
                            return;
                        };
                        if n == 0 {
                            return;
                        }
                        request.extend_from_slice(&buf[..n]);
                    }
                    let head = String::from_utf8_lossy(&request);
                    let path = head
                        .split_whitespace()
                        .nth(1)
                        .unwrap()
                        .split('?')
                        .next()
                        .unwrap();
                    let file = path.rsplit('/').next().unwrap();
                    let name = if file.is_empty() { "index.html" } else { file };
                    if name.contains(['\\', ':']) || name == ".." || name == "." {
                        return;
                    }
                    let mut headers = String::from("X-Content-Type-Options: nosniff\r\n");
                    let mut status = 200;
                    let mut data = fs::read(root.join(name)).unwrap_or_else(|_| {
                        status = 404;
                        Vec::new()
                    });
                    let mut mime = match name.rsplit('.').next().unwrap() {
                        "html" => "text/html",
                        "css" => "text/css",
                        "js" => "text/javascript",
                        "json" => "application/json",
                        "svg" => "image/svg+xml",
                        _ => "application/octet-stream",
                    };
                    {
                        let mut st = state.lock().unwrap();
                        if head.starts_with("HEAD ") {
                            st.metadata.push(path.to_string());
                        } else {
                            st.requests.push(path.to_string());
                            if head.contains("wake_delivery=enabled") {
                                st.with_cookie.insert(path.to_string());
                            }
                        }
                        if let Some(allow) = &st.cors
                            && !st.deny.contains(name)
                        {
                            headers += &format!(
                                "Access-Control-Allow-Origin: {allow}\r\nAccess-Control-Allow-Credentials: true\r\n"
                            );
                        }
                        if st.fail_once.remove(name) {
                            status = 503;
                            data.clear();
                        } else if let Some(&fault) = st.failures.get(name) {
                            match fault {
                                1 => mime = "text/plain",
                                2 => {
                                    mime = "text/html";
                                    data = b"<!doctype html><title>SPA</title>".to_vec();
                                }
                                code => {
                                    status = code;
                                    data.clear();
                                }
                            }
                        }
                        if name == "index.html" && !st.nonce.is_empty() {
                            let nonce = &st.nonce;
                            headers +=
                                "Set-Cookie: wake_delivery=enabled; Path=/; SameSite=Lax\r\n";
                            headers += &format!(
                                "Content-Security-Policy: script-src 'nonce-{nonce}' 'strict-dynamic'; style-src 'nonce-{nonce}'\r\n"
                            );
                            data = String::from_utf8(data)
                                .unwrap()
                                .replace("<script ", &format!("<script nonce=\"{nonce}\" "))
                                .replace("<link ", &format!("<link nonce=\"{nonce}\" "))
                                .into_bytes();
                        }
                    }
                    let before = Instant::now();
                    while before.elapsed() < WAIT {
                        let held = {
                            let st = state.lock().unwrap();
                            st.hold.as_deref() == Some(name)
                                || st.held.contains(name)
                                || (st.hold_layers && name.starts_with("bindings."))
                        };
                        if !held {
                            break;
                        }
                        thread::sleep(Duration::from_millis(5));
                    }
                    let cache = if name == "index.html"
                        || name == "manifest.json"
                        || name == "sw.js"
                        || status != 200
                    {
                        "no-cache"
                    } else {
                        "public, max-age=31536000, immutable"
                    };
                    let _ = write!(
                        s,
                        "HTTP/1.1 {status} Response\r\n{headers}Content-Type: {mime}\r\nCache-Control: {cache}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                        data.len()
                    );
                    if !head.starts_with("HEAD ") {
                        let _ = s.write_all(&data);
                    }
                });
            }
        });
        host
    }

    fn requests(&self) -> Vec<String> {
        self.state.lock().unwrap().requests.clone()
    }
}

impl Drop for Host {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        let _ = std::net::TcpStream::connect(self.origin.trim_start_matches("http://"));
    }
}

fn publish(root: &Path, path: &str, policy: BrowserDelivery, label: &str, extra: usize) -> Value {
    write(
        root,
        "wake.config.toml",
        &format!("public_path = {path:?}\n[html]\nentry=\"src/main.js\"\n"),
    );
    write(
        root,
        "index.html",
        r#"<!doctype html><html><head><title>Delivery</title></head><body><input id="draft"></body></html>"#,
    );
    let mut imports = vec![];
    for i in 0..extra {
        write(
            root,
            &format!("src/page{i}.js"),
            &format!("export const page={i}"),
        );
        imports.push(format!("()=>import('./page{i}.js')"));
    }
    write(
        root,
        "src/main.js",
        &format!(
            r#"
        import './main.css';
        globalThis.demo={{
          dialog:()=>import('./dialog.js'), button:()=>import('./button.js'),
          spin:()=>import('./spin.js'), hooks:()=>import('./hooks.js'), extra:[{}]
        }};"#,
            imports.join(",")
        ),
    );
    write(root, "src/main.css", "body {--boot:ready}");
    write(
        root,
        "src/dialog.js",
        &format!(
            r#"
        import {{button}} from './button.js';import {{spin}} from './spin.js';
        import './dialog.css';import image from './icon.svg';
        globalThis.opened=(globalThis.opened||0)+1;
        export const value='{label}'+button+spin;export const url=image;
        export function later(){{return import('./later.js')}}"#
        ),
    );
    write(
        root,
        "src/dialog.css",
        ".dialog{background-image:url('./icon.svg')}body{--dialog:ready}",
    );
    write(
        root,
        "src/button.js",
        "import {hook} from './hooks.js';export const button='Button'+hook;",
    );
    write(
        root,
        "src/spin.js",
        "import {hook} from './hooks.js';export const spin='Spin'+hook;",
    );
    write(root, "src/hooks.js", "export const hook='Hooks';");
    write(root, "src/later.js", "export const value='later';");
    write(
        root,
        "src/icon.svg",
        &format!(
            "<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"2\" height=\"3\">{}</svg>",
            " ".repeat(5200)
        ),
    );
    let result = build_experimental_browser(
        BuildOptions {
            project: ProjectOptions {
                cwd: Some(root.to_owned()),
                config_path: None,
            },
            outdir: Some("dist".into()),
            ..Default::default()
        },
        &CancellationToken::default(),
        policy,
    )
    .unwrap();
    assert!(result.success, "{:?}", result.diagnostics);
    serde_json::from_slice(&fs::read(root.join("dist/manifest.json")).unwrap()).unwrap()
}

fn names(root: &Path) -> Vec<String> {
    fs::read_dir(root.join("dist"))
        .unwrap()
        .map(|e| e.unwrap().file_name().into_string().unwrap())
        .collect()
}
fn file(root: &Path, prefix: &str, ext: &str) -> String {
    names(root)
        .into_iter()
        .find(|f| f.starts_with(prefix) && f.ends_with(ext))
        .unwrap()
}

fn page_at(driver: &BrowserDriver, url: &str) -> (wake_test_browser::BrowserContext, BrowserPage) {
    let context = driver.create_context().unwrap();
    let page = context.new_page("about:blank").unwrap();
    page.navigate(url).unwrap();
    page.wait_until_loaded(url, WAIT).unwrap();
    let ready = page.evaluate_with_timeout(r#"(async()=>{
        for(let i=0;i<300;i++){
          if(window.demo && getComputedStyle(document.body).getPropertyValue('--boot').trim()==='ready')return true;
          await new Promise(r=>setTimeout(r,10))
        }
        return [document.documentElement.outerHTML, performance.getEntriesByType('resource').map(r=>[r.name,r.responseStatus])]
    })()"#,Some(6000)).unwrap();
    assert_eq!(ready, json!(true), "startup failed on {url}: {ready}");
    page.evaluate("document.querySelector('input').value='unsaved'")
        .unwrap();
    (context, page)
}

const OPEN: &str = r#"demo.dialog().then(async m=>{
    const image=new Image();image.src=m.url;await image.decode();
    return [m.value,window.opened,image.naturalWidth,getComputedStyle(document.body).getPropertyValue('--dialog').trim()];
})"#;

fn opened(label: &str) -> Value {
    json!([format!("{label}ButtonHooksSpinHooks"), 1, 2, "ready"])
}

fn failure(page: &BrowserPage) -> Value {
    page.evaluate(r#"demo.dialog().then(()=>['unexpected execution'],async e=>{
        const result = e.checkRelease ? await e.checkRelease() : null;
        const same=await demo.dialog().then(()=>false,other=>other===e);
        return [e.stage,e.status,e.retryable,result,!!window.opened,
                getComputedStyle(document.body).getPropertyValue('--dialog').trim(),document.querySelector('input').value,same,e.resource];
    })"#).unwrap()
}

fn secure() -> BrowserDelivery {
    BrowserDelivery {
        integrity: true,
        credentials: true,
        layered: true,
        ..Default::default()
    }
}

#[test]
#[ignore = "requires an installed system Chromium browser"]
fn p2_parallel_static_closure_and_compressed_mapping_costs() {
    use super::isolated_chunks::gzip;
    let driver = browser();
    eprintln!("ADR 0094 parallel {:#?}", driver.installation);
    let mut sizes = Vec::new();
    for (extra, layered) in [(0, false), (96, false), (96, true)] {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let dist = root.join("dist");
        let manifest = publish(
            root,
            "/assets",
            BrowserDelivery {
                layered,
                ..Default::default()
            },
            "A",
            extra,
        );
        let entry = fs::read(dist.join(manifest["entry"].as_str().unwrap())).unwrap();
        let runtime = fs::read(dist.join(manifest["runtime"].as_str().unwrap())).unwrap();
        let layers = manifest["bindingMaps"].as_array().unwrap();
        let config = std::str::from_utf8(&entry)
            .unwrap()
            .rsplit_once(")({")
            .unwrap()
            .1
            .split_once(", function(__wake__)")
            .unwrap()
            .0;
        let data: Value = serde_json::from_str(&format!("{{{config}")).unwrap();
        let index = gzip(data["index"].to_string().as_bytes());
        let inline = gzip(data["records"].to_string().as_bytes());
        let size = gzip(&entry);
        sizes.push(size);
        assert_eq!(!layers.is_empty(), layered);
        let mut compressed = BTreeMap::new();
        for layer in layers {
            let file = layer.as_str().unwrap();
            compressed.insert(file, gzip(&fs::read(dist.join(file)).unwrap()));
        }
        let shared = names(root)
            .into_iter()
            .filter(|f| f.starts_with("shared.") && f.ends_with(".js"))
            .collect::<Vec<_>>();
        assert_eq!(shared.len(), 3, "expected separate Button, Spin and Hooks");
        let hooks = shared
            .iter()
            .find(|f| fs::read_to_string(dist.join(f)).unwrap().contains("Hooks"))
            .unwrap();
        let host = Host::start(&dist);
        host.state.lock().unwrap().hold = Some(hooks.clone());
        host.state.lock().unwrap().hold_layers = layered;
        let (_context, page) = page_at(&driver, &format!("{}/deep/route/", host.origin));
        let initial = host.requests();
        assert!(
            !initial.iter().any(|s| s.contains("bindings.")
                || s.contains("/dialog.")
                || s.contains("/shared.")
                || s.contains("manifest.json")),
            "{initial:?}"
        );
        assert_eq!(
            page.evaluate("typeof window.opened").unwrap(),
            json!("undefined")
        );
        let trigger = r#"window.begin=performance.now();window.interaction=demo.dialog().then(m=>[m.value,performance.now()-begin]);true"#;
        page.evaluate(trigger).unwrap();
        // No layer can reveal another address while all responses are held.
        // All four GETs must already be in flight in a single discovery round.
        if layered {
            let start = Instant::now();
            loop {
                let requests = host.requests();
                assert!(
                    !requests
                        .iter()
                        .any(|p| p.contains("/shared.") || p.contains("/dialog."))
                );
                if requests.iter().filter(|p| p.contains("/bindings.")).count() == 4 {
                    break;
                }
                assert!(
                    start.elapsed() < Duration::from_secs(5),
                    "serial map discovery: {requests:?}"
                );
                thread::sleep(Duration::from_millis(5));
            }
            host.state.lock().unwrap().hold_layers = false;
        }
        let wait = Instant::now();
        loop {
            let requests = host.requests();
            let script_count = requests
                .iter()
                .filter(|p| {
                    p.ends_with(".js") && (p.contains("/dialog.") || p.contains("/shared."))
                })
                .count();
            if script_count == 4
                && requests
                    .iter()
                    .any(|p| p.ends_with(".css") && p.contains("/dialog."))
            {
                break;
            }
            assert!(
                wait.elapsed() < Duration::from_secs(5),
                "incomplete parallel closure: {requests:?}"
            );
            thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(page.evaluate("[!!window.opened,getComputedStyle(document.body).getPropertyValue('--dialog').trim()]").unwrap(),json!([false,""]));
        host.state.lock().unwrap().hold = None;
        let result = page.evaluate("window.interaction").unwrap();
        assert_eq!(result[0], "AButtonHooksSpinHooks");
        assert_eq!(page.evaluate(OPEN).unwrap(), opened("A"));
        let requests = host.requests();
        assert!(
            !requests.iter().any(|s| s.contains("later.")
                || s.contains("/page")
                || s.contains("manifest.json"))
        );
        let fetched = requests
            .iter()
            .filter(|p| p.contains("bindings."))
            .collect::<Vec<_>>();
        assert_eq!(fetched.len(), if layered { 4 } else { 0 });
        let per_layer = fetched
            .iter()
            .map(|p| compressed[p.rsplit('/').next().unwrap()])
            .collect::<Vec<_>>();
        let all = compressed.values().sum::<usize>();
        let mut urls = BTreeSet::new();
        for path in requests
            .iter()
            .filter(|p| p.ends_with(".js") || p.ends_with(".css"))
        {
            assert!(
                path.starts_with("/assets/") && urls.insert(path),
                "duplicate transfer or wrong path {requests:?}"
            );
        }
        let (_clean_ctx, clean) = page_at(&driver, &format!("{}/deep/route/", host.origin));
        let latency=clean.evaluate("(()=>{const begin=performance.now();return demo.dialog().then(()=>performance.now()-begin)})()").unwrap();
        assert!(latency.is_number());
        eprintln!(
            "P2 extra={extra} layered={layered} gzip-9 entry={size} runtime={} index={index} inline={inline} layers={} total={all} dialog_layers={per_layer:?} discovery_rounds={} first_open_ms={latency} held_open_ms={} requests={requests:?}",
            gzip(&runtime),
            layers.len(),
            usize::from(!fetched.is_empty()),
            result[1]
        );
        eprintln!("P2 layer bytes by URL {compressed:?}");
    }
    assert!(
        sizes[2] < sizes[1],
        "layering must actually shrink this large entry"
    );
}

#[test]
#[ignore = "requires an installed system Chromium browser"]
fn p2_http_paths_csp_nonce_credentials_and_cors() {
    let driver = browser();
    for (path, policy) in [
        ("/", secure()),
        ("/app", secure()),
        ("./", secure()),
        ("./nested/", secure()),
        ("cdn", secure()),
        (
            "cdn",
            BrowserDelivery {
                credentials: false,
                ..secure()
            },
        ),
        ("./", BrowserDelivery::default()),
    ] {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let dist = root.join("dist");
        let host = Host::start(&dist);
        let cdn = Host::start(&dist);
        cdn.state.lock().unwrap().cors = Some(host.origin.clone());
        let prefix = if path == "cdn" {
            format!("{}/edge/", cdn.origin)
        } else {
            path.to_string()
        };
        let serve = if path == "cdn" { &cdn } else { &host };
        publish(root, &prefix, policy, "A", 0);
        for nonce in ["cnNwLWZpcnN0", "cnNwLXNlY29uZA=="] {
            host.state.lock().unwrap().nonce = nonce.to_owned();
            serve.state.lock().unwrap().requests.clear();
            serve.state.lock().unwrap().with_cookie.clear();
            let (_ctx, page) = page_at(&driver, &format!("{}/deep/route/", host.origin));
            page.command("Network.enable", json!({})).unwrap();
            page.command("Log.enable", json!({})).unwrap();
            page.evaluate("window.started=[];const append=document.head.appendChild.bind(document.head);document.head.appendChild=n=>{started.push([n.nonce,n.crossOrigin,!!n.integrity]);return append(n)};true").unwrap();
            let value = page.evaluate(OPEN).unwrap_or_else(|err| {
                panic!(
                    "{path} {policy:?} {nonce}: {err:?}, requests {:?}, network {:?}, log {:?}",
                    serve.requests(),
                    page.take_event("Network.loadingFailed"),
                    page.take_event("Log.entryAdded")
                )
            });
            assert_eq!(value, opened("A"), "{path}");
            let attrs=page.evaluate("Array.from(document.querySelectorAll('link,script'),n=>[n.nonce,n.crossOrigin,!!n.integrity])").unwrap();
            let mode = if policy.credentials {
                Some("use-credentials")
            } else if policy.integrity {
                Some("anonymous")
            } else {
                None
            };
            for attr in attrs.as_array().unwrap() {
                assert_eq!(attr, &json!([nonce, mode, policy.integrity]));
            }
            let dynamic = page.evaluate("window.started").unwrap();
            assert!(dynamic.as_array().unwrap().len() >= 5);
            for attr in dynamic.as_array().unwrap() {
                assert_eq!(attr, &json!([nonce, mode, policy.integrity]));
            }
            let requests = serve.requests();
            let target = match path {
                "/" => "/",
                "/app" => "/app/",
                "cdn" => "/edge/",
                "./" => "/deep/route/",
                _ => "/deep/route/nested/",
            };
            let mut seen = BTreeSet::new();
            for request in requests
                .iter()
                .filter(|p| p.ends_with(".js") || p.ends_with(".css") || p.ends_with(".svg"))
            {
                assert_eq!(
                    request.rsplit_once('/').unwrap().0,
                    target.trim_end_matches('/'),
                    "bad URL {request}"
                );
                assert!(seen.insert(request), "duplicate transfer: {requests:?}");
                if path == "cdn" && !request.ends_with(".svg") {
                    assert_eq!(
                        serve.state.lock().unwrap().with_cookie.contains(request),
                        policy.credentials,
                        "credentials for {request}"
                    );
                }
            }
            assert!(seen.iter().any(|p| p.ends_with(".svg")));
            assert_eq!(seen.iter().any(|p| p.contains("bindings.")), policy.layered);
            for name in names(root) {
                assert!(
                    !String::from_utf8_lossy(&fs::read(dist.join(name)).unwrap()).contains(nonce)
                );
            }
        }
        if path == "cdn" {
            let blocked = file(root, "dialog.", ".js");
            cdn.state.lock().unwrap().deny.insert(blocked);
            let (_ctx, page) = page_at(&driver, &format!("{}/", host.origin));
            let error = failure(&page);
            assert_eq!(
                &error.as_array().unwrap()[..8],
                json!(["unknown", null, false, null, false, "", "unsaved", true])
                    .as_array()
                    .unwrap(),
                "{error}"
            );
        }
    }
}

#[test]
#[ignore = "requires an installed system Chromium browser"]
fn p2_missing_expiry_mime_and_integrity_fail_closed() {
    let driver = browser();
    for (kind, code, expected) in [
        ("script", 404, "missing"),
        ("script", 410, "missing"),
        ("script", 1, "content"),
        ("script", 2, "content"),
        ("style", 1, "content"),
        ("script", 0, "tampered"),
        ("style", 0, "tampered"),
        ("map", 0, "tampered"),
    ] {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let dist = root.join("dist");
        let policy = if code == 0 {
            secure()
        } else {
            BrowserDelivery::default()
        };
        publish(root, "/", policy, "A", 0);
        let host = Host::start(&dist);
        let (_ctx, page) = page_at(&driver, &format!("{}/", host.origin));
        let target = match kind {
            "script" => file(root, "dialog.", ".js"),
            "style" => file(root, "dialog.", ".css"),
            _ => names(root)
                .into_iter()
                .find(|n| {
                    n.starts_with("bindings.")
                        && fs::read_to_string(dist.join(n))
                            .unwrap()
                            .contains("dialog.")
                })
                .unwrap(),
        };
        if code == 0 {
            let payload = if kind == "style" {
                "body{--dialog:poison}"
            } else {
                "globalThis.opened=100;"
            };
            fs::write(dist.join(&target), payload).unwrap();
        } else {
            host.state
                .lock()
                .unwrap()
                .failures
                .insert(target.clone(), code);
        }
        if code == 410 {
            publish(root, "/", policy, "B", 0);
        }
        let error = failure(&page);
        eprintln!("P2 {kind}/{code} {error}");
        if error[0] == "unknown" {
            eprintln!("timing {:?}",page.evaluate("performance.getEntriesByType('resource').filter(t=>t.name.includes('dialog.')).map(t=>[t.name,t.responseStatus,t.contentType,t.startTime,t.responseEnd])"));
        }
        if expected == "tampered" {
            assert!(error[0] == "content" || error[0] == "unknown", "{error}");
        } else {
            assert_eq!(error[0], expected, "{error}");
        }
        if code >= 400 {
            assert_eq!(error[1], code);
        }
        let update = match code {
            404 => json!("missing"),
            410 => json!("expired"),
            _ => Value::Null,
        };
        assert_eq!(
            &error.as_array().unwrap()[2..8],
            json!([false, update, false, "", "unsaved", true])
                .as_array()
                .unwrap(),
            "{error}"
        );
        assert!(error[8].as_str().unwrap().ends_with(&target));
        assert_eq!(
            host.requests()
                .iter()
                .filter(|p| p.ends_with(&target))
                .count(),
            1
        );
        // A cached HEAD can supply the MIME without any network round trip.
        assert!(
            host.state.lock().unwrap().metadata.len() <= usize::from(kind == "style" && code == 1)
        );
        assert_eq!(
            host.requests()
                .iter()
                .filter(|p| p.ends_with("manifest.json"))
                .count(),
            usize::from(code >= 400)
        );
        assert_eq!(
            host.requests().iter().filter(|p| p.as_str() == "/").count(),
            1
        );
    }
}

#[test]
#[ignore = "requires WAKE_ELECTRON_PATH pointing to an Electron binary"]
fn electron_p2_file_navigation_and_lazy_styles() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    publish(
        root,
        "./",
        BrowserDelivery {
            layered: true,
            ..Default::default()
        },
        "A",
        0,
    );
    let electron = std::env::var_os("WAKE_ELECTRON_PATH").expect("supply WAKE_ELECTRON_PATH");
    let output = std::process::Command::new(electron)
        .arg(
            Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("tests/app_browser_conformance/electron.cjs"),
        )
        .arg(root)
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    let result: Value =
        serde_json::from_slice(&fs::read(root.join("result.json")).unwrap()).unwrap();
    eprintln!("Electron {result}");
    assert_eq!(
        result[1],
        json!(["file:", "AButtonHooksSpinHooks", 2, "ready", "later"])
    );
}

fn deploy(root: &Path, host: &Path) {
    fs::create_dir_all(host).unwrap();
    for file in names(root) {
        let target = host.join(&file);
        let bytes = fs::read(root.join("dist").join(&file)).unwrap();
        if target.exists() && file != "index.html" && file != "manifest.json" {
            assert_eq!(fs::read(target).unwrap(), bytes, "immutable {file}");
        } else {
            fs::write(target, bytes).unwrap();
        }
    }
}

#[test]
#[ignore = "requires an installed system Chromium browser"]
fn p2_retained_pages_rollback_and_service_worker_substitution() {
    let driver = browser();
    for integrity in [false, true] {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let store = root.join("host");
        let policy = BrowserDelivery {
            integrity,
            ..Default::default()
        };
        let a = publish(root, "/", policy, "A", 0);
        let old = file(root, "dialog.", ".js");
        deploy(root, &store);
        let host = Host::start(&store);
        let url = format!("{}/", host.origin);
        let (_old_ctx, old_page) = page_at(&driver, &url);
        let b = publish(root, "/", policy, "B", 0);
        let new = file(root, "dialog.", ".js");
        assert_ne!(old, new);
        assert_eq!(a["runtime"], b["runtime"]);
        deploy(root, &store);
        let (_new_ctx, new_page) = page_at(&driver, &url);
        assert_eq!(old_page.evaluate(OPEN).unwrap(), opened("A"));
        assert_eq!(new_page.evaluate(OPEN).unwrap(), opened("B"));
        let (_sw_ctx, sw_page) = page_at(&driver, &url);
        // Keep the new logical ID and the registration tag while changing the bytes.
        let forged = if integrity {
            let mut js = fs::read_to_string(store.join(&new)).unwrap();
            js.push_str("\nglobalThis.poisoned=true;");
            fs::write(store.join("forged.js"), js).unwrap();
            "forged.js"
        } else {
            &old
        };
        write(
            &store,
            "sw.js",
            &format!(
                r#"
            self.addEventListener('install',e=>e.waitUntil(self.skipWaiting()));
            self.addEventListener('activate',e=>e.waitUntil(self.clients.claim()));
            self.addEventListener('fetch',e=>{{
              if(new URL(e.request.url).pathname==='/{new}')e.respondWith(fetch('/{forged}'));
            }});"#
            ),
        );
        assert_eq!(sw_page.evaluate_with_timeout(r#"(async()=>{
            await navigator.serviceWorker.register('/sw.js');
            await navigator.serviceWorker.ready;
            if(!navigator.serviceWorker.controller)await new Promise(r=>navigator.serviceWorker.addEventListener('controllerchange',r,{once:true}));
            return !!navigator.serviceWorker.controller;
        })()"#,Some(6000)).unwrap(),json!(true));
        let err = failure(&sw_page);
        assert_eq!(
            &err.as_array().unwrap()[2..8],
            json!([false, null, false, "", "unsaved", true])
                .as_array()
                .unwrap(),
            "{err}"
        );
        assert_eq!(sw_page.evaluate("!!window.poisoned").unwrap(), json!(false));
        assert!(host.requests().iter().any(|p| p.ends_with(forged)));
        if !integrity {
            assert_eq!(err[0], "registration");
        } else {
            assert!(err[0] == "content" || err[0] == "unknown", "{err}");
        }
        assert_eq!(publish(root, "/", policy, "A", 0)["entry"], a["entry"]);
        deploy(root, &store);
        let (_rollback_ctx, rollback) = page_at(&driver, &url);
        assert_eq!(rollback.evaluate(OPEN).unwrap(), opened("A"));
        assert_eq!(
            new_page
                .evaluate("demo.dialog().then(m=>m.later()).then(m=>m.value)")
                .unwrap(),
            "later"
        );
        assert_eq!(new_page.evaluate(OPEN).unwrap(), opened("B"));
        assert_eq!(
            old_page
                .evaluate("document.querySelector('input').value")
                .unwrap(),
            "unsaved"
        );
    }
}

#[test]
#[ignore = "requires an installed system Chromium browser"]
fn p2_runtime_upgrade_preserves_legacy_urls_and_checks_boot_contract() {
    let driver = browser();
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let dist = root.join("dist");
    let manifest = publish(root, "/", BrowserDelivery::default(), "A", 0);
    let runtime = manifest["runtime"].as_str().unwrap();
    let entry = manifest["entry"].as_str().unwrap();
    let script = fs::read_to_string(dist.join(runtime)).unwrap();
    let entry_code = fs::read_to_string(dist.join(entry)).unwrap();
    let html = fs::read_to_string(dist.join("index.html")).unwrap();
    // Model retained P1 v2 resources, followed by a runtime-only deployment.
    let file = file(root, "dialog.", ".js");
    let payload = fs::read_to_string(dist.join(&file)).unwrap();
    let legacy = payload.replace("}, [\"slots\"]);", "});");
    assert_ne!(legacy, payload);
    let legacy_url = "legacy-dialog.js";
    write(&dist, legacy_url, &legacy);
    let host = Host::start(&dist);
    let url = format!("{}/", host.origin);
    for revision in [1, 2] {
        let next = format!("runtime-v{revision}.js");
        let next_entry = format!("entry-v{revision}.js");
        write(
            &dist,
            &next,
            &script.replace(
                "__wake_start__(1,2,",
                &format!("__wake_start__({revision},2,"),
            ),
        );
        write(
            &dist,
            &next_entry,
            &entry_code
                .replace(runtime, &next)
                .replace(&file, legacy_url),
        );
        write(
            &dist,
            "index.html",
            &html.replace(entry, &next_entry).replace(runtime, &next),
        );
        let (_ctx, page) = page_at(&driver, &url);
        assert_eq!(page.evaluate(OPEN).unwrap(), opened("A"));
        assert_eq!(fs::read_to_string(dist.join(legacy_url)).unwrap(), legacy);
    }
    assert_eq!(
        host.requests()
            .iter()
            .filter(|url| url.ends_with(legacy_url))
            .count(),
        2
    );
    for (wrong, actual) in [
        ("__wake_start__(3,9,[\"slots\",\"layers\"]", 9),
        ("__wake_start__(3,2,[]", 2),
    ] {
        write(
            &dist,
            "bad.js",
            &script.replace("__wake_start__(1,2,[\"slots\",\"layers\"]", wrong),
        );
        write(
            &dist,
            "bad-entry.js",
            &entry_code.replace(runtime, "bad.js"),
        );
        write(
            &dist,
            "index.html",
            r#"<!doctype html><script>
            window.addEventListener('wakeerror',e=>window.failure=[e.detail.stage,e.detail.expectedProtocol,e.detail.actualProtocol,e.detail.retryable]);
            </script><script src="/bad-entry.js"></script>"#,
        );
        let ctx = driver.create_context().unwrap();
        let page = ctx.new_page("about:blank").unwrap();
        page.navigate(&url).unwrap();
        page.wait_until_loaded(&url, WAIT).unwrap();
        assert_eq!(
            page.evaluate("[window.failure,!!window.demo]").unwrap(),
            json!([["protocol", 2, actual, false], false])
        );
    }
}

#[test]
#[ignore = "requires an installed system Chromium browser"]
fn p2_invalid_html_digest_and_replaced_runtime_cannot_boot() {
    let driver = browser();
    for damage_entry in [true, false] {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let dist = root.join("dist");
        let manifest = publish(root, "/", secure(), "A", 0);
        let host = Host::start(&dist);
        let entry = manifest["entry"].as_str().unwrap();
        let runtime = manifest["runtime"].as_str().unwrap();
        let mut html = fs::read_to_string(dist.join("index.html")).unwrap();
        if damage_entry {
            let marker = format!("src=\"/{entry}\" integrity=\"sha256-");
            let start = html.find(&marker).unwrap() + marker.len();
            let end = start + html[start..].find('"').unwrap();
            html.replace_range(start..end, "AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA=");
        } else {
            write(&dist, runtime, "globalThis.poisoned=true;");
        }
        write(&dist,"index.html",&html.replace("<head>","<head><script>addEventListener('wakeerror',e=>window.bootFailure=e.detail.resource)</script>"));
        let context = driver.create_context().unwrap();
        let page = context.new_page("about:blank").unwrap();
        let url = format!("{}/", host.origin);
        page.navigate(&url).unwrap();
        page.wait_until_loaded(&url, WAIT).unwrap();
        assert_eq!(
            page.evaluate("[!!window.demo,!!window.poisoned,!!window.bootFailure]")
                .unwrap(),
            json!([false, false, true])
        );
        assert_eq!(
            host.requests()
                .iter()
                .filter(|p| p.ends_with(runtime))
                .count(),
            1
        );
    }
}

#[test]
#[ignore = "requires an installed system Chromium browser"]
fn entry_retry_preserves_csp_and_integrity() {
    let driver = browser();
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let manifest = publish(root, "/", secure(), "A", 0);
    let entry = manifest["entry"].as_str().unwrap();
    let host = Host::start(&root.join("dist"));
    let nonce = "cnNwLWZpcnN0";
    {
        let mut state = host.state.lock().unwrap();
        state.nonce = nonce.to_owned();
        state.fail_once.insert(entry.to_owned());
    }
    let (_ctx, page) = page_at(&driver, &format!("{}/", host.origin));
    assert_eq!(
        host.requests()
            .iter()
            .filter(|p| p.ends_with(entry))
            .count(),
        2
    );
    let scripts = page
        .evaluate("Array.from(document.scripts, n => [n.nonce, n.crossOrigin, !!n.integrity])")
        .unwrap();
    assert_eq!(scripts, json!([[nonce, "use-credentials", true]]));
}
