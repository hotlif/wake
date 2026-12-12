use super::*;

/// 造一个和 `fixture` 结构一致、但可改 msg 内容的 fs（用于失效测试）。
fn fixture_with_msg(msg: &str) -> MemoryFileSystem {
    MemoryFileSystem::from_files([
        (
            "src/index.js",
            "import { add } from './math.js';\n\
             import msg from './msg.js';\n\
             export const result = add(2, 3) + msg.length;",
        ),
        ("src/math.js", "export function add(a, b) { return a + b; }"),
        ("src/msg.js", msg),
    ])
}

#[test]
fn persistent_cache_missing_and_incompatible_files_are_silent() {
    for incompatible in [false, true] {
        let directory = tempfile::tempdir().unwrap();
        let cache_path = directory.path().join("cache.bin");
        if incompatible {
            let mut header = b"WKC1".to_vec();
            header.extend_from_slice(&u32::MAX.to_le_bytes());
            std::fs::write(&cache_path, header).unwrap();
        }

        let mut bundler = IncrementalBundler::new(Arc::new(fixture()));
        bundler.enable_persistent_cache(cache_path);
        let output = bundler.build(Path::new("src/index.js"));

        assert!(!output.has_errors(), "{:?}", output.diagnostics);
        assert!(
            wake_cache_diagnostics(&output).is_empty(),
            "normal cache misses must be silent: {:?}",
            output.diagnostics
        );
    }
}

#[test]
fn persistent_cache_corruption_and_io_warn_once_without_failing_the_build() {
    let corrupt_directory = tempfile::tempdir().unwrap();
    let corrupt_path = corrupt_directory.path().join("cache.bin");
    std::fs::write(&corrupt_path, b"corrupt").unwrap();
    let mut corrupt = IncrementalBundler::new(Arc::new(fixture()));
    corrupt.enable_persistent_cache(corrupt_path.clone());
    let corrupt_output = corrupt.build(Path::new("src/index.js"));
    let warnings = wake_cache_diagnostics(&corrupt_output);
    assert!(
        !corrupt_output.has_errors(),
        "{:?}",
        corrupt_output.diagnostics
    );
    assert_eq!(warnings.len(), 1, "{:?}", corrupt_output.diagnostics);
    assert_eq!(warnings[0].severity, Severity::Warning);
    assert_eq!(
        warnings[0].path.as_deref(),
        Some(corrupt_path.to_string_lossy().as_ref())
    );
    assert!(warnings[0].notes.iter().any(|note| note.contains("损坏")));
    assert!(
        warnings[0]
            .notes
            .iter()
            .any(|note| note.contains("原子替换"))
    );

    let mut repaired = IncrementalBundler::new(Arc::new(fixture()));
    repaired.enable_persistent_cache(corrupt_path);
    let repaired_output = repaired.build(Path::new("src/index.js"));
    assert!(
        wake_cache_diagnostics(&repaired_output).is_empty(),
        "the repaired cache must load silently: {:?}",
        repaired_output.diagnostics
    );
    assert_eq!(repaired.task_exec_count(), 0);

    let io_directory = tempfile::tempdir().unwrap();
    let io_path = io_directory.path().join("cache-as-directory");
    std::fs::create_dir(&io_path).unwrap();
    let mut io_failure = IncrementalBundler::new(Arc::new(fixture()));
    io_failure.enable_persistent_cache(io_path.clone());
    let io_output = io_failure.build(Path::new("src/index.js"));
    let warnings = wake_cache_diagnostics(&io_output);
    assert!(!io_output.has_errors(), "{:?}", io_output.diagnostics);
    assert_eq!(warnings.len(), 1, "{:?}", io_output.diagnostics);
    assert_eq!(warnings[0].severity, Severity::Warning);
    assert_eq!(
        warnings[0].path.as_deref(),
        Some(io_path.to_string_lossy().as_ref())
    );
    assert!(warnings[0].notes.iter().any(|note| note.contains("I/O")));
    assert!(warnings[0].notes.iter().any(|note| note.contains("写入")));
}

