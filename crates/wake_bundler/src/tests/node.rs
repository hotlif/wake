use super::*;

#[test]
fn node_builtin_is_externalized() {
    // Node 内置模块（含 `node:` 前缀）不打进 bundle，保留为外部 require，且不报错。
    let fs = MemoryFileSystem::from_files([
        (
            "src/index.js",
            "import { read } from './lib.js';\nexport const r = read();",
        ),
        (
            "src/lib.js",
            "const fs = require('fs');\n\
             const p = require('node:path');\n\
             export function read() { return typeof fs + typeof p; }",
        ),
    ]);
    let mut bundler = IncrementalBundler::new(Arc::new(fs));
    bundler.set_platform(BuildPlatform::Node);
    let out = bundler.build(Path::new("src/index.js"));
    assert!(
        !out.has_errors(),
        "Node 内置应外部化而非报错: {:?}",
        out.diagnostics
    );
    // 外部请求通过 closed runtime service 发出，不进入内部模块 id 图。
    assert!(
        out.bundle.contains("__wake_require__.external(\"fs\")"),
        "{}",
        out.bundle
    );
    assert!(
        out.bundle
            .contains("__wake_require__.external(\"node:path\")"),
        "{}",
        out.bundle
    );
    // 只有 index + lib 两个模块（fs / node:path 未进图）。
    assert_eq!(out.module_count, 2);
}

#[test]
fn node_commonjs_bundle_keeps_explicit_external_and_strict_entry_export() {
    let fs = MemoryFileSystem::from_files([(
        "src/index.ts",
        "import * as vscode from 'vscode'; export const kind = typeof vscode;",
    )]);
    let mut bundler = IncrementalBundler::new(Arc::new(fs));
    bundler
        .set_platform(BuildPlatform::Node)
        .set_module_format(ModuleFormat::CommonJs)
        .set_external_packages(vec!["vscode".to_string()])
        .set_target_env(TargetEnv::new(vec![
            wake_transform_ecma_env::BrowserTarget::new("node", "20"),
        ]));
    let out = bundler.build(Path::new("src/index.ts"));
    assert!(!out.has_errors(), "{:?}", out.diagnostics);
    assert!(
        out.bundle.contains("__wake_require__.external(\"vscode\")"),
        "{}",
        out.bundle
    );
    assert!(out.bundle.contains("module.exports = __wake_entry__"));
    assert!(!out.bundle.contains("root.__wake_entry__"));
}

#[test]
fn external_package_matches_subpaths_but_not_similar_package_names() {
    let fs = MemoryFileSystem::from_files([
        (
            "src/index.ts",
            "import api from 'vscode/languages'; import value from 'vscode-test'; \
             export default [typeof api, value];",
        ),
        (
            "node_modules/vscode-test/package.json",
            r#"{"main":"./index.js"}"#,
        ),
        (
            "node_modules/vscode-test/index.js",
            "export default 'INTERNAL_SIMILAR_PACKAGE';",
        ),
    ]);
    let mut bundler = IncrementalBundler::new(Arc::new(fs));
    bundler
        .set_platform(BuildPlatform::Node)
        .set_module_format(ModuleFormat::CommonJs)
        .set_external_packages(vec!["vscode".to_string()]);

    let out = bundler.build(Path::new("src/index.ts"));
    assert!(!out.has_errors(), "{:?}", out.diagnostics);
    assert!(
        out.bundle
            .contains("__wake_require__.external(\"vscode/languages\")"),
        "{}",
        out.bundle
    );
    assert!(out.bundle.contains("INTERNAL_SIMILAR_PACKAGE"));
    assert_eq!(out.module_count, 2);
}

