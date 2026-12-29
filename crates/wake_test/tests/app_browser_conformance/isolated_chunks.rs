//! ADR 0094 P0. Exercise the product's virtual entry, optimizer and final emitted bytes.
use super::{BuildOptions, CancellationToken, Path, ProjectOptions, build, fs, write};
use std::collections::BTreeMap;

type Scripts = BTreeMap<String, (String, Vec<u8>)>;

pub(super) fn build_project(root: &Path) -> Vec<String> {
    write(
        root,
        "wake.config.toml",
        "[html]\nentry = \"src/index.js\"\n",
    );
    let result = build(
        BuildOptions {
            project: ProjectOptions {
                cwd: Some(root.to_owned()),
                config_path: None,
            },
            outdir: Some("dist".into()),
            ..BuildOptions::default()
        },
        &CancellationToken::default(),
    )
    .unwrap();
    assert!(result.success, "{:?}", result.diagnostics);
    result.files.into_iter().map(|f| f.path).collect()
}

fn compile(root: &Path) -> Scripts {
    let mut files = Scripts::new();
    let dist = root.join("dist");
    for url in build_project(root) {
        let name = url.rsplit('/').next().unwrap().to_owned();
        if name.ends_with(".js") && name != "wake-sw.js" {
            // Multiple shared groups may have the same stem. The complete URL
            // distinguishes them without a build-order suffix.
            let stem = name.split('.').next().unwrap();
            let key = if files.contains_key(stem) {
                name.clone()
            } else {
                stem.to_owned()
            };
            let bytes = fs::read(dist.join(&url)).unwrap();
            assert!(files.insert(key, (url, bytes)).is_none());
        }
    }
    files
}

fn orders(root: &Path, label: &str) -> Scripts {
    write(
        root,
        "src/index.js",
        r#"
        globalThis.onBoot({
            orders: () => import('./orders.js'),
            reports: () => import('./reports.js')
        });
    "#,
    );
    write(
        root,
        "src/orders.js",
        &format!(
            "import {{bump}} from './shared.js'; export function show(){{return '{label}' + bump()}}"
        ),
    );
    write(
        root,
        "src/reports.js",
        "import {bump} from './shared.js'; export function show(){return 'Reports' + bump()}",
    );
    write(
        root,
        "src/shared.js",
        "let count = 0; export function bump(){return ++count;}",
    );
    compile(root)
}

#[cfg(feature = "experimental-isolated-chunks")]
pub(super) fn gzip(bytes: &[u8]) -> usize {
    use std::io::Write;
    use std::process::{Command, Stdio};
    let mut child = Command::new("node")
        .args(["-e", "process.stdout.write(String(require('node:zlib').gzipSync(require('node:fs').readFileSync(0),{level:9}).length))"])
        .stdin(Stdio::piped()).stdout(Stdio::piped()).spawn().unwrap();
    child.stdin.take().unwrap().write_all(bytes).unwrap();
    let result = child.wait_with_output().unwrap();
    assert!(result.status.success());
    String::from_utf8(result.stdout).unwrap().parse().unwrap()
}

#[cfg(feature = "experimental-isolated-chunks")]
#[test]
fn p2_runtime_and_startup_inventory() {
    let fixture = tempfile::tempdir().unwrap();
    let root = fixture.path();
    let a = orders(root, "Order A");
    let b = orders(root, "Order B");
    let size = gzip(&a["entry"].1);
    eprintln!("P0 fixture entry gzip-9 {size} bytes");
    assert!(a.contains_key("runtime"), "missing standalone runtime");
    assert!(
        size < 2826,
        "P0 fixture with the embedded loader was 2826 B"
    );
    assert_eq!(a["runtime"], b["runtime"]);
    let html = fs::read_to_string(root.join("dist/index.html")).unwrap();
    let manifest: serde_json::Value =
        serde_json::from_slice(&fs::read(root.join("dist/manifest.json")).unwrap()).unwrap();
    assert_eq!(manifest["runtime"], b["runtime"].0);
    for key in ["index", "runtime"] {
        assert!(html.contains(&b[key].0), "{key} was not preloaded");
    }
    for key in ["orders", "reports", "shared"] {
        assert!(!html.contains(&b[key].0), "prefetched {key}");
    }
    let entry = std::str::from_utf8(&a["entry"].1).unwrap();
    assert!(!entry.contains("function createChunkRuntime"));
    assert!(!entry.contains("manifest.json"));
    assert!(entry.contains(&a["runtime"].0));
}

