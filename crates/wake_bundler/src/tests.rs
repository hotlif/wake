//! 打包器测试：结构断言 + node 端到端执行（3.6）。

use std::path::{Path, PathBuf};
use std::sync::Arc;

use wake_common::{Diagnostic, MemoryFileSystem, OsFileSystem, Severity};
use wake_ecma_transform::TargetEnv;

use crate::{BuildOutput, BuildPlatform, Bundler, IncrementalBundler, ModuleFormat};

mod chunks;
mod css;
mod css_in_js;
mod destructuring;
mod expressions;
mod federation;
mod for_of;
mod jsx;
mod minify;
mod module_runtime;
mod node;
mod optional_chains;
mod parameters;
mod persistent_cache;
mod pnp;
mod resources;
mod source_maps;
mod top_level_await;
mod tree_shaking;
mod typescript;

mod cache_stability;

mod pnp_resource_fixture {
    include!("../tests/fixtures/pnp-resource/fixture.rs");
}

/// 一个多模块 ESM fixture：index 依赖 math + msg。
fn fixture() -> MemoryFileSystem {
    MemoryFileSystem::from_files([
        (
            "src/index.js",
            "import { add } from './math.js';\n\
             import msg from './msg.js';\n\
             export const result = add(2, 3) + msg.length;",
        ),
        ("src/math.js", "export function add(a, b) { return a + b; }"),
        ("src/msg.js", "export default 'hello';"),
    ])
}

fn wake_cache_diagnostics(output: &BuildOutput) -> Vec<&Diagnostic> {
    output
        .diagnostics
        .iter()
        .filter(|diagnostic| diagnostic.code.as_deref() == Some("WAKE_CACHE"))
        .collect()
}

#[test]
fn bundles_multi_module_esm() {
    let out = Bundler::new(Arc::new(fixture())).build(Path::new("src/index.js"));
    assert!(!out.has_errors(), "{:?}", out.diagnostics);
    assert_eq!(out.module_count, 3);

    // runtime + 函数包装 + ESM→CJS 改写落地。
    assert!(out.bundle.contains("__wake_require__"));
    assert!(
        out.bundle
            .contains("function(module, exports, __wake_require__)")
    );
    assert!(out.bundle.contains("function add(a, b)"), "{}", out.bundle);
    assert!(
        out.bundle
            .contains("__wake_require__.objectDefineProperty(exports, \"add\"")
    );
    assert!(
        out.bundle
            .contains("const __wake_default_export = \"hello\";")
    );
    assert!(
        out.bundle
            .contains("__wake_require__.objectDefineProperty(exports, \"default\"")
    );
    assert!(
        out.bundle
            .contains("__wake_require__.objectDefineProperty(exports, \"result\"")
    );
}

#[test]
fn incremental_bundles_correctly() {
    let mut bundler = IncrementalBundler::new(Arc::new(fixture()));
    let out = bundler.build(Path::new("src/index.js"));
    assert!(!out.has_errors(), "{:?}", out.diagnostics);
    assert_eq!(out.module_count, 3);
    // 与直接打包同样的 runtime + 函数包装 + ESM→CJS 改写。
    assert!(out.bundle.contains("__wake_require__"));
    assert!(out.bundle.contains("function add(a, b)"), "{}", out.bundle);
    assert!(
        out.bundle
            .contains("__wake_require__.objectDefineProperty(exports, \"add\"")
    );
    assert!(
        out.bundle
            .contains("const __wake_default_export = \"hello\";")
    );
    assert!(
        out.bundle
            .contains("__wake_require__.objectDefineProperty(exports, \"default\"")
    );
    assert!(
        out.bundle
            .contains("__wake_require__.objectDefineProperty(exports, \"result\"")
    );
}