#[test]
fn persistent_cache_store_failure_retries_dirty_state_on_the_next_build() {
    let directory = tempfile::tempdir().unwrap();
    let cache_path = directory.path().join("cache.bin");
    let lock_path = directory.path().join("cache.bin.lock");
    std::fs::create_dir(&lock_path).unwrap();

    let mut bundler = IncrementalBundler::new(Arc::new(fixture()));
    bundler.enable_persistent_cache(cache_path.clone());
    let failed_store = bundler.build(Path::new("src/index.js"));
    let warnings = wake_cache_diagnostics(&failed_store);
    assert!(!failed_store.has_errors(), "{:?}", failed_store.diagnostics);
    assert_eq!(warnings.len(), 1, "{:?}", failed_store.diagnostics);
    assert!(
        warnings[0]
            .notes
            .iter()
            .any(|note| { note.contains("写入") && note.contains("后续构建将重试") })
    );
    assert!(!cache_path.exists());

    std::fs::remove_dir(&lock_path).unwrap();
    let retried = bundler.build(Path::new("src/index.js"));
    assert!(!retried.has_errors(), "{:?}", retried.diagnostics);
    assert!(
        wake_cache_diagnostics(&retried).is_empty(),
        "successful retry must be silent: {:?}",
        retried.diagnostics
    );
    assert!(cache_path.is_file());

    let mut warm = IncrementalBundler::new(Arc::new(fixture()));
    warm.enable_persistent_cache(cache_path);
    let warm_output = warm.build(Path::new("src/index.js"));
    assert!(!warm_output.has_errors(), "{:?}", warm_output.diagnostics);
    assert!(wake_cache_diagnostics(&warm_output).is_empty());
    assert_eq!(warm.task_exec_count(), 0);
}

#[test]
fn persistent_cache_skips_parse_and_codegen_on_fresh_process() {
    let directory = tempfile::tempdir().unwrap();
    let cache_path = directory.path().join("cache.bin");

    // 参照：无缓存产物。
    let ref_out = IncrementalBundler::new(Arc::new(fixture())).build(Path::new("src/index.js"));
    assert!(!ref_out.has_errors());

    // 首遍（冷缓存）：正常 parse/optimize/body，落盘缓存；产物须与无缓存逐字节一致。
    let mut b1 = IncrementalBundler::new(Arc::new(fixture()));
    b1.enable_persistent_cache(cache_path.clone());
    let out1 = b1.build(Path::new("src/index.js"));
    assert!(!out1.has_errors());
    assert_eq!(out1.bundle, ref_out.bundle, "开缓存首遍须与无缓存产物一致");
    assert_eq!(
        b1.task_exec_count(),
        9,
        "首遍冷缓存：3 parse + 3 optimize + 3 body"
    );
    assert_eq!(b1.load_exec_count(), 3, "冷缓存必须真实读取全部源码");

    // 第二遍：**全新 bundler（新引擎，内存 memo 为空）**，从磁盘载入热缓存。
    let mut b2 = IncrementalBundler::new(Arc::new(fixture()));
    b2.enable_persistent_cache(cache_path.clone());
    let out2 = b2.build(Path::new("src/index.js"));
    assert!(!out2.has_errors());
    assert_eq!(out2.bundle, ref_out.bundle, "热缓存新进程产物须逐字节一致");
    assert_eq!(
        b2.task_exec_count(),
        0,
        "热缓存：parse + codegen 全部跳过（磁盘命中），零引擎任务"
    );
    assert_eq!(
        b2.load_exec_count(),
        3,
        "fresh process 必须真实读取源码，再以 content hash 命中派生缓存"
    );
}