#[test]
fn p0_five_scripts_change_only_order_copy() {
    let fixture = tempfile::tempdir().unwrap();
    let root = fixture.path();
    let a = orders(root, "Order A");
    let mut keys = vec!["entry", "index", "orders", "reports", "shared"];
    if cfg!(feature = "experimental-isolated-chunks") {
        keys.insert(4, "runtime");
    }
    assert_eq!(a.keys().map(String::as_str).collect::<Vec<_>>(), keys);
    assert_eq!(a, compile(root), "identical rebuild");
    let b = orders(root, "Order B");
    assert!(a.keys().eq(b.keys()));
    let mut changed = Vec::new();
    for (name, (url, bytes)) in &a {
        let (next_url, next_bytes) = &b[name];
        eprintln!(
            "{url} -> {next_url}, identical bytes: {}",
            bytes == next_bytes
        );
        if cfg!(feature = "experimental-isolated-chunks") {
            assert_eq!(url == next_url, bytes == next_bytes, "{name}");
        } else {
            assert_eq!(url, next_url);
        }
        if bytes != next_bytes {
            changed.push(name.as_str());
        }
    }
    if cfg!(feature = "experimental-isolated-chunks") {
        assert_eq!(changed, ["entry", "orders"]);
    } else {
        // Record the reference costs without making the legacy invalidation a requirement.
        eprintln!("default runtime changed {} scripts", changed.len());
        assert!(changed.contains(&"orders"));
    }
}

#[cfg(feature = "experimental-isolated-chunks")]
mod chromium {
    use super::*;
    use crate::{ScanStaticServer, browser, json};

    fn check(root: &Path, scripts: &Scripts, other: Option<&Scripts>, test: &str) {
        let dist = root.join("dist");
        // Keep both deployments at the same origin, sharing unchanged URLs.
        if let Some(old) = other {
            for (url, bytes) in old.values() {
                if dist.join(url).exists() {
                    assert_eq!(fs::read(dist.join(url)).unwrap(), *bytes);
                } else {
                    fs::write(dist.join(url), bytes).unwrap();
                }
            }
        }
        write(
            &dist,
            "index.html",
            "<!doctype html><title>isolated chunks</title>",
        );
        let server = ScanStaticServer::start(dist);
        let driver = browser();
        eprintln!("ADR 0094 {test}: {:?}", driver.installation);
        let context = driver.create_context().unwrap();
        let page = context.new_page("about:blank").unwrap();
        let url = format!("{}/", server.origin);
        page.navigate(&url).unwrap();
        page.wait_until_loaded(&url, crate::WAIT).unwrap();
        let config = json!({
            "entry": scripts["entry"].0,
            "oldEntry": other.map(|old| &old["entry"].0),
            "oldOrders": other.and_then(|old|old.get("orders")).map(|(name,_)|name),
        });
        let harness = include_str!("isolated_chunks.js");
        let result = page
            .evaluate_with_timeout(&format!("({harness})({config}, '{test}')"), Some(20000))
            .unwrap();
        assert_eq!(result, json!("ok"), "{test}: {result}");
    }

