use std::process::Command;
use std::sync::Arc;

use wake_compiler::{
    AutomaticJsxOptions, Language, ModuleOutput, ModuleRequestKind, ModuleRequestOrigin,
    SourceMapMode, SourceText, TranspileErrorKind, TranspileOptions, transpile_module,
};

#[test]
fn typescript_aot_jsx_transpiles_to_owned_esm_with_detached_map() {
    let source = "export const View = (name: string) => <section>{name}</section>;";
    let options = TranspileOptions::new(Language::TypeScript)
        .with_jsx(AutomaticJsxOptions::production())
        .with_source_map(SourceMapMode::Detached);

    let output = transpile_module(SourceText::new("src/view.tsx", source), &options)
        .expect("TSX should transpile");

    assert!(
        output.code().contains("@crab-dev/aot-dom/jsx-runtime"),
        "{}",
        output.code()
    );
    assert!(!output.code().contains(": string"), "{}", output.code());
    assert!(!output.code().contains("sourceMappingURL"));
    let map: serde_json::Value =
        serde_json::from_str(output.source_map().expect("detached map").json())
            .expect("valid source-map JSON");
    assert_eq!(map["version"], 3);
    assert_eq!(map["sources"][0], "src/view.tsx");
    assert_eq!(map["sourcesContent"][0], source);
    assert!(output.module_requests().iter().any(|request| {
        request.specifier() == "@crab-dev/aot-dom/jsx-runtime"
            && request.kind() == ModuleRequestKind::Import
            && matches!(request.origin(), ModuleRequestOrigin::Synthetic)
    }));
}

#[test]
fn source_map_collection_never_changes_javascript_bytes() {
    let source = "export const View = () => <><i /><b /></>;";
    let base =
        TranspileOptions::new(Language::JavaScript).with_jsx(AutomaticJsxOptions::production());
    let plain =
        transpile_module(SourceText::new("view.jsx", source), &base).expect("plain transpile");
    let mapped = transpile_module(
        SourceText::new("view.jsx", source),
        &base.clone().with_source_map(SourceMapMode::Detached),
    )
    .expect("mapped transpile");

    assert_eq!(plain.code(), mapped.code());
    assert!(plain.source_map().is_none());
    assert!(mapped.source_map().is_some());
}

#[test]
fn commonjs_output_lowers_static_modules_without_minifying() {
    let source = "import { value } from './dep.js'; export const answer = value + 1;";
    let options = TranspileOptions::new(Language::JavaScript)
        .with_module_output(ModuleOutput::CommonJs)
        .with_source_map(SourceMapMode::Detached);
    let output = transpile_module(SourceText::new("src/answer.js", source), &options)
        .expect("supported CommonJS transform");

    assert!(output.code().contains("require"), "{}", output.code());
    assert!(output.code().contains("answer"), "{}", output.code());
    assert!(!output.code().contains("export const"), "{}", output.code());
    assert!(
        output.code().contains(" + 1"),
        "transpile must stay readable: {}",
        output.code()
    );
    assert!(
        output.code().contains("const __wake_namespace_0"),
        "non-minified output keeps descriptive compiler bindings: {}",
        output.code()
    );
    assert_eq!(output.module_requests().len(), 1);
    assert_eq!(output.module_requests()[0].specifier(), "./dep.js");
}

#[test]
fn commonjs_preserves_explicit_import_export_and_reexport_runtime_semantics() {
    let source = "import base, { value } from './dep.js';\nexport { other as forwarded } from './other.js';\nexport const answer = base + value;\nexport default answer + 1;";
    let options =
        TranspileOptions::new(Language::JavaScript).with_module_output(ModuleOutput::CommonJs);
    let output = transpile_module(SourceText::new("entry.js", source), &options)
        .expect("explicit module syntax has a standalone CommonJS lowering");

    assert_eq!(
        output
            .module_requests()
            .iter()
            .map(|request| (request.specifier(), request.kind()))
            .collect::<Vec<_>>(),
        vec![
            ("./dep.js", ModuleRequestKind::Import),
            ("./other.js", ModuleRequestKind::ExportFrom),
        ]
    );

    if Command::new("node").arg("--version").output().is_err() {
        return;
    }
    let script = format!(
        "module.exports = {{}}; exports = module.exports;\nrequire = id => id === './dep.js' ? {{ __esModule: true, default: 2, value: 40 }} : {{ other: 7 }};\n{}\nprocess.stdout.write(JSON.stringify([exports.answer, exports.default, exports.forwarded]));",
        output.code()
    );
    let executed = Command::new("node")
        .args(["-e", &script])
        .output()
        .expect("node should execute generated CommonJS");
    assert!(
        executed.status.success(),
        "{}\n{}",
        String::from_utf8_lossy(&executed.stdout),
        String::from_utf8_lossy(&executed.stderr)
    );
    assert_eq!(
        String::from_utf8_lossy(&executed.stdout),
        "[42,43,7]",
        "{}",
        output.code()
    );
}