#[test]
fn platform_format_and_external_changes_invalidate_a_long_lived_bundler() {
    let fs = MemoryFileSystem::from_files([
        (
            "src/index.js",
            "import value from 'host-api'; export default value;",
        ),
        (
            "node_modules/host-api/package.json",
            r#"{"main":"./index.js"}"#,
        ),
        (
            "node_modules/host-api/index.js",
            "export default 'INTERNAL_HOST_API';",
        ),
    ]);
    let mut bundler = IncrementalBundler::new(Arc::new(fs));
    let browser = bundler.build(Path::new("src/index.js"));
    assert!(!browser.has_errors(), "{:?}", browser.diagnostics);
    assert!(browser.bundle.contains("INTERNAL_HOST_API"));
    assert!(browser.bundle.contains("root.__wake_entry__"));

    bundler
        .set_platform(BuildPlatform::Node)
        .set_module_format(ModuleFormat::CommonJs)
        .set_external_packages(vec!["host-api".to_string()]);
    let node = bundler.build(Path::new("src/index.js"));
    assert!(!node.has_errors(), "{:?}", node.diagnostics);
    assert!(!node.bundle.contains("INTERNAL_HOST_API"));
    assert!(
        node.bundle
            .contains("__wake_require__.external(\"host-api\")")
    );
    assert!(node.bundle.contains("module.exports = __wake_entry__"));
    assert!(!node.bundle.contains("root.__wake_entry__"));
}

#[test]
fn node_bundle_rejects_browser_resources_with_the_resource_path() {
    let fs = MemoryFileSystem::from_files([
        (
            "src/index.ts",
            "import './theme.css'; export const ok = true;",
        ),
        ("src/theme.css", "body { color: rebeccapurple; }"),
    ]);
    let mut bundler = IncrementalBundler::new(Arc::new(fs));
    bundler
        .set_platform(BuildPlatform::Node)
        .set_module_format(ModuleFormat::CommonJs);

    let out = bundler.build(Path::new("src/index.ts"));
    let diagnostic = out
        .diagnostics
        .iter()
        .find(|diagnostic| diagnostic.code.as_deref() == Some("WAKE0303"))
        .unwrap_or_else(|| panic!("应有 Node 资源诊断: {:?}", out.diagnostics));
    assert!(out.has_errors());
    assert!(
        diagnostic
            .path
            .as_deref()
            .is_some_and(|path| path.replace('\\', "/") == "src/index.ts"),
        "{:?}",
        diagnostic.path
    );
    assert!(!diagnostic.labels.is_empty(), "{diagnostic:?}");
}

#[test]
fn commonjs_bundle_allows_top_level_await_behind_dynamic_import() {
    let fs = MemoryFileSystem::from_files([
        (
            "src/index.ts",
            "export const load = () => import('./async.js');",
        ),
        (
            "src/async.js",
            "const value = await Promise.resolve(42); export default value;",
        ),
    ]);
    let mut bundler = IncrementalBundler::new(Arc::new(fs));
    bundler
        .set_platform(BuildPlatform::Node)
        .set_module_format(ModuleFormat::CommonJs);

    let out = bundler.build(Path::new("src/index.ts"));
    assert!(!out.has_errors(), "{:?}", out.diagnostics);
}

#[test]
fn commonjs_bundle_rejects_top_level_await_in_static_graph() {
    let fs = MemoryFileSystem::from_files([
        (
            "src/index.ts",
            "import value from './async.js'; export default value;",
        ),
        (
            "src/async.js",
            "const value = await Promise.resolve(42); export default value;",
        ),
    ]);
    let mut bundler = IncrementalBundler::new(Arc::new(fs));
    bundler
        .set_platform(BuildPlatform::Node)
        .set_module_format(ModuleFormat::CommonJs);

    let out = bundler.build(Path::new("src/index.ts"));
    assert!(out.has_errors());
    assert!(
        out.diagnostics
            .iter()
            .any(|diagnostic| diagnostic.code.as_deref() == Some("WAKE0304")),
        "{:?}",
        out.diagnostics
    );
}

#[test]
fn commonjs_bundle_rejects_require_of_top_level_await_module() {
    let fs = MemoryFileSystem::from_files([
        (
            "src/index.js",
            "const value = require('./async.js'); module.exports = value;",
        ),
        (
            "src/async.js",
            "const value = await Promise.resolve(42); export default value;",
        ),
    ]);
    let mut bundler = IncrementalBundler::new(Arc::new(fs));
    bundler
        .set_platform(BuildPlatform::Node)
        .set_module_format(ModuleFormat::CommonJs);

    let out = bundler.build(Path::new("src/index.js"));
    let diagnostic = out
        .diagnostics
        .iter()
        .find(|diagnostic| diagnostic.code.as_deref() == Some("WAKE0304"))
        .unwrap_or_else(|| panic!("expected require/TLA diagnostic: {:?}", out.diagnostics));
    assert!(out.has_errors());
    assert!(!diagnostic.labels.is_empty(), "{diagnostic:?}");
}

