use super::*;

// Dynamic imports of a synchronously failing factory must reject with the
// very first exception, including falsy values. A direct CommonJS require
// still retries after failure. Neither path exposes bookkeeping on exports.
#[test]
fn sync_dynamic_failure_is_cached_across_imports_but_require_can_retry() {
    if !node_available() {
        return;
    }
    for (split, minify) in [(false, false), (false, true), (true, false), (true, true)] {
        let fs = MemoryFileSystem::from_files([
            (
                "index.js",
                r#"
              export function load(){return import('./a.js')}
              export function nested(){return import('./parent.js')}
              export function falsy(){return import('./empty.js')}
              export function retry(){return require('./retry.cjs')}
            "#,
            ),
            ("a.js", "globalThis.runs++;throw globalThis.failure;"),
            (
                "parent.js",
                "import './a.js'; globalThis.impossible = true;",
            ),
            ("empty.js", "globalThis.emptyRuns++;throw undefined;"),
            (
                "retry.cjs",
                "if(++globalThis.tries===1)throw globalThis.failure;module.exports=42;",
            ),
        ]);
        let mut bundler = IncrementalBundler::new(Arc::new(fs));
        if split {
            bundler.enable_code_splitting();
        }
        if minify {
            bundler.enable_minify();
        }
        let out = bundler.build(Path::new("index.js"));
        assert!(!out.has_errors(), "{:?}", out.diagnostics);
        assert_eq!(out.chunks.len() > 1, split);
        let dir = tempfile::tempdir().unwrap();
        let entry = write_chunks(&out, dir.path());
        let result = std::process::Command::new("node")
            .arg("-e")
            .arg(
                r#"
                const a = require('node:assert/strict');
                const app = require(process.argv[1]);
                globalThis.runs = globalThis.emptyRuns = globalThis.tries = 0;
                globalThis.failure = {};
                (async () => {
                    for (const load of [app.load, app.load, app.nested, app.nested]) {
                        await a.rejects(load(), e => e === globalThis.failure);
                    }
                    for (let i = 0; i < 2; i++) await a.rejects(app.falsy(), e => e === undefined);
                    a.equal(globalThis.runs, 1);
                    a.equal(globalThis.emptyRuns, 1);
                    a.equal(globalThis.impossible, undefined);
                    a.throws(app.retry, e => e === globalThis.failure);
                    a.equal(app.retry(), 42);
                    a.equal(globalThis.tries, 2);
                    process.stdout.write('ok');
                })().catch(e => { console.error(e); process.exitCode = 1; });
            "#,
            )
            .arg(&entry)
            .output()
            .unwrap();
        assert!(
            result.status.success() && result.stdout == b"ok",
            "split={split} minify={minify}: {}\n{}",
            String::from_utf8_lossy(&result.stderr),
            out.bundle
        );
    }
}