#[test]
fn retained_rebuild_replans_export_star_names_after_a_source_edit() {
    let fs = Arc::new(MemoryFileSystem::from_files([
        (
            "src/index.js",
            "import * as barrel from './barrel.js'; export const result = Object.keys(barrel).sort().join(',');",
        ),
        ("src/barrel.js", "export * from './values.js';"),
        (
            "src/values.js",
            "export const value = 'value'; export const sibling = 'sibling';",
        ),
    ]));
    let mut retained = IncrementalBundler::new(fs.clone());
    retained.enable_tree_shaking().enable_minify();
    let first = retained.build(Path::new("src/index.js"));
    assert!(!first.has_errors(), "{:?}", first.diagnostics);

    fs.insert(
        "src/values.js",
        b"export const value = 'value'; export const sibling = 'sibling'; export const late = 'late';"
            .to_vec(),
    );
    retained.invalidate_paths(&[PathBuf::from("src/values.js")], false);
    let rebuilt = retained.build(Path::new("src/index.js"));
    assert!(!rebuilt.has_errors(), "{:?}", rebuilt.diagnostics);
    assert_ne!(rebuilt.bundle, first.bundle);
    assert!(rebuilt.bundle.contains("\"late\""), "{}", rebuilt.bundle);

    let mut fresh = IncrementalBundler::new(fs);
    fresh.enable_tree_shaking().enable_minify();
    let fresh = fresh.build(Path::new("src/index.js"));
    assert!(!fresh.has_errors(), "{:?}", fresh.diagnostics);
    assert_eq!(rebuilt.bundle, fresh.bundle);
}

#[test]
fn direct_and_incremental_default_paths_are_equivalent() {
    let direct = Bundler::new(Arc::new(fixture())).build(Path::new("src/index.js"));
    let mut incremental = IncrementalBundler::new(Arc::new(fixture()));
    let incremental = incremental.build(Path::new("src/index.js"));

    assert!(!direct.has_errors(), "{:?}", direct.diagnostics);
    assert!(!incremental.has_errors(), "{:?}", incremental.diagnostics);
    assert_eq!(direct.module_count, incremental.module_count);
    assert_eq!(
        direct.bundle, incremental.bundle,
        "默认构建的两条编排路径必须产生相同字节"
    );
}

#[test]
fn package_identity_flattens_same_version_and_keeps_multiple_versions() {
    let fs = MemoryFileSystem::from_files([
        (
            "src/index.js",
            "const a=require('a');const b=require('b');const c=require('c');module.exports=[a,b,c];",
        ),
        (
            "node_modules/a/package.json",
            r#"{"name":"a","version":"1.0.0","main":"index.js"}"#,
        ),
        (
            "node_modules/a/index.js",
            "module.exports=require('shared');",
        ),
        (
            "node_modules/a/node_modules/shared/package.json",
            r#"{"name":"shared","version":"1.2.0","main":"index.js"}"#,
        ),
        (
            "node_modules/a/node_modules/shared/index.js",
            "module.exports='shared-v1';",
        ),
        (
            "node_modules/b/package.json",
            r#"{"name":"b","version":"1.0.0","main":"index.js"}"#,
        ),
        (
            "node_modules/b/index.js",
            "module.exports=require('shared');",
        ),
        (
            "node_modules/b/node_modules/shared/package.json",
            r#"{"name":"shared","version":"1.2.0","main":"index.js"}"#,
        ),
        (
            "node_modules/b/node_modules/shared/index.js",
            "module.exports='shared-v1';",
        ),
        (
            "node_modules/c/package.json",
            r#"{"name":"c","version":"1.0.0","main":"index.js"}"#,
        ),
        (
            "node_modules/c/index.js",
            "module.exports=require('shared');",
        ),
        (
            "node_modules/c/node_modules/shared/package.json",
            r#"{"name":"shared","version":"2.0.0","main":"index.js"}"#,
        ),
        (
            "node_modules/c/node_modules/shared/index.js",
            "module.exports='shared-v2';",
        ),
    ]);
    let mut bundler = IncrementalBundler::new(Arc::new(fs));
    bundler.enable_minify();
    let output = bundler.build(Path::new("src/index.js"));
    assert!(!output.has_errors(), "{:?}", output.diagnostics);
    assert_eq!(output.module_count, 6, "同版本 shared 应折叠为一个模块");
    assert_eq!(output.bundle.matches("shared-v1").count(), 1);
    assert_eq!(output.bundle.matches("shared-v2").count(), 1);
}

fn assert_generated_bundle_reparses(case: &str, mode: &str, bundle: &str) {
    let interner = wake_common::Interner::new();
    let parsed = wake_ecma_parser::parse(bundle, &interner, wake_ecma_ast::SourceType::Script);
    assert!(
        !parsed.has_errors(),
        "[{case}/{mode}] generated bundle must reparse: {:?}\n--- bundle ---\n{bundle}",
        parsed.diagnostics
    );
}

