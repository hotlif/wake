use std::fs;
use std::process::Command;

use tempfile::tempdir;
use wake_common::Interner;
use wake_ecma_parser::parse;

use super::*;

fn write(path: &Path, source: &str) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, source).unwrap();
}

#[test]
fn aot_library_rejects_unrepresentable_local_value_hook_before_emission() {
    let project = tempdir().unwrap();
    let root = project.path();
    write(&root.join("package.json"), r#"{"name":"example"}"#);
    write(
        &root.join("src/hooks.ts"),
        "export {useState as init, useCell} from '@crab-dev/aot-dom'",
    );
    write(&root.join("src/barrel.ts"), "export * from './hooks'");
    for (import, call) in [
        ("import {init as start} from './barrel'", "start"),
        ("import * as hooks from './barrel'", "hooks.init"),
    ] {
        write(
            &root.join("src/index.tsx"),
            &format!(
                "{import}; export function Counter() {{ const [n,set]={call}(0); return <b>{{n+1}}</b> }}"
            ),
        );
        let result = LibraryGraph::scan(LibraryGraphOptions::new(root, "src/index.tsx"))
            .and_then(|graph| graph.emit(PreserveModuleFormat::EsModule));
        let error = result.expect_err("publishing a silent snapshot breaks the library ABI");
        assert!(
            error.contains("index.tsx")
                && error.contains("useState")
                && error.contains("@crab-dev/aot-dom"),
            "{error}"
        );
    }
    write(
        &root.join("src/index.tsx"),
        "import {init,useCell} from './barrel'; export {init}; export function Counter() { const [n,set]=useCell(0); return <b>{n()+1}</b> } export function other(init){return init(0)}",
    );
    let graph = LibraryGraph::scan(LibraryGraphOptions::new(root, "src/index.tsx")).unwrap();
    for format in [
        PreserveModuleFormat::EsModule,
        PreserveModuleFormat::CommonJs,
    ] {
        graph.emit(format).unwrap();
    }
}

#[test]
fn aot_exact_modules_check_the_complete_layout_in_either_source_order() {
    let hooks = (
        "hooks.ts",
        "export {useState as start} from '@crab-dev/aot-dom'",
    );
    let consumer = (
        "nested/index.ts",
        "import {start} from '../hooks.js'; export function useCount(){const [n,set]=start(0);return {value:n+1,set}}",
    );
    let outputs = [
        PathBuf::from("hooks.mjs"),
        PathBuf::from("nested/index.mjs"),
    ]
    .into();
    for order in [[consumer, hooks], [hooks, consumer]] {
        let mut library = LibraryModules::default();
        for (path, source) in order {
            library
                .compile(
                    Path::new(path),
                    source,
                    &[PreserveModuleFormat::EsModule],
                    &outputs,
                    None,
                )
                .unwrap();
        }
        let error = library.validate().unwrap_err();
        assert!(
            error.contains("index.ts") && error.contains("useState"),
            "{error}"
        );
    }
}

fn node_available() -> bool {
    Command::new("node")
        .arg("--version")
        .output()
        .is_ok_and(|output| output.status.success())
}

fn write_output(root: &Path, output: &LibraryJavaScriptOutput) {
    for module in &output.modules {
        write(&root.join(&module.file_name), &module.code);
    }
}

#[test]
fn commonjs_source_keeps_script_binding_semantics_in_preserved_output() {
    let project = tempdir().unwrap();
    write(
        &project.path().join("package.json"),
        r#"{"name":"example"}"#,
    );
    write(
        &project.path().join("src/index.cjs"),
        "function dead(){if(false) function missing(){} return missing;} function live(){if(true) function fn(){return 7} return fn();} module.exports=[dead(),live()];",
    );
    let graph =
        LibraryGraph::scan(LibraryGraphOptions::new(project.path(), "src/index.cjs")).unwrap();
    let output = graph.emit(PreserveModuleFormat::CommonJs).unwrap();
    let destination = project.path().join("out");
    write_output(&destination, &output);
    if node_available() {
        let result = Command::new("node")
            .arg("-e")
            .arg("process.stdout.write(JSON.stringify(require(process.argv[1])))")
            .arg(destination.join(&output.entry))
            .output()
            .unwrap();
        assert!(
            result.status.success(),
            "{}",
            String::from_utf8_lossy(&result.stderr)
        );
        assert_eq!(result.stdout, b"[null,7]");
    }
}

#[test]
fn preserved_modules_keep_kind_agnostic_internal_rewrites_and_owned_parse_diagnostics() {
    let project = tempdir().unwrap();
    write(
        &project.path().join("package.json"),
        r#"{"name":"example"}"#,
    );
    write(
        &project.path().join("src/index.ts"),
        "export { value } from './value.js'; export async function load() { return (await import('./value.js')).value; }",
    );
    write(
        &project.path().join("src/value.ts"),
        "export const value: number = 42;",
    );

    let graph =
        LibraryGraph::scan(LibraryGraphOptions::new(project.path(), "src/index.ts")).unwrap();
    let esm = graph.emit(PreserveModuleFormat::EsModule).unwrap();
    let esm_entry = &esm
        .modules
        .iter()
        .find(|module| module.id == 0)
        .unwrap()
        .code;
    assert_eq!(esm.entry, "index.mjs");
    assert_eq!(
        esm_entry.matches("./_wake/src/value.mjs").count(),
        2,
        "static and dynamic requests must share the internal ESM rewrite:\n{esm_entry}"
    );

    let cjs = graph.emit(PreserveModuleFormat::CommonJs).unwrap();
    let cjs_entry = &cjs
        .modules
        .iter()
        .find(|module| module.id == 0)
        .unwrap()
        .code;
    assert_eq!(cjs.entry, "index.cjs");
    assert_eq!(
        cjs_entry.matches("./_wake/src/value.cjs").count(),
        2,
        "static and lowered dynamic requests must share the internal CJS rewrite:\n{cjs_entry}"
    );

    write(&project.path().join("src/broken.ts"), "export const = 42;");
    let error = LibraryGraph::scan(LibraryGraphOptions::new(project.path(), "src/broken.ts"))
        .err()
        .expect("invalid source must retain an owned diagnostic");
    assert!(error.contains("cannot parse"), "{error}");
    assert!(error.contains("broken.ts"), "{error}");
    assert!(error.len() > "cannot parse broken.ts".len(), "{error}");
}

#[test]
fn external_analysis_targets_never_enter_runtime_outputs() {
    let project = tempdir().unwrap();
    write(
        &project.path().join("package.json"),
        r#"{"name":"example"}"#,
    );
    write(
        &project.path().join("src/index.ts"),
        r#"import {jsx} from "@crab-dev/aot-dom/jsx-runtime";
import { token } from "tokens";
import { value } from "./value.js";
export { value };
export default jsx("span", {children: token.color});"#,
    );
    write(
        &project.path().join("src/value.ts"),
        "export const value: number = 1;",
    );
    write(
        &project.path().join("node_modules/tokens/package.json"),
        r#"{"name":"tokens","version":"1.0.0","module":"index.js"}"#,
    );
    write(
        &project.path().join("node_modules/tokens/index.js"),
        "export { token } from './values.js';",
    );
    write(
        &project.path().join("node_modules/tokens/values.js"),
        "export const token = { color: 'red' };",
    );

    let mut options = LibraryGraphOptions::new(project.path(), "src/index.ts");
    options.analysis_packages.push("tokens".to_string());
    let graph = LibraryGraph::scan(options).unwrap();
    let token = graph.dependency(0, "tokens").unwrap();
    assert!(matches!(
        token.target,
        LibraryDependencyTarget::External {
            analysis_target: Some(_),
            ..
        }
    ));

    let esm = graph.emit(PreserveModuleFormat::EsModule).unwrap();
    assert_eq!(esm.runtime_module_count, 2);
    assert_eq!(esm.analysis_module_count, 2);
    assert_eq!(esm.entry, "index.mjs");
    assert!(esm.modules.iter().all(|module| {
        !module.source.ends_with("node_modules/tokens/index.js")
            && !module.source.ends_with("node_modules/tokens/values.js")
    }));
    let entry = &esm
        .modules
        .iter()
        .find(|module| module.id == 0)
        .unwrap()
        .code;
    assert!(
        entry.contains("from \"@crab-dev/aot-dom/jsx-runtime\""),
        "{entry}"
    );
    assert!(entry.contains("from \"tokens\""), "{entry}");
    assert!(entry.contains("from \"./_wake/src/value.mjs\""), "{entry}");
    assert!(!entry.contains("__wake_"), "{entry}");

    let cjs = graph.emit(PreserveModuleFormat::CommonJs).unwrap();
    let entry = &cjs
        .modules
        .iter()
        .find(|module| module.id == 0)
        .unwrap()
        .code;
    assert!(
        entry.contains("require(\"@crab-dev/aot-dom/jsx-runtime\")"),
        "{entry}"
    );
    assert!(entry.contains("require(\"tokens\")"), "{entry}");
    assert!(
        entry.contains("require(\"./_wake/src/value.cjs\")"),
        "{entry}"
    );
    assert!(!entry.contains("__wake_modules__"), "{entry}");
}

#[test]
fn runtime_promotion_propagates_through_an_analysis_first_module() {
    let project = tempdir().unwrap();
    write(
        &project.path().join("package.json"),
        r#"{"name":"example"}"#,
    );
    write(
        &project.path().join("src/index.ts"),
        "import 'tokens'; export { token } from './bridge.js';",
    );
    write(
        &project.path().join("src/bridge.ts"),
        "export { token } from '../node_modules/tokens/index.js';",
    );
    write(
        &project.path().join("node_modules/tokens/package.json"),
        r#"{"name":"tokens","version":"1.0.0","module":"index.js"}"#,
    );
    write(
        &project.path().join("node_modules/tokens/index.js"),
        "export { token } from './values.js';",
    );
    write(
        &project.path().join("node_modules/tokens/values.js"),
        "export const token = 1;",
    );

    let mut options = LibraryGraphOptions::new(project.path(), "src/index.ts");
    options.analysis_packages.push("tokens".to_string());
    let graph = LibraryGraph::scan(options).unwrap();
    let esm = graph.emit(PreserveModuleFormat::EsModule).unwrap();
    assert_eq!(esm.runtime_module_count, 4);
    assert_eq!(esm.analysis_module_count, 0);
    assert!(
        esm.modules
            .iter()
            .any(|module| module.file_name == "_wake/node_modules/tokens/values.mjs")
    );
}

#[test]
fn css_uses_analysis_only_exports_and_is_removed_from_javascript() {
    let project = tempdir().unwrap();
    write(
        &project.path().join("package.json"),
        r#"{"name":"@scope/button"}"#,
    );
    write(
        &project.path().join("src/index.ts"),
        r#"import { css } from "@crab-dev/css";
import { color } from "tokens";
export const button = css`color: ${color};`;
"#,
    );
    write(
        &project.path().join("node_modules/tokens/package.json"),
        r#"{"name":"tokens","version":"1.0.0","module":"index.js"}"#,
    );
    write(
        &project.path().join("node_modules/tokens/index.js"),
        "export const color = 'red';",
    );

    let mut options = LibraryGraphOptions::new(project.path(), "src/index.ts");
    options.analysis_packages.push("tokens".to_string());
    let graph = LibraryGraph::scan(options).unwrap();
    let esm = graph.emit(PreserveModuleFormat::EsModule).unwrap();
    assert_eq!(esm.runtime_module_count, 1);
    assert_eq!(esm.analysis_module_count, 1);
    let entry = &esm.modules[0].code;
    assert!(!entry.contains("@crab-dev/css"), "{entry}");
    assert!(entry.contains("button-"), "{entry}");
    let css = esm.modules[0].css.as_ref().unwrap();
    assert!(css.contains("color: red"), "{css}");
    assert!(css.contains(".button-"), "{css}");
}

#[test]
fn library_css_names_are_root_independent_and_package_prefixed() {
    fn compile(root: &Path, package: &str) -> (String, String) {
        write(
            &root.join("package.json"),
            &format!(r#"{{"name":"{package}"}}"#),
        );
        write(
            &root.join("src/index.ts"),
            "import { css } from '@crab-dev/css'; export const root = css`color: red;`;",
        );
        let graph = LibraryGraph::scan(LibraryGraphOptions::new(root, "src/index.ts")).unwrap();
        let output = graph.emit(PreserveModuleFormat::EsModule).unwrap();
        (
            output.modules[0].code.clone(),
            output.modules[0].css.clone().unwrap(),
        )
    }

    let first = tempdir().unwrap();
    let second = tempdir().unwrap();
    let third = tempdir().unwrap();
    let button_a = compile(first.path(), "@crab-dev/rc-button");
    let button_b = compile(second.path(), "@crab-dev/rc-button");
    let card = compile(third.path(), "@crab-dev/rc-card");
    assert_eq!(
        button_a, button_b,
        "absolute checkout roots must not affect output"
    );
    assert!(button_a.0.contains("rc-button-"), "{}", button_a.0);
    assert!(button_a.1.contains(".rc-button-"), "{}", button_a.1);
    assert!(card.0.contains("rc-card-"), "{}", card.0);
    assert_ne!(
        button_a, card,
        "different packages must not share class names"
    );
}

#[test]
fn native_esm_preserves_live_bindings_cycles_dynamic_import_and_tla() {
    if !node_available() {
        return;
    }
    let project = tempdir().unwrap();
    write(
        &project.path().join("package.json"),
        r#"{"name":"example","type":"module"}"#,
    );
    write(
        &project.path().join("src/index.ts"),
        r#"export { value, increment } from './state.js';
export { pair } from './a.js';
export async function lazy() { return (await import('./lazy.js')).answer; }"#,
    );
    write(
        &project.path().join("src/state.ts"),
        "export let value = 0; export function increment() { value += 1; }",
    );
    write(
        &project.path().join("src/a.ts"),
        "import { b } from './b.js'; export const a = 'a'; export const pair = () => a + b;",
    );
    write(
        &project.path().join("src/b.ts"),
        "import { a } from './a.js'; export const b = 'b'; export const read = () => a;",
    );
    write(
        &project.path().join("src/lazy.ts"),
        "export const answer = await Promise.resolve(42);",
    );

    let graph =
        LibraryGraph::scan(LibraryGraphOptions::new(project.path(), "src/index.ts")).unwrap();
    let esm = graph.emit(PreserveModuleFormat::EsModule).unwrap();
    let output = project.path().join("out/esm #1");
    write_output(&output, &esm);
    let script = r#"
        import { pathToFileURL } from 'node:url';
        const m = await import(pathToFileURL(process.argv[1]));
        if (m.value !== 0) throw Error('initial');
        m.increment();
        if (m.value !== 1) throw Error('live');
        if (m.pair() !== 'ab') throw Error('cycle');
        if (await m.lazy() !== 42) throw Error('tla');
        process.stdout.write('OK');
    "#;
    let result = Command::new("node")
        .args(["--input-type=module", "-e", script])
        .arg(output.join("index.mjs"))
        .output()
        .unwrap();
    assert!(
        result.status.success() && result.stdout == b"OK",
        "status={:?} stderr={}",
        result.status.code(),
        String::from_utf8_lossy(&result.stderr)
    );
    assert!(
        graph
            .emit(PreserveModuleFormat::CommonJs)
            .unwrap_err()
            .contains("top-level await")
    );
}

#[test]
fn direct_commonjs_modules_preserve_named_reexports_and_live_reads() {
    if !node_available() {
        return;
    }
    let project = tempdir().unwrap();
    write(
        &project.path().join("package.json"),
        r#"{"name":"example"}"#,
    );
    write(
        &project.path().join("src/index.ts"),
        "import answer from './default.js'; import { value as observed } from './state.js'; export { value, increment } from './state.js'; export { default } from './default.js'; export { pair } from './a.js'; export { read as readA } from './b.js'; export function read() { return observed; } export function readDefault() { return answer(); } export async function load() { return (await import('./lazy.js')).answer; }",
    );
    write(
        &project.path().join("src/state.ts"),
        "export let value = 0; export function increment() { value += 1; }",
    );
    write(
        &project.path().join("src/default.tsx"),
        "import value from './constant.js'; export default function answer() { return value; }",
    );
    write(
        &project.path().join("src/constant.ts"),
        "export default 42;",
    );
    write(
        &project.path().join("src/a.ts"),
        "import { b } from './b.js'; export const a = 'a'; export const pair = () => a + b;",
    );
    write(
        &project.path().join("src/b.ts"),
        "import { a } from './a.js'; export const b = 'b'; export const read = () => a;",
    );
    write(
        &project.path().join("src/lazy.ts"),
        "export const answer = 42;",
    );

    let graph =
        LibraryGraph::scan(LibraryGraphOptions::new(project.path(), "src/index.ts")).unwrap();
    let cjs = graph.emit(PreserveModuleFormat::CommonJs).unwrap();
    let output = project.path().join("out/cjs");
    write_output(&output, &cjs);
    let entry = output
        .join("index.cjs")
        .to_string_lossy()
        .replace('\\', "\\\\");
    let script = format!(
        "const m=require(\"{entry}\");if(m.value!==0||m.read()!==0)throw Error('initial');m.increment();if(m.value!==1||m.read()!==1)throw Error('live');if(m.default()!==42||m.readDefault()!==42)throw Error('default');if(m.pair()!=='ab'||m.readA()!=='a')throw Error('cycle');m.load().then(v=>{{if(v!==42)throw Error('dynamic');process.stdout.write('OK')}}).catch(e=>{{console.error(e);process.exit(2)}})"
    );
    let result = Command::new("node").args(["-e", &script]).output().unwrap();
    assert!(
        result.status.success() && result.stdout == b"OK",
        "status={:?} stderr={}",
        result.status.code(),
        String::from_utf8_lossy(&result.stderr)
    );
}

#[test]
fn direct_commonjs_jsx_runtime_replacement_targets_only_the_synthetic_callee() {
    let project = tempdir().unwrap();
    write(
        &project.path().join("package.json"),
        r#"{"name":"example"}"#,
    );
    write(
        &project.path().join("src/index.tsx"),
        "const _wi0_0 = 'answer'; export default <button>{_wi0_0}</button>;",
    );

    let graph =
        LibraryGraph::scan(LibraryGraphOptions::new(project.path(), "src/index.tsx")).unwrap();
    let cjs = graph.emit(PreserveModuleFormat::CommonJs).unwrap();
    let entry = &cjs.modules[0].code;
    assert!(
        entry.contains("require(\"@crab-dev/aot-dom/jsx-runtime\")")
            && entry.contains("[\"jsx\"])(\"button\"")
            && entry.contains("const _wi0_0 = \"answer\""),
        "the semantic `_jsx` import binding must replace only the call callee:\n{entry}"
    );
    assert!(
        !entry.contains("[\"Fragment\"])(\"button\"")
            && !entry.contains("exports.default = __wake_namespace_0[\"jsx\"];")
            && !entry.contains("exports.default=_wi0_0_1[\"jsx\"];"),
        "the enclosing JSX call must not be replaced by a shared-span edit:\n{entry}"
    );
    let reparsed = parse(entry, &Interner::new(), SourceType::Script);
    assert!(
        !reparsed.has_errors(),
        "{:?}\n{entry}",
        reparsed.diagnostics
    );
}

#[test]
fn direct_commonjs_import_reads_preserve_call_receiver_and_object_shorthand() {
    if !node_available() {
        return;
    }
    let project = tempdir().unwrap();
    write(
        &project.path().join("package.json"),
        r#"{"name":"example"}"#,
    );
    write(
        &project.path().join("src/index.ts"),
        "import { check } from './dep.js'; import * as namespace from './plain.js'; export const direct = check(); export const holder = { check }; export const stable = namespace === namespace; export { namespace };",
    );
    write(
        &project.path().join("src/dep.ts"),
        "export const marker = 'namespace'; export function check() { return this && this.marker || 'value'; }",
    );
    write(
        &project.path().join("src/plain.js"),
        "module.exports = { value: 1 };",
    );

    let graph =
        LibraryGraph::scan(LibraryGraphOptions::new(project.path(), "src/index.ts")).unwrap();
    let cjs = graph.emit(PreserveModuleFormat::CommonJs).unwrap();
    let output = project.path().join("out/cjs");
    write_output(&output, &cjs);
    let entry_code = &cjs
        .modules
        .iter()
        .find(|module| module.id == 0)
        .expect("entry module")
        .code;
    assert!(
        entry_code.contains("const holder = { check: __wake_namespace_0[\"check\"] }"),
        "object shorthand must become a value read without retaining a receiver:\n{entry_code}"
    );

    let entry = output
        .join("index.cjs")
        .to_string_lossy()
        .replace('\\', "\\\\");
    let script = format!(
        "const m=require(\"{entry}\");if(m.direct!=='value'||m.holder.check()!=='value')throw Error('receiver');if(!m.stable||m.namespace!==m.namespace)throw Error('identity');process.stdout.write('OK')"
    );
    let result = Command::new("node").args(["-e", &script]).output().unwrap();
    assert!(
        result.status.success() && result.stdout == b"OK",
        "status={:?} stderr={} entry={entry_code}",
        result.status.code(),
        String::from_utf8_lossy(&result.stderr)
    );
}

#[test]
fn direct_commonjs_import_write_targets_are_never_replaced() {
    let project = tempdir().unwrap();
    write(
        &project.path().join("package.json"),
        r#"{"name":"example"}"#,
    );
    write(
        &project.path().join("src/index.ts"),
        "import { value } from './dep.js'; try { value = 1; value++; for (value in { x: 1 }) break; for (value of [1]) break; } catch {}",
    );
    write(&project.path().join("src/dep.ts"), "export let value = 0;");

    let graph =
        LibraryGraph::scan(LibraryGraphOptions::new(project.path(), "src/index.ts")).unwrap();
    let cjs = graph.emit(PreserveModuleFormat::CommonJs).unwrap();
    let entry = &cjs.modules[0].code;
    assert!(!entry.contains("0,_wi"), "{entry}");
    assert!(entry.contains("value = 1"), "{entry}");
    assert!(entry.contains("value++"), "{entry}");
    assert!(entry.contains("for (value in"), "{entry}");
    assert!(entry.contains("for (value of"), "{entry}");
    let reparsed = parse(entry, &Interner::new(), SourceType::Script);
    assert!(
        !reparsed.has_errors(),
        "{:?}\n{entry}",
        reparsed.diagnostics
    );
}

#[test]
fn library_resolves_esm_requests_to_typescript_sources() {
    let project = tempdir().unwrap();
    let root = project.path();
    write(&root.join("package.json"), r#"{"name":"example"}"#);
    write(&root.join("index.ts"), "export { n } from './dep.js';");
    write(&root.join("dep.ts"), "export const n = 1;");
    let options = LibraryGraphOptions::new(root, "index.ts");
    let graph = LibraryGraph::scan(options).unwrap();
    assert!(graph.dependency(0, "./dep.js").is_some());
    let esm = graph.emit(PreserveModuleFormat::EsModule).unwrap();
    assert!(
        esm.modules
            .iter()
            .any(|m| m.code.contains("./_wake/dep.mjs"))
    );
}

#[test]
fn external_styles_are_not_javascript_or_local_styles() {
    let dir = tempdir().unwrap();
    let root = dir.path();
    write(
        &root.join("package.json"),
        r#"{"name":"@crab-dev/rc-button"}"#,
    );
    write(
        &root.join("src/index.ts"),
        "export { spin } from '@crab-dev/rc-spin';",
    );
    let pkg = root.join("node_modules/@crab-dev/rc-spin");
    write(
        &pkg.join("package.json"),
        r#"{"name":"@crab-dev/rc-spin","module":"index.mjs"}"#,
    );
    write(
        &pkg.join("index.mjs"),
        "import './spin.css'; export const spin = 1;",
    );
    write(&pkg.join("spin.css"), ".spin{color:red}");
    let graph = LibraryGraph::scan(LibraryGraphOptions::new(root, "src/index.ts")).unwrap();
    let out = graph.emit(PreserveModuleFormat::EsModule).unwrap();
    assert_eq!(out.modules.len(), 1);
    assert!(out.modules[0].code.contains("@crab-dev/rc-spin"));
}

#[test]
fn published_component_styles_follow_live_js_in_both_formats() {
    let dir = tempdir().unwrap();
    let root = dir.path();
    let pkg = root.join("node_modules/@crab-dev/rc-spin");
    write(
        &pkg.join("package.json"),
        r#"{"name":"@crab-dev/rc-spin","sideEffects":false,"exports":{".":{"import":"./esm/index.mjs","require":"./cjs/index.cjs"}}}"#,
    );
    write(
        &pkg.join("src/index.ts"),
        "export {indicator} from './Indicator';",
    );
    write(
        &pkg.join("src/Indicator.ts"),
        "import {css} from '@crab-dev/css'; import {spin} from './animation'; export const indicator = css`animation:${spin} 1s linear;`;",
    );
    write(
        &pkg.join("src/animation.ts"),
        "import {keyframes} from '@crab-dev/css'; export const spin = keyframes`from{opacity:0}to{opacity:1}`;",
    );
    let graph = LibraryGraph::scan(LibraryGraphOptions::new(&pkg, "src/index.ts")).unwrap();
    for (format, folder) in [
        (PreserveModuleFormat::EsModule, "esm"),
        (PreserveModuleFormat::CommonJs, "cjs"),
    ] {
        let output = graph.emit(format).unwrap();
        write_output(&pkg.join(folder), &output);
        for module in output.modules {
            if let Some(css) = &module.css {
                let target = pkg.join(style_path(Path::new(&module.file_name)));
                if folder == "esm" {
                    write(&target, css);
                } else {
                    assert_eq!(&fs::read_to_string(target).unwrap(), css);
                }
            }
        }
    }
    let build = |source: &str| {
        let entry = root.join("app.tsx");
        write(&entry, source);
        let mut b = crate::IncrementalBundler::new(Arc::new(OsFileSystem));
        b.enable_tree_shaking()
            .enable_dead_module_elimination()
            .enable_css_extraction()
            .enable_minify();
        let result = b.build(&entry);
        assert!(!result.has_errors(), "{:?}", result.diagnostics);
        result
    };
    let empty = build("console.log(1)");
    let unused = build("import {indicator} from '@crab-dev/rc-spin';console.log(1)");
    assert_eq!(empty.bundle, unused.bundle);
    assert!(unused.assets.is_empty());
    for source in [
        "import {indicator} from '@crab-dev/rc-spin';console.log(indicator)",
        "console.log(require('@crab-dev/rc-spin').indicator)",
        "import {indicator} from '@crab-dev/rc-spin';console.log(indicator,require('@crab-dev/rc-spin').indicator)",
    ] {
        let result = build(source);
        let css = result
            .assets
            .iter()
            .filter(|a| a.is_css)
            .map(|a| String::from_utf8_lossy(&a.bytes))
            .collect::<String>();
        assert_eq!(css.matches("@keyframes").count(), 1, "{source}: {css}");
        assert_eq!(css.matches("animation:").count(), 1, "{source}: {css}");
    }
}
