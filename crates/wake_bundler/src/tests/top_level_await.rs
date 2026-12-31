use super::*;

/// index → cfg（顶层 await）→ raw。async 子图 = {index, cfg}，raw 保持同步。
fn tla_fixture() -> MemoryFileSystem {
    MemoryFileSystem::from_files([
        (
            "src/index.js",
            "import { port } from './cfg.js';\n\
             export const url = 'http://host:' + port;",
        ),
        (
            "src/cfg.js",
            "import { raw } from './raw.js';\n\
             const loaded = await Promise.resolve(raw);\n\
             export const port = loaded + 1;",
        ),
        ("src/raw.js", "export const raw = 8079;"),
    ])
}

/// 消费 async 入口：`module.exports` 是 Promise，await 后断言导出值。
fn tla_entry_script(bundle_path: &Path) -> String {
    format!(
        "Promise.resolve(require({:?})).then(m => {{ \
           if (m.url !== 'http://host:8080') {{ console.error('url=', m.url); process.exit(2); }} \
           process.stdout.write('OK'); \
         }}).catch(e => {{ console.error(e); process.exit(3); }});",
        bundle_path.to_string_lossy()
    )
}

#[test]
fn top_level_await_marks_async_subgraph() {
    let out = IncrementalBundler::new(Arc::new(tla_fixture())).build(Path::new("src/index.js"));
    assert!(!out.has_errors(), "{:?}", out.diagnostics);
    assert_eq!(out.module_count, 3);
    // cfg（含 TLA）与 index（静态导入 cfg）是 async；raw 不受影响。
    assert!(
        out.bundle
            .contains("0: async function(module, exports, __wake_require__)"),
        "index 应为 async 包装:\n{}",
        out.bundle
    );
    assert!(
        out.bundle
            .contains("1: async function(module, exports, __wake_require__)"),
        "cfg 应为 async 包装:\n{}",
        out.bundle
    );
    assert!(
        out.bundle
            .contains("2: function(module, exports, __wake_require__)"),
        "raw 应保持同步包装:\n{}",
        out.bundle
    );
    // The static gate waits once. Namespace reads do not suspend individually.
    assert!(
        out.bundle.contains("__wake_require__.namespace(1)"),
        "index should read the activated cfg namespace:\n{}",
        out.bundle
    );
    assert!(
        out.bundle
            .contains("const __wake_namespace_0 = __wake_require__.namespace(2);"),
        "cfg 对 raw 的导入不应 await:\n{}",
        out.bundle
    );
    // runtime 换成 Promise 感知版。
    assert!(
        out.bundle
            .contains("return __wake_require__.value(cached, internal);")
    );
}

#[test]
fn no_top_level_await_keeps_sync_runtime() {
    // 无顶层 await 的项目：产物不得出现 async 包装 / Promise 感知 runtime（旧路径逐字节不变）。
    let out = IncrementalBundler::new(Arc::new(fixture())).build(Path::new("src/index.js"));
    assert!(!out.has_errors(), "{:?}", out.diagnostics);
    assert!(
        !out.bundle.contains("async function(module"),
        "{}",
        out.bundle
    );
    assert!(!out.bundle.contains("cached.p"), "{}", out.bundle);
    assert!(
        !out.bundle.contains("(await __wake_require__"),
        "{}",
        out.bundle
    );
}

#[test]
fn top_level_await_bundle_runs_in_node() {
    if !node_available() {
        eprintln!("node 不可用，跳过顶层 await e2e");
        return;
    }
    let out = IncrementalBundler::new(Arc::new(tla_fixture())).build(Path::new("src/index.js"));
    assert!(!out.has_errors(), "{:?}", out.diagnostics);

    let dir = std::env::temp_dir().join("wake_bundle_tla_e2e");
    std::fs::create_dir_all(&dir).unwrap();
    let bundle_path = dir.join("bundle.cjs");
    std::fs::write(&bundle_path, &out.bundle).unwrap();

    let output = std::process::Command::new("node")
        .arg("-e")
        .arg(tla_entry_script(&bundle_path))
        .output()
        .unwrap();
    assert!(
        output.status.success() && output.stdout == b"OK",
        "node 执行失败 status={:?} stderr={}\n--- bundle ---\n{}",
        output.status.code(),
        String::from_utf8_lossy(&output.stderr),
        out.bundle
    );
}