fn execute_runtime_differential_bundle(bundle: &str) -> std::process::Output {
    std::process::Command::new("node")
        .arg("-e")
        .arg(bundle)
        .output()
        .expect("node must execute a generated bundle")
}

#[test]
fn set_define_dev_replaces_node_env() {
    // dev 口径：set_define 覆盖默认 prod，`process.env.NODE_ENV` → `"development"`（WAKE-COMPATIBILITY §M3）。
    let fs =
        MemoryFileSystem::from_files([("src/index.js", "export const m = process.env.NODE_ENV;")]);
    let mut bundler = IncrementalBundler::new(Arc::new(fs));
    bundler.set_define(vec![(
        "process.env.NODE_ENV".to_string(),
        "\"development\"".to_string(),
    )]);
    let out = bundler.build(Path::new("src/index.js"));
    assert!(!out.has_errors(), "{:?}", out.diagnostics);
    assert!(out.bundle.contains("\"development\""), "{}", out.bundle);
    assert!(
        !out.bundle.contains("process.env.NODE_ENV"),
        "{}",
        out.bundle
    );
}

#[test]
fn invalid_define_expression_is_a_build_error_and_is_never_emitted() {
    let fs = MemoryFileSystem::from_files([("src/index.js", "export const value = DEBUG;")]);
    let mut bundler = IncrementalBundler::new(Arc::new(fs));
    bundler.set_define(vec![(
        "DEBUG".to_string(),
        "false);globalThis.injected=true".to_string(),
    )]);

    let output = bundler.build(Path::new("src/index.js"));
    assert!(
        output.has_errors(),
        "invalid trusted input must fail the build"
    );
    assert!(
        output
            .diagnostics
            .iter()
            .any(|diagnostic| diagnostic.message.contains("invalid define configuration")),
        "{:?}",
        output.diagnostics
    );
    assert!(
        !output.bundle.contains("globalThis.injected"),
        "unvalidated configuration reached output: {}",
        output.bundle
    );
}

#[test]
fn codegen_configuration_changes_invalidate_a_long_lived_bundler() {
    let fs = MemoryFileSystem::from_files([(
        "src/index.js",
        "export const mode = process.env.NODE_ENV; console.log('keep');",
    )]);
    let mut bundler = IncrementalBundler::new(Arc::new(fs));
    bundler.set_define(vec![(
        "process.env.NODE_ENV".to_string(),
        "\"development\"".to_string(),
    )]);
    let development = bundler.build(Path::new("src/index.js"));
    assert!(
        development.bundle.contains("development"),
        "{}",
        development.bundle
    );
    assert!(
        development.bundle.contains("console.log"),
        "{}",
        development.bundle
    );

    bundler
        .set_define(vec![(
            "process.env.NODE_ENV".to_string(),
            "\"production\"".to_string(),
        )])
        .enable_minify()
        .enable_drop_console();
    let production = bundler.build(Path::new("src/index.js"));
    assert!(
        production.bundle.contains("production"),
        "{}",
        production.bundle
    );
    assert!(
        !production.bundle.contains("development"),
        "{}",
        production.bundle
    );
    assert!(
        !production.bundle.contains("console.log"),
        "{}",
        production.bundle
    );
}

#[test]
fn default_bundle_lowers_import_meta_for_classic_script_chunks() {
    let fs = MemoryFileSystem::from_files([(
        "src/index.js",
        "export const hot = import.meta.hot;\n\
         export const url = import.meta.url;",
    )]);
    let out = Bundler::new(Arc::new(fs)).build(Path::new("src/index.js"));

    assert!(!out.has_errors(), "{:?}", out.diagnostics);
    assert!(out.bundle.contains("const hot = false;"), "{}", out.bundle);
    assert!(!out.bundle.contains("import.meta"), "{}", out.bundle);
    assert!(
        out.bundle
            .contains("const url = __wake_require__$1.metaUrl();"),
        "validated non-primitive defines are emitted as a structured expression: {}",
        out.bundle
    );
}