#[test]
fn commonjs_tracks_raw_require_and_dynamic_import_without_conflating_kinds() {
    let source = "const eager = require('./eager.cjs'); export const lazy = () => import('./lazy.js'); export { eager };";
    let options =
        TranspileOptions::new(Language::JavaScript).with_module_output(ModuleOutput::CommonJs);
    let output = transpile_module(SourceText::new("entry.js", source), &options)
        .expect("raw require and dynamic import are representable");

    assert!(
        output.code().contains("require(\"./eager.cjs\")"),
        "{}",
        output.code()
    );
    assert!(
        output.code().contains("import(\"./lazy.js\")"),
        "{}",
        output.code()
    );
    assert_eq!(
        output
            .module_requests()
            .iter()
            .map(|request| (request.specifier(), request.kind()))
            .collect::<Vec<_>>(),
        vec![
            ("./eager.cjs", ModuleRequestKind::Require),
            ("./lazy.js", ModuleRequestKind::DynamicImport),
        ]
    );
}

#[test]
fn commonjs_converts_the_synthetic_aot_runtime_import() {
    let source = "export const view = <><i />{2}</>;";
    let options = TranspileOptions::new(Language::JavaScript)
        .with_jsx(AutomaticJsxOptions::production())
        .with_module_output(ModuleOutput::CommonJs);
    let output = transpile_module(SourceText::new("view.jsx", source), &options)
        .expect("AOT DOM automatic runtime should lower with the module");

    assert!(
        !output
            .code()
            .contains("from \"@crab-dev/aot-dom/jsx-runtime\""),
        "{}",
        output.code()
    );
    assert!(
        output
            .code()
            .contains("require(\"@crab-dev/aot-dom/jsx-runtime\")"),
        "{}",
        output.code()
    );
    assert!(output.module_requests().iter().any(|request| {
        request.specifier() == "@crab-dev/aot-dom/jsx-runtime"
            && request.kind() == ModuleRequestKind::Import
            && matches!(request.origin(), ModuleRequestOrigin::Synthetic)
    }));
}

#[test]
fn aot_runtime_imports_only_helpers_used_by_the_lowered_module() {
    let production =
        TranspileOptions::new(Language::JavaScript).with_jsx(AutomaticJsxOptions::production());
    let single = transpile_module(
        SourceText::new("single.jsx", "export const view = <i />;"),
        &production,
    )
    .expect("single production element");
    assert!(single.code().contains("jsx as"), "{}", single.code());
    assert!(!single.code().contains("jsxs as"), "{}", single.code());
    assert!(!single.code().contains("Fragment as"), "{}", single.code());
    assert_eq!(single.module_requests().len(), 1);
    assert!(matches!(
        single.module_requests()[0].origin(),
        ModuleRequestOrigin::Synthetic
    ));

    let multiple = transpile_module(
        SourceText::new(
            "multiple.jsx",
            "const a=1,b=2; export const view = <i>{a}{b}</i>;",
        ),
        &production,
    )
    .expect("multiple production children");
    assert!(!multiple.code().contains("jsx as"), "{}", multiple.code());
    assert!(multiple.code().contains("jsxs as"), "{}", multiple.code());
    assert!(
        !multiple.code().contains("Fragment as"),
        "{}",
        multiple.code()
    );

    let development = transpile_module(
        SourceText::new("dev.jsx", "export const view = <i />;"),
        &TranspileOptions::new(Language::JavaScript).with_jsx(AutomaticJsxOptions::development()),
    )
    .expect("single development element");
    assert!(
        development.code().contains("jsxDEV as"),
        "{}",
        development.code()
    );
    assert!(
        !development.code().contains("Fragment as"),
        "{}",
        development.code()
    );

    let commonjs = transpile_module(
        SourceText::new("single.jsx", "export const view = <i />;"),
        &production
            .clone()
            .with_module_output(ModuleOutput::CommonJs),
    )
    .expect("single CommonJS AOT DOM module");
    assert!(
        commonjs
            .code()
            .contains("require(\"@crab-dev/aot-dom/jsx-runtime\")"),
        "{}",
        commonjs.code()
    );
    assert!(!commonjs.code().contains("jsxs"), "{}", commonjs.code());
    assert!(!commonjs.code().contains("Fragment"), "{}", commonjs.code());
    assert_eq!(commonjs.module_requests().len(), 1);
}

