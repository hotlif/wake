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

fn precision_case(entry: &str, dep: &str, expected: &str, drop_marker: bool) {
    precision_modules(
        entry,
        "export * from './dep.js';",
        dep,
        expected,
        drop_marker,
    );
}

fn precision_modules(entry: &str, mid: &str, dep: &str, expected: &str, drop_marker: bool) {
    for minify in [false, true] {
        let fs = MemoryFileSystem::from_files([
            ("src/index.js", entry),
            ("src/barrel.js", "export * from './mid.js';"),
            ("src/mid.js", mid),
            ("src/dep.js", dep),
        ]);
        let mut bundler = IncrementalBundler::new(Arc::new(fs));
        bundler.enable_tree_shaking();
        if minify {
            bundler.enable_minify();
        }
        let out = bundler.build(Path::new("src/index.js"));
        assert!(!out.has_errors(), "{:?}", out.diagnostics);
        if node_available() {
            let result = std::process::Command::new("node")
                .arg("-e")
                .arg(format!(
                    "{}\nprocess.stdout.write(JSON.stringify(globalThis.result))",
                    out.bundle
                ))
                .output()
                .unwrap();
            assert!(
                result.status.success(),
                "{}\n{}",
                String::from_utf8_lossy(&result.stderr),
                out.bundle
            );
            assert_eq!(
                String::from_utf8_lossy(&result.stdout),
                expected,
                "{}",
                out.bundle
            );
        }
        assert_eq!(
            !out.bundle.contains("DEAD_SENTINEL"),
            drop_marker,
            "minify={minify} {}",
            out.bundle
        );
    }
}

const NS_SOURCE: &str = "globalThis.ticks=(globalThis.ticks||0)+1; export const keep=41; export const extra=1; export const unused='DEAD_SENTINEL';";

#[test]
fn precision_namespace_static_reads_across_barrels() {
    for entry in [
        "import * as ns from './dep.js';globalThis.result=[ns.keep+ns.extra,ticks];",
        "import * as ns from './barrel.js';globalThis.result=[ns['keep']+ns?.extra,ticks];",
        "import * as ns from './dep.js';const read=()=>ns.keep;globalThis.result=[read()+1,ticks];",
    ] {
        precision_case(entry, NS_SOURCE, "[42,1]", true);
    }
}

#[test]
fn precision_namespace_escape_and_receiver_keep_full_surface() {
    for entry in [
        "import * as ns from './dep.js';globalThis.result=Object.keys(ns).length;",
        "import * as ns from './dep.js';globalThis.result=ns[globalThis.key||'unused'].length-10;",
        "import * as ns from './dep.js';globalThis.result=ns.count();",
    ] {
        precision_case(
            entry,
            "export const keep=1;export const unused='DEAD_SENTINEL';export function count(){return Object.keys(this).length}",
            "3",
            false,
        );
    }
}

#[test]
fn precision_destructuring_defaults_keep_imported_initializers() {
    precision_case(
        "import './mid.js';globalThis.result=globalThis.hits;",
        "globalThis.hits=0;const {x=++globalThis.hits}={};export const unused='DEAD_SENTINEL';",
        "1",
        true,
    );
}

#[test]
fn precision_computed_key_coercion_preserves_exception() {
    precision_case(
        "import './dep.js';globalThis.result=globalThis.log;",
        "globalThis.log=[];const key={toString(){log.push('key');throw Error('bad')}};try{const dead={[key]:0}}catch(e){log.push(e.message)} export const unused='DEAD_SENTINEL';",
        r#"["key","bad"]"#,
        true,
    );
}