#[test]
fn css_extraction_and_asset_threshold() {
    // prod：CSS 抽取为独立 `.css`（不注入 <style>）+ 超阈值资源独立产物（WAKE-COMPATIBILITY §M3）。
    let big = "X".repeat(5000);
    let files: Vec<(String, String)> = vec![
        (
            "src/index.js".to_string(),
            "import './a.css';\nimport img from './big.png';\nexport const u = img;".to_string(),
        ),
        ("src/a.css".to_string(), ".x { color: blue; }".to_string()),
        ("src/big.png".to_string(), big),
    ];
    let mut bundler = IncrementalBundler::new(Arc::new(MemoryFileSystem::from_files(files)));
    bundler
        .enable_css_extraction()
        .set_asset_inline_limit(4096)
        .set_public_path("/");
    let out = bundler.build(Path::new("src/index.js"));
    assert!(!out.has_errors(), "{:?}", out.diagnostics);

    // 抽取的 CSS 产物，含 .x{color:blue}。
    let css = out
        .assets
        .iter()
        .find(|a| a.is_css)
        .expect("应有抽取的 CSS 产物");
    assert!(
        String::from_utf8_lossy(&css.bytes).contains("color: blue"),
        "{}",
        String::from_utf8_lossy(&css.bytes)
    );
    assert!(css.file_name.starts_with("styles.") && css.file_name.ends_with(".css"));

    // 超阈值资源独立产物（hash 命名）。
    let asset = out
        .assets
        .iter()
        .find(|a| !a.is_css)
        .expect("应有独立资源产物");
    assert!(asset.file_name.starts_with("big.") && asset.file_name.ends_with(".png"));
    assert_eq!(asset.bytes.len(), 5000);

    // bundle 不再运行时注入 <style>；资源导出 URL 而非 base64。
    assert!(
        !out.bundle.contains("createElement(\"style\")"),
        "{}",
        out.bundle
    );
    assert!(out.bundle.contains("/big."), "{}", out.bundle);
}

#[test]
fn dead_module_elimination_drops_unreachable() {
    // minify(DCE) 剥离 `if(false)` 里的死 `require` 后，DME 从 entry 重算可达 → 丢弃不可达 dev 模块。
    let fs = MemoryFileSystem::from_files([
        (
            "src/index.js",
            "import { g } from './router.js';\nexport const r = g();",
        ),
        (
            "src/router.js",
            "let impl;\n\
             if (process.env.NODE_ENV === 'production') { impl = require('./prod.js'); }\n\
             else { impl = require('./dev.js'); }\n\
             export const g = impl.g;",
        ),
        ("src/prod.js", "exports.g = function () { return 'PROD'; };"),
        (
            "src/dev.js",
            "exports.g = function () { return 'DEVDEVDEV'; };",
        ),
    ]);
    let mut bundler = IncrementalBundler::new(Arc::new(fs));
    bundler.enable_minify().enable_dead_module_elimination();
    let out = bundler.build(Path::new("src/index.js"));
    assert!(!out.has_errors(), "{:?}", out.diagnostics);
    // dev 模块不可达（其 require 在 `if(false)` 分支被 DCE 剥离）→ 丢弃。
    assert!(
        !out.bundle.contains("DEVDEVDEV"),
        "dev 模块应被 DME 丢弃:\n{}",
        out.bundle
    );
    assert!(out.bundle.contains("PROD"), "{}", out.bundle);
    // index + router + prod = 3（dev 删）。
    assert_eq!(out.module_count, 3, "dev 模块应被 DME 移除");
}

#[test]
fn second_build_is_fully_cached() {
    let mut bundler = IncrementalBundler::new(Arc::new(fixture()));

    let out1 = bundler.build(Path::new("src/index.js"));
    assert!(!out1.has_errors());
    assert_eq!(out1.updated_module_count, out1.module_count);
    assert_eq!(out1.cached_module_count, 0);
    let after_first = bundler.task_exec_count();
    assert_eq!(
        after_first, 9,
        "首遍应执行 3 parse + 3 optimize + 3 body 任务（3 模块）"
    );

    // 同实例、同内容再打一遍：parse/optimize/body 全部浅绿命中，零重执行。
    let out2 = bundler.build(Path::new("src/index.js"));
    assert!(!out2.has_errors());
    assert_eq!(out2.updated_module_count, 0);
    assert_eq!(out2.cached_module_count, out2.module_count);
    assert_eq!(
        bundler.task_exec_count(),
        after_first,
        "第二遍构建应 100% 命中缓存，parse + codegen 零重执行"
    );
    // 产物一致。
    assert_eq!(out1.bundle, out2.bundle, "两遍产物应完全一致");
}