#[test]
fn commonjs_fails_closed_for_graph_or_runtime_owned_module_semantics() {
    let options =
        TranspileOptions::new(Language::JavaScript).with_module_output(ModuleOutput::CommonJs);
    for (source, feature) in [
        ("export const value = await load();", "top-level await"),
        ("export const url = import.meta.url;", "import.meta"),
        (
            "import data from './data.json' with { type: 'json' }; export { data };",
            "import attributes",
        ),
        (
            "export const load = () => import('./data.json', { with: { type: 'json' } });",
            "import attributes",
        ),
        (
            "export * from './value.js'; export { VisualElement } from './value.js';",
            "export *",
        ),
    ] {
        let error = transpile_module(SourceText::new("unsupported.js", source), &options)
            .expect_err(feature);
        assert_eq!(error.kind(), TranspileErrorKind::UnsupportedTransform);
        assert!(error.to_string().contains(feature), "{error}");
    }
}

#[test]
fn unsupported_syntax_lowering_has_a_stable_public_error_kind() {
    let source = concat!(
        "function dec(value){return value}",
        "class C extends Base{@dec field=1;constructor(flag){flag?super(1):super(2)}}"
    );
    let error = transpile_module(
        SourceText::new("src/complex-super.ts", source),
        &TranspileOptions::new(Language::TypeScript),
    )
    .expect_err("unsupported decorator semantics must fail closed");

    assert_eq!(error.kind(), TranspileErrorKind::UnsupportedTransform);
    assert!(
        error
            .to_string()
            .contains("derived constructor requires expression-position super initialization"),
        "{error}"
    );
}

#[test]
fn syntax_errors_fail_closed_and_never_return_partial_output() {
    let options = TranspileOptions::new(Language::JavaScript);
    let error = transpile_module(SourceText::new("broken.js", "export const = ;"), &options)
        .expect_err("invalid syntax");

    assert_eq!(error.kind(), TranspileErrorKind::Syntax);
    assert!(!error.diagnostics().is_empty());
    assert!(
        error
            .diagnostics()
            .iter()
            .all(|diagnostic| diagnostic.path() == Some("broken.js"))
    );
}

#[test]
fn output_is_owned_and_concurrent_calls_are_deterministic() {
    let source = String::from("export const View = () => <div />;");
    let options = Arc::new(
        TranspileOptions::new(Language::JavaScript)
            .with_jsx(AutomaticJsxOptions::development())
            .with_source_map(SourceMapMode::Detached),
    );
    let expected = transpile_module(SourceText::new("view.jsx", &source), &options)
        .expect("reference transpile")
        .code()
        .to_owned();
    let workers = (0..8)
        .map(|_| {
            let options = Arc::clone(&options);
            std::thread::spawn(move || {
                let local = String::from("export const View = () => <div />;");
                let output = transpile_module(SourceText::new("view.jsx", &local), &options)
                    .expect("parallel transpile");
                (
                    output.code().to_owned(),
                    output.source_map().unwrap().json().to_owned(),
                )
            })
        })
        .collect::<Vec<_>>();
    drop(source);

    for worker in workers {
        let (code, map) = worker.join().expect("worker");
        assert_eq!(code, expected);
        assert!(map.contains("view.jsx"));
    }
}

#[test]
fn typescript_checks_bindings_calls_and_returns_by_default() {
    let cases: Vec<serde_json::Value> =
        serde_json::from_str(include_str!("typescript-7.1.2.json")).unwrap();
    let options =
        TranspileOptions::new(Language::TypeScript).with_script(wake_compiler::ScriptOptions {
            strict_null_checks: true,
            ..Default::default()
        });
    for case in cases {
        let source = SourceText::new("input.ts", case["source"].as_str().unwrap());
        let result = transpile_module(source, &options);
        let mut actual = Vec::new();
        if let Err(error) = &result {
            for diagnostic in error.diagnostics() {
                let primary = diagnostic
                    .labels()
                    .iter()
                    .find(|label| label.is_primary())
                    .unwrap();
                actual.push(serde_json::json!({
                    "code": diagnostic.code(),
                    "start": primary.range().start(),
                    "message": diagnostic.message(),
                }));
            }
        }
        assert_eq!(
            serde_json::json!(actual),
            case["diagnostics"],
            "{case} {result:?}"
        );
        assert_eq!(result.is_ok(), actual.is_empty());
        assert!(transpile_module(source, &options.clone().with_no_check(true)).is_ok());
    }
}