#[test]
fn precision_destructuring_cross_module_defaults_and_keys() {
    for code in [
        "export const {v=answer}={};",
        "export const {[answer]:v}={42:42};",
        "export const [v=answer]=[];",
    ] {
        let mid = format!("import {{answer}} from './dep.js';{code}");
        let fs = MemoryFileSystem::from_files([
            (
                "src/index.js",
                "import {v} from './mid.js';globalThis.result=v;",
            ),
            ("src/mid.js", mid.as_str()),
            (
                "src/dep.js",
                "export const answer=42;export const unused='DEAD_SENTINEL';",
            ),
        ]);
        let mut bundler = IncrementalBundler::new(Arc::new(fs));
        bundler.enable_tree_shaking();
        let output = bundler.build(Path::new("src/index.js"));
        assert!(!output.has_errors(), "{:?}", output.diagnostics);
        assert!(!output.bundle.contains("DEAD_SENTINEL"));
        if node_available() {
            let result = std::process::Command::new("node")
                .arg("-e")
                .arg(format!(
                    "{}\nprocess.stdout.write(String(globalThis.result))",
                    output.bundle
                ))
                .output()
                .unwrap();
            assert_eq!(
                result.stdout,
                b"42",
                "{code} {} {}",
                String::from_utf8_lossy(&result.stderr),
                output.bundle
            );
        }
    }
}

#[test]
fn precision_imports_needed_only_by_implicit_effects() {
    for expression in ["+value", "value+1", "`x${value}`", "({[value]:1})"] {
        let mid = format!("import {{value}} from './dep.js';const discarded={expression};");
        let fs = MemoryFileSystem::from_files([
            (
                "src/index.js",
                "import './mid.js';globalThis.result=globalThis.hits;",
            ),
            ("src/mid.js", mid.as_str()),
            (
                "src/dep.js",
                "globalThis.hits=0;export const value={[Symbol.toPrimitive](){globalThis.hits++;return 7}};export const unused='DEAD_SENTINEL';",
            ),
        ]);
        let mut bundler = IncrementalBundler::new(Arc::new(fs));
        bundler.enable_tree_shaking();
        let out = bundler.build(Path::new("src/index.js"));
        assert!(!out.has_errors(), "{:?}", out.diagnostics);
        assert!(!out.bundle.contains("DEAD_SENTINEL"));
        if node_available() {
            let run = std::process::Command::new("node")
                .arg("-e")
                .arg(format!(
                    "{}\nprocess.stdout.write(String(globalThis.result))",
                    out.bundle
                ))
                .output()
                .unwrap();
            assert_eq!(run.stdout, b"1", "{expression} {}", out.bundle);
        }
    }
}

#[test]
fn precision_namespace_cache_reopens_and_widens_on_escape() {
    let fs = Arc::new(MemoryFileSystem::from_files([
        (
            "src/index.js",
            "import * as ns from './dep.js';globalThis.result=ns.keep;",
        ),
        ("src/dep.js", NS_SOURCE),
    ]));
    let dir = tempfile::tempdir().unwrap();
    let new_session = || {
        let mut b = IncrementalBundler::new(fs.clone());
        b.enable_tree_shaking()
            .enable_persistent_cache(dir.path().join("cache.bin"));
        b
    };
    let entry = Path::new("src/index.js");
    let first = new_session().build(entry);
    assert!(!first.has_errors() && !first.bundle.contains("DEAD_SENTINEL"));
    let mut hot = new_session();
    assert_eq!(hot.build(entry).bundle, first.bundle);
    fs.insert(
        "src/index.js",
        "import * as ns from './dep.js';globalThis.result=Object.keys(ns);",
    );
    hot.invalidate_paths(&[entry.into()], false);
    let updated = hot.build(entry);
    assert!(!updated.has_errors() && updated.bundle.contains("DEAD_SENTINEL"));
    assert_eq!(updated.bundle, new_session().build(entry).bundle);
}

#[test]
fn precision_direct_eval_reaches_imports_in_non_entry_modules() {
    let fs = MemoryFileSystem::from_files([
        (
            "src/index.js",
            "import {read} from './mid.js';globalThis.result=read();",
        ),
        (
            "src/mid.js",
            "import {answer} from './dep.js';export function read(){return eval('answer')}",
        ),
        ("src/dep.js", "export const answer=42;"),
    ]);
    let mut bundler = IncrementalBundler::new(Arc::new(fs));
    bundler.enable_tree_shaking();
    let out = bundler.build(Path::new("src/index.js"));
    assert!(!out.has_errors(), "{:?}", out.diagnostics);
    if node_available() {
        let run = std::process::Command::new("node")
            .arg("-e")
            .arg(format!(
                "{}\nprocess.stdout.write(String(globalThis.result))",
                out.bundle
            ))
            .output()
            .unwrap();
        assert_eq!(
            run.stdout,
            b"42",
            "{} {}",
            String::from_utf8_lossy(&run.stderr),
            out.bundle
        );
    }
}