#[test]
fn top_level_await_minified_bundle_runs_in_node() {
    if !node_available() {
        eprintln!("node 不可用，跳过顶层 await minify e2e");
        return;
    }
    let mut b = IncrementalBundler::new(Arc::new(tla_fixture()));
    b.enable_minify();
    b.enable_tree_shaking();
    let out = b.build(Path::new("src/index.js"));
    assert!(!out.has_errors(), "{:?}", out.diagnostics);
    // 含顶层 await → 退出模块合并，回到逐模块注册表 + async 包装。
    assert!(
        out.bundle.contains("async function($m,$e,$r)"),
        "minify 路径应有 async 包装:\n{}",
        out.bundle
    );

    let dir = std::env::temp_dir().join("wake_bundle_tla_min_e2e");
    std::fs::create_dir_all(&dir).unwrap();
    let bundle_path = dir.join("bundle.cjs");
    std::fs::write(&bundle_path, &out.bundle).unwrap();

    let output = std::process::Command::new("node")
        .arg("-e")
        .arg(tla_entry_script(&bundle_path))
        .output()
        .unwrap();
    assert!(
        output.status.success() && output.stdout == b"OK",
        "node 执行失败 status={:?} stderr={}\n--- bundle ---\n{}",
        output.status.code(),
        String::from_utf8_lossy(&output.stderr),
        out.bundle
    );
}

#[test]
fn dynamic_import_of_tla_module_keeps_importer_sync() {
    if !node_available() {
        eprintln!("node 不可用，跳过动态 import TLA e2e");
        return;
    }
    // 动态 import 不传染 async：入口保持同步，`import()` 的 Promise 自动展平到目标求值完成。
    let fs = MemoryFileSystem::from_files([
        (
            "src/index.js",
            "export function load() { return import('./slow.js').then(m => m.value); }",
        ),
        (
            "src/slow.js",
            "const v = await Promise.resolve(41);\nexport const value = v + 1;",
        ),
    ]);
    let out = IncrementalBundler::new(Arc::new(fs)).build(Path::new("src/index.js"));
    assert!(!out.has_errors(), "{:?}", out.diagnostics);
    assert!(
        out.bundle
            .contains("0: function(module, exports, __wake_require__)"),
        "入口不应因动态 import 变 async:\n{}",
        out.bundle
    );

    let dir = std::env::temp_dir().join("wake_bundle_tla_dyn_e2e");
    std::fs::create_dir_all(&dir).unwrap();
    let bundle_path = dir.join("bundle.cjs");
    std::fs::write(&bundle_path, &out.bundle).unwrap();

    let script = format!(
        "require({:?}).load().then(v => {{ \
           if (v !== 42) {{ console.error('value=', v); process.exit(2); }} \
           process.stdout.write('OK'); \
         }}).catch(e => {{ console.error(e); process.exit(3); }});",
        bundle_path.to_string_lossy()
    );
    let output = std::process::Command::new("node")
        .arg("-e")
        .arg(&script)
        .output()
        .unwrap();
    assert!(
        output.status.success() && output.stdout == b"OK",
        "node 执行失败 status={:?} stderr={}\n--- bundle ---\n{}",
        output.status.code(),
        String::from_utf8_lossy(&output.stderr),
        out.bundle
    );
}