#[test]
fn independent_jsx_modes_and_no_check() {
    use wake_compiler::{JsxMode, ScriptOptions};
    let source = SourceText::new(
        "view.tsx",
        "export function View(n: number) {const s: string = n; return <><b id={s}>{n}</b></>}",
    );
    let options =
        TranspileOptions::new(Language::TypeScript).with_jsx(AutomaticJsxOptions::production());
    assert_eq!(
        transpile_module(source, &options).unwrap_err().kind(),
        TranspileErrorKind::TypeCheck
    );
    for mode in [JsxMode::Preserve, JsxMode::Classic, JsxMode::Automatic] {
        let opts = options.clone().with_script(ScriptOptions {
            jsx: mode,
            no_check: true,
            ..Default::default()
        });
        let out = transpile_module(source, &opts).unwrap();
        let js = out.code();
        assert!(!js.contains(": number") && !js.contains(": string"), "{js}");
        match mode {
            JsxMode::Preserve => assert!(
                js.contains("<>")
                    && js.contains("</b>")
                    && js.contains("</>")
                    && !js.contains("jsx-runtime"),
                "{js}"
            ),
            JsxMode::Classic => assert!(
                js.contains("React.createElement")
                    && js.contains("React.Fragment")
                    && !js.contains("jsx-runtime"),
                "{js}"
            ),
            JsxMode::Automatic => assert!(js.contains("jsx-runtime"), "{js}"),
        }
    }
    let err = transpile_module(
        SourceText::new("bad.tsx", "const = ;"),
        &options.with_no_check(true),
    )
    .unwrap_err();
    assert_eq!(err.kind(), TranspileErrorKind::Syntax);
}

#[test]
fn checker_typescript_712() {
    let cases: Vec<(String, String)> =
        serde_json::from_str(include_str!("checker-7.1.2.json")).unwrap();
    let options =
        TranspileOptions::new(Language::TypeScript).with_script(wake_compiler::ScriptOptions {
            strict_null_checks: true,
            ..Default::default()
        });
    let mut diffs = vec![];
    for (src, expected) in cases {
        let input = SourceText::new("check.ts", &src);
        let result = transpile_module(input, &options);
        let actual = result
            .as_ref()
            .err()
            .map(|err| {
                err.diagnostics()
                    .iter()
                    .map(|d| d.code().unwrap_or("?"))
                    .collect::<Vec<_>>()
                    .join(",")
            })
            .unwrap_or_default();
        if actual != expected {
            diffs.push(format!("{src}: expected {expected}, got {result:?}"));
        }
        assert!(transpile_module(input, &options.clone().with_no_check(true)).is_ok());
    }
    assert!(diffs.is_empty(), "{}", diffs.join("\n"));
}

#[test]
fn typescript_transform_options_preserve_runtime_requests() {
    let src = SourceText::new(
        "input.ts",
        r#"
        import type {Gone} from "./gone.js";
        import {type T} from "./foo.js";
        export {type U} from "./bar.js";
        import "./x.mjs";
        export * from "../view.js";
        import("./d.js");
    "#,
    );
    let options = TranspileOptions::new(Language::TypeScript);
    let out = transpile_module(src, &options).unwrap();
    assert!(!out.code().contains("gone"));
    for path in ["./foo.js", "./bar.js", "./x.mjs", "../view.js", "./d.js"] {
        assert!(out.code().contains(path), "missing {path}: {}", out.code());
        assert!(
            out.module_requests().iter().any(|r| r.specifier() == path),
            "{path}"
        );
    }
}

#[test]
fn typescript_transform_options_erasable_only() {
    let options =
        TranspileOptions::new(Language::TypeScript).with_script(wake_compiler::ScriptOptions {
            erasable_syntax_only: true,
            ..Default::default()
        });
    for code in [
        "enum E { A }",
        "namespace V { export const x = 1 }",
        "class C {constructor(public x: number){}}",
        "const n = <number>1;",
        "import Z = V.x;",
        "export = 1;",
    ] {
        let source = SourceText::new("input.ts", code);
        let err = transpile_module(source, &options).unwrap_err();
        assert!(
            err.diagnostics().iter().any(|d| d.code() == Some("TS1294")),
            "{code}: {err:?}"
        );
        transpile_module(source, &options.clone().with_no_check(true)).unwrap();
    }
    let out = transpile_module(
        SourceText::new(
            "input.ts",
            "declare enum E { A } namespace T { export type Foo = number } const n = 1 as number;",
        ),
        &options,
    )
    .unwrap();
    assert!(!out.code().contains("var T"), "{}", out.code());
}

