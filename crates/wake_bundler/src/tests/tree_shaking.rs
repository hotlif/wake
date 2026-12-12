use super::*;

#[test]
fn tree_shaking_removes_unused_exports() {
    let mut bundler = IncrementalBundler::new(Arc::new(shake_fixture()));
    bundler.enable_tree_shaking();
    let out = bundler.build(Path::new("src/index.js"));
    assert!(!out.has_errors(), "{:?}", out.diagnostics);
    // used 保留；unused / helper 被移除。
    assert!(out.bundle.contains("used"), "used 应保留:\n{}", out.bundle);
    assert!(
        !out.bundle.contains("unused"),
        "unused 应被 tree-shaking 移除:\n{}",
        out.bundle
    );
    assert!(
        !out.bundle.contains("helper"),
        "helper 应被 tree-shaking 移除:\n{}",
        out.bundle
    );
}

#[test]
fn tree_shaking_off_keeps_all_exports() {
    // 默认关闭 → 全保留（对照）。
    let mut bundler = IncrementalBundler::new(Arc::new(shake_fixture()));
    let out = bundler.build(Path::new("src/index.js"));
    assert!(out.bundle.contains("unused"), "关闭时应保留 unused");
    assert!(out.bundle.contains("helper"), "关闭时应保留 helper");
}

#[test]
fn tree_shaking_preserves_correctness_in_node() {
    if std::process::Command::new("node")
        .arg("--version")
        .output()
        .is_err()
    {
        eprintln!("node 不可用，跳过 tree-shaking e2e");
        return;
    }
    let mut bundler = IncrementalBundler::new(Arc::new(shake_fixture()));
    bundler.enable_tree_shaking();
    let out = bundler.build(Path::new("src/index.js"));
    assert!(!out.has_errors(), "{:?}", out.diagnostics);

    let dir = std::env::temp_dir().join("wake_bundle_shake_e2e");
    std::fs::create_dir_all(&dir).unwrap();
    let bundle_path = dir.join("bundle.cjs");
    std::fs::write(&bundle_path, &out.bundle).unwrap();

    // result = used(10) + 1 = 11——shake 掉 unused/helper 后语义不变。
    let script = format!(
        "const r = require({:?}); if (r.result !== 11) {{ console.error('result=', r.result); process.exit(2); }} process.stdout.write('OK');",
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
fn tree_shaking_keeps_side_effect_module() {
    // 仅副作用导入的模块：其未用导出被剪，但顶层副作用语句保留、模块仍进图。
    let fs = MemoryFileSystem::from_files([
        (
            "src/index.js",
            "import './effect.js';\nexport const ok = 1;",
        ),
        (
            "src/effect.js",
            "globalThis.__hit = true;\nexport const unusedExport = 42;",
        ),
    ]);
    let mut bundler = IncrementalBundler::new(Arc::new(fs));
    bundler.enable_tree_shaking();
    let out = bundler.build(Path::new("src/index.js"));
    assert!(!out.has_errors(), "{:?}", out.diagnostics);
    assert_eq!(out.module_count, 2, "副作用模块仍进图");
    // 副作用保留；未用导出移除。
    assert!(out.bundle.contains("globalThis.__hit"), "{}", out.bundle);
    assert!(
        !out.bundle.contains("unusedExport"),
        "未用导出应移除:\n{}",
        out.bundle
    );
}

#[test]
fn tree_shaking_removes_unused_class_export_but_preserves_class_evaluation() {
    let fs = MemoryFileSystem::from_files([
        (
            "src/index.js",
            "import './effect.js';export const hits=globalThis.__classHits;",
        ),
        (
            "src/effect.js",
            "globalThis.__classHits=0;export class Unused extends (globalThis.__classHits++,Object){static{globalThis.__classHits++}}",
        ),
    ]);
    let mut bundler = IncrementalBundler::new(Arc::new(fs));
    bundler.enable_tree_shaking();
    let output = bundler.build(Path::new("src/index.js"));
    assert!(!output.has_errors(), "{:?}", output.diagnostics);
    assert!(
        output.bundle.contains("class Unused"),
        "effectful class definition was removed: {}",
        output.bundle
    );
    assert!(
        !output.bundle.contains("exports[\"Unused\"]"),
        "unused public binding survived: {}",
        output.bundle
    );

    if node_available() {
        let directory = std::env::temp_dir().join(format!(
            "wake_tree_shaken_class_effect_{}",
            std::process::id()
        ));
        std::fs::create_dir_all(&directory).unwrap();
        let bundle_path = directory.join("bundle.cjs");
        std::fs::write(&bundle_path, &output.bundle).unwrap();
        let script = format!(
            "process.stdout.write(String(require({:?}).hits))",
            bundle_path.to_string_lossy()
        );
        let observed = std::process::Command::new("node")
            .arg("-e")
            .arg(script)
            .output()
            .unwrap();
        assert!(observed.status.success(), "{:?}", observed);
        assert_eq!(observed.stdout, b"2", "class evaluation order changed");
    }
}

#[test]
fn tree_shaking_second_build_still_cached() {
    // Tree Shaking 开启下，第二遍构建仍应全缓存命中（keep 集稳定 → linker cell no-op）。
    let mut bundler = IncrementalBundler::new(Arc::new(shake_fixture()));
    bundler.enable_tree_shaking();
    let _ = bundler.build(Path::new("src/index.js"));
    let after_first = bundler.task_exec_count();
    let out2 = bundler.build(Path::new("src/index.js"));
    assert!(!out2.has_errors());
    assert_eq!(
        bundler.task_exec_count(),
        after_first,
        "第二遍构建（tree-shaking 开）应 100% 命中缓存"
    );
}