#[test]
fn persistent_cache_isolated_by_css_in_js_mode() {
    let unique = format!(
        "wake_pcache_css_in_js_variant_{}_{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .expect("system clock must be after Unix epoch")
            .as_nanos(),
    );
    let root = std::env::temp_dir().join(unique);
    let package = root.join("node_modules/@crab-dev/css");
    let source = root.join("src");
    std::fs::create_dir_all(&package).unwrap();
    std::fs::create_dir_all(&source).unwrap();
    std::fs::write(package.join("package.json"), CRAB_CSS_PKG_JSON).unwrap();
    std::fs::write(package.join("index.js"), CRAB_CSS_INDEX).unwrap();
    std::fs::write(
        source.join("index.tsx"),
        "import { css } from '@crab-dev/css';\n\
         export const box = css`color: rebeccapurple;`;",
    )
    .unwrap();
    let entry = source.join("index.tsx");
    let cache_path = root.join("cache.bin");

    // Process one writes derived facts with CSS-in-JS disabled.
    let mut disabled = IncrementalBundler::new(Arc::new(OsFileSystem));
    disabled
        .enable_dead_module_elimination()
        .enable_persistent_cache(cache_path.clone());
    let disabled_output = disabled.build(&entry);
    assert!(
        !disabled_output.has_errors(),
        "{:?}",
        disabled_output.diagnostics
    );
    assert!(
        disabled_output
            .bundle
            .contains("css should be compiled away"),
        "disabled build must retain the runtime module: {}",
        disabled_output.bundle
    );

    // Process two changes only the semantic CSS mode while reusing the same disk cache.
    let mut cached_enabled = IncrementalBundler::new(Arc::new(OsFileSystem));
    cached_enabled
        .enable_css_in_js()
        .enable_dead_module_elimination()
        .enable_persistent_cache(cache_path.clone());
    let cached_output = cached_enabled.build(&entry);

    // A third, cache-free process is the semantic oracle for CSS-in-JS enabled output.
    let mut cold_enabled = IncrementalBundler::new(Arc::new(OsFileSystem));
    cold_enabled
        .enable_css_in_js()
        .enable_dead_module_elimination();
    let cold_output = cold_enabled.build(&entry);

    assert!(
        !cached_output.has_errors(),
        "{:?}",
        cached_output.diagnostics
    );
    assert!(!cold_output.has_errors(), "{:?}", cold_output.diagnostics);

    assert_eq!(
        cached_enabled.load_exec_count(),
        cold_enabled.load_exec_count(),
        "changing CSS-in-JS mode must not reuse derived facts carrying the other mode's content key"
    );
    assert!(
        cached_enabled.load_exec_count() > 0,
        "the enabled build must load real sources before querying derived facts"
    );

    assert_eq!(
        cached_output
            .diagnostics
            .iter()
            .map(|diagnostic| format!("{diagnostic:?}"))
            .collect::<Vec<_>>(),
        cold_output
            .diagnostics
            .iter()
            .map(|diagnostic| format!("{diagnostic:?}"))
            .collect::<Vec<_>>(),
        "cached and cold diagnostics must match"
    );
    assert_eq!(cached_output.bundle, cold_output.bundle);
    assert_eq!(cached_output.module_count, cold_output.module_count);
    assert_eq!(
        cached_output.updated_module_count,
        cold_output.updated_module_count
    );
    assert_eq!(
        cached_output.cached_module_count,
        cold_output.cached_module_count
    );
    assert_eq!(cached_output.entry_chunk, cold_output.entry_chunk);
    assert_eq!(cached_output.chunks.len(), cold_output.chunks.len());
    for (cached, cold) in cached_output.chunks.iter().zip(&cold_output.chunks) {
        assert_eq!(cached.name, cold.name);
        assert_eq!(cached.file_name, cold.file_name);
        assert_eq!(cached.code, cold.code);
        assert_eq!(cached.kind, cold.kind);
        assert_eq!(cached.is_entry, cold.is_entry);
        assert_eq!(cached.chunk_id, cold.chunk_id);
        assert_eq!(cached.module_ids, cold.module_ids);
        assert_eq!(cached.imports, cold.imports);
        assert_eq!(cached.dynamic_imports, cold.dynamic_imports);
        assert_eq!(cached.styles, cold.styles);
        assert_eq!(cached.source_map, cold.source_map);
    }
    assert_eq!(cached_output.assets.len(), cold_output.assets.len());
    for (cached, cold) in cached_output.assets.iter().zip(&cold_output.assets) {
        assert_eq!(cached.file_name, cold.file_name);
        assert_eq!(cached.bytes, cold.bytes);
        assert_eq!(cached.is_css, cold.is_css);
        assert_eq!(cached.owner_module_ids, cold.owner_module_ids);
        assert_eq!(
            cached.unscoped_css_owner_module_ids,
            cold.unscoped_css_owner_module_ids
        );
    }
    assert!(
        !cached_output.bundle.contains("css should be compiled away"),
        "enabled build must eliminate the consumed runtime module"
    );

    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn generated_request_shaped_user_data_survives_readable_and_minified_persistent_cache() {
    let files = || {
        MemoryFileSystem::from_files([
            (
                "src/index.js",
                r#"import { next } from './middle.js';
const text='exports|module.exports|__wake_require__(7)|_r(42)';
const template=`exports|module.exports|__wake_require__(7)|_r(42)`;
/* exports|module.exports|__wake_require__(7)|_r(42) */
const comment='/* exports|module.exports|__wake_require__(7)|_r(42) */';
const regex=/exports\|module\.exports\|__wake_require__\(7\)\|_r\(42\)/;
globalThis.__structuredEmitOrder.push('entry');
export default JSON.stringify([globalThis.__structuredEmitOrder,text,template,comment,regex.source,next]);"#,
            ),
            (
                "src/middle.js",
                "import { value } from './leaf.js';globalThis.__structuredEmitOrder.push('middle');export const next=value+1;",
            ),
            (
                "src/leaf.js",
                "globalThis.__structuredEmitOrder=['leaf'];export const value=41;",
            ),
        ])
    };
    let marker = "exports|module.exports|__wake_require__(7)|_r(42)";
    let expected = serde_json::json!([
        ["leaf", "middle", "entry"],
        marker,
        marker,
        format!("/* {marker} */"),
        r"exports\|module\.exports\|__wake_require__\(7\)\|_r\(42\)",
        42,
    ])
    .to_string();

    for minify in [false, true] {
        let unique = format!(
            "wake_pcache_structured_emit_{}_{}_{}.bin",
            std::process::id(),
            minify,
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .expect("system clock must be after Unix epoch")
                .as_nanos(),
        );
        let cache_path = std::env::temp_dir().join(unique);
        let _ = std::fs::remove_file(&cache_path);

        let configure = |bundler: &mut IncrementalBundler| {
            bundler
                .set_platform(BuildPlatform::Node)
                .set_module_format(ModuleFormat::CommonJs)
                .enable_persistent_cache(cache_path.clone());
            if minify {
                bundler.enable_minify();
            }
        };

        let mut cold = IncrementalBundler::new(Arc::new(files()));
        configure(&mut cold);
        let cold_output = cold.build(Path::new("src/index.js"));
        assert!(!cold_output.has_errors(), "{:?}", cold_output.diagnostics);
        assert_eq!(cold_output.module_count, 3);

        let mut warm = IncrementalBundler::new(Arc::new(files()));
        configure(&mut warm);
        let warm_output = warm.build(Path::new("src/index.js"));
        assert!(!warm_output.has_errors(), "{:?}", warm_output.diagnostics);
        assert_eq!(warm.task_exec_count(), 0, "all module artifacts should hit");
        assert_eq!(warm_output.bundle, cold_output.bundle);

        if node_available() {
            let expected_literal = serde_json::to_string(&expected).unwrap();
            for bundle in [&cold_output.bundle, &warm_output.bundle] {
                let executed = std::process::Command::new("node")
                    .arg("-e")
                    .arg(format!(
                        "{bundle}\nconst value=module.exports.default??module.exports;const expected={expected_literal};if(value!==expected){{console.error(JSON.stringify({{value,expected}}));process.exit(2)}}"
                    ))
                    .output()
                    .expect("node must execute structured emit cache fixture");
                assert!(
                    executed.status.success(),
                    "{}",
                    String::from_utf8_lossy(&executed.stderr)
                );
            }
        }

        let _ = std::fs::remove_file(cache_path);
    }
}

#[test]
fn persistent_cache_keeps_define_selected_dependency_edges_in_sync() {
    let unique = format!(
        "wake_pcache_define_edges_{}_{}.bin",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .expect("system clock must be after Unix epoch")
            .as_nanos(),
    );
    let cache_path = std::env::temp_dir().join(unique);
    let _ = std::fs::remove_file(&cache_path);
    let fs = Arc::new(MemoryFileSystem::from_files([
        (
            "src/index.js",
            "module.exports={result:(FLAG?require('./live.js'):require('./dead.js')).value};",
        ),
        ("src/live.js", "exports.value='live';"),
        ("src/dead.js", "exports.value='dead';"),
    ]));

    let build = |flag: bool| {
        let mut bundler = IncrementalBundler::new(fs.clone());
        bundler
            .enable_minify()
            .enable_dead_module_elimination()
            .set_define(vec![("FLAG".into(), flag.to_string())])
            .enable_persistent_cache(cache_path.clone());
        let output = bundler.build(Path::new("src/index.js"));
        assert!(!output.has_errors(), "{:?}", output.diagnostics);
        assert_eq!(output.module_count, 2);
        (bundler, output)
    };

    let (_, selected_live) = build(true);
    let (selected_dead_bundler, selected_dead) = build(false);
    assert!(
        selected_dead_bundler.task_exec_count() > 0,
        "a changed define must not reuse retained edges from the prior optimizer fingerprint"
    );
    let (warm_bundler, warm_dead) = build(false);
    assert_eq!(
        warm_bundler.task_exec_count(),
        0,
        "the selected edge and module body must both survive a fresh-process cache hit"
    );
    assert_eq!(warm_dead.bundle, selected_dead.bundle);

    if node_available() {
        for (bundle, expected) in [
            (&selected_live.bundle, "live"),
            (&selected_dead.bundle, "dead"),
            (&warm_dead.bundle, "dead"),
        ] {
            let observed = std::process::Command::new("node")
                .arg("-e")
                .arg(format!(
                    "{bundle}\nif(module.exports.result!={expected:?})process.exit(2);"
                ))
                .output()
                .expect("node must execute cached bundle");
            assert!(
                observed.status.success(),
                "cached selected edge failed: {}",
                String::from_utf8_lossy(&observed.stderr)
            );
        }
    }

    let _ = std::fs::remove_file(cache_path);
}

#[test]
fn persistent_body_cache_isolated_by_optimizer_drop_flags() {
    let unique = format!(
        "wake_pcache_optimizer_flags_{}_{}.bin",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .expect("system clock must be after Unix epoch")
            .as_nanos(),
    );
    let cache_path = std::env::temp_dir().join(unique);
    let fs = Arc::new(MemoryFileSystem::from_files([(
        "src/index.js",
        "console.log('visible'); debugger; export const value = 1;",
    )]));

    let mut seed = IncrementalBundler::new(fs.clone());
    seed.enable_minify()
        .enable_persistent_cache(cache_path.clone());
    let baseline = seed.build(Path::new("src/index.js"));
    assert!(!baseline.has_errors(), "{:?}", baseline.diagnostics);
    assert!(baseline.bundle.contains("console"), "{}", baseline.bundle);
    assert!(baseline.bundle.contains("debugger"), "{}", baseline.bundle);

    let mut drop_console = IncrementalBundler::new(fs.clone());
    drop_console
        .enable_minify()
        .enable_drop_console()
        .enable_persistent_cache(cache_path.clone());
    let console_output = drop_console.build(Path::new("src/index.js"));
    assert!(
        !console_output.has_errors(),
        "{:?}",
        console_output.diagnostics
    );
    assert!(
        drop_console.task_exec_count() > 0,
        "drop_console must not reuse the no-drop module body"
    );
    assert!(!console_output.bundle.contains("console.log"));
    assert!(console_output.bundle.contains("debugger"));

    let mut drop_debugger = IncrementalBundler::new(fs.clone());
    drop_debugger
        .enable_minify()
        .enable_drop_debugger()
        .enable_persistent_cache(cache_path.clone());
    let debugger_output = drop_debugger.build(Path::new("src/index.js"));
    assert!(
        !debugger_output.has_errors(),
        "{:?}",
        debugger_output.diagnostics
    );
    assert!(
        drop_debugger.task_exec_count() > 0,
        "drop_debugger must not reuse a body built with another optimizer configuration"
    );
    assert!(debugger_output.bundle.contains("console.log"));
    assert!(!debugger_output.bundle.contains("debugger"));

    let mut fresh = IncrementalBundler::new(fs);
    fresh.enable_minify().enable_drop_debugger();
    let fresh_output = fresh.build(Path::new("src/index.js"));
    assert_eq!(debugger_output.bundle, fresh_output.bundle);

    let _ = std::fs::remove_file(cache_path);
}

#[test]
fn persistent_source_map_cache_is_independent_from_module_body_cache() {
    let unique = format!(
        "wake_pcache_sourcemap_{}_{}.bin",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .expect("system clock must be after Unix epoch")
            .as_nanos(),
    );
    let cache_path = std::env::temp_dir().join(unique);
    let fs = Arc::new(MemoryFileSystem::from_files([(
        "src/index.js",
        "export function answer(longLocalName) { return longLocalName + 2; }",
    )]));

    let mut cold = IncrementalBundler::new(fs.clone());
    cold.enable_minify()
        .enable_sourcemap()
        .enable_persistent_cache(cache_path.clone());
    let cold_output = cold.build(Path::new("src/index.js"));
    assert!(!cold_output.has_errors(), "{:?}", cold_output.diagnostics);
    let cold_map = cold_output
        .entry()
        .source_map
        .as_ref()
        .expect("cold mapped build must emit a source map")
        .clone();
    let cold_map_json: serde_json::Value = serde_json::from_str(&cold_map).unwrap();
    assert!(
        cold_map_json["names"]
            .as_array()
            .expect("names array")
            .iter()
            .any(|name| name.as_str() == Some("longLocalName")),
        "persistent map must contain original identifier names: {cold_map}"
    );

    let mut warm = IncrementalBundler::new(fs.clone());
    warm.enable_minify()
        .enable_sourcemap()
        .enable_persistent_cache(cache_path.clone());
    let warm_output = warm.build(Path::new("src/index.js"));
    assert!(!warm_output.has_errors(), "{:?}", warm_output.diagnostics);
    assert_eq!(
        warm.task_exec_count(),
        0,
        "body and source-map cache hits must skip parse and codegen"
    );
    assert_eq!(warm_output.bundle, cold_output.bundle);
    assert_eq!(
        warm_output.entry().source_map.as_deref(),
        Some(cold_map.as_str())
    );

    let mut body_only = IncrementalBundler::new(fs);
    body_only
        .enable_minify()
        .enable_persistent_cache(cache_path.clone());
    let body_only_output = body_only.build(Path::new("src/index.js"));
    assert!(
        !body_only_output.has_errors(),
        "{:?}",
        body_only_output.diagnostics
    );
    assert_eq!(
        body_only.task_exec_count(),
        0,
        "an unmapped build must reuse the JavaScript body without requiring a map lookup"
    );
    assert_eq!(body_only_output.bundle, cold_output.bundle);
    assert!(body_only_output.entry().source_map.is_none());

    let _ = std::fs::remove_file(cache_path);
}

#[test]
fn persistent_emission_atomically_primes_body_and_mapping_facts_for_a_mapped_build() {
    let unique = format!(
        "wake_pcache_unmapped_then_mapped_{}_{}.bin",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .expect("system clock must be after Unix epoch")
            .as_nanos(),
    );
    let cache_path = std::env::temp_dir().join(unique);
    let _ = std::fs::remove_file(&cache_path);
    let fs = Arc::new(MemoryFileSystem::from_files([(
        "src/index.js",
        "export function answer(longLocalName){return longLocalName+2}",
    )]));

    let mut unmapped = IncrementalBundler::new(fs.clone());
    unmapped
        .enable_minify()
        .enable_persistent_cache(cache_path.clone());
    let plain = unmapped.build(Path::new("src/index.js"));
    assert!(!plain.has_errors(), "{:?}", plain.diagnostics);
    assert!(plain.entry().source_map.is_none());

    let mut mapped = IncrementalBundler::new(fs);
    mapped
        .enable_minify()
        .enable_sourcemap()
        .enable_persistent_cache(cache_path.clone());
    let with_map = mapped.build(Path::new("src/index.js"));

    assert!(!with_map.has_errors(), "{:?}", with_map.diagnostics);
    assert_eq!(
        mapped.task_exec_count(),
        0,
        "map enablement must reuse persisted optimization, body, and mapping facts"
    );
    assert_eq!(plain.entry().code, with_map.entry().code);
    assert!(with_map.entry().source_map.is_some());

    let _ = std::fs::remove_file(cache_path);
}

#[test]
fn persistent_cache_reads_same_stamp_source_before_reusing_derived_facts() {
    let directory = tempfile::tempdir().unwrap();
    let root = directory.path();
    let entry = root.join("index.js");
    let dep = root.join("dep.js");
    std::fs::write(
        &entry,
        "import { value } from './dep.js'; export default value;",
    )
    .unwrap();
    std::fs::write(&dep, "export const value = 42;").unwrap();
    let cache_path = root.join("cache.bin");
    let mut b1 = IncrementalBundler::new(Arc::new(OsFileSystem));
    b1.enable_persistent_cache(cache_path.clone());
    let out1 = b1.build(&entry);
    assert!(!out1.has_errors(), "{:?}", out1.diagnostics);
    assert_eq!(b1.load_exec_count(), 2);

    let original = std::fs::metadata(&dep).unwrap();
    let original_modified = original.modified().unwrap();
    std::fs::write(&dep, "export const value = 99;").unwrap();
    std::fs::File::options()
        .write(true)
        .open(&dep)
        .unwrap()
        .set_times(std::fs::FileTimes::new().set_modified(original_modified))
        .unwrap();
    let replaced = std::fs::metadata(&dep).unwrap();
    assert_eq!(replaced.len(), original.len(), "fixture must preserve size");
    assert_eq!(
        replaced.modified().unwrap(),
        original_modified,
        "fixture must preserve mtime"
    );

    let mut cached = IncrementalBundler::new(Arc::new(OsFileSystem));
    cached.enable_persistent_cache(cache_path);
    let cached_output = cached.build(&entry);
    assert!(
        !cached_output.has_errors(),
        "{:?}",
        cached_output.diagnostics
    );
    assert_eq!(
        cached.load_exec_count(),
        2,
        "a fresh process must read every source before hashing it"
    );
    assert!(
        cached.task_exec_count() > 0,
        "changed content must recompute"
    );
    assert!(
        cached_output.bundle.contains("99"),
        "output must use the replaced source: {}",
        cached_output.bundle
    );

    let cold_output = IncrementalBundler::new(Arc::new(OsFileSystem)).build(&entry);
    assert_eq!(cached_output.bundle, cold_output.bundle);
}

#[test]
fn crab_component_style_add_and_delete_are_observed_across_persistent_cache() {
    let unique = format!(
        "wake_crab_style_cache_{}_{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .expect("系统时间应晚于 Unix epoch")
            .as_nanos(),
    );
    let root = std::env::temp_dir().join(unique);
    let src_dir = root.join("src");
    // 目录名刻意不含 `rc-*`：身份必须来自 package.json，而不是物理路径启发式。
    let package_dir = root.join("packages").join("button-implementation");
    let component_entry = package_dir.join("esm").join("index.mjs");
    let style_dir = package_dir.join("css");
    let style_path = style_dir.join("index.css");
    std::fs::create_dir_all(&src_dir).unwrap();
    std::fs::create_dir_all(component_entry.parent().unwrap()).unwrap();
    std::fs::write(
        src_dir.join("index.js"),
        "import { Button } from '../packages/button-implementation/esm/index.mjs'; export default Button;",
    )
    .unwrap();
    std::fs::write(
        package_dir.join("package.json"),
        r#"{"name":"@crab-dev/rc-button"}"#,
    )
    .unwrap();
    std::fs::write(&component_entry, "export const Button = 'button';").unwrap();
    let entry = src_dir.join("index.js");
    let cache_path = root.join("cache.bin");

    // 第一进程：CSS 尚不存在，loader 读取入口和组件模块。
    let mut without_css = IncrementalBundler::new(Arc::new(OsFileSystem));
    without_css
        .enable_persistent_cache(cache_path.clone())
        .enable_css_extraction();
    let first = without_css.build(&entry);
    assert!(!first.has_errors(), "{:?}", first.diagnostics);
    assert!(!first.assets.iter().any(|asset| asset.is_css));
    assert_eq!(without_css.load_exec_count(), 2);

    // 第二进程：仅新增相邻 CSS。即使 JS 文件和持久缓存未变，loader 仍须重新运行组件
    // 入口并把新样式加入依赖图。
    std::fs::create_dir_all(&style_dir).unwrap();
    std::fs::write(
        &style_path,
        ".rc-button-cache-added { display: inline-flex; }",
    )
    .unwrap();
    let mut with_css = IncrementalBundler::new(Arc::new(OsFileSystem));
    with_css
        .enable_persistent_cache(cache_path.clone())
        .enable_css_extraction();
    let second = with_css.build(&entry);
    assert!(!second.has_errors(), "{:?}", second.diagnostics);
    let css = second
        .assets
        .iter()
        .find(|asset| asset.is_css)
        .map(|asset| String::from_utf8_lossy(&asset.bytes))
        .expect("新增 css/index.css 后必须生成 CSS 产物");
    assert!(css.contains(".rc-button-cache-added"), "{css}");
    assert_eq!(
        with_css.load_exec_count(),
        3,
        "fresh process 必须真实加载项目入口、组件入口与新增 CSS"
    );

    // 第三进程：删除 CSS。真实加载组件入口后不得保留带旧 import 的派生源码。
    std::fs::remove_file(&style_path).unwrap();
    let mut deleted_css = IncrementalBundler::new(Arc::new(OsFileSystem));
    deleted_css
        .enable_persistent_cache(cache_path)
        .enable_css_extraction();
    let third = deleted_css.build(&entry);
    assert!(!third.has_errors(), "{:?}", third.diagnostics);
    assert!(
        !third.assets.iter().any(|asset| asset.is_css),
        "删除 css/index.css 后不得保留陈旧 CSS 产物"
    );
    assert_eq!(
        deleted_css.load_exec_count(),
        2,
        "删除 CSS 后仍应真实加载项目入口与组件入口"
    );

    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn persistent_cache_invalidates_on_content_change() {
    let cache_path = std::env::temp_dir().join("wake_pcache_invalidate.bin");
    let _ = std::fs::remove_file(&cache_path);

    // 用原内容填充缓存。
    let mut b1 = IncrementalBundler::new(Arc::new(fixture_with_msg("export default 'hello';")));
    b1.enable_persistent_cache(cache_path.clone());
    let out1 = b1.build(Path::new("src/index.js"));
    assert!(!out1.has_errors());

    // 全新 bundler，msg.js 内容改了，载入同一缓存文件。
    let mut b2 =
        IncrementalBundler::new(Arc::new(fixture_with_msg("export default 'HELLO_WORLD';")));
    b2.enable_persistent_cache(cache_path.clone());
    let out2 = b2.build(Path::new("src/index.js"));
    assert!(!out2.has_errors());

    // 改动模块 content_key 变 → 摘要+产物均未命中 → 重 parse + 重 codegen（>0 任务）。
    // math.js / index.js 未变仍命中，故不是全量。
    assert!(
        b2.task_exec_count() > 0,
        "改了 msg.js 至少要重算它的 parse+codegen"
    );
    // 产物反映新内容。
    assert!(
        out2.bundle.contains("HELLO_WORLD"),
        "产物须含改后的字符串: {}",
        out2.bundle
    );
    // 与「无缓存直接构建改后内容」逐字节一致（证明缓存不产出陈旧结果）。
    let fresh =
        IncrementalBundler::new(Arc::new(fixture_with_msg("export default 'HELLO_WORLD';")))
            .build(Path::new("src/index.js"));
    assert_eq!(
        out2.bundle, fresh.bundle,
        "热缓存+改动的产物须等于无缓存重建"
    );

    let _ = std::fs::remove_file(&cache_path);
}

#[test]
fn persistent_cache_preserves_tree_shaking_output() {
    let unique = format!(
        "wake_pcache_tree_shaking_{}_{}.bin",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .expect("系统时间应晚于 Unix epoch")
            .as_nanos()
    );
    let cache_path = std::env::temp_dir().join(unique);

    let mut cold = IncrementalBundler::new(Arc::new(shake_fixture()));
    cold.enable_tree_shaking()
        .enable_minify()
        .enable_persistent_cache(cache_path.clone());
    let cold_out = cold.build(Path::new("src/index.js"));
    assert!(!cold_out.has_errors(), "{:?}", cold_out.diagnostics);

    let mut warm = IncrementalBundler::new(Arc::new(shake_fixture()));
    warm.enable_tree_shaking()
        .enable_minify()
        .enable_persistent_cache(cache_path.clone());
    let warm_out = warm.build(Path::new("src/index.js"));
    assert!(!warm_out.has_errors(), "{:?}", warm_out.diagnostics);

    assert_eq!(
        warm_out.bundle, cold_out.bundle,
        "持久化缓存冷热状态不得改变 tree-shaking 产物"
    );
    assert_eq!(warm_out.chunks.len(), cold_out.chunks.len());
    assert_eq!(warm_out.assets.len(), cold_out.assets.len());
    assert_eq!(
        warm.task_exec_count(),
        0,
        "tree-shaking 热缓存应同时跳过 parse 与 codegen"
    );

    let _ = std::fs::remove_file(cache_path);
}

#[test]
fn persistent_cache_preserves_static_export_star_resolution() {
    fn export_star_fixture() -> MemoryFileSystem {
        MemoryFileSystem::from_files([
            (
                "src/index.js",
                "import * as barrel from './barrel.js'; export const result = [barrel.value, barrel.sibling];",
            ),
            (
                "src/barrel.js",
                "export * from './values.js'; export { value } from './values.js';",
            ),
            (
                "src/values.js",
                "export const value = 'value'; export const sibling = 'sibling';",
            ),
        ])
    }

    let directory = tempfile::tempdir().unwrap();
    let cache_path = directory.path().join("export-star.bin");
    let mut cold = IncrementalBundler::new(Arc::new(export_star_fixture()));
    cold.enable_tree_shaking()
        .enable_minify()
        .enable_persistent_cache(cache_path.clone());
    let cold = cold.build(Path::new("src/index.js"));
    assert!(!cold.has_errors(), "{:?}", cold.diagnostics);
    assert!(
        !cold.bundle.contains("objectKeys"),
        "an internal ESM star must use its static linker plan: {}",
        cold.bundle
    );

    let mut warm = IncrementalBundler::new(Arc::new(export_star_fixture()));
    warm.enable_tree_shaking()
        .enable_minify()
        .enable_persistent_cache(cache_path);
    let warm_output = warm.build(Path::new("src/index.js"));
    assert!(!warm_output.has_errors(), "{:?}", warm_output.diagnostics);
    assert_eq!(warm_output.bundle, cold.bundle);
    assert_eq!(
        warm.task_exec_count(),
        0,
        "the stable export-star plan must preserve fresh-process cache hits"
    );
}
