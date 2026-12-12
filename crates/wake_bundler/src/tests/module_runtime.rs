use super::*;

/// Factory parameters come from typed runtime symbols. User bindings keep their source spelling
/// (including direct-eval visibility), while a concat candidate with different runtime names stays
/// in its own factory. Persistent hits must restore the same body+name contract.
#[test]
fn typed_runtime_contract_preserves_colliding_eval_and_literal_data_across_cache() {
    const LITERAL: &str = "exports|module.exports|__wake_require__(7)|_r(42)|__wake_interop_default|__wake_interop_star|__wake_require__.metaUrl";
    const TEMPLATE: &str = "中文:exports|module.exports|__wake_require__(7)|_r(42)";
    const REGEXP_SOURCE: &str = r"exports|module\.exports|__wake_require__\(7\)|_r\(42\)";
    let files = || {
        MemoryFileSystem::from_files([
            (
                "src/index.js",
                "import {value} from './dep.js';\
                 const module=4;const exports=5;const __wake_require__=6;\
                 const literal='exports|module.exports|__wake_require__(7)|_r(42)|__wake_interop_default|__wake_interop_star|__wake_require__.metaUrl';\
                 const template=`中文:exports|module.exports|__wake_require__(7)|_r(42)`;\
                 const pattern=/exports|module\\.exports|__wake_require__\\(7\\)|_r\\(42\\)/;\
                 const url=import.meta.url;\
                 export default [value+eval('module+exports+__wake_require__'),literal,template,pattern.source,url];",
            ),
            (
                "src/dep.js",
                "const module=1;const exports=2;const __wake_require__=3;export const value=eval('module+exports+__wake_require__');",
            ),
        ])
    };

    for minify in [false, true] {
        let cache_path = std::env::temp_dir().join(format!(
            "wake_runtime_names_{}_{}_{}.bin",
            std::process::id(),
            minify,
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .expect("system clock must be after Unix epoch")
                .as_nanos(),
        ));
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

        let mut warm = IncrementalBundler::new(Arc::new(files()));
        configure(&mut warm);
        let warm_output = warm.build(Path::new("src/index.js"));
        assert!(!warm_output.has_errors(), "{:?}", warm_output.diagnostics);
        assert_eq!(warm.task_exec_count(), 0, "body cache should be warm");
        assert_eq!(warm_output.bundle, cold_output.bundle);
        assert!(
            cold_output.bundle.contains("module$1")
                && cold_output.bundle.contains("exports$1")
                && cold_output.bundle.contains("__wake_require__$1"),
            "typed factory names must avoid source bindings without rewriting them:\n{}",
            &cold_output.bundle[..cold_output.bundle.len().min(1800)]
        );
        if minify {
            assert!(
                !cold_output
                    .bundle
                    .contains("function __wake_interop_default(")
                    && !cold_output.bundle.contains("function __wake_interop_star("),
                "user data must not manufacture compiler-owned interop capabilities:\n{}",
                cold_output.bundle
            );
            assert!(
                cold_output.bundle.contains("r.metaUrl=function()"),
                "the surviving typed import.meta.url edit must install the compact runtime service:\n{}",
                cold_output.bundle
            );
        }

        if node_available() {
            for bundle in [&cold_output.bundle, &warm_output.bundle] {
                let expected = serde_json::to_string(&serde_json::json!([
                    21,
                    LITERAL,
                    TEMPLATE,
                    REGEXP_SOURCE,
                    ""
                ]))
                .unwrap();
                let run = std::process::Command::new("node")
                    .arg("-e")
                    .arg(format!(
                        "{bundle}\nconst value=module.exports.default??module.exports;if(JSON.stringify(value)!=={expected:?}){{console.error(value);process.exit(2)}}"
                    ))
                    .output()
                    .expect("node must execute runtime-name fixture");
                assert!(
                    run.status.success(),
                    "{}",
                    String::from_utf8_lossy(&run.stderr)
                );
            }
        }

        let _ = std::fs::remove_file(cache_path);
    }
}

