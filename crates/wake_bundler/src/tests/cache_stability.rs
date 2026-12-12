//! ADR 0094. Compare deployed bytes and the values reached through real generated requests.
mod packing;

use super::{Arc, BuildOutput, IncrementalBundler, MemoryFileSystem, Path, decode_mappings};
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    io::Write,
    process::{Command, Stdio},
};

fn compiler(fs: Arc<MemoryFileSystem>, root: &str, threads: usize) -> IncrementalBundler {
    let mut b = IncrementalBundler::new(fs);
    b.set_project_root(root)
        .set_test_thread_count(threads)
        .enable_code_splitting()
        .enable_minify()
        .enable_tree_shaking()
        .enable_dead_module_elimination()
        .enable_css_extraction()
        .set_asset_inline_limit(0);
    b.enable_isolated_chunks();
    b.enable_load_cache();
    b
}

fn build(b: &mut IncrementalBundler, root: &str) -> BuildOutput {
    let out = b.build(&Path::new(root).join("entry.js"));
    assert!(!out.has_errors(), "{:?}", out.diagnostics);
    out
}

fn files(out: &BuildOutput) -> BTreeMap<String, Vec<u8>> {
    let mut result = BTreeMap::new();
    for c in &out.chunks {
        result.insert(c.file_name.clone(), c.code.as_bytes().to_vec());
        if let Some(map) = &c.source_map {
            result.insert(format!("{}.map", c.file_name), map.as_bytes().to_vec());
        }
    }
    for asset in &out.assets {
        result.insert(asset.file_name.clone(), asset.bytes.clone());
    }
    result
}

fn compare(left: &BuildOutput, right: &BuildOutput) {
    let a = files(left);
    let b = files(right);
    assert_eq!(a.keys().collect::<Vec<_>>(), b.keys().collect::<Vec<_>>());
    for (name, bytes) in a {
        assert!(b[&name] == bytes, "bytes differ for {name}");
    }
}

fn execute(out: &BuildOutput) -> Value {
    let scripts = out
        .chunks
        .iter()
        .map(|c| (&c.file_name, &c.code))
        .map(|(file, code)| (file, code.as_str()))
        .chain(
            out.assets
                .iter()
                .filter(|a| a.file_name.ends_with(".js"))
                .map(|a| (&a.file_name, std::str::from_utf8(&a.bytes).unwrap())),
        )
        .collect::<BTreeMap<_, _>>();
    let mut child = Command::new("node")
        .arg("-e")
        .arg(
            r#"
        const [files, entry] = JSON.parse(require("fs").readFileSync(0, "utf8"));
        const run = name => require("vm").runInThisContext(files[name]);
        globalThis.document = {
          createElement: () => ({}),
          head: { appendChild(node) {
            if (node.src) {
              document.currentScript = node;
              try { run(node.src.slice(1)); } finally { document.currentScript = null; }
            }
            node.onload();
          }}
        };
        run(entry);
        Promise.resolve(globalThis.result).then(v => process.stdout.write(JSON.stringify(v)));
    "#,
        )
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(
            json!([scripts, out.entry().file_name])
                .to_string()
                .as_bytes(),
        )
        .unwrap();
    let result = child.wait_with_output().unwrap();
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    serde_json::from_slice(&result.stdout).unwrap()
}

fn package(fs: &MemoryFileSystem, parent: &str, name: &str, version: &str, source: &str) {
    let base = format!("{parent}/node_modules/{name}");
    fs.insert(
        format!("{base}/package.json"),
        json!({"name":name,"version":version,"main":"index.js","dependencies":{"leaf":"^1.0.0"}})
            .to_string(),
    );
    fs.insert(format!("{base}/index.js"), source);
}