    #[test]
    #[ignore = "requires an installed system Chromium browser"]
    fn p1_cross_version_same_stem_routes_and_nested_package_bindings() {
        let fixture = tempfile::tempdir().unwrap();
        let root = fixture.path();
        let release = |left: &str, extra: bool| {
            let added = if extra {
                "first:()=>import('./first/index.js'),"
            } else {
                ""
            };
            write(
                root,
                "src/index.js",
                &format!(
                    "globalThis.onBoot({{{added}left:()=>import('./left/index.js'),right:()=>import('./right/index.js')}});"
                ),
            );
            write(root, "src/first/index.js", "export const value='first';");
            for (side, version) in [("left", left), ("right", "1.2.0")] {
                write(
                    root,
                    &format!("src/{side}/index.js"),
                    "import {read} from 'common';export const value=read();",
                );
                let packages = format!("src/{side}/node_modules");
                write(
                    root,
                    &format!("{packages}/common/package.json"),
                    r#"{"name":"common","version":"1.0.0","main":"index.js","dependencies":{"leaf":"^1.0.0"}}"#,
                );
                write(
                    root,
                    &format!("{packages}/common/index.js"),
                    "import {v} from 'leaf';export function read(){return v}",
                );
                write(
                    root,
                    &format!("{packages}/leaf/package.json"),
                    &json!({"name":"leaf","version":version,"main":"index.js"}).to_string(),
                );
                write(
                    root,
                    &format!("{packages}/leaf/index.js"),
                    &format!("export const v='{version}';"),
                );
            }
            build_project(root);
            let dist = root.join("dist");
            let manifest: serde_json::Value =
                serde_json::from_slice(&fs::read(dist.join("manifest.json")).unwrap()).unwrap();
            manifest["chunks"]
                .as_array()
                .unwrap()
                .iter()
                .map(|file| {
                    let file = file.as_str().unwrap();
                    let key = if file == manifest["entry"] {
                        "entry"
                    } else {
                        file
                    };
                    (
                        key.to_owned(),
                        (file.to_owned(), fs::read(dist.join(file)).unwrap()),
                    )
                })
                .collect::<Scripts>()
        };
        let a = release("1.1.0", false);
        let upgraded = release("1.3.0", false);
        assert_eq!(
            a.len(),
            8,
            "entry, router, two routes, two Common and two Leaf instances"
        );
        assert_eq!(upgraded.len(), a.len());
        for (scripts, version) in [(&a, "1.1.0"), (&upgraded, "1.3.0")] {
            assert!(scripts.iter().any(|(key, (_, bytes))| key != "entry"
                && String::from_utf8_lossy(bytes).contains(version)));
        }
        assert_eq!(
            a.iter()
                .filter(|(key, file)| upgraded.get(*key) == Some(*file))
                .count(),
            a.len() - 2,
            "only the entry and Left's leaf may change"
        );
        let b = release("1.3.0", true);
        assert_eq!(
            upgraded
                .iter()
                .filter(|(key, file)| b.get(*key) == Some(*file))
                .count(),
            upgraded.len() - 2,
            "inserting a route must preserve both previous routes and every package"
        );
        let unchanged = a
            .iter()
            .filter(|(key, file)| b.get(*key) == Some(*file))
            .count();
        assert_eq!(
            unchanged,
            a.len() - 3,
            "only entry, router and Left's leaf change"
        );
        check(root, &b, Some(&a), "bindings");
    }

    #[test]
    #[ignore = "requires an installed system Chromium browser"]
    fn p0_concurrent_versions_and_atomic_registration() {
        let fixture = tempfile::tempdir().unwrap();
        let root = fixture.path();
        let a = orders(root, "Order A");
        let b = orders(root, "Order B");
        check(root, &b, Some(&a), "registration");
    }

    #[test]
    #[ignore = "requires an installed system Chromium browser"]
    fn p0_coalesced_resource_failures_and_bounded_retries() {
        let fixture = tempfile::tempdir().unwrap();
        let root = fixture.path();
        orders(root, "Order A");
        write(
            root,
            "src/orders.js",
            "import './orders.css'; import {bump} from './shared.js'; export function show(){return 'Order A' + bump()}",
        );
        write(root, "src/orders.css", "body { color: rgb(1, 2, 3); }");
        check(root, &compile(root), None, "resources");
    }

    #[test]
    #[ignore = "requires an installed system Chromium browser"]
    fn p0_evaluation_errors_and_commonjs_cycles() {
        let fixture = tempfile::tempdir().unwrap();
        let root = fixture.path();
        write(
            root,
            "src/index.js",
            r#"
            globalThis.onBoot({
                sync: () => import('./sync.js'),
                async: () => import('./async.js'),
                parent: () => import('./parent.js'),
                asyncParent: () => import('./async-parent.js'),
                direct: () => require('./retry.cjs'),
                cycle: () => require('./a.cjs'),
                outer: () => import('./outer.js'),
                sameChunk: () => import('./local.js'),
                included: () => require('./local.js')
            });
        "#,
        );
        write(
            root,
            "src/sync.js",
            "globalThis.syncCount++; throw new Error('init failed'); export const answer = 42;",
        );
        write(
            root,
            "src/async.js",
            "globalThis.asyncCount++; await Promise.reject(globalThis.failure); export const answer = 42;",
        );
        write(
            root,
            "src/parent.js",
            "import './sync.js'; globalThis.parentRan = true;",
        );
        write(
            root,
            "src/async-parent.js",
            "import './async.js'; globalThis.parentRan = true;",
        );
        write(
            root,
            "src/local.js",
            "globalThis.localCount++; throw undefined; export const x = 0;",
        );
        write(
            root,
            "src/retry.cjs",
            "if (++globalThis.cjsCount === 1) throw globalThis.failure; module.exports = 42;",
        );
        write(
            root,
            "src/outer.js",
            "import './retry.cjs'; globalThis.parentRan = true;",
        );
        write(
            root,
            "src/a.cjs",
            "exports.a = 7; exports.seen = require('./b.cjs').seen;",
        );
        write(root, "src/b.cjs", "exports.seen = require('./a.cjs').a;");
        check(root, &compile(root), None, "evaluation");
    }
}