#[test]
fn commonjs_wrapper_assignment_targets_follow_collision_free_runtime_names() {
    let fs = MemoryFileSystem::from_files([
        (
            "src/index.cjs",
            "module.exports=require('./dep.cjs').value;",
        ),
        (
            "src/dep.cjs",
            "exports = module.exports = {}; exports.value = 42;",
        ),
    ]);
    let mut bundler = IncrementalBundler::new(Arc::new(fs));
    bundler
        .enable_minify()
        .set_platform(BuildPlatform::Node)
        .set_module_format(ModuleFormat::CommonJs);
    let output = bundler.build(Path::new("src/index.cjs"));
    assert!(!output.has_errors(), "{:?}", output.diagnostics);

    if node_available() {
        let run = std::process::Command::new("node")
            .arg("-e")
            .arg(format!(
                "{}\nif(module.exports!==42){{console.error(module.exports);process.exit(2)}}",
                output.bundle
            ))
            .output()
            .expect("node must execute reassigned CommonJS exports");
        assert!(
            run.status.success(),
            "{}",
            String::from_utf8_lossy(&run.stderr)
        );
    }
}

#[test]
fn mixed_runtime_names_keep_only_the_noncanonical_member_out_of_concat() {
    let fs = MemoryFileSystem::from_files([
        (
            "src/index.js",
            "import {left} from './collision.js';import {right} from './canonical.js';export default left+right;",
        ),
        (
            "src/collision.js",
            "const module=1;const exports=2;const __wake_require__=3;export const left=eval('module+exports+__wake_require__');",
        ),
        ("src/canonical.js", "export const right=7;"),
    ]);
    let mut bundler = IncrementalBundler::new(Arc::new(fs));
    bundler
        .enable_minify()
        .set_platform(BuildPlatform::Node)
        .set_module_format(ModuleFormat::CommonJs);
    let output = bundler.build(Path::new("src/index.js"));
    assert!(!output.has_errors(), "{:?}", output.diagnostics);

    assert!(
        output
            .bundle
            .contains("1:function(module$1,exports$1,__wake_require__$1)"),
        "the noncanonical member must retain its own typed factory:\n{}",
        output.bundle
    );
    assert!(
        output.bundle.contains("3:function($m,$e,$r)"),
        "the canonical sibling should still enter the synthetic concat factory:\n{}",
        output.bundle
    );
    assert!(
        !output.bundle.contains("2:function("),
        "the canonical source module must not retain a redundant factory:\n{}",
        output.bundle
    );

    if node_available() {
        let run = std::process::Command::new("node")
            .arg("-e")
            .arg(format!(
                "{}\nconst value=module.exports.default??module.exports;if(value!==13)process.exit(2)",
                output.bundle
            ))
            .output()
            .expect("node must execute mixed runtime-name concat fixture");
        assert!(
            run.status.success(),
            "{}",
            String::from_utf8_lossy(&run.stderr)
        );
    }
}