#[test]
fn edit_reparses_only_changed_module() {
    let fs = Arc::new(fixture());
    let mut bundler = IncrementalBundler::new(fs.clone());

    let _ = bundler.build(Path::new("src/index.js"));
    let after_first = bundler.task_exec_count(); // 9

    // 只改 math.js（语义不变，AST 变）→ 只有 math 重解析 + 重优化 + 重发射 body，index/msg 全命中。
    // index 的 deps 未变 → 其 linker cell no-op → index 的 optimize/body 也命中。
    fs.insert("src/math.js", "export function add(a, b) { return b + a; }");
    let out = bundler.build(Path::new("src/index.js"));
    assert!(!out.has_errors());
    assert_eq!(
        bundler.task_exec_count() - after_first,
        3,
        "只改一个模块应只重解析 + 重优化 + 重发射该模块（精确失效）"
    );
}

#[test]
fn cyclic_dependency_does_not_deadlock() {
    // a ↔ b 互相 import：模块依赖图有环。分层 BFS 的 visited 集合处理环，parse 任务互不
    // 递归请求（任务图无环）→ 并行 scan 不死锁、不 panic。若死锁，测试会挂起超时。
    let fs = MemoryFileSystem::from_files([
        (
            "a.js",
            "import { b } from './b.js';\nexport const a = 1;\nexport function useB() { return b; }",
        ),
        (
            "b.js",
            "import { a } from './a.js';\nexport const b = 2;\nexport function useA() { return a; }",
        ),
    ]);
    let mut bundler = IncrementalBundler::new(Arc::new(fs));
    let out = bundler.build(Path::new("a.js"));
    assert!(!out.has_errors(), "{:?}", out.diagnostics);
    assert_eq!(out.module_count, 2, "循环依赖的两个模块都应被扫描");
    // 第二遍仍全缓存命中（环不影响增量）。
    let before = bundler.task_exec_count();
    let _ = bundler.build(Path::new("a.js"));
    assert_eq!(
        bundler.task_exec_count(),
        before,
        "循环依赖项目第二遍也应缓存命中"
    );
}

#[test]
fn wide_graph_builds_in_parallel() {
    // entry 依赖 24 个独立模块：一层内 24 个 parse 并行执行（工作窃取扇出）。
    let mut files: Vec<(String, String)> = Vec::new();
    let mut imports = String::new();
    let mut sum = String::new();
    for i in 0..24 {
        imports.push_str(&format!("import m{i} from './m{i}.js';\n"));
        if i > 0 {
            sum.push_str(" + ");
        }
        sum.push_str(&format!("m{i}"));
        files.push((format!("m{i}.js"), format!("export default {i};")));
    }
    files.push((
        "index.js".to_string(),
        format!("{imports}export const total = {sum};"),
    ));
    let fs = MemoryFileSystem::from_files(files);
    let mut bundler = IncrementalBundler::new(Arc::new(fs));
    let out = bundler.build(Path::new("index.js"));
    assert!(!out.has_errors(), "{:?}", out.diagnostics);
    assert_eq!(out.module_count, 25, "index + 24 叶子");
    // 25 模块 × (parse + optimize + body) = 75 任务。
    assert_eq!(bundler.task_exec_count(), 75);
    // 第二遍全缓存命中。
    let before = bundler.task_exec_count();
    let _ = bundler.build(Path::new("index.js"));
    assert_eq!(bundler.task_exec_count(), before);
}

#[test]
fn thousand_modules_build_and_cache() {
    // 1000 模块合成项目（二叉树扇出 + 全体共享 util）：验证规模正确性 + 全缓存命中。
    // 时间不在此断言（避免 CI flaky）；<1.5s 由 benches/bundle.rs 度量（实测冷构建 ~7ms）。
    const N: usize = 1000;
    let util = N - 1;
    let mut files: Vec<(String, String)> = Vec::with_capacity(N);
    for i in 0..N {
        let mut src = String::new();
        if i != util {
            src.push_str(&format!("import u from './m{util}.js';\n"));
        }
        let (l, r) = (2 * i + 1, 2 * i + 2);
        if l < util {
            src.push_str(&format!("import a from './m{l}.js';\n"));
        }
        if r < util {
            src.push_str(&format!("import b from './m{r}.js';\n"));
        }
        src.push_str(&format!("export default {i};\n"));
        files.push((format!("m{i}.js"), src));
    }
    let mut bundler = IncrementalBundler::new(Arc::new(MemoryFileSystem::from_files(files)));

    let out = bundler.build(Path::new("m0.js"));
    assert!(
        !out.has_errors(),
        "{:?}",
        &out.diagnostics[..out.diagnostics.len().min(3)]
    );
    assert_eq!(out.module_count, N, "应扫描全部 1000 模块");
    // 共享 util 被约 1000 个模块引用，single-flight 保证每阶段只执行一次：
    // 首遍任务数 = 1000 parse + 1000 optimize + 1000 body = 3000。
    assert_eq!(
        bundler.task_exec_count(),
        3 * N as u64,
        "single-flight 去重：每模块恰一次 parse+optimize+body"
    );

    // 第二遍全缓存命中。
    let before = bundler.task_exec_count();
    let _ = bundler.build(Path::new("m0.js"));
    assert_eq!(
        bundler.task_exec_count(),
        before,
        "1000 模块第二遍应 100% 缓存命中"
    );
}