#[test]
fn precision_namespace_destructuring_respects_rest() {
    precision_case(
        "import * as ns from './dep.js';const {keep:k,extra}=ns;globalThis.result=k+extra;",
        NS_SOURCE,
        "42",
        true,
    );
    precision_case(
        "import * as ns from './dep.js';const {keep,...rest}=ns;globalThis.result=rest.unused;",
        NS_SOURCE,
        r#""DEAD_SENTINEL""#,
        false,
    );
}

#[test]
fn precision_dynamic_import_narrows_only_closed_reads() {
    for (entry, keep, expected) in [
        (
            "globalThis.result=import('./dep.js').then(m=>m.keep);",
            false,
            "42",
        ),
        (
            "globalThis.result=import('./dep.js').then(m=>m['keep']);",
            false,
            "42",
        ),
        (
            "globalThis.result=import('./dep.js').then(m=>Object.keys(m).length);",
            true,
            "2",
        ),
        (
            "globalThis.result=Promise.all([import('./dep.js').then(m=>m.keep),import('./dep.js').then(m=>Object.keys(m).length)]);",
            true,
            "[42,2]",
        ),
        (
            "globalThis.result=Promise.all([import('./dep.js').then(m=>m.keep),import('./dep.js').then(m=>m.unused)]);",
            true,
            r#"[42,"DEAD_SENTINEL"]"#,
        ),
    ] {
        let fs = MemoryFileSystem::from_files([
            ("src/index.js", entry),
            (
                "src/dep.js",
                "export const keep=42;export const unused='DEAD_SENTINEL';",
            ),
        ]);
        let mut bundler = IncrementalBundler::new(Arc::new(fs));
        bundler.enable_tree_shaking().enable_minify();
        let out = bundler.build(Path::new("src/index.js"));
        assert!(!out.has_errors(), "{:?}", out.diagnostics);
        if node_available() {
            let script = format!(
                "{}\nPromise.resolve(globalThis.result).then(v=>process.stdout.write(JSON.stringify(v)))",
                out.bundle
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
            assert_eq!(
                String::from_utf8_lossy(&run.stdout),
                expected,
                "{}",
                out.bundle
            );
        }
        assert_eq!(out.bundle.contains("DEAD_SENTINEL"), keep, "{entry}");
    }
}

#[test]
fn precision_dynamic_import_keeps_thenable_namespace() {
    let fs = MemoryFileSystem::from_files([
        (
            "src/index.js",
            "globalThis.result=import('./dep.js').then(m=>m.keep);",
        ),
        (
            "src/dep.js",
            "export const unused='DEAD_SENTINEL';export const keep=0;export function then(resolve){resolve({keep:this.unused})}",
        ),
    ]);
    let mut bundler = IncrementalBundler::new(Arc::new(fs));
    bundler.enable_tree_shaking().enable_minify();
    let out = bundler.build(Path::new("src/index.js"));
    assert!(!out.has_errors(), "{:?}", out.diagnostics);
    assert!(out.bundle.contains("DEAD_SENTINEL"), "{}", out.bundle);
    if node_available() {
        let script = format!(
            "{}\nPromise.resolve(globalThis.result).then(v=>process.stdout.write(String(v)))",
            out.bundle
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
        assert_eq!(run.stdout, b"DEAD_SENTINEL");
    }
}

#[test]
fn precision_unused_class_does_not_root_deferred_dependencies() {
    precision_case(
        "import {keep} from './barrel.js';globalThis.result=keep",
        "export const keep=42; export class Unused { static tag=1; field=globalThis.fail(); method(){return 'DEAD_SENTINEL'} }",
        "42",
        true,
    );
}

#[test]
fn precision_class_definition_effects_are_eager() {
    precision_case(
        "import './barrel.js';globalThis.result=globalThis.log",
        "globalThis.log=[]; export class Unused extends (globalThis.log.push(1),Object) { [globalThis.log.push(2)](){} static value=globalThis.log.push(3); static {globalThis.log.push(4)} field=globalThis.log.push(5) }",
        "[1,2,3,4]",
        true,
    );
}

#[test]
fn precision_unused_class_method_does_not_activate_import() {
    for declaration in [
        "export class Unused { method(){return helper()} }",
        "export default class Unused { field=helper() }",
        "export class Unused extends null { static x=1; method(){return helper()} }",
        "class Base {} export class Unused extends Base { method(){return helper()} }",
    ] {
        precision_modules(
            "import {keep} from './barrel.js';globalThis.result=keep",
            &format!("import {{helper}} from './dep.js';export const keep=42;{declaration}"),
            "export function helper(){return 'DEAD_SENTINEL'}",
            "42",
            true,
        );
    }
}

#[test]
fn precision_live_class_method_keeps_import() {
    precision_modules(
        "import {Used} from './barrel.js';globalThis.result=new Used().method()",
        "import {helper} from './dep.js';export class Used { method(){return helper()} }",
        "export function helper(){return 42} export const unused='DEAD_SENTINEL'",
        "42",
        true,
    );
}

#[test]
fn precision_null_heritage_can_disappear() {
    precision_case(
        "import {keep} from './barrel.js';globalThis.result=keep",
        "export const keep=42; export class Unused extends null { method(){return 'DEAD_SENTINEL'} }",
        "42",
        true,
    );
}

#[test]
fn precision_class_static_escape_keeps_method_dependencies() {
    precision_modules(
        "import './barrel.js';globalThis.result=globalThis.ctor.method()",
        "import {helper} from './dep.js';export class Unused { static {globalThis.ctor=this} static method(){return helper()} }",
        "export function helper(){return 42} export const unused='DEAD_SENTINEL'",
        "42",
        true,
    );
}

#[test]
fn precision_dead_derived_class_keeps_only_heritage_check() {
    precision_case(
        "import './barrel.js';globalThis.result=globalThis.reads",
        "globalThis.reads=0;const Base=new Proxy(class {},{get(t,k){globalThis.reads++;return t[k]}});export class Derived extends Base { field=unreachable(); method(){return 'DEAD_SENTINEL'} }",
        "1",
        true,
    );
}

#[test]
fn precision_derived_static_block_can_publish_methods() {
    precision_case(
        "import './barrel.js';globalThis.result=globalThis.published()",
        "class Base {} export class Derived extends Base {static method(){return 'DEAD_SENTINEL'} static {globalThis.published=this.method}}",
        "\"DEAD_SENTINEL\"",
        false,
    );
}

#[test]
fn precision_unused_subclass_with_imported_base() {
    precision_modules(
        "import {keep} from './barrel.js';globalThis.result=keep",
        "import {Base} from './dep.js';export const keep=42;export class Derived extends Base { method(){return 'DEAD_SENTINEL'} }",
        "export class Base {}",
        "42",
        true,
    );
}

#[test]
fn precision_discarded_import_call_preserves_module_initialization() {
    for decl in [
        "export function make(x){return {x,tag:'DEAD_SENTINEL'}}",
        "export const make=x=>({x,tag:'DEAD_SENTINEL'});",
    ] {
        for call in ["build(1);", "const unused=build(1);"] {
            precision_modules(
                "import './mid.js';globalThis.result=globalThis.hits",
                &format!("import {{make as build}} from './dep.js';{call}"),
                &format!("globalThis.hits=42;{decl}"),
                "42",
                true,
            );
        }
    }
}

#[test]
fn precision_import_call_guards() {
    for (decl, call) in [
        (
            "export function make(x){return x}",
            "make(globalThis.hits++);",
        ),
        (
            "export function make(x=globalThis.hits++){return x}",
            "make();",
        ),
        (
            "export function make(){return 1} make=()=>globalThis.hits++;",
            "make();",
        ),
        (
            "export function make(){return 1}",
            "const used=make();globalThis.hits=used;",
        ),
        (
            "export function make(){return 1}",
            "const used=make();globalThis.hits=eval('used');",
        ),
        (
            "export function make(){return globalThis.hits++}",
            "make();",
        ),
    ] {
        precision_modules(
            "import './mid.js';globalThis.result=globalThis.hits",
            &format!("import {{make}} from './dep.js';{call}"),
            &format!("globalThis.hits=0;{decl}"),
            "1",
            true,
        );
    }
}

#[test]
fn precision_import_purity_invalidation() {
    let fs = Arc::new(MemoryFileSystem::from_files([
        ("src/index.js", "import {make} from './dep.js';make();"),
        (
            "src/dep.js",
            "export function make(){return 'DEAD_SENTINEL'}",
        ),
    ]));
    let dir = tempfile::tempdir().unwrap();
    let session = || {
        let mut b = IncrementalBundler::new(fs.clone());
        b.enable_tree_shaking()
            .enable_persistent_cache(dir.path().join("cache.bin"));
        b
    };
    let entry = Path::new("src/index.js");
    let first = session().build(entry);
    assert!(
        !first.has_errors() && !first.bundle.contains("DEAD_SENTINEL"),
        "{}",
        first.bundle
    );
    let mut hot = session();
    assert_eq!(hot.build(entry).bundle, first.bundle);
    for effect in [true, false] {
        fs.insert(
            "src/dep.js",
            if effect {
                "export function make(){throw 'DEAD_SENTINEL'}"
            } else {
                "export function make(){return 'DEAD_SENTINEL'}"
            },
        );
        hot.invalidate_paths(&["src/dep.js".into()], false);
        let out = hot.build(entry);
        assert!(!out.has_errors());
        assert_eq!(
            out.bundle.contains("DEAD_SENTINEL"),
            effect,
            "{}",
            out.bundle
        );
        assert_eq!(out.bundle, session().build(entry).bundle);
    }
}

#[test]
fn precision_property_projection() {
    precision_case(
        "import {keep} from './barrel.js';globalThis.result=keep",
        "export const keep=({answer:42,unused:'DEAD_SENTINEL'}).answer;",
        "42",
        true,
    );
}

#[test]
fn precision_property_projection_eager_initializers() {
    precision_case(
        "import {keep} from './barrel.js';globalThis.result=[keep,globalThis.hits]",
        "globalThis.hits=0;export const keep=({answer:1,unused:globalThis.hits++,get answer(){return 42}}).answer;",
        "[42,1]",
        true,
    );
}

#[test]
fn precision_inert_static_property_in_dead_subclass() {
    precision_case(
        "import {keep} from './barrel.js';globalThis.result=keep",
        "export const keep=42; class Base{} export class Gone extends Base { static version=1; method(){return 'DEAD_SENTINEL'} }",
        "42",
        true,
    );
}

#[test]
fn precision_single_use_object_projection() {
    precision_case(
        "import {keep} from './barrel.js';globalThis.result=keep",
        "const config={answer:42,unused:'DEAD_SENTINEL'};export const keep=config.answer;",
        "42",
        true,
    );
}

#[test]
fn precision_projection_keeps_mutations_and_tdz() {
    precision_case(
        "import {keep} from './barrel.js';globalThis.result=keep",
        "const config={x:1};config.x=42;export const keep=config.x;",
        "42",
        true,
    );
    precision_case(
        "import {keep} from './barrel.js';globalThis.result=keep",
        "export let keep=0;try {const v=config.x;keep=v} catch {keep=42} const config={x:1};",
        "42",
        true,
    );
}

#[test]
fn precision_named_reexport_pure_call_keeps_barrel_effects() {
    precision_modules(
        "import {build} from './mid.js';build(2);globalThis.result=globalThis.log",
        "export {make as build} from './dep.js';globalThis.log.push(2);",
        "globalThis.log=[1];export function make(x){return [x,'DEAD_SENTINEL']}",
        "[1,2]",
        true,
    );
}