#[test]
fn top_level_await_across_code_split_chunks_runs_in_node() {
    if !node_available() {
        eprintln!("node 不可用，跳过顶层 await 代码分割 e2e");
        return;
    }
    // async chunk 里的模块含顶层 await：`__wake_require__.import` 需等它求值完成再取命名空间。
    let fs = MemoryFileSystem::from_files([
        (
            "src/index.js",
            "export const eager = 1;\n\
             export function load() { return import('./lazy.js').then(m => m.value); }",
        ),
        (
            "src/lazy.js",
            "const base = await Promise.resolve(40);\nexport const value = base + 2;",
        ),
    ]);
    let mut b = IncrementalBundler::new(Arc::new(fs));
    b.enable_code_splitting();
    let out = b.build(Path::new("src/index.js"));
    assert!(!out.has_errors(), "{:?}", out.diagnostics);
    let async_chunk = out.chunks.iter().find(|c| !c.is_entry).unwrap();
    assert!(
        async_chunk
            .code
            .contains("async function(module, exports, __wake_require__)"),
        "async chunk 内的 TLA 模块应 async 包装:\n{}",
        async_chunk.code
    );

    let dir = std::env::temp_dir().join("wake_split_tla_e2e");
    let _ = std::fs::remove_dir_all(&dir);
    let entry = write_chunks(&out, &dir);

    let script = format!(
        "const app = require({:?});\n\
         app.load().then(v => {{ \
           if (v !== 42) {{ console.error('value=', v); process.exit(2); }} \
           process.stdout.write('OK'); \
         }}).catch(e => {{ console.error(e); process.exit(3); }});",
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
fn top_level_await_survives_persistent_cache() {
    // 关键路径：摘要命中 → 跳过 parse，`has_top_level_await` 只能来自缓存摘要。
    // 若摘要不带该标志，热缓存产物会退回同步包装 → 加载即 SyntaxError。
    let cache_path = std::env::temp_dir().join("wake_pcache_tla.bin");
    let _ = std::fs::remove_file(&cache_path);

    let ref_out = IncrementalBundler::new(Arc::new(tla_fixture())).build(Path::new("src/index.js"));
    assert!(!ref_out.has_errors(), "{:?}", ref_out.diagnostics);

    let mut b1 = IncrementalBundler::new(Arc::new(tla_fixture()));
    b1.enable_persistent_cache(cache_path.clone());
    let out1 = b1.build(Path::new("src/index.js"));
    assert!(!out1.has_errors(), "{:?}", out1.diagnostics);
    assert_eq!(out1.bundle, ref_out.bundle, "开缓存首遍须与无缓存产物一致");

    // 全新 bundler（内存 memo 空），从磁盘载入热缓存。
    let mut b2 = IncrementalBundler::new(Arc::new(tla_fixture()));
    b2.enable_persistent_cache(cache_path.clone());
    let out2 = b2.build(Path::new("src/index.js"));
    assert!(!out2.has_errors(), "{:?}", out2.diagnostics);
    assert_eq!(out2.bundle, ref_out.bundle, "热缓存新进程产物须逐字节一致");
    assert_eq!(b2.task_exec_count(), 0, "热缓存：parse + codegen 全部跳过");

    let _ = std::fs::remove_file(&cache_path);
}

#[test]
fn top_level_await_in_non_incremental_bundler() {
    // 非增量 `Bundler`（MVP 直接执行路径）同样要产出 async 包装，否则是加载即报错的坏包。
    let out = Bundler::new(Arc::new(tla_fixture())).build(Path::new("src/index.js"));
    assert!(!out.has_errors(), "{:?}", out.diagnostics);
    assert_eq!(out.module_count, 3);
    assert!(
        out.bundle
            .contains("async function(module, exports, __wake_require__)"),
        "应有 async 包装:\n{}",
        out.bundle
    );
    assert!(
        out.bundle.contains("__wake_require__.enter(module,"),
        "static imports should use the ordered gate:\n{}",
        out.bundle
    );
    assert!(
        out.bundle
            .contains("return __wake_require__.value(cached, internal);")
    );
}

/// Awaiting each request separately serializes siblings. A process exit of zero
/// is insufficient when promises form a cycle, so require an explicit marker.
#[test]
fn top_level_await_order_and_completion() {
    if !node_available() {
        return;
    }
    let scenarios = [
        (
            "siblings",
            "console.log('a1'); await 0; console.log('a2');",
            "console.log('b');",
            "",
            "a1 b a2 done",
        ),
        (
            "signal",
            "console.log('a1'); await new Promise(resolve=>{globalThis.wakeReady=resolve});console.log('a2');",
            "console.log('b');globalThis.wakeReady();",
            "",
            "a1 b a2 done",
        ),
        (
            "cycle",
            "import './c.js';import './b.js';console.log('a');",
            "import './a.js';console.log('b');",
            "await 0;console.log('c');",
            "b c a done",
        ),
        (
            "diamond",
            "import './c.js';console.log('a');",
            "import './c.js';console.log('b');",
            "await 0;console.log('c');",
            "c a b done",
        ),
        (
            "late-side-effect",
            "console.log('a1');await 0;console.log('a2');",
            "console.log('b');",
            "",
            "a1 b a2 done",
        ),
        (
            "late-binding",
            "console.log('a1');export const value=await 'done';console.log('a2');",
            "console.log('b');",
            "",
            "a1 b a2 done",
        ),
        (
            "mixed-back-edge",
            "import './b.js';await new Promise(ok=>{globalThis.ready=ok});console.log('a');",
            "import './a.js';console.log('b');",
            "globalThis.ready();console.log('c');",
            "b c a done",
        ),
        (
            "microtask",
            "import './c.js';console.log('a');",
            "await 0;await 0;console.log('b');",
            "await 0;console.log('c');",
            "c a b done",
        ),
        (
            "hoisted",
            "import './c.js';import './b.js';export function f(){return 'foo'}console.log('a');",
            "import {f} from './a.js';console.log(f());",
            "await 0;console.log('c');",
            "foo c a done",
        ),
        (
            "tdz",
            "import './c.js';import './b.js';export const letter='a';",
            "import {letter} from './a.js';console.log(letter);",
            "await 0;console.log('c');",
            "c ReferenceError",
        ),
        (
            "reject",
            "await Promise.reject('stop');",
            "console.log('b');",
            "",
            "b stop",
        ),
    ];
    let dir = std::env::temp_dir().join(format!("wake-scc-{}", std::process::id()));
    for (name, a, b, c, expected) in scenarios {
        for split in [false, true] {
            for minify in [false, true] {
                let main = match name {
                    "mixed-back-edge" => "import './a.js';import './c.js';console.log('done');",
                    "late-side-effect" => "console.log('done');import './a.js';import './b.js';",
                    "late-binding" => {
                        "const result=value;console.log(result);import {value} from './a.js';import './b.js';"
                    }
                    _ => "import './a.js';import './b.js';console.log('done');",
                };
                let fs = MemoryFileSystem::from_files([
                    ("main.js", main),
                    ("a.js", a),
                    ("b.js", b),
                    ("c.js", c),
                    (
                        "load.js",
                        "export function load(){ return import('./main.js') }",
                    ),
                ]);
                let mut bundle = IncrementalBundler::new(Arc::new(fs));
                if minify {
                    bundle.enable_minify();
                    bundle.enable_tree_shaking();
                }
                if split {
                    bundle.enable_code_splitting();
                }
                let out = bundle.build(Path::new(if split { "load.js" } else { "main.js" }));
                assert!(!out.has_errors(), "{:?}", out.diagnostics);
                let entry = write_chunks(&out, &dir);
                let cmd = format!(
                    "const app=require({:?});Promise.resolve({}).catch(e=>console.log(e.name || e)).then(()=>console.log('resolved'));",
                    entry.to_string_lossy(),
                    if split { "app.load()" } else { "app" }
                );
                let result = std::process::Command::new("node")
                    .arg("-e")
                    .arg(cmd)
                    .output()
                    .unwrap();
                let log = String::from_utf8_lossy(&result.stdout)
                    .split_whitespace()
                    .collect::<Vec<_>>()
                    .join(" ");
                assert!(
                    result.status.success(),
                    "{name} {split} {minify} {}",
                    String::from_utf8_lossy(&result.stderr)
                );
                assert_eq!(
                    log,
                    format!("{expected} resolved"),
                    "{name} {split} {minify}"
                );
            }
        }
    }
    let _ = std::fs::remove_dir_all(dir);
}

/// Static evaluation stops at an abrupt dependency. A module whose own
/// asynchronous body rejects must still let unrelated siblings begin.
/// Dynamic imports observe the component's final result, including failures.
#[test]
fn top_level_await_failure_and_namespace_order() {
    if !node_available() {
        return;
    }
    let pair = "import './a.js';import './b.js';console.log('done');";
    let cases = [
        (
            "await-parent",
            pair,
            "import './c.js';throw 'a';await 0;",
            "await 0;await 0;throw 'b';",
            "await 0;",
            "err a",
        ),
        (
            "sync-namespace",
            pair,
            "import {f} from './c.js';import './b.js';export function run(){return f()}await 0;",
            "import {run} from './a.js';console.log(run())",
            "export function f(){return 'foo'}",
            "foo done ok",
        ),
        (
            "then-again",
            "for(let i=0;i<2;i++)try{console.log(await import('./a.js'))}catch(e){console.log(e)}",
            "let n=0;export function then(ok){if(++n===1) throw 'once';ok(n)}await 0;",
            "",
            "",
            "once 2 ok",
        ),
        (
            "static",
            pair,
            "import './c.js';await 0;",
            "console.log('sibling')",
            "throw 'stop'",
            "err stop",
        ),
        (
            "cyclic",
            pair,
            "import './c.js';await 0;",
            "console.log('sibling')",
            "import './a.js';throw 'stop'",
            "err stop",
        ),
        (
            "own",
            pair,
            "import './c.js';",
            "console.log('sibling')",
            "throw 'stop';await 0",
            "sibling err stop",
        ),
        (
            "race",
            pair,
            "import './c.js';",
            "await 0;throw 'late'",
            "await 0;throw 'early'",
            "err early",
        ),
        (
            "race-before",
            pair,
            "import './c.js';",
            "throw 'late';await 0",
            "throw 'early';await 0",
            "err early",
        ),
        (
            "diamond",
            pair,
            "import './c.js';console.log('a')",
            "import './c.js';console.log('b')",
            "await 0;console.log('c');queueMicrotask(()=>queueMicrotask(()=>console.log('tick')))",
            "c a b done tick ok",
        ),
        (
            "reexport",
            pair,
            "import './c.js';import './b.js';export {f} from './c.js';",
            "import {f} from './a.js';console.log(f())",
            "export function f(){return 'foo'}await 0;console.log('c')",
            "foo c done ok",
        ),
        (
            "hoist",
            pair,
            "import './c.js';import './b.js';import {f} from './c.js';export function run(){return f()}",
            "import {run} from './a.js';console.log(run())",
            "export function f(){return 'foo'}await 0;console.log('c')",
            "foo c done ok",
        ),
        (
            "then",
            pair,
            "export function then(resolve){console.log('then');resolve(1)}await 0;console.log('a')",
            "console.log('b')",
            "",
            "b a done ok",
        ),
        (
            "repeat",
            "for(let i=0;i<2;i++)try{await import('./a.js');console.log('success')}catch(e){console.log(e)}",
            "throw 'stop'",
            "",
            "",
            "stop stop ok",
        ),
        (
            "catch",
            "await import('./a.js').then(()=>console.log('success')).catch(()=>console.log('caught'))",
            "throw 'stop'",
            "",
            "",
            "caught ok",
        ),
        (
            "later",
            "const p=import('./a.js');console.log('after');await p;console.log('done')",
            "console.log('a');await 0",
            "",
            "",
            "after a done ok",
        ),
        (
            "sync-cycle",
            "let reason;try{await import('./a.js')}catch(e){reason=e}try{await import('./b.js');console.log('bad')}catch(e){console.log(e===reason)}await import('./c.js')",
            "import './b.js';import './c.js';throw new Error('fail')",
            "import './a.js';console.log('b')",
            "console.log('c')",
            "b c true ok",
        ),
        (
            "for-await",
            pair,
            "import './c.js';console.log('a');for await(const n of [1]) console.log(n)",
            "console.log('b')",
            "console.log('c')",
            "c a b 1 done ok",
        ),
        (
            "for-await-binding",
            "import {f} from './a.js';import './b.js';console.log(f())",
            "export function f(){return 'end'}console.log('a');for await(const n of [1])console.log(n)",
            "console.log('b')",
            "",
            "a b 1 end ok",
        ),
        (
            "for-await-hoist-sibling",
            "import './b.js';import {f} from './a.js';import './c.js';export function call(){return f()}console.log(f())",
            "export function f(){return 'yes'}console.log('a');for await(const n of [1])console.log(n)",
            "import {call} from './main.js';console.log('b',call())",
            "console.log('c')",
            "b yes a c 1 yes ok",
        ),
        (
            "for-await-hoist",
            pair,
            "import './b.js';import {f} from './c.js';export function run(){return f()}",
            "import {run} from './a.js';console.log(run())",
            "export function f(){return 'foo'}for await(const n of [1])console.log(n)",
            "foo 1 done ok",
        ),
        (
            "commonjs-retry",
            "await 0;for(let i=0;i<2;i++)try{console.log(require('./a.js'))}catch(e){console.log('retry')}",
            "globalThis.n=(globalThis.n||0)+1;if(globalThis.n===1)throw Error('once');module.exports=42",
            "",
            "",
            "retry 42 ok",
        ),
        (
            "late-hoist-sync-graph",
            pair,
            "import './b.js';import {f} from './c.js';export function run(){return f()}",
            "import {run} from './a.js';console.log(run())",
            "export function f(){return 'foo'}console.log('c')",
            "foo c done ok",
        ),
        (
            "late-hoist",
            pair,
            "import './b.js';import {f} from './c.js';export function run(){return f()}await 0",
            "import {run} from './a.js';console.log(run())",
            "export function f(){return 'foo'}console.log('c')",
            "foo c done ok",
        ),
        (
            "late-hoist-async",
            pair,
            "import './b.js';import {f} from './c.js';export function run(){return f()}await 0",
            "import {run} from './a.js';console.log(run())",
            "export function f(){return 'foo'}console.log('c');await 0",
            "foo c done ok",
        ),
        (
            "late-tdz",
            pair,
            "import './b.js';import {f} from './c.js';export function run(){return f()}await 0",
            "import {run} from './a.js';console.log(run())",
            "export const f=()=>1",
            "err ReferenceError",
        ),
        (
            "dynamic-cycle",
            "try{await import('./a.js')}catch(e){console.log('error')}",
            "import './b.js';await 0;throw 'fail'",
            "import './a.js';import('./a.js').then(()=>console.log('success'),()=>console.log('failed'))",
            "",
            "error failed ok",
        ),
    ];
    for (case, main, a, b, c, expected) in cases {
        for minify in [false, true] {
            for split in [false, true] {
                let fs = MemoryFileSystem::from_files([
                    ("main.js", main),
                    ("a.js", a),
                    ("b.js", b),
                    ("c.js", c),
                    (
                        "load.js",
                        "export function load(){return import('./main.js')}",
                    ),
                ]);
                let mut bundle = IncrementalBundler::new(Arc::new(fs));
                if split {
                    bundle.enable_code_splitting();
                }
                if minify {
                    bundle.enable_minify();
                    bundle.enable_tree_shaking();
                }
                let out = bundle.build(Path::new(if split { "load.js" } else { "main.js" }));
                assert!(!out.has_errors(), "{case} {:?}", out.diagnostics);
                let dir = tempfile::tempdir().unwrap();
                let entry = write_chunks(&out, dir.path());
                let script = format!(
                    "const app=require({:?});Promise.resolve({}).then(()=>console.log('ok'),e=>console.log('err',e.name||e));",
                    entry.to_string_lossy(),
                    if split { "app.load()" } else { "app" }
                );
                let result = std::process::Command::new("node")
                    .args(["-e", &script])
                    .output()
                    .unwrap();
                assert!(
                    result.status.success(),
                    "{case} {}",
                    String::from_utf8_lossy(&result.stderr)
                );
                let actual = String::from_utf8_lossy(&result.stdout)
                    .split_whitespace()
                    .collect::<Vec<_>>()
                    .join(" ");
                assert_eq!(actual, expected, "{case} minify={minify} split={split}");
            }
        }
    }
}

/// A deep graph is legal even on a host with a small JS call stack.
/// Exercise both normal completion and propagation from a rejecting leaf.
#[test]
fn deep_static_imports_use_explicit_frames() {
    if !node_available() {
        return;
    }
    const DEPTH: usize = 2048;
    for (asynchronous, fail) in [(false, false), (true, false), (true, true)] {
        let fs = Arc::new(MemoryFileSystem::default());
        for i in 0..DEPTH - 1 {
            fs.insert(
                format!("m{i}.js"),
                format!("import './m{}.js';globalThis.n++;", i + 1),
            );
        }
        fs.insert(
            format!("m{}.js", DEPTH - 1),
            if !asynchronous {
                "globalThis.n=1"
            } else if fail {
                "await 0;throw 'leaf'"
            } else {
                "await 0;globalThis.n=1"
            },
        );
        let mut bundler = IncrementalBundler::new(fs);
        if fail {
            bundler.enable_minify();
            bundler.enable_tree_shaking();
        }
        let out = bundler.build(Path::new("m0.js"));
        assert!(!out.has_errors(), "{:?}", out.diagnostics);
        let dir = tempfile::tempdir().unwrap();
        let path = write_chunks(&out, dir.path());
        let script = format!(
            "Promise.resolve(require({:?})).then(()=>console.log(globalThis.n),e=>console.log(e))",
            path.to_string_lossy()
        );
        let run = std::process::Command::new("node")
            .args(["--stack-size=512", "-e", &script])
            .output()
            .unwrap();
        assert!(
            run.status.success(),
            "{}",
            String::from_utf8_lossy(&run.stderr)
        );
        assert_eq!(
            String::from_utf8_lossy(&run.stdout).trim(),
            if fail { "leaf" } else { "2048" }
        );
    }
}