fn graph(reverse: bool, forwarding: bool) -> Arc<MemoryFileSystem> {
    let fs = Arc::new(MemoryFileSystem::new());
    fs.insert(
        "app/entry.js",
        "globalThis.result=import('./app.js').then(m=>m.values());",
    );
    let (a, b) = (
        "import {read as left} from 'left';",
        "import {read as right} from 'right';",
    );
    fs.insert(
        "app/app.js",
        format!(
            "{} export function values(){{return [left(),right(),left()]}}",
            if reverse {
                format!("{b}{a}")
            } else {
                format!("{a}{b}")
            }
        ),
    );
    for (side, version) in [("left", "1.1.0"), ("right", "1.2.0")] {
        let base = format!("app/node_modules/{side}");
        package(&fs, "app", side, "1.0.0", "export {read} from 'common';");
        package(
            &fs,
            &base,
            "common",
            "1.0.0",
            if forwarding {
                "import {value} from 'forward'; let n=0; export function read(){return value()+':'+ ++n}"
            } else {
                "import {value} from 'leaf'; let n=0; export function read(){return value()+':'+ ++n}"
            },
        );
        if forwarding {
            package(
                &fs,
                &base,
                "forward",
                "1.0.0",
                "import {back} from './cycle.js'; export function value(){return back()} export function identity(v){return v}",
            );
            fs.insert(format!("{base}/node_modules/forward/cycle.js"), "import {identity} from './index.js'; import {value} from 'leaf'; export function back(){return identity(value())}");
        }
        package(
            &fs,
            &base,
            "leaf",
            version,
            &format!("export function value(){{return '{version}'}}"),
        );
    }
    fs
}

#[test]
fn p1_distinct_bindings_survive_order_forwarding_cycles_and_cache_restore() {
    for forwarding in [false, true] {
        for reverse in [false, true] {
            let fs = graph(reverse, forwarding);
            let cache = tempfile::tempdir().unwrap();
            let path = cache.path().join("modules.bin");
            let mut b = compiler(fs.clone(), "app", 1);
            b.enable_persistent_cache(path.clone());
            let first = build(&mut b, "app");
            assert_eq!(execute(&first), json!(["1.1.0:1", "1.2.0:1", "1.1.0:2"]));
            let previous_cache = cache.path().join("before-upgrade.bin");
            std::fs::copy(&path, &previous_cache).unwrap();
            package(
                &fs,
                "app/node_modules/left",
                "leaf",
                "1.3.0",
                "export function value(){return '1.3.0'}",
            );
            b.invalidate_paths(
                &[
                    "app/node_modules/left/node_modules/leaf/package.json".into(),
                    "app/node_modules/left/node_modules/leaf/index.js".into(),
                ],
                false,
            );
            let hot = build(&mut b, "app");
            assert_eq!(execute(&hot), json!(["1.3.0:1", "1.2.0:1", "1.3.0:2"]));
            let mut from_old = compiler(fs.clone(), "app", 3);
            from_old.enable_persistent_cache(previous_cache);
            let upgraded = build(&mut from_old, "app");
            assert!(upgraded.cached_module_count > 0);
            compare(&hot, &upgraded);
            assert_eq!(execute(&upgraded), execute(&hot));
            let mut restored = compiler(fs.clone(), "app", 4);
            restored.enable_persistent_cache(path);
            let warm = build(&mut restored, "app");
            assert!(warm.cached_module_count > 0);
            compare(&hot, &warm);
            compare(&hot, &build(&mut compiler(fs.clone(), "app", 2), "app"));
            assert_eq!(execute(&warm), execute(&hot));
        }
    }
}

#[test]
fn p1_equivalent_cycles_merge_but_same_version_different_code_does_not() {
    let fs = graph(false, true);
    package(
        &fs,
        "app/node_modules/right",
        "leaf",
        "1.1.0",
        "export function value(){return '1.1.0'}",
    );
    let mut b = compiler(fs.clone(), "app", 2);
    let same = build(&mut b, "app");
    assert_eq!(execute(&same), json!(["1.1.0:1", "1.1.0:2", "1.1.0:3"]));
    let file = "app/node_modules/right/node_modules/leaf/index.js";
    fs.insert(file, "export function value(){return 'patched'}");
    b.invalidate_paths(&[file.into()], false);
    let patched = build(&mut b, "app");
    assert_eq!(
        execute(&patched),
        json!(["1.1.0:1", "patched:1", "1.1.0:2"])
    );
    compare(&patched, &build(&mut compiler(fs, "app", 1), "app"));
}