#[test]
fn readable_bundle_reuses_live_getters_without_snapshotting_values() {
    for split in [false, true] {
        let fs = MemoryFileSystem::from_files([
            (
                "src/index.js",
                "import {a,b,c,d,inc} from './dep.js'; export {a,b,c,d,inc}",
            ),
            (
                "src/dep.js",
                "export let a=0; export const b=1,c=2,d=3; export function inc(){a++}",
            ),
        ]);
        let mut bundler = IncrementalBundler::new(Arc::new(fs));
        bundler.enable_tree_shaking();
        if split {
            bundler.enable_code_splitting();
        }
        let out = bundler.build(Path::new("src/index.js"));
        assert!(!out.has_errors(), "{:?}", out.diagnostics);
        assert!(out.bundle.contains("__wake_require__.d(exports, \"a\""));
        if node_available() {
            let dir = tempfile::tempdir().unwrap();
            let path = dir.path().join("entry.cjs");
            std::fs::write(&path, &out.bundle).unwrap();
            let result = std::process::Command::new("node")
                .arg("-e")
                .arg(r#"const m=require(process.argv[1]), desc=Object.getOwnPropertyDescriptor(m,"a");
                    if (!desc.enumerable || desc.get.name!=="get" || m.a!==0) throw Error("descriptor");
                    m.inc(); if(m.a!==1 || m.b+m.c+m.d!==6) throw Error("live binding");"#)
                .arg(path)
                .output().unwrap();
            assert!(
                result.status.success(),
                "{}",
                String::from_utf8_lossy(&result.stderr)
            );
        }
    }
}

#[test]
fn code_splitting_emits_async_chunk() {
    let mut b = IncrementalBundler::new(Arc::new(split_fixture()));
    b.enable_code_splitting();
    let out = b.build(Path::new("src/index.js"));
    assert!(!out.has_errors(), "{:?}", out.diagnostics);
    assert_eq!(out.chunks.len(), 2, "entry + async");
    assert!(!out.bundle.contains("loadFederatedAsset"));
    assert!(!out.bundle.contains("wake.federation.asset-contexts"));
    assert!(out.entry().is_entry && out.entry().chunk_id == 0);
    assert!(
        out.bundle.contains("__wake_require__.import("),
        "entry 应发出懒加载:\n{}",
        out.bundle
    );
    assert!(out.bundle.contains("__wake__.f = "), "{}", out.bundle);
    assert!(
        !out.bundle
            .contains("__wake_require__.objectDefineProperty(exports, \"value\""),
        "lazy 不应在 entry chunk:\n{}",
        out.bundle
    );
    let async_chunk = out.chunks.iter().find(|c| !c.is_entry).unwrap();
    assert!(async_chunk.code.contains("__wake__.register("));
    assert!(
        async_chunk
            .code
            .contains("__wake_require__.objectDefineProperty(exports, \"value\"")
    );
    assert!(
        !async_chunk.code.contains(".js"),
        "async chunk 体不应含文件名:\n{}",
        async_chunk.code
    );
    assert!(
        out.bundle.contains(&async_chunk.file_name),
        "entry.f 应含 async 文件名 {}",
        async_chunk.file_name
    );
}

#[test]
fn code_splitting_second_build_cached() {
    let mut b = IncrementalBundler::new(Arc::new(split_fixture()));
    b.enable_code_splitting();
    let _ = b.build(Path::new("src/index.js"));
    let after_first = b.task_exec_count();
    assert_eq!(after_first, 6, "2 parse + 2 optimize + 2 body");
    let _ = b.build(Path::new("src/index.js"));
    assert_eq!(
        b.task_exec_count(),
        after_first,
        "分割不应破坏增量缓存（第二遍全命中）"
    );
}

#[test]
fn code_splitting_lazy_loads_in_node() {
    if !node_available() {
        eprintln!("node 不可用，跳过代码分割 e2e");
        return;
    }
    let mut b = IncrementalBundler::new(Arc::new(split_fixture()));
    b.enable_code_splitting();
    let out = b.build(Path::new("src/index.js"));
    assert!(!out.has_errors(), "{:?}", out.diagnostics);

    let dir = std::env::temp_dir().join("wake_split_basic_e2e");
    let _ = std::fs::remove_dir_all(&dir);
    let entry = write_chunks(&out, &dir);

    let script = format!(
        "const app = require({:?});\n\
         if (app.eager !== 1) {{ console.error('eager=', app.eager); process.exit(4); }}\n\
         app.load().then(function(v) {{ if (v !== 42) {{ console.error('v=', v); process.exit(2); }} process.stdout.write('OK'); }})\n\
                   .catch(function(e) {{ console.error(e); process.exit(3); }});",
        entry.to_string_lossy()
    );
    let output = std::process::Command::new("node")
        .arg("-e")
        .arg(&script)
        .output()
        .unwrap();
    assert!(
        output.status.success() && output.stdout == b"OK",
        "node 执行失败 status={:?} stderr={}\n--- entry ---\n{}",
        output.status.code(),
        String::from_utf8_lossy(&output.stderr),
        out.bundle
    );
}

#[test]
fn minified_split_default_values_use_independent_getters() {
    let fs = MemoryFileSystem::from_files([
        (
            "src/index.js",
            "export function load(){return Promise.all([import('./zero.js'), import('./missing.js')])}",
        ),
        ("src/zero.js", "export default 0"),
        ("src/missing.js", "export default void 0"),
    ]);
    let mut bundler = IncrementalBundler::new(Arc::new(fs));
    bundler.enable_minify().enable_code_splitting();
    let out = bundler.build(Path::new("src/index.js"));
    assert!(!out.has_errors(), "{:?}", out.diagnostics);
    assert_eq!(out.chunks.len(), 3);
    if !node_available() {
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let entry = write_chunks(&out, dir.path());
    let output = std::process::Command::new("node")
        .arg("-e")
        .arg(
            r#"require(process.argv[1]).load().then(([a,b])=>{
            const getter = ns => Object.getOwnPropertyDescriptor(ns, "default").get;
            const x = getter(a), y = getter(b);
            if(x===y || x()!==0 || y()!==undefined || x.name!=="get" || y.name!=="get")
                throw new Error("wrong default export descriptor");
            process.stdout.write("OK");
        })"#,
        )
        .arg(entry)
        .output()
        .unwrap();
    assert!(
        output.status.success() && output.stdout == b"OK",
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
}

#[test]
fn minified_code_splitting_uses_esm_marker_for_complete_cjs_interop() {
    if !node_available() {
        eprintln!("node 不可用，跳过 minified code-splitting interop e2e");
        return;
    }
    let fs = MemoryFileSystem::from_files([
        (
            "src/index.js",
            "import staticDefault from './static-default.js';\n\
             import * as namespace from './namespace-default.js';\n\
             import cjsDefault from './legacy.cjs';\n\
             import * as cjsNamespace from './legacy.cjs';\n\
             import cjsWithDefaultField from './default-field.cjs';\n\
             export const eager = staticDefault() + namespace.default() + cjsDefault() + cjsNamespace.default() + cjsWithDefaultField.default();\n\
             export const cjsNamed = cjsNamespace.named + ':' + cjsWithDefaultField.named;\n\
             export const cjsDefaultStayedObject = typeof cjsWithDefaultField === 'object';\n\
             export async function load() { const esm = await import('./dynamic-default.js'); const cjs = await import('./dynamic-legacy.cjs'); return [esm.default(), cjs.default(), cjs.named]; }",
        ),
        (
            "src/static-default.js",
            "export default function staticDefault() { return 1; }",
        ),
        (
            "src/namespace-default.js",
            "export default function namespaceDefault() { return 2; } export const named = 'kept';",
        ),
        (
            "src/legacy.cjs",
            "module.exports = function legacyDefault() { return 3; }; module.exports.named = 'legacy';",
        ),
        (
            "src/default-field.cjs",
            "module.exports = { default: function nestedDefault() { return 5; }, named: 'field' };",
        ),
        (
            "src/dynamic-default.js",
            "export default function dynamicDefault() { return 4; } export const named = 'dynamic';",
        ),
        (
            "src/dynamic-legacy.cjs",
            "module.exports = function dynamicLegacy() { return 6; }; module.exports.named = 'dynamic-cjs';",
        ),
    ]);
    let fs = Arc::new(fs);
    let unique = format!(
        "wake_split_interop_{}_{}.bin",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos(),
    );
    let cache_path = std::env::temp_dir().join(unique);
    let _ = std::fs::remove_file(&cache_path);

    // 先写入单包 minify（无 ESM marker）的模块体缓存。随后分割构建必须因 marker 模式不同
    // 重新 codegen，不能把静态依赖的无 marker body 从跨进程缓存中复用。
    let mut seed = IncrementalBundler::new(fs.clone());
    seed.enable_minify()
        .enable_tree_shaking()
        .enable_persistent_cache(cache_path.clone());
    let seed_out = seed.build(Path::new("src/index.js"));
    assert!(!seed_out.has_errors(), "{:?}", seed_out.diagnostics);

    let mut bundler = IncrementalBundler::new(fs);
    bundler
        .enable_minify()
        .enable_tree_shaking()
        .enable_code_splitting()
        .enable_persistent_cache(cache_path.clone());
    let out = bundler.build(Path::new("src/index.js"));
    assert!(!out.has_errors(), "{:?}", out.diagnostics);
    assert_eq!(out.chunks.len(), 3, "entry + ESM/CJS dynamic chunks");
    assert!(
        out.bundle.contains(".__esModule?") && out.bundle.contains(".default:"),
        "default interop 必须内联按 ESM marker 分支:\n{}",
        out.bundle
    );
    assert!(
        !out.bundle.contains("__wake_interop_default"),
        "split entry 不应重新引入已删除的 default helper:\n{}",
        out.bundle
    );
    assert!(
        !out.bundle.contains("'default' in m?m.default:m"),
        "分割 runtime 不得按 default 自有键猜测模块形态:\n{}",
        out.bundle
    );
    assert!(
        out.chunks
            .iter()
            .any(|chunk| chunk.code.contains("__esModule")),
        "minified 分割构建必须为 ESM 模块保留 marker"
    );

    let dir = cache_path.with_extension("chunks");
    let _ = std::fs::remove_dir_all(&dir);
    let entry = write_chunks(&out, &dir);
    let script = format!(
        "const api = require({:?});\n\
         if (api.eager !== 14 || api.cjsNamed !== 'legacy:field' || !api.cjsDefaultStayedObject) {{ console.error('eager=', api); process.exit(2); }}\n\
         api.load().then(function(value) {{ if (JSON.stringify(value) !== '[4,6,\"dynamic-cjs\"]') {{ console.error('dynamic=', value); process.exit(3); }} process.stdout.write('OK'); }})\n\
                   .catch(function(error) {{ console.error(error); process.exit(4); }});",
        entry.to_string_lossy()
    );
    let output = std::process::Command::new("node")
        .arg("-e")
        .arg(&script)
        .output()
        .unwrap();
    assert!(
        output.status.success() && output.stdout == b"OK",
        "minified code-splitting interop 执行失败 status={:?} stderr={}\n--- entry ---\n{}",
        output.status.code(),
        String::from_utf8_lossy(&output.stderr),
        out.bundle
    );
    let _ = std::fs::remove_dir_all(&dir);
    let _ = std::fs::remove_file(cache_path);
}

/// Fixture B：入口动态 import a、b；a、b 都静态依赖 shared。
fn shared_fixture() -> MemoryFileSystem {
    MemoryFileSystem::from_files([
        (
            "src/index.js",
            "export async function loadA(){ const m = await import('./a.js'); return m.run(); }\n\
             export async function loadB(){ const m = await import('./b.js'); return m.run(); }",
        ),
        (
            "src/a.js",
            "import { bump } from './shared.js';\nexport function run(){ return 'A' + bump(); }",
        ),
        (
            "src/b.js",
            "import { bump } from './shared.js';\nexport function run(){ return 'B' + bump(); }",
        ),
        (
            "src/shared.js",
            "export let count = 0;\nexport function bump(){ count++; return count; }",
        ),
    ])
}

#[test]
fn shared_chunk_extracted() {
    let mut b = IncrementalBundler::new(Arc::new(shared_fixture()));
    b.enable_code_splitting();
    let out = b.build(Path::new("src/index.js"));
    assert!(!out.has_errors(), "{:?}", out.diagnostics);
    assert_eq!(out.chunks.len(), 4, "entry + a + b + shared");
    let n = |k: crate::ChunkKind| out.chunks.iter().filter(|c| c.kind == k).count();
    assert_eq!(n(crate::ChunkKind::Initial), 1);
    assert_eq!(n(crate::ChunkKind::Async), 2);
    assert_eq!(n(crate::ChunkKind::Shared), 1);
    let shared = out
        .chunks
        .iter()
        .find(|c| c.kind == crate::ChunkKind::Shared)
        .unwrap();
    let asyncs: Vec<_> = out
        .chunks
        .iter()
        .filter(|c| c.kind == crate::ChunkKind::Async)
        .collect();
    for a in &asyncs {
        assert!(
            a.imports.contains(&shared.file_name),
            "async chunk {} 应依赖 shared {}",
            a.name,
            shared.file_name
        );
    }
}

#[test]
fn dependent_script_download_overlaps_shared_chunk_without_early_execution() {
    if !node_available() {
        return;
    }
    let fs = shared_fixture();
    fs.insert("src/a.js","import './a.css'; import {bump} from './shared.js';export function run(){return 'A'+bump()}");
    fs.insert("src/a.css", ".a {color: red}");
    let mut b = IncrementalBundler::new(Arc::new(fs));
    b.enable_css_extraction();
    b.enable_code_splitting().set_public_path("/app/");
    let out = b.build(Path::new("src/index.js"));
    assert!(!out.has_errors(), "{:?}", out.diagnostics);
    let a = out.chunks.iter().find(|c| c.name == "a").unwrap();
    let dir = tempfile::tempdir().unwrap();
    let entry = write_chunks(&out, dir.path());
    let result = std::process::Command::new("node")
        .current_dir(dir.path())
        .arg("-e")
        .arg(r#"
const assert = require('node:assert/strict'), vm = require('node:vm'), fs = require('node:fs');
const [entry, target, shared, css] = process.argv.slice(1);
const tick = () => new Promise(r => setImmediate(r));
async function check(inHTML) {
  const nodes = [], url = '/app/' + target;
  const document = {
    createElement(tag) { return { tag, relList: {supports: k => k === 'preload'}, remove() {} }; },
    querySelectorAll(selector) { return inHTML ? [{href: selector.includes('style') ? '/app/' + css : url}] : []; },
    head: { appendChild(n) { nodes.push(n); } }
  };
  const ctx = vm.createContext({document});
  const run = file => vm.runInContext(fs.readFileSync(file, 'utf8'), ctx);
  run(entry);
  assert.equal(nodes.length, 0);
  const pending = Promise.all([ctx.__wake_entry__.loadA(), ctx.__wake_entry__.loadA()]);
  await tick();
  const hints = nodes.filter(n => n.rel === 'preload' && n.as === 'script');
  assert.deepEqual(hints.map(n => n.href), inHTML ? [] : [url], 'hint while shared script is pending');
  const styles = nodes.filter(n => n.rel === 'preload' && n.as === 'style');
  assert.deepEqual(styles.map(n => n.href), inHTML ? [] : ['/app/' + css]);
  assert.equal(nodes.some(n => n.rel === 'stylesheet'), false);
  hints[0]?.onload();
  styles[0]?.onerror();
  await tick();
  const scripts = () => nodes.filter(n => n.tag === 'script');
  assert.deepEqual(scripts().map(n => n.src), ['/app/' + shared]);
  run(shared); scripts()[0].onload();
  await tick();
  assert.equal(scripts().length, 1);
  const sheet = nodes.find(n => n.rel === 'stylesheet');
  assert.equal(sheet.href, '/app/' + css);
  sheet.onload();
  await tick();
  assert.deepEqual(scripts().map(n => n.src), ['/app/' + shared, url]);
  run(target); scripts()[1].onload();
  assert.deepEqual(await pending, ['A1', 'A2']);
}
check(false).then(() => check(true)).then(() => process.stdout.write('OK'));
"#)
        .arg(entry)
        .arg(&a.file_name)
        .arg(&a.imports[0])
        .arg(&a.styles[0])
        .output()
        .unwrap();
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    assert_eq!(result.stdout, b"OK");
}

#[test]
fn shared_chunk_singleton_in_node() {
    if !node_available() {
        eprintln!("node 不可用，跳过 shared chunk e2e");
        return;
    }
    let mut b = IncrementalBundler::new(Arc::new(shared_fixture()));
    b.enable_code_splitting();
    let out = b.build(Path::new("src/index.js"));
    assert!(!out.has_errors(), "{:?}", out.diagnostics);

    let dir = std::env::temp_dir().join("wake_split_shared_e2e");
    let _ = std::fs::remove_dir_all(&dir);
    let entry = write_chunks(&out, &dir);

    let script = format!(
        "const api = require({:?});\n\
         (async function() {{\n\
           const a = await api.loadA();\n\
           const b = await api.loadB();\n\
           if (a !== 'A1' || b !== 'B2') {{ console.error('a=', a, 'b=', b); process.exit(2); }}\n\
           process.stdout.write('OK');\n\
         }})().catch(function(e) {{ console.error(e); process.exit(3); }});",
        entry.to_string_lossy()
    );
    let output = std::process::Command::new("node")
        .arg("-e")
        .arg(&script)
        .output()
        .unwrap();
    assert!(
        output.status.success() && output.stdout == b"OK",
        "node 执行失败 status={:?} stderr={}",
        output.status.code(),
        String::from_utf8_lossy(&output.stderr),
    );
}

#[test]
fn concurrent_dynamic_import_dedup_in_node() {
    if !node_available() {
        eprintln!("node 不可用，跳过并发去重 e2e");
        return;
    }
    let fs = MemoryFileSystem::from_files([
        (
            "src/index.js",
            "export function run(){ return Promise.all([import('./lazy.js'), import('./lazy.js')]).then(function(r){ return [r[0].value, globalThis.__c]; }); }",
        ),
        (
            "src/lazy.js",
            "globalThis.__c = (globalThis.__c || 0) + 1;\nexport const value = 40;",
        ),
    ]);
    let mut b = IncrementalBundler::new(Arc::new(fs));
    b.enable_code_splitting();
    let out = b.build(Path::new("src/index.js"));
    assert!(!out.has_errors(), "{:?}", out.diagnostics);

    let dir = std::env::temp_dir().join("wake_split_dedup_e2e");
    let _ = std::fs::remove_dir_all(&dir);
    let entry = write_chunks(&out, &dir);

    let script = format!(
        "const api = require({:?});\n\
         api.run().then(function(r) {{ if (r[0] !== 40 || r[1] !== 1) {{ console.error('r=', r); process.exit(2); }} process.stdout.write('OK'); }})\n\
                  .catch(function(e) {{ console.error(e); process.exit(3); }});",
        entry.to_string_lossy()
    );
    let output = std::process::Command::new("node")
        .arg("-e")
        .arg(&script)
        .output()
        .unwrap();
    assert!(
        output.status.success() && output.stdout == b"OK",
        "node 执行失败 status={:?} stderr={}",
        output.status.code(),
        String::from_utf8_lossy(&output.stderr),
    );
}

#[test]
fn inline_import_when_target_in_entry() {
    // 目标既被静态又被动态 import → 已在 entry 闭包 → 退回单包，import() 内联。
    let fs = MemoryFileSystem::from_files([
        (
            "src/index.js",
            "import { v } from './shared.js';\n\
             export async function get(){ const m = await import('./shared.js'); return m.v + v; }",
        ),
        ("src/shared.js", "export const v = 21;"),
    ]);
    let mut b = IncrementalBundler::new(Arc::new(fs));
    b.enable_code_splitting();
    let out = b.build(Path::new("src/index.js"));
    assert!(!out.has_errors(), "{:?}", out.diagnostics);
    assert_eq!(out.chunks.len(), 1, "目标在 entry 闭包 → 单包");
    assert!(
        out.bundle
            .contains("__wake_require__.promiseResolve().then("),
        "应内联而非切 chunk:\n{}",
        out.bundle
    );
}

#[test]
fn no_dynamic_import_single_chunk() {
    // 无动态 import 开分割 → 单 chunk、bundle.js、与不开分割逐字节一致。
    let mut split = IncrementalBundler::new(Arc::new(fixture()));
    split.enable_code_splitting();
    let out_split = split.build(Path::new("src/index.js"));
    assert_eq!(out_split.chunks.len(), 1);
    assert_eq!(out_split.entry().file_name, "bundle.js");

    let mut plain = IncrementalBundler::new(Arc::new(fixture()));
    let out_plain = plain.build(Path::new("src/index.js"));
    assert_eq!(
        out_split.bundle, out_plain.bundle,
        "无动态 import 时分割应逐字节等于单包"
    );
}

#[test]
fn minified_dead_dynamic_import_does_not_leave_an_empty_async_chunk() {
    let fs = MemoryFileSystem::from_files([
        (
            "src/index.js",
            "if (false) import('./lazy.js'); export const answer = 42;",
        ),
        (
            "src/lazy.js",
            "globalThis.__dead_lazy_ran = true; export const value = 1;",
        ),
    ]);
    let mut bundler = IncrementalBundler::new(Arc::new(fs));
    bundler
        .enable_minify()
        .enable_dead_module_elimination()
        .enable_code_splitting();

    let output = bundler.build(Path::new("src/index.js"));

    assert!(!output.has_errors(), "{:?}", output.diagnostics);
    assert_eq!(
        output.module_count, 1,
        "the lazy module must be unreachable"
    );
    assert_eq!(
        output.chunks.len(),
        1,
        "a removed dynamic-import edge must not leave an empty async chunk: {:?}",
        output
            .chunks
            .iter()
            .map(|chunk| (&chunk.name, &chunk.module_ids))
            .collect::<Vec<_>>()
    );
    assert_eq!(output.entry().module_ids.len(), 1);
    assert!(
        output
            .chunks
            .iter()
            .flat_map(|chunk| chunk.module_ids.iter())
            .all(|module_id| *module_id == output.entry().module_ids[0]),
        "chunk metadata must not retain the removed lazy module id"
    );
}

#[test]
fn define_selected_dynamic_import_prunes_the_unselected_split_chunk() {
    for flag in [true, false] {
        for minify in [false, true] {
            let fs = MemoryFileSystem::from_files([
                (
                    "src/index.js",
                    "export const load=()=>FLAG?import('./live.js'):import('./dead.js');",
                ),
                ("src/live.js", "export const value='live';"),
                ("src/dead.js", "export const value='dead';"),
            ]);
            let mut bundler = IncrementalBundler::new(Arc::new(fs));
            bundler
                .set_define(vec![("FLAG".into(), flag.to_string())])
                .enable_dead_module_elimination()
                .enable_code_splitting();
            if minify {
                bundler.enable_minify();
            }
            let output = bundler.build(Path::new("src/index.js"));
            assert!(!output.has_errors(), "{:?}", output.diagnostics);
            assert_eq!(output.module_count, 2);
            assert_eq!(
                output.chunks.len(),
                2,
                "one entry and one selected async chunk"
            );
            let selected = if flag { "live" } else { "dead" };
            let unselected = if flag { "dead" } else { "live" };
            assert!(
                output
                    .chunks
                    .iter()
                    .any(|chunk| chunk.name.contains(selected)),
                "selected chunk missing: {:?}",
                output
                    .chunks
                    .iter()
                    .map(|chunk| &chunk.name)
                    .collect::<Vec<_>>()
            );
            assert!(
                output
                    .chunks
                    .iter()
                    .all(|chunk| !chunk.name.contains(unselected)),
                "unselected chunk survived: {:?}",
                output
                    .chunks
                    .iter()
                    .map(|chunk| &chunk.name)
                    .collect::<Vec<_>>()
            );
        }
    }
}

#[test]
fn retained_graph_replans_shared_module_into_the_only_live_async_chunk() {
    let fs = MemoryFileSystem::from_files([
        (
            "src/index.js",
            "export const load=()=>FLAG?import('./a.js'):import('./b.js');",
        ),
        (
            "src/a.js",
            "import {shared} from './shared.js';export default()=>shared;",
        ),
        (
            "src/b.js",
            "import {shared} from './shared.js';export default()=>shared;",
        ),
        ("src/shared.js", "export const shared=42;"),
    ]);
    let mut bundler = IncrementalBundler::new(Arc::new(fs));
    bundler
        .set_define(vec![("FLAG".into(), "true".into())])
        .enable_minify()
        .enable_dead_module_elimination()
        .enable_code_splitting();

    let output = bundler.build(Path::new("src/index.js"));

    assert!(!output.has_errors(), "{:?}", output.diagnostics);
    assert_eq!(output.module_count, 3, "entry + selected target + shared");
    assert_eq!(
        output.chunks.len(),
        2,
        "the shared module has one owner after retained-edge convergence and must be rebucketed: {:?}",
        output
            .chunks
            .iter()
            .map(|chunk| (&chunk.kind, &chunk.name, &chunk.module_ids))
            .collect::<Vec<_>>()
    );
    assert!(
        output
            .chunks
            .iter()
            .all(|chunk| chunk.kind != crate::ChunkKind::Shared),
        "a stale pre-optimization shared bucket escaped"
    );
    let async_chunk = output
        .chunks
        .iter()
        .find(|chunk| chunk.kind == crate::ChunkKind::Async)
        .expect("selected async chunk");
    assert_eq!(
        async_chunk.module_ids.len(),
        2,
        "selected target and its now-single-owner dependency belong in one async chunk"
    );
}

#[test]
fn single_chunk_content_hash_is_opt_in_and_derived_from_entry_code() {
    let mut plain = IncrementalBundler::new(Arc::new(fixture()));
    let plain_output = plain.build(Path::new("src/index.js"));
    assert_eq!(plain_output.entry().file_name, "bundle.js");

    let mut hashed = IncrementalBundler::new(Arc::new(fixture()));
    hashed.enable_single_chunk_content_hash();
    let hashed_output = hashed.build(Path::new("src/index.js"));
    let expected = format!(
        "entry.{:08x}.js",
        xxhash_rust::xxh3::xxh3_64(hashed_output.bundle.as_bytes()) as u32
    );
    assert_eq!(hashed_output.entry().file_name, expected);
    assert_eq!(hashed_output.entry().name, "entry");

    hashed.set_content_hash(false);
    let unhashed_output = hashed.build(Path::new("src/index.js"));
    assert_eq!(unhashed_output.entry().file_name, "entry.js");
}

#[test]
fn configured_entry_chunk_name_applies_to_code_split_output() {
    let fs = MemoryFileSystem::from_files([
        (
            "src/components-entry.js",
            "export const load = () => import('./route.js');",
        ),
        ("src/route.js", "export const route = 'docs';"),
    ]);
    let mut bundler = IncrementalBundler::new(Arc::new(fs));
    bundler
        .enable_code_splitting()
        .set_entry_chunk_name("entry");

    let output = bundler.build(Path::new("src/components-entry.js"));
    assert!(!output.has_errors(), "{:?}", output.diagnostics);
    assert!(output.chunks.len() > 1);
    assert_eq!(output.entry().name, "entry");
    assert!(
        output.entry().file_name.starts_with("entry.") && output.entry().file_name.ends_with(".js"),
        "{}",
        output.entry().file_name
    );
}

/// 浏览器形态 e2e 的 runner：在 vm 沙箱里跑 entry chunk（无 `process`/`require` → 走 `<script>`
/// 分支），用桩 `document` 捕获 chunk URL 并从盘上加载，最后校验 URL 前缀与懒加载结果。
const PUBLIC_PATH_RUNNER_JS: &str = r#"const fs = require("fs");
const path = require("path");
const vm = require("vm");

const PUBLIC = "/app/";
const entryFile = process.argv[2];
const requested = [];

function run(ctx, file) {
  const code = fs.readFileSync(path.join(__dirname, file), "utf8");
  vm.runInContext(code, ctx, { filename: file });
}

const document = {
  createElement: function () { return {}; },
  head: {
    appendChild: function (s) {
      requested.push(s.src);
      if (s.src.slice(0, PUBLIC.length) !== PUBLIC) {
        console.error("chunk URL 缺少 publicPath 前缀:", s.src);
        return s.onerror();
      }
      try { run(ctx, s.src.slice(PUBLIC.length)); s.onload(); }
      catch (e) { console.error(e); s.onerror(); }
    },
  },
};
// 沙箱里不放 process/require：运行时据此判定为浏览器，走 script 标签加载。
const ctx = vm.createContext({ console: console, document: document });

run(ctx, entryFile);
const app = ctx.__wake_entry__;
if (!app || app.eager !== 1) { console.error("entry exports=", app); process.exit(4); }
app.load().then(function (v) {
  if (v !== 42) { console.error("v=", v); process.exit(2); }
  if (requested.length !== 1) { console.error("requested=", requested); process.exit(5); }
  process.stdout.write("OK " + requested.join(","));
}).catch(function (e) { console.error(e); process.exit(3); });
"#;

#[test]
fn public_path_chunk_url_loads_in_browser_like_env() {
    if !node_available() {
        eprintln!("node 不可用，跳过 publicPath chunk URL e2e");
        return;
    }
    let mut b = IncrementalBundler::new(Arc::new(split_fixture()));
    b.enable_code_splitting().set_public_path("/app/");
    let out = b.build(Path::new("src/index.js"));
    assert!(!out.has_errors(), "{:?}", out.diagnostics);

    let dir = std::env::temp_dir().join("wake_split_public_path_e2e");
    let _ = std::fs::remove_dir_all(&dir);
    let entry = write_chunks(&out, &dir);
    let entry_file = entry.file_name().unwrap().to_string_lossy().into_owned();
    let runner = dir.join("run-public-path.js");
    std::fs::write(&runner, PUBLIC_PATH_RUNNER_JS).unwrap();

    let output = std::process::Command::new("node")
        .arg(&runner)
        .arg(&entry_file)
        .output()
        .unwrap();
    let stdout = String::from_utf8_lossy(&output.stdout).into_owned();
    assert!(
        output.status.success(),
        "node 执行失败 status={:?} stdout={} stderr={}",
        output.status.code(),
        stdout,
        String::from_utf8_lossy(&output.stderr),
    );

    let async_chunk = out.chunks.iter().find(|c| !c.is_entry).unwrap();
    assert_eq!(
        stdout,
        format!("OK /app/{}", async_chunk.file_name),
        "chunk 应经 `/app/` 前缀加载"
    );
}

#[test]
fn polyfill_dependencies_stay_in_the_lazy_chunk_and_follow_target_changes() {
    let fs = MemoryFileSystem::from_files([
        (
            "src/index.js",
            "export const load=()=>import('./lazy.js').then(m=>m.run())",
        ),
        (
            "src/lazy.js",
            "export function run(){return [2,1].toSorted().join(',')}",
        ),
        (
            "node_modules/@crab-dev/wake-polyfill/package.json",
            r#"{"name":"@crab-dev/wake-polyfill","exports":{"./*":"./modules/*.js"},"sideEffects":true}"#,
        ),
        (
            "node_modules/@crab-dev/wake-polyfill/modules/es.array.to-sorted.js",
            "globalThis.patchHits=(globalThis.patchHits||0)+1;Array.prototype.toSorted=function(){return this.slice().sort()}",
        ),
    ]);
    let mut b = IncrementalBundler::new(Arc::new(fs));
    b.enable_code_splitting();
    b.enable_tree_shaking();
    let target = |name, v| {
        TargetEnv::new(vec![wake_transform_ecma_env::BrowserTarget::new(name, v)])
            .with_polyfills(true)
    };
    for (name, v, expected) in [
        ("chrome", "70", true),
        ("firefox", "115", false),
        ("chrome", "70", true),
    ] {
        b.set_target_env(target(name, v));
        let out = b.build(Path::new("src/index.js"));
        assert!(!out.has_errors(), "{:?}", out.diagnostics);
        assert!(!out.entry().code.contains("patchHits"));
        assert_eq!(
            out.chunks
                .iter()
                .filter(|c| c.code.contains("patchHits"))
                .count(),
            usize::from(expected),
            "{:?}",
            out.chunks.iter().map(|c| &c.code).collect::<Vec<_>>()
        );
        if expected && node_available() {
            let dir = tempfile::tempdir().unwrap();
            let entry = write_chunks(&out, dir.path());
            let script = format!(
                r#"delete Array.prototype.toSorted;const app=require({:?});if(globalThis.patchHits||Array.prototype.toSorted)throw Error("early");Promise.all([app.load(),app.load()]).then(xs=>console.log(xs.join('|'),globalThis.patchHits))"#,
                entry.to_string_lossy()
            );
            let r = std::process::Command::new("node")
                .args(["-e", &script])
                .output()
                .unwrap();
            assert!(r.status.success(), "{}", String::from_utf8_lossy(&r.stderr));
            assert_eq!(String::from_utf8_lossy(&r.stdout).trim(), "1,2|1,2 1");
        }
    }
}

#[test]
#[ignore = "set WAKE_POLYFILL_FIXTURE to a project with @crab-dev/wake-polyfill and core-js installed"]
fn real_polyfill_runtime() {
    let root = PathBuf::from(std::env::var_os("WAKE_POLYFILL_FIXTURE").unwrap());
    for minify in [false, true] {
        let mut b = IncrementalBundler::new(Arc::new(OsFileSystem));
        b.enable_tree_shaking();
        b.enable_code_splitting();
        if minify {
            b.enable_minify();
        }
        b.set_target_env(
            TargetEnv::new(vec![wake_transform_ecma_env::BrowserTarget::new(
                "chrome", "70",
            )])
            .with_polyfills(true),
        );
        let out = b.build(&root.join("index.js"));
        assert!(!out.has_errors(), "{:?}", out.diagnostics);
        let tmp = tempfile::tempdir().unwrap();
        let entry = write_chunks(&out, tmp.path());
        let code = format!(
            r#"delete Array.prototype.toSorted;delete Object.groupBy;delete Promise.allSettled;const app=require({:?});if(Array.prototype.toSorted||Object.groupBy||Promise.allSettled)throw Error('eager');app.load().then(console.log)"#,
            entry.to_string_lossy()
        );
        let result = std::process::Command::new("node")
            .args(["-e", &code])
            .output()
            .unwrap();
        assert!(
            result.status.success(),
            "{}",
            String::from_utf8_lossy(&result.stderr)
        );
        assert_eq!(String::from_utf8_lossy(&result.stdout).trim(), "1,2:2:9");
    }
}

#[test]
fn browser_polyfills_check_native_support_before_loading() {
    let fs = MemoryFileSystem::from_files([
        ("index.js", "globalThis.result=[1].toSorted()[0]"),
        (
            "node_modules/@crab-dev/wake-polyfill/package.json",
            r#"{"name":"@crab-dev/wake-polyfill","exports":{"./*":"./modules/*.js"},"sideEffects":true}"#,
        ),
        (
            "node_modules/@crab-dev/wake-polyfill/modules/es.array.to-sorted.js",
            "import 'core-js/modules/es.array.to-sorted.js'",
        ),
        ("node_modules/core-js/package.json", r#"{"name":"core-js"}"#),
        (
            "node_modules/core-js/modules/es.array.to-sorted.js",
            "globalThis.patchHits=1;Array.prototype.toSorted=function(){return [2]}",
        ),
    ]);
    let mut b = IncrementalBundler::new(Arc::new(fs));
    b.set_target_env(
        TargetEnv::new(vec![wake_transform_ecma_env::BrowserTarget::new(
            "chrome", "100",
        )])
        .with_polyfills(true),
    );
    for split in [false, true] {
        if split {
            b.enable_code_splitting();
        }
        let out = b.build(Path::new("index.js"));
        assert!(!out.has_errors(), "{:?}", out.diagnostics);
        assert_eq!(out.entry().code.contains("patchHits"), !split);
        if node_available() {
            let dir = tempfile::tempdir().unwrap();
            let entry = write_chunks(&out, dir.path());
            for (setup, expected) in [
                ("Array.prototype.toSorted=function(){return this}", "1 0"),
                ("delete Array.prototype.toSorted", "2 1"),
                // V8 has toSorted but writes through inherited setters for length one.
                (
                    "Object.defineProperty(globalThis,'navigator',{value:{userAgent:'Chrome/156.0.0.0'},configurable:true})",
                    "2 1",
                ),
                (
                    "Object.defineProperty(globalThis,'navigator',{value:{userAgent:'Firefox/156.0'},configurable:true})",
                    "1 0",
                ),
            ] {
                let script = format!(
                    "{setup};require({:?});process.on('beforeExit',()=>console.log(globalThis.result,globalThis.patchHits||0))",
                    entry.to_string_lossy()
                );
                let r = std::process::Command::new("node")
                    .args(["-e", &script])
                    .output()
                    .unwrap();
                assert!(r.status.success(), "{}", String::from_utf8_lossy(&r.stderr));
                assert_eq!(String::from_utf8_lossy(&r.stdout).trim(), expected);
            }
        }
    }
}

fn fragmented_styles(count: usize) -> MemoryFileSystem {
    let fs = MemoryFileSystem::from_files([("src/entry.css", "body {margin:0}")]);
    let mut entry =
        String::from("import './entry.css'; export const main=()=>import('./main.js');");
    let mut main = String::from("import './local.css';");
    fs.insert("src/local.css", ".local {display:block}");
    for i in 0..count {
        entry.push_str(&format!("export const load{i}=()=>import('./page{i}.js');"));
        let import = format!("import './part{i}.module.css';");
        main.push_str(&import);
        fs.insert(
            format!("src/page{i}.js"),
            format!("{import} export default {i}"),
        );
        fs.insert(
            format!("src/part{i}.module.css"),
            format!(".part{i} {{ z-index: {i} }}"),
        );
    }
    fs.insert("src/index.js", entry);
    fs.insert("src/main.js", format!("{main} export default 42"));
    fs
}

#[test]
fn shared_css_budget() {
    let mut b = IncrementalBundler::new(Arc::new(fragmented_styles(32)));
    b.enable_css_extraction()
        .enable_code_splitting()
        .enable_minify();
    let out = b.build(Path::new("src/index.js"));
    assert!(!out.has_errors(), "{:?}", out.diagnostics);
    let css: Vec<_> = out.assets.iter().filter(|a| a.is_css).collect();
    let shared: Vec<_> = css
        .iter()
        .filter(|a| a.file_name.starts_with("shared"))
        .collect();
    eprintln!(
        "shared files {} bytes {}",
        shared.len(),
        shared.iter().map(|a| a.bytes.len()).sum::<usize>()
    );
    assert_eq!(out.entry().styles.len(), 1);
    assert_eq!(css.len(), shared.len() + 2);
    assert_eq!(shared.len(), 1);
    assert_eq!(shared[0].owner_module_ids.len(), 32);
    for chunk in out
        .chunks
        .iter()
        .filter(|c| c.kind == crate::ChunkKind::Shared)
    {
        assert_eq!(chunk.styles, [shared[0].file_name.clone()]);
    }
}

#[test]
fn shared_css_limits_extra_bytes_and_preserves_global_boundaries() {
    let fs = fragmented_styles(32);
    for i in 0..32 {
        fs.insert(
            format!("src/part{i}.module.css"),
            format!(".part{i} {{ --text: '{}' }}", "x".repeat(1200)),
        );
    }
    fs.insert("src/part4.module.css", ":global(body) {color: red}");
    let mut b = IncrementalBundler::new(Arc::new(fs));
    b.enable_css_extraction()
        .enable_code_splitting()
        .enable_minify();
    let entry = Path::new("src/index.js");
    let packed = b.build(entry);
    let warm = b.build(entry);
    assert!(!packed.has_errors() && !warm.has_errors());
    assert_eq!(packed.bundle, warm.bundle);
    assert_eq!(packed.entry().styles, warm.entry().styles);
    let shared = packed
        .assets
        .iter()
        .filter(|a| a.file_name.starts_with("shared"))
        .collect::<Vec<_>>();
    assert!(shared.len() < 32);
    let mut global = 0;
    let mut local = 0;
    for asset in shared {
        let text = std::str::from_utf8(&asset.bytes).unwrap();
        if text.contains("body") {
            global += 1;
            assert_eq!(asset.owner_module_ids.len(), 1);
            assert!(!text.contains(".part"));
        } else {
            // Each side route needs exactly one rule in this fixture.
            for rule in text.split_inclusive('}') {
                assert!(text.len() - rule.len() <= 16 * 1024);
                local += 1;
            }
        }
    }
    assert_eq!((global, local), (1, 31));
}

#[test]
fn concurrent_routes_share_one_stylesheet_before_scripts() {
    if !node_available() {
        return;
    }
    let mut b = IncrementalBundler::new(Arc::new(fragmented_styles(5)));
    b.enable_css_extraction().enable_code_splitting();
    let out = b.build(Path::new("src/index.js"));
    assert!(!out.has_errors(), "{:?}", out.diagnostics);
    let dir = tempfile::tempdir().unwrap();
    let path = write_chunks(&out, dir.path());
    let result = std::process::Command::new("node")
        .current_dir(dir.path())
        .arg("-e")
        .arg(
            r#"
const vm=require('vm'), fs=require('fs'), assert=require('node:assert/strict');
const sheets=[],scripts=[];
function run(file){vm.runInContext(fs.readFileSync(file,'utf8'),ctx)}
const ctx=vm.createContext({document:{
  createElement(tag){return {tag}},
  head:{appendChild(el){
    if(el.rel==='stylesheet') sheets.push(el);
    if(el.tag==='script'){scripts.push(el.src);run(el.src.split('/').pop());el.onload();}
  }}
}});
run(process.argv[1]);
(async()=>{
  const entry=ctx.__wake_entry__;
  assert.equal(sheets.length,0);
  const pair=Promise.all([entry.load0(),entry.load1()]);
  await new Promise(setImmediate);
  assert.equal(sheets.length,1);
  assert.equal(scripts.length,0);
  sheets[0].onload();
  assert.deepEqual((await pair).map(m=>m.default),[0,1]);
  assert.equal((await entry.load2()).default,2);
  assert.equal(sheets.length,1);
})().catch(e=>{console.error(e);process.exitCode=1});
"#,
        )
        .arg(path)
        .output()
        .unwrap();
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
}

fn adaptive_fixture(count: usize, size: usize, dense: bool) -> Arc<MemoryFileSystem> {
    let fs = fragmented_styles(count);
    for i in 0..count {
        fs.insert(
            format!("src/part{i}.module.css"),
            format!(".part{i} {{ --text: '{}' }}", "x".repeat(size)),
        );
        if dense {
            let imports = (0..count)
                .filter(|&j| j != i)
                .map(|j| format!("import './part{j}.module.css';"))
                .collect::<String>();
            fs.insert(
                format!("src/page{i}.js"),
                format!("{imports} export default {i}"),
            );
        }
    }
    Arc::new(fs)
}

fn shared_sizes(out: &BuildOutput) -> Vec<usize> {
    assert!(!out.has_errors(), "{:?}", out.diagnostics);
    out.assets
        .iter()
        .filter(|a| a.is_css && a.file_name.starts_with("shared"))
        .map(|a| a.bytes.len())
        .collect()
}

#[test]
fn adaptive_css_sweet_spot_preserves_unedited_groups() {
    let fs = adaptive_fixture(32, 4200, false);
    let mut b = IncrementalBundler::new(fs.clone());
    b.enable_css_extraction()
        .enable_code_splitting()
        .enable_minify();
    let entry = Path::new("src/index.js");
    let first = b.build(entry);
    let sizes = shared_sizes(&first);
    eprintln!("sparse CSS {sizes:?}");
    assert_eq!(sizes.len(), 8);
    assert!(sizes.iter().all(|n| (16384..=32768).contains(n)));
    fs.insert(
        "src/part0.module.css",
        format!(".part0 {{ --text: '{}' }}", "y".repeat(4200)),
    );
    b.invalidate_paths(&["src/part0.module.css".into()], false);
    let edited = b.build(entry);
    assert_eq!(shared_sizes(&edited), sizes);
    assert_eq!(
        first
            .assets
            .iter()
            .filter(|a| !edited.assets.iter().any(|n| n.file_name == a.file_name))
            .count(),
        1
    );
}

#[test]
fn adaptive_css_dense_routes_share_two_balanced_files() {
    let mut b = IncrementalBundler::new(adaptive_fixture(8, 6000, true));
    b.enable_css_extraction()
        .enable_code_splitting()
        .enable_minify();
    let out = b.build(Path::new("src/index.js"));
    let sizes = shared_sizes(&out);
    eprintln!("dense CSS {sizes:?}");
    assert_eq!(sizes.len(), 2);
    assert!(sizes.iter().all(|n| (16384..=32768).contains(n)));
}

#[test]
fn p1_css_unrelated_async_root_preserves_shared_urls() {
    let build = |extra: bool| {
        let fs = adaptive_fixture(8, 4200, false);
        if extra {
            let text =
                wake_common::FileSystem::read_to_string(fs.as_ref(), Path::new("src/index.js"))
                    .unwrap();
            fs.insert(
                "src/index.js",
                format!("{text} export const extra=()=>import('./extra.js');"),
            );
            fs.insert("src/extra.js", "export const extra=42;");
            fs.insert("src/common.js", "globalThis.ready=true;");
            for name in ["main", "page0", "page1"] {
                let file = format!("src/{name}.js");
                let original =
                    wake_common::FileSystem::read_to_string(fs.as_ref(), Path::new(&file)).unwrap();
                fs.insert(file, format!("import './common.js';{original}"));
            }
        }
        let mut b = IncrementalBundler::new(fs);
        b.enable_css_extraction()
            .enable_code_splitting()
            .enable_minify();
        let out = b.build(Path::new("src/index.js"));
        assert_eq!(shared_sizes(&out).len(), 2);
        out.assets
            .into_iter()
            .filter(|a| a.is_css)
            .map(|a| (a.file_name, a.bytes))
            .collect::<std::collections::BTreeMap<_, _>>()
    };
    let before = build(false);
    let after = build(true);
    assert!(before == after, "{:?} vs {:?}", before.keys(), after.keys());
}