#[test]
fn esm_checks_explicit_and_inferred_parameters_and_type_exports() {
    let opts =
        TranspileOptions::new(Language::TypeScript).with_script(wake_compiler::ScriptOptions {
            no_implicit_any: true,
            ..Default::default()
        });
    let input = SourceText::new(
        "m.ts",
        "interface User {id:number} export {User}; export function f(x, y=1, z:any=0){return x;}",
    );
    let err = transpile_module(input, &opts).unwrap_err();
    let mut codes: Vec<_> = err.diagnostics().iter().filter_map(|d| d.code()).collect();
    codes.sort();
    assert_eq!(codes, ["TS1205", "TS7006"]);
    transpile_module(input, &opts.clone().with_no_check(true)).unwrap();
    transpile_module(
        SourceText::new(
            "m.ts",
            "interface User {id:number} export type {User}; export function f(x:User){return x;}",
        ),
        &opts,
    )
    .unwrap();
}

#[test]
fn string_union_guards_narrow_the_return_and_fallthrough() {
    let opts = TranspileOptions::new(Language::TypeScript);
    let valid = r#"type Theme = "light" | "dark" | "system";
        type Resolved = "light" | "dark";
        function resolve(theme: Theme): Resolved {
            if (theme !== "system") return theme;
            return "light";
        }
        function fallback(theme: Theme): Resolved {
            if ("system" === theme) return "dark";
            return theme;
        }"#;
    transpile_module(SourceText::new("theme.ts", valid), &opts).unwrap();
    let invalid = valid.replace("theme !==", "theme ===");
    let err = transpile_module(SourceText::new("theme.ts", &invalid), &opts).unwrap_err();
    assert_eq!(err.diagnostics()[0].code(), Some("TS2322"));
}

#[test]
fn esnext_is_the_default_typescript_output_even_without_checking() {
    let source = SourceText::new(
        "entry.ts",
        r#"
        import type { Gone } from "./gone.js";
        import { type User } from "./effect.js";
        export { type Item } from "./barrel.js";
        export class Account { user?: User; name() { return this.user?.name ?? "Wake"; } }
    "#,
    );
    for skip in [false, true] {
        let opts = TranspileOptions::new(Language::TypeScript).with_no_check(skip);
        assert!(matches!(opts.target(), wake_compiler::Target::EsNext));
        assert_eq!(opts.module_output(), ModuleOutput::PreserveEsm);
        let out = transpile_module(source, &opts).unwrap();
        let js = out.code();
        assert!(
            js.contains("./effect.js") && js.contains("./barrel.js"),
            "{js}"
        );
        assert!(!js.contains("./gone.js") && !js.contains("User"), "{js}");
        assert!(
            js.contains("export class") && js.contains("?.") && js.contains("??"),
            "{js}"
        );
    }
}

#[test]
fn static_blocks_preserve_private_names_super_and_initialization_order() {
    use wake_compiler::{BrowserTarget, Target};
    let source = r#"
        const log = [];
        class Base { static value() { return 2; } }
        class Child extends Base {
            static #__wake_t0 = 1;
            static { var x = this.#__wake_t0; log.push(x, super.value()); }
            static y = log.push(3);
            static { var x = this.y; log.push(x + 1); }
        }
        console.log(JSON.stringify(log));
    "#;
    for (browser, version, lower) in [
        ("chrome", "90", true),
        ("chrome", "94", false),
        ("safari", "16.3", true),
        ("safari", "16.4", false),
        ("node", "16.10", true),
        ("node", "16.11", false),
    ] {
        let options = TranspileOptions::new(Language::JavaScript)
            .with_target(Target::Browsers(vec![BrowserTarget::new(browser, version)]));
        let output = transpile_module(SourceText::new("block.js", source), &options).unwrap();
        assert_eq!(
            output.code().matches("static #").count(),
            if lower { 3 } else { 1 },
            "{browser} {version}: {}",
            output.code()
        );
        if lower && Command::new("node").arg("--version").output().is_ok() {
            let result = Command::new("node")
                .args(["--input-type=module", "-e", output.code()])
                .output()
                .unwrap();
            assert!(
                result.status.success(),
                "{}",
                String::from_utf8_lossy(&result.stderr)
            );
            assert_eq!(result.stdout, b"[1,2,3,4]\n");
        }
    }
}