fn routes(root: &str, extra: bool) -> Arc<MemoryFileSystem> {
    let fs = Arc::new(MemoryFileSystem::new());
    fs.insert(
        format!("{root}/entry.js"),
        "globalThis.result=import('./routes.js').then(m=>m.open());",
    );
    set_routes(&fs, root, extra);
    fs.insert(
        format!("{root}/shared.js"),
        "let n=0; export function bump(){return ++n}",
    );
    for route in ["left", "right", "first"] {
        let base = format!("{root}/{route}");
        fs.insert(format!("{base}/index.js"),if route=="first" {
            "import './style.css';export const label='first';".to_string()
        } else {
            format!("import css from './style.module.css';import {{bump}} from '../shared.js';export const label='{route}'+bump()+css.card.slice(0,0);")
        });
        fs.insert(
            format!("{base}/style.module.css"),
            format!(
                ".card{{color:{}}}",
                if route == "left" { "red" } else { "blue" }
            ),
        );
        fs.insert(format!("{base}/style.css"), "body{color:green}");
    }
    fs
}
fn set_routes(fs: &MemoryFileSystem, root: &str, extra: bool) {
    let first = if extra {
        "()=>import('./first/index.js'),"
    } else {
        ""
    };
    fs.insert(format!("{root}/routes.js"),format!("const pages=[{first}()=>import('./left/index.js'),()=>import('./right/index.js')];export async function open(){{const out=[];for(const page of pages)out.push((await page()).label);return out}}"));
}

#[test]
fn p1_same_stem_routes_rebase_insert_remove_and_change_threads() {
    let fs = routes("checkout-a", false);
    let mut b = compiler(fs.clone(), "checkout-a", 1);
    b.enable_sourcemap();
    let before = build(&mut b, "checkout-a");
    let mut other = compiler(routes("checkout-b", false), "checkout-b", 4);
    other.enable_sourcemap();
    compare(&before, &build(&mut other, "checkout-b"));
    assert_eq!(execute(&before), json!(["left1", "right2"]));
    set_routes(&fs, "checkout-a", true);
    b.invalidate_paths(&["checkout-a/routes.js".into()], false);
    let added = build(&mut b, "checkout-a");
    assert_eq!(execute(&added), json!(["first", "left1", "right2"]));
    let after = files(&added);
    for (name, bytes) in files(&before) {
        if !name.starts_with("entry.") && !name.starts_with("routes.") {
            assert!(
                after.get(&name) == Some(&bytes),
                "unrelated file changed: {name}"
            );
        }
    }
    set_routes(&fs, "checkout-a", false);
    b.invalidate_paths(&["checkout-a/routes.js".into()], false);
    compare(&before, &build(&mut b, "checkout-a"));
}

#[test]
fn p1_css_collision_and_binary_assets_use_long_independent_digests() {
    let mut names = Vec::new();
    for width in [46993, 58537] {
        let fs = Arc::new(MemoryFileSystem::new());
        fs.insert("app/entry.js", "import('./index.js');");
        fs.insert("app/index.js","import './style.css';import image from './a.png';import font from './a.woff2';globalThis.x=[image,font];");
        fs.insert("app/style.css", format!(".card{{width:{width}px}}"));
        fs.insert("app/a.png", vec![1u8; 77]);
        fs.insert("app/a.woff2", vec![2u8; 77]);
        let out = build(&mut compiler(fs, "app", 1), "app");
        names.push(
            out.assets
                .iter()
                .find(|a| a.is_css)
                .unwrap()
                .file_name
                .clone(),
        );
        assert_eq!(
            out.assets
                .iter()
                .filter(|a| !a.file_name.ends_with(".js"))
                .count(),
            3
        );
        assert!(out.browser_startup.is_some());
        for name in files(&out).keys() {
            assert!(
                name.rsplit('.').nth(1).unwrap().len() >= 32,
                "short digest: {name}"
            );
        }
    }
    assert_ne!(names[0], names[1]);
}