#[test]
fn commonjs_tla_diagnostic_uses_optimizer_retained_require_edges() {
    let fs = MemoryFileSystem::from_files([
        (
            "src/index.js",
            "module.exports=FLAG?require('./sync.js'):require('./async.js');",
        ),
        ("src/sync.js", "module.exports=42;"),
        (
            "src/async.js",
            "const value=await Promise.resolve(1);export default value;",
        ),
    ]);
    let mut bundler = IncrementalBundler::new(Arc::new(fs));
    bundler
        .set_platform(BuildPlatform::Node)
        .set_module_format(ModuleFormat::CommonJs)
        .set_define(vec![("FLAG".into(), "true".into())])
        .enable_minify()
        .enable_dead_module_elimination();

    let output = bundler.build(Path::new("src/index.js"));

    assert!(!output.has_errors(), "{:?}", output.diagnostics);
    assert_eq!(
        output.module_count, 2,
        "dead async require target must be pruned"
    );
}

/// 混合 fixture：ESM 入口默认 + 命名导入一个纯 CJS 包（`module.exports = {...}`）。
fn cjs_interop_fixture() -> MemoryFileSystem {
    MemoryFileSystem::from_files([
        (
            "index.js",
            "import lib from './lib.js';\n\
             import { helper } from './lib.js';\n\
             import * as ns from './lib.js';\n\
             export const r = lib.value + helper() + ns.default.value;",
        ),
        // 纯 CJS 模块：无 ESM 语法 → 不标记 __esModule → 默认导入取整个 exports。
        (
            "lib.js",
            "module.exports = { value: 40, helper: function() { return 2; } };",
        ),
    ])
}

#[test]
fn cjs_interop_structure() {
    let out = IncrementalBundler::new(Arc::new(cjs_interop_fixture())).build(Path::new("index.js"));
    assert!(!out.has_errors(), "{:?}", out.diagnostics);
    // Default interop is an inline marker check; namespace interop uses the closed Object service.
    assert!(out.bundle.contains(".__esModule ?"), "{}", out.bundle);
    assert!(
        out.bundle.contains("__wake_require__.objectAssign({},"),
        "{}",
        out.bundle
    );
    assert!(!out.bundle.contains("__wake_interop_default"));
    assert!(!out.bundle.contains("__wake_interop_star"));
    // ESM 入口标记 __esModule；纯 CJS 的 lib 不标记（整个 bundle 只此一处 defineProperty 标记）。
    assert_eq!(
        out.bundle
            .matches("__wake_require__.objectDefineProperty(exports, \"__esModule\"")
            .count(),
        1,
        "只有 ESM 模块 index 应被标记 __esModule，纯 CJS 的 lib 不标记"
    );
}

#[test]
fn cjs_default_import_runs_in_node() {
    if std::process::Command::new("node")
        .arg("--version")
        .output()
        .is_err()
    {
        eprintln!("node 不可用，跳过 CJS interop e2e");
        return;
    }
    let out = IncrementalBundler::new(Arc::new(cjs_interop_fixture())).build(Path::new("index.js"));
    assert!(!out.has_errors(), "{:?}", out.diagnostics);

    let dir = std::env::temp_dir().join("wake_bundle_cjs_e2e");
    std::fs::create_dir_all(&dir).unwrap();
    let bundle_path = dir.join("bundle.cjs");
    std::fs::write(&bundle_path, &out.bundle).unwrap();

    // r = lib.value(40，默认导入取整个 CJS exports) + helper()(2) + ns.default.value(40) = 82。
    let script = format!(
        "const r = require({:?}); if (r.r !== 82) {{ console.error('r=', r.r); process.exit(2); }} process.stdout.write('OK');",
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