#[test]
fn incremental_bundle_runs_in_node() {
    if std::process::Command::new("node")
        .arg("--version")
        .output()
        .is_err()
    {
        eprintln!("node 不可用，跳过 e2e 执行断言");
        return;
    }
    let mut bundler = IncrementalBundler::new(Arc::new(fixture()));
    let out = bundler.build(Path::new("src/index.js"));
    assert!(!out.has_errors(), "{:?}", out.diagnostics);

    let dir = std::env::temp_dir().join("wake_bundle_incr_e2e");
    std::fs::create_dir_all(&dir).unwrap();
    let bundle_path = dir.join("bundle.cjs");
    std::fs::write(&bundle_path, &out.bundle).unwrap();

    let script = format!(
        "const r = require({:?}); if (r.result !== 10) {{ console.error('result=', r.result); process.exit(2); }} process.stdout.write('OK');",
        bundle_path.to_string_lossy()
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

/// mangle 正确性 e2e：开 minify+mangle 后，被重命名的**函数声明**（导出的 `compute`、本地 `helper`）
/// 在 node 真实运行须结果正确——覆盖「活函数体内跨函数引用一致重命名」（fixture 里函数多为死代码
/// 不被调用，无法覆盖此路径）。曾因语义模型把函数声明名重复声明进 own scope 致兄弟函数同名碰撞。
#[test]
fn mangled_functions_run_correctly_in_node() {
    if std::process::Command::new("node")
        .arg("--version")
        .output()
        .is_err()
    {
        eprintln!("node 不可用，跳过 mangle e2e");
        return;
    }
    let fs = MemoryFileSystem::from_files([
        (
            "src/index.js",
            "import { compute } from './lib.js';\n\
             export const result = compute(4);",
        ),
        (
            "src/lib.js",
            // helper（本地）与 compute（导出）都是顶层函数声明 → 都被 mangle；compute 调用 helper。
            "function helper(n) { return n * 2; }\n\
             export function compute(n) { return helper(n) + helper(n + 1); }",
        ),
    ]);
    // compute(4) = helper(4) + helper(5) = 8 + 10 = 18
    let mut bundler = IncrementalBundler::new(Arc::new(fs));
    bundler.enable_minify();
    let out = bundler.build(Path::new("src/index.js"));
    assert!(!out.has_errors(), "{:?}", out.diagnostics);

    let dir = std::env::temp_dir().join("wake_bundle_mangle_e2e");
    std::fs::create_dir_all(&dir).unwrap();
    let bundle_path = dir.join("bundle.cjs");
    std::fs::write(&bundle_path, &out.bundle).unwrap();
    let script = format!(
        "const r = require({:?}); if (r.result !== 18) {{ console.error('result=', r.result); process.exit(2); }} process.stdout.write('OK');",
        bundle_path.to_string_lossy()
    );
    let output = std::process::Command::new("node")
        .arg("-e")
        .arg(&script)
        .output()
        .unwrap();
    assert!(
        output.status.success() && output.stdout == b"OK",
        "mangle 后 node 执行失败 status={:?} stderr={}\n--- bundle ---\n{}",
        output.status.code(),
        String::from_utf8_lossy(&output.stderr),
        out.bundle,
    );
}

#[test]
fn unresolved_dependency_reports_error() {
    let fs = MemoryFileSystem::from_files([("a.js", "import x from './missing.js';")]);
    let out = Bundler::new(Arc::new(fs)).build(Path::new("a.js"));
    assert!(out.has_errors());
    assert!(
        out.diagnostics
            .iter()
            .any(|d| d.message.contains("missing.js")
                && d.path.as_deref().is_some_and(|path| path.ends_with("a.js")))
    );
}

#[test]
fn parser_diagnostic_reports_its_module_path() {
    let fs = MemoryFileSystem::from_files([("broken.tsx", "export const view = <div>;")]);
    let out = Bundler::new(Arc::new(fs)).build(Path::new("broken.tsx"));
    let diagnostic = out
        .diagnostics
        .iter()
        .find(|diagnostic| diagnostic.is_error())
        .unwrap();
    assert_eq!(diagnostic.path.as_deref(), Some("broken.tsx"));
}

#[test]
fn bundle_runs_in_node() {
    // 需要 node；不可用则跳过（仍保留结构测试覆盖）。
    if std::process::Command::new("node")
        .arg("--version")
        .output()
        .is_err()
    {
        eprintln!("node 不可用，跳过 e2e 执行断言");
        return;
    }

    let out = Bundler::new(Arc::new(fixture())).build(Path::new("src/index.js"));
    assert!(!out.has_errors(), "{:?}", out.diagnostics);

    let dir = std::env::temp_dir().join("wake_bundle_e2e");
    std::fs::create_dir_all(&dir).unwrap();
    let bundle_path = dir.join("bundle.cjs");
    std::fs::write(&bundle_path, &out.bundle).unwrap();

    // require 产物，断言入口导出的 result === 10（add(2,3)=5 + "hello".length=5）。
    let script = format!(
        "const r = require({:?}); if (r.result !== 10) {{ console.error('result=', r.result); process.exit(2); }} process.stdout.write('OK');",
        bundle_path.to_string_lossy()
    );
    let output = std::process::Command::new("node")
        .arg("-e")
        .arg(&script)
        .output()
        .unwrap();
    assert!(
        output.status.success() && output.stdout == b"OK",
        "node 执行失败\nstatus={:?}\nstdout={}\nstderr={}\n--- bundle ---\n{}",
        output.status.code(),
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr),
        out.bundle
    );
}

#[test]
fn json_import_runs_in_node() {
    if std::process::Command::new("node")
        .arg("--version")
        .output()
        .is_err()
    {
        eprintln!("node 不可用，跳过 JSON e2e");
        return;
    }
    let fs = MemoryFileSystem::from_files([
        (
            "src/index.js",
            "import cfg from './data.json';\n\
             export const result = cfg.value + cfg.list.length;",
        ),
        ("src/data.json", "{ \"value\": 40, \"list\": [1, 2] }"),
    ]);
    let mut bundler = IncrementalBundler::new(Arc::new(fs));
    let out = bundler.build(Path::new("src/index.js"));
    assert!(!out.has_errors(), "{:?}", out.diagnostics);
    assert_eq!(out.module_count, 2);

    let dir = std::env::temp_dir().join("wake_bundle_json_e2e");
    std::fs::create_dir_all(&dir).unwrap();
    let bundle_path = dir.join("bundle.cjs");
    std::fs::write(&bundle_path, &out.bundle).unwrap();

    // cfg.value(40) + cfg.list.length(2) = 42。
    let script = format!(
        "const r = require({:?}); if (r.result !== 42) {{ console.error('result=', r.result); process.exit(2); }} process.stdout.write('OK');",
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
fn asset_import_inlines_as_data_uri() {
    // PNG 魔数字节 + 少量数据；应内联为 data URI 字符串默认导出。
    let png_bytes: &[u8] = &[0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a, 0x01, 0x02];
    let fs = MemoryFileSystem::new();
    fs.insert(
        "src/index.js",
        "import logo from './logo.png';\nexport const url = logo;",
    );
    fs.insert("src/logo.png", png_bytes.to_vec());

    let mut bundler = IncrementalBundler::new(Arc::new(fs));
    let out = bundler.build(Path::new("src/index.js"));
    assert!(!out.has_errors(), "{:?}", out.diagnostics);
    assert_eq!(out.module_count, 2);
    assert!(
        out.bundle.contains("data:image/png;base64,"),
        "资源应内联为 data URI:\n{}",
        out.bundle
    );
}

/// index 只用 util 的 `used`；util 另有未用的 `unused` / `helper`。
fn shake_fixture() -> MemoryFileSystem {
    MemoryFileSystem::from_files([
        (
            "src/index.js",
            "import { used } from './util.js';\nexport const result = used + 1;",
        ),
        (
            "src/util.js",
            "export const used = 10;\n\
             export const unused = 20;\n\
             export function helper() { return 99; }",
        ),
    ])
}

/// 把全部 chunk 写盘并返回 entry chunk 的绝对路径（供 node require）。
fn write_chunks(out: &crate::BuildOutput, dir: &Path) -> std::path::PathBuf {
    std::fs::create_dir_all(dir).unwrap();
    for c in &out.chunks {
        std::fs::write(dir.join(&c.file_name), &c.code).unwrap();
    }
    dir.join(&out.entry().file_name)
}

fn node_available() -> bool {
    std::process::Command::new("node")
        .arg("--version")
        .output()
        .is_ok()
}

/// Fixture A：入口动态 import lazy。
fn split_fixture() -> MemoryFileSystem {
    MemoryFileSystem::from_files([
        (
            "src/index.js",
            "export const eager = 1;\n\
             export async function load() { const m = await import('./lazy.js'); return m.value + m.helper(); }",
        ),
        (
            "src/lazy.js",
            "export const value = 40;\nexport function helper() { return 2; }",
        ),
    ])
}

/// 解码 Base64 VLQ 段序列 → `(gen_line, gen_col, src_index, src_line, src_col, name_index)` 列表。
/// 测试自带解码器：不引第三方依赖也能独立验证编码正确性（避免"自己编自己解"的同义反复，
/// 解码逻辑按 Source Map V3 规范独立实现）。
fn decode_mappings(s: &str) -> Vec<(u32, u32, u32, u32, u32, Option<u32>)> {
    fn b64(c: u8) -> i64 {
        match c {
            b'A'..=b'Z' => (c - b'A') as i64,
            b'a'..=b'z' => (c - b'a') as i64 + 26,
            b'0'..=b'9' => (c - b'0') as i64 + 52,
            b'+' => 62,
            b'/' => 63,
            _ => panic!("非法 base64 字符: {}", c as char),
        }
    }
    let mut out = Vec::new();
    let (mut gl, mut si, mut sl, mut sc, mut ni) = (0i64, 0i64, 0i64, 0i64, 0i64);
    for line in s.split(';') {
        // 产物列每行归零（规范：仅此字段跨行重置，其余三者全局连续差分）
        let mut gc = 0i64;
        if line.is_empty() {
            gl += 1;
            continue;
        }
        for seg in line.split(',') {
            if seg.is_empty() {
                continue;
            }
            let bytes = seg.as_bytes();
            let mut vals = Vec::new();
            let mut i = 0;
            while i < bytes.len() {
                let (mut result, mut shift) = (0i64, 0);
                loop {
                    let d = b64(bytes[i]);
                    i += 1;
                    result |= (d & 0x1f) << shift;
                    shift += 5;
                    if d & 0x20 == 0 {
                        break;
                    }
                }
                // 最低位是符号位
                let neg = result & 1 == 1;
                let v = result >> 1;
                vals.push(if neg { -v } else { v });
            }
            assert!(
                matches!(vals.len(), 1 | 4 | 5),
                "source-map segment must contain one, four, or five fields: {seg}"
            );
            gc += vals[0];
            if vals.len() == 1 {
                // A V3 one-field segment ends the preceding source association. It advances only
                // generated-column state and deliberately contributes no source tuple here.
                continue;
            }
            si += vals[1];
            sl += vals[2];
            sc += vals[3];
            let name_index = if vals.len() == 5 {
                ni += vals[4];
                Some(ni as u32)
            } else {
                None
            };
            out.push((
                gl as u32, gc as u32, si as u32, sl as u32, sc as u32, name_index,
            ));
        }
        gl += 1;
    }
    out
}

const CRAB_CSS_PKG_JSON: &str = r#"{"name":"@crab-dev/css","version":"0.1.16","main":"index.js"}"#;
const CRAB_CSS_INDEX: &str = "export const css = () => { throw new Error('css should be compiled away'); };\n\
     export const keyframes = css; export const globalStyle = css;\n\
     export const createVar = () => 'runtime-var';\n\
     export const assignVars = (values) => values;\n\
     export const defineTokens = (value) => value;\n\
     export const cx = (...a) => a.filter(Boolean).join(' ');\n";