#[test]
fn p1_source_positions_follow_final_wrapper_and_local_reference_widths() {
    for (prefix, stable) in [
        ("// rev a\n", false),
        ("// rev a\n", true),
        ("// rev b\n", true),
    ] {
        let fs = Arc::new(MemoryFileSystem::new());
        fs.insert("app/entry.js", "import('./index.js');");
        fs.insert(
            "app/index.js",
            format!("{prefix}import {{x}} from './x.js';\nglobalThis.tracePoint = x + 1;"),
        );
        fs.insert("app/x.js", "export const x=globalThis.input;");
        let mut b = if stable {
            compiler(fs, "app", 1)
        } else {
            let mut b = IncrementalBundler::new(fs);
            b.enable_minify()
                .enable_code_splitting()
                .enable_tree_shaking()
                .enable_dead_module_elimination();
            b
        };
        let plain = build(&mut b, "app");
        b.enable_sourcemap();
        let mapped = build(&mut b, "app");
        let chunk = mapped.chunks.iter().find(|c| c.name == "index").unwrap();
        let factory = chunk
            .code
            .lines()
            .find(|line| line.contains(": function("))
            .unwrap();
        let key = factory.split(':').next().unwrap().trim_matches('"');
        assert_eq!(key.len(), if stable { 32 } else { 1 });
        assert_eq!(
            plain
                .chunks
                .iter()
                .find(|c| c.name == "index")
                .unwrap()
                .code,
            chunk.code
        );
        let map: Value = serde_json::from_str(chunk.source_map.as_ref().unwrap()).unwrap();
        let points = decode_mappings(map["mappings"].as_str().unwrap());
        assert!(
            points.iter().any(|&(line, col, source, row, column, _)| {
                let generated = chunk.code.lines().nth(line as usize).unwrap_or("");
                map["sources"][source as usize]
                    .as_str()
                    .unwrap()
                    .ends_with("index.js")
                    && row == 2
                    && column == 0
                    && generated
                        .get(col as usize..)
                        .is_some_and(|s| s.starts_with("globalThis"))
            }),
            "{map}"
        );
    }
}

#[test]
fn p3_component_leaf_upgrade_preserves_consumers_in_hot_and_restored_builds() {
    let fs = Arc::new(MemoryFileSystem::new());
    fs.insert(
        "app/entry.js",
        "globalThis.result=import('dialog').then(m=>m.show());",
    );
    package(
        &fs,
        "app",
        "dialog",
        "1.0.0",
        "import {click} from 'button';export function show(){return 'Dialog'+click()}",
    );
    package(
        &fs,
        "app",
        "button",
        "1.0.0",
        "import {spin} from 'spin';import {label} from './private.js';export function click(){return label()+spin()}",
    );
    fs.insert(
        "app/node_modules/button/private.js",
        "export function label(){ return 'ButtonA' }",
    );
    package(
        &fs,
        "app",
        "spin",
        "1.0.0",
        "import {hook} from 'hooks';export function spin(){return 'Spin'+hook()}",
    );
    package(
        &fs,
        "app",
        "hooks",
        "1.0.0",
        "export function hook(){return 'Hooks'}",
    );
    let cache = tempfile::tempdir().unwrap();
    let mut b = compiler(fs.clone(), "app", 1);
    b.enable_persistent_cache(cache.path().join("cache"));
    let a = build(&mut b, "app");
    assert_eq!(execute(&a), json!("DialogButtonASpinHooks"));
    assert_eq!(
        a.chunks.len(),
        5,
        "four independently updatable packages plus entry"
    );
    let helper = "app/node_modules/button/private.js";
    fs.insert(helper, "export function label(){ return 'ButtonB' }");
    b.invalidate_paths(&[helper.into()], false);
    let updated = build(&mut b, "app");
    assert_eq!(execute(&updated), json!("DialogButtonBSpinHooks"));
    let changed = a
        .chunks
        .iter()
        .filter(|a| {
            !updated
                .chunks
                .iter()
                .any(|b| a.file_name == b.file_name && a.code == b.code)
        })
        .collect::<Vec<_>>();
    assert_eq!(changed.len(), 2, "entry and Button only");
    assert!(
        changed
            .iter()
            .any(|c| !c.is_entry && c.code.contains("ButtonA") && c.module_ids.len() == 2)
    );
    let mut restored = compiler(fs.clone(), "app", 4);
    restored.enable_persistent_cache(cache.path().join("cache"));
    let warm = build(&mut restored, "app");
    assert!(warm.cached_module_count > 0);
    compare(&updated, &warm);
    compare(&updated, &build(&mut compiler(fs, "app", 2), "app"));
}