/// Direct eval can observe and mutate the CommonJS wrapper bindings without an identifier node for
/// `module` or `exports` in the parser tree. Such a hybrid ESM must retain its own factory; otherwise
/// scope concat would let the eval mutate the entry module's exports. The structural summary and
/// emitted body must remain paired across a persistent-cache hit.
#[test]
fn direct_eval_hybrid_keeps_commonjs_owner_across_persistent_cache() {
    let files = || {
        MemoryFileSystem::from_files([
            (
                "src/index.js",
                "import {value} from './hybrid.js';export default value;",
            ),
            (
                "src/hybrid.js",
                "export const value=eval('module.exports.extra=5');",
            ),
        ])
    };
    let cache_path = std::env::temp_dir().join(format!(
        "wake_direct_eval_concat_{}_{}.bin",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .expect("system clock must follow Unix epoch")
            .as_nanos()
    ));
    let _ = std::fs::remove_file(&cache_path);
    let build = || {
        let mut bundler = IncrementalBundler::new(Arc::new(files()));
        bundler
            .enable_minify()
            .set_platform(BuildPlatform::Node)
            .set_module_format(ModuleFormat::CommonJs)
            .enable_persistent_cache(cache_path.clone());
        let output = bundler.build(Path::new("src/index.js"));
        (bundler, output)
    };

    let (_, cold) = build();
    assert!(!cold.has_errors(), "{:?}", cold.diagnostics);
    let (warm_bundler, warm) = build();
    assert!(!warm.has_errors(), "{:?}", warm.diagnostics);
    assert_eq!(
        warm_bundler.task_exec_count(),
        0,
        "body cache should be warm"
    );
    assert_eq!(warm.bundle, cold.bundle);
    assert!(
        cold.bundle
            .contains("1:function(module,exports,__wake_require__)"),
        "the direct-eval hybrid must retain an independent factory:\n{}",
        cold.bundle
    );

    if node_available() {
        let dir = std::env::temp_dir().join(format!(
            "wake_direct_eval_concat_run_{}_{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .expect("system clock must follow Unix epoch")
                .as_nanos()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        for (index, bundle) in [&cold.bundle, &warm.bundle].into_iter().enumerate() {
            let bundle_path = dir.join(format!("bundle-{index}.cjs"));
            std::fs::write(&bundle_path, bundle).unwrap();
            let script = format!(
                "const value=require({:?});if(value.default!==5||Object.prototype.hasOwnProperty.call(value,'extra')){{console.error(value);process.exit(2)}}",
                bundle_path.to_string_lossy()
            );
            let output = std::process::Command::new("node")
                .arg("-e")
                .arg(script)
                .output()
                .expect("execute direct-eval concat fixture");
            assert!(
                output.status.success(),
                "{}",
                String::from_utf8_lossy(&output.stderr)
            );
        }
    }
    let _ = std::fs::remove_file(cache_path);
}

#[test]
fn destructured_export_uses_the_mangled_binding_name() {
    let fs = MemoryFileSystem::from_files([
        (
            "src/dep.js",
            "const source={cancel(){return 7}};const {cancel:cancelFrame}=source;export {cancelFrame};",
        ),
        (
            "src/index.js",
            "import {cancelFrame} from './dep.js';export default cancelFrame();",
        ),
    ]);
    let mut bundler = IncrementalBundler::new(Arc::new(fs));
    bundler.enable_minify();
    let out = bundler.build(Path::new("src/index.js"));
    assert!(!out.has_errors(), "{:?}", out.diagnostics);

    if std::process::Command::new("node")
        .arg("--version")
        .output()
        .is_err()
    {
        return;
    }
    let dir = std::env::temp_dir().join("wake_destructured_export_mangle_regression");
    std::fs::create_dir_all(&dir).unwrap();
    let bundle_path = dir.join("bundle.cjs");
    std::fs::write(&bundle_path, &out.bundle).unwrap();
    let script = format!(
        "const r=require({:?});if((r.default??r)!==7)process.exit(2);",
        bundle_path.to_string_lossy()
    );
    let run = std::process::Command::new("node")
        .arg("-e")
        .arg(script)
        .output()
        .unwrap();
    assert!(
        run.status.success(),
        "{}",
        String::from_utf8_lossy(&run.stderr)
    );
}

/// 回归：`module.exports = X` 形态的 CJS 模块在 minify 路径下必须真正导出。
/// Factory 形参和 typed codegen 共享规范名称，不对生成 body 做二次全文改写。
#[test]
fn cjs_module_exports_assignment_survives_minify() {
    let fs = MemoryFileSystem::from_files([
        (
            "src/lib.js",
            "var out = {};\nout.hello = function () { return 42; };\nmodule.exports = out;",
        ),
        (
            "src/index.js",
            "const lib = require('./lib.js');\nexport default lib.hello();",
        ),
    ]);
    let mut b = IncrementalBundler::new(Arc::new(fs));
    b.enable_minify();
    let out = b.build(Path::new("src/index.js"));
    assert!(!out.has_errors(), "{:?}", out.diagnostics);

    assert!(
        !out.bundle.contains("m.$="),
        "`module.exports` 不得改写为 `m.$`（会写到无关属性上）:\n{}",
        &out.bundle[..out.bundle.len().min(800)]
    );
    assert!(
        out.bundle.contains("module.exports="),
        "typed codegen 与规范 factory 形参应直接共享 `module.exports`:\n{}",
        &out.bundle[..out.bundle.len().min(800)]
    );

    if std::process::Command::new("node")
        .arg("--version")
        .output()
        .is_err()
    {
        return;
    }
    let dir = std::env::temp_dir().join("wake_cjs_exports_regression");
    std::fs::create_dir_all(&dir).unwrap();
    let p = dir.join("bundle.cjs");
    std::fs::write(&p, &out.bundle).unwrap();
    let script = format!(
        "const r = require({:?}); const v = r.default ?? r; \
         if (v !== 42) {{ console.error('got', v); process.exit(2); }} process.stdout.write('OK');",
        p.to_string_lossy()
    );
    let o = std::process::Command::new("node")
        .arg("-e")
        .arg(&script)
        .output()
        .unwrap();
    assert!(
        o.status.success() && o.stdout == b"OK",
        "CJS 导出未生效 stderr={}",
        String::from_utf8_lossy(&o.stderr)
    );
}

/// 回归：整体重新赋值 `module.exports` 的 CJS 模块不得并入 scope-hoist 的 concat。
///
/// concat 让被合并模块共享同一个 exports 对象 `$`；而 `module.exports = X` 会把导出**换成
/// 另一个对象**，此后该模块的导出与其它模块写入的 `$` 分属两处，必丢其一。曾致
/// CJS 与同组 ESM 模块的导出互相覆盖（二者只能活一个）。
#[test]
fn cjs_module_exports_module_not_merged_into_concat() {
    let fs = MemoryFileSystem::from_files([
        (
            "node_modules/pkg/package.json",
            r#"{"name":"pkg","main":"index.js"}"#,
        ),
        (
            "node_modules/pkg/index.js",
            "var api = {};\napi.join = function () { \
             return Array.prototype.slice.call(arguments).filter(Boolean).join(' '); };\n\
             module.exports = api;",
        ),
        ("src/base.js", "export const icon = 'icon_' + String(1);"),
        (
            "src/index.js",
            "import pkg from 'pkg';\n\
             import { icon } from './base.js';\n\
             export default pkg.join('a', icon);",
        ),
    ]);
    let mut b = IncrementalBundler::new(Arc::new(fs));
    b.enable_minify();
    let out = b.build(Path::new("src/index.js"));
    assert!(!out.has_errors(), "{:?}", out.diagnostics);

    if std::process::Command::new("node")
        .arg("--version")
        .output()
        .is_err()
    {
        return;
    }
    let dir = std::env::temp_dir().join("wake_cjs_concat_regression");
    std::fs::create_dir_all(&dir).unwrap();
    let p = dir.join("bundle.cjs");
    std::fs::write(&p, &out.bundle).unwrap();
    // CJS 的函数导出与 ESM 的常量导出必须**同时**可用
    let script = format!(
        "const r = require({:?}); const v = r.default ?? r; \
         if (v !== 'a icon_1') {{ console.error('got', JSON.stringify(v)); process.exit(2); }} \
         process.stdout.write('OK');",
        p.to_string_lossy()
    );
    let o = std::process::Command::new("node")
        .arg("-e")
        .arg(&script)
        .output()
        .unwrap();
    assert!(
        o.status.success() && o.stdout == b"OK",
        "CJS 与 ESM 导出未能共存 stderr={}",
        String::from_utf8_lossy(&o.stderr)
    );
}

/// 回归：把依赖链两端的 ESM 模块折叠成同一个 eager concat factory，不得凭空制造
/// `concat -> standalone -> concat` 初始化环。
///
/// 真实触发来自 Lucide：barrel 与 helpers 可合并，icon/createLucideIcon 因导出冲突等原因
/// 独立。直接求值 createLucideIcon 时，它 require concat；concat 又急切求值 barrel/icon，
/// icon 在 createLucideIcon 写出 default 前拿到循环缓存里的空 exports，最终报
/// `createLucideIcon is not a function`。
#[test]
fn concat_collapse_does_not_create_runtime_initialization_cycle() {
    let fs = MemoryFileSystem::from_files([
        (
            "src/helper.js",
            "export function decorate(value) { return `<${value}>`; }",
        ),
        (
            "src/create.cjs",
            "const { decorate } = require('./helper.js');\n\
             module.exports = function create(name) { return decorate(name); };",
        ),
        (
            "src/icon.cjs",
            "const create = require('./create.cjs');\nmodule.exports = create('icon');",
        ),
        (
            "src/barrel.js",
            "import icon from './icon.cjs';\nexport const Icon = icon;",
        ),
        (
            "src/index.js",
            "import create from './create.cjs';\n\
             import { Icon } from './barrel.js';\n\
             export default create('direct') + ',' + Icon;",
        ),
    ]);
    let mut bundler = IncrementalBundler::new(Arc::new(fs));
    bundler.enable_minify();
    let out = bundler.build(Path::new("src/index.js"));
    assert!(!out.has_errors(), "{:?}", out.diagnostics);

    if std::process::Command::new("node")
        .arg("--version")
        .output()
        .is_err()
    {
        eprintln!("node 不可用，跳过 concat 初始化环 e2e");
        return;
    }
    let dir = std::env::temp_dir().join("wake_concat_runtime_cycle_regression");
    std::fs::create_dir_all(&dir).unwrap();
    let bundle_path = dir.join("bundle.cjs");
    std::fs::write(&bundle_path, &out.bundle).unwrap();
    let script = format!(
        "const r = require({:?}); const v = r.default ?? r; \
         if (v !== '<direct>,<icon>') {{ console.error('got', v); process.exit(2); }} \
         process.stdout.write('OK');",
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
fn concat_does_not_clobber_duplicate_export_names() {
    // 回归：scope-hoist 的 concat 让所有成员共享同一个 exports 对象 `$`，两个模块写同一个
    // 导出名会互相覆盖。`export default` 必撞——曾使 `a + b` 产出 "BB" 而非 "AB"，
    // 且**每个资源模块恰好都是 `export default "<url>"`**，两张图片的 URL 就此串掉。
    let fs = MemoryFileSystem::from_files([
        (
            "src/index.js",
            "import a from './a.js';\nimport b from './b.js';\nimport { v } from './c.js';\n\
             export const info = a + b + v;",
        ),
        ("src/a.js", "export default 'A';"),
        ("src/b.js", "export default 'B';"),
        ("src/c.js", "export const v = 'C';"),
    ]);
    let mut bundler = IncrementalBundler::new(Arc::new(fs));
    bundler.enable_minify();
    let out = bundler.build(Path::new("src/index.js"));
    assert!(!out.has_errors(), "{:?}", out.diagnostics);

    if std::process::Command::new("node")
        .arg("--version")
        .output()
        .is_err()
    {
        eprintln!("node 不可用，跳过 concat 导出名 e2e");
        return;
    }
    let dir = std::env::temp_dir().join("wake_bundle_concat_dup_export");
    std::fs::create_dir_all(&dir).unwrap();
    let bundle_path = dir.join("bundle.cjs");
    std::fs::write(&bundle_path, &out.bundle).unwrap();
    let script = format!(
        "const r = require({:?}); if (r.info !== 'ABC') {{ console.error('info=', r.info); process.exit(2); }} process.stdout.write('OK');",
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
fn synthetic_cjs_export_uses_mangled_binding_name() {
    let fs = MemoryFileSystem::from_files([
        (
            "index.js",
            "const pkg=require('./pkg.js');console.log(pkg.css());",
        ),
        (
            "pkg.js",
            r#"
var __defProp=Object.defineProperty;
var __export=(target,all)=>{for(var name in all)__defProp(target,name,{get:all[name],enumerable:true})};
var src_exports={};
__export(src_exports,{css:()=>css_default});
module.exports=src_exports;
var css=()=>42;
var css_default=css;
"#,
        ),
    ]);
    let out = IncrementalBundler::new(Arc::new(fs)).build(Path::new("index.js"));
    assert!(!out.has_errors(), "{:?}", out.diagnostics);
    assert!(
        !out.bundle.contains("=css_default"),
        "合成 CJS 导出不得引用已被 mangle 的旧名:\n{}",
        out.bundle
    );
}