#[test]
fn p3_projection_cycles_are_condensed_but_lazy_subpaths_stay_lazy() {
    let fs = Arc::new(MemoryFileSystem::new());
    fs.insert(
        "app/entry.js",
        "globalThis.result=import('alpha').then(m=>m.run());",
    );
    package(
        &fs,
        "app",
        "alpha",
        "1.0.0",
        "import {b} from 'beta'; export function run(){return 'first'+b()} export const lazy=()=>import('./more.js');",
    );
    package(
        &fs,
        "app",
        "beta",
        "1.0.0",
        "import {tail} from 'alpha/tail'; import {c} from 'gamma';export function b(){return 'second'+tail+c}",
    );
    fs.insert(
        "app/node_modules/alpha/tail.js",
        "export const tail='third';",
    );
    fs.insert(
        "app/node_modules/alpha/more.js",
        "export const x='deferred';",
    );
    package(
        &fs,
        "app",
        "gamma",
        "1.0.0",
        "export const c='independent';",
    );
    let out = build(&mut compiler(fs, "app", 2), "app");
    assert_eq!(execute(&out), json!("firstsecondthirdindependent"));
    let cycle = out
        .chunks
        .iter()
        .find(|c| c.code.contains("first"))
        .unwrap();
    assert!(cycle.code.contains("second") && cycle.code.contains("third"));
    assert!(!cycle.code.contains("independent") && !cycle.code.contains("deferred"));
    assert_eq!(cycle.imports.len(), 1);
    assert_eq!(cycle.dynamic_imports.len(), 1);
    let leaf = out
        .chunks
        .iter()
        .find(|c| c.file_name == cycle.imports[0])
        .unwrap();
    assert!(leaf.code.contains("independent") && leaf.imports.is_empty());
}

#[test]
fn p5_root_usage_tracks_reexports_opaque_access_and_hot_edits() {
    let fs = Arc::new(MemoryFileSystem::new());
    fs.insert("app/entry.js","import {title} from './lib.js';globalThis.title=title();globalThis.open=()=>import('./dialog.js');");
    fs.insert(
        "app/lib.js",
        "export function title(){return 'title'}export function excel(){return 'excel'}",
    );
    fs.insert("app/bridge.js", "export {excel as save} from './lib.js'");
    let page = "app/dialog.js";
    fs.insert(
        page,
        "import {save} from './bridge.js';export const run=()=>save()",
    );
    let mut b = compiler(fs.clone(), "app", 2);
    b.set_browser_delivery(crate::BrowserDelivery {
        analyze: true,
        ..Default::default()
    });
    let read = |b: &mut IncrementalBundler| build(b, "app").browser_startup.unwrap().analysis;
    let before = read(&mut b);
    assert_eq!(before.len(), 1, "{before:?}");
    assert_eq!(before[0].module, "lib.js");
    assert_eq!(before[0].early_exports.as_deref().unwrap(), ["excel"]);
    assert_eq!(read(&mut b), before);
    fs.insert(
        page,
        "import * as lib from './lib.js';export const run=k=>lib[k]()",
    );
    b.invalidate_paths(&[page.into()], false);
    let opaque = read(&mut b);
    assert_eq!(opaque.len(), 1);
    assert!(opaque[0].early_exports.is_none() && opaque[0].early_bytes.is_none());
    assert!(
        opaque[0]
            .uses
            .iter()
            .any(|u| !u.startup && u.exports.is_none())
    );
    fs.insert(
        page,
        "import {title} from './lib.js';export const run=()=>title()",
    );
    b.invalidate_paths(&[page.into()], false);
    assert!(read(&mut b).is_empty());
}
