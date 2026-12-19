use super::*;

#[test]
fn spawn_sync_preserves_the_requested_command_and_output_for_cli_paths() {
    // Use this test executable as a portable subprocess. Its list mode and
    // invalid flag produce deterministic success and failure without Node.
    let command = std::env::current_exe().unwrap();
    let script = "fixture/npm/wake/dist/bin/wake.mjs";
    for args in [
        vec![script, "docs", "storybook", "--list", "--exact"],
        vec![script, "bundle", "--invalid-test-flag"],
    ] {
        let expected = Command::new(&command).args(&args).output().unwrap();
        let request = serde_json::json!({"op": "spawnSync", "command": command, "args": args});
        let actual: serde_json::Value =
            serde_json::from_str(&host_call(&request.to_string()).unwrap()).unwrap();
        assert_eq!(actual["status"], expected.status.code().unwrap());
        assert_eq!(
            actual["stdout"],
            String::from_utf8(expected.stdout).unwrap()
        );
        assert_eq!(
            actual["stderr"],
            String::from_utf8(expected.stderr).unwrap()
        );
    }
}

#[test]
fn transpile_preserves_kind_specific_module_request_rewrites() {
    let source = "import imported from 'dual'; const required = require('dual'); export { imported, required };";
    let code = transpile_module(Path::new("entry.mjs"), source).unwrap();

    assert!(
        code.contains("@wake-internal/module-request/import:dual"),
        "{code}"
    );
    assert!(
        code.contains("@wake-internal/module-request/require:dual"),
        "{code}"
    );
}

#[test]
fn transpile_keeps_parser_failure_path_and_messages() {
    let path = Path::new("broken.ts");
    let error = transpile_module(path, "export const value: = ;").unwrap_err();

    match error {
        RuntimeError::Parse {
            path: actual,
            messages,
        } => {
            assert_eq!(actual, path);
            assert!(!messages.is_empty());
            assert!(messages.iter().all(|message| !message.is_empty()));
        }
        other => panic!("expected parse error, got {other:?}"),
    }
}

#[test]
fn executes_typescript_after_wake_preprocessing() {
    let value = execute_script(
        Path::new("answer.ts"),
        "const answer: number = 40 + 2; JSON.stringify({answer});",
    )
    .unwrap();
    assert_eq!(value, r#"{"answer":42}"#);
}

#[test]
fn executes_a_commonjs_graph_with_typescript_and_json_dependencies() {
    let fixture = tempfile::tempdir().unwrap();
    let entry = fixture.path().join("entry.ts");
    fs::write(
        fixture.path().join("answer.ts"),
        "export const answer: number = 42",
    )
    .unwrap();
    fs::write(fixture.path().join("meta.json"), r#"{"ok":true}"#).unwrap();
    let source = "import {answer} from './answer'; import meta from './meta.json'; globalThis.result = JSON.stringify({answer, ok: meta.ok})";
    let mut runtime = JsRuntime::new();
    let value = runtime
            .execute_commonjs_graph_and_read(
                &entry,
                source,
                "globalThis.__wakeDefinitions = new Map(); globalThis.__wakeCache = new Map(); globalThis.__wakeDefineModule = (id, factory, resolutions) => globalThis.__wakeDefinitions.set(id, {factory, resolutions}); globalThis.__wakeLoadModule = function load(id) { if (globalThis.__wakeCache.has(id)) return globalThis.__wakeCache.get(id).exports; const definition = globalThis.__wakeDefinitions.get(id); const module = {exports: {}}; globalThis.__wakeCache.set(id, module); definition.factory(module, module.exports, name => load(definition.resolutions[name]), id, '.'); return module.exports }",
                "",
                "globalThis.result",
            )
            .unwrap();
    assert_eq!(value, r#"{"answer":42,"ok":true}"#);
}

#[test]
fn compiles_a_tsx_dom_package_graph_for_a_browser_global_registry() {
    let fixture = tempfile::tempdir().unwrap();
    let dom = fixture.path().join("node_modules/@crab-dev/aot-dom");
    fs::create_dir_all(&dom).unwrap();
    fs::write(
        dom.join("package.json"),
        r#"{
                "name": "@crab-dev/aot-dom",
                "exports": {
                    ".": "./index.js",
                    "./jsx-dev-runtime": "./jsx-dev-runtime.js"
                }
            }"#,
    )
    .unwrap();
    fs::write(
        dom.join("shared.ts"),
        "export const version: string = 'dom-test'",
    )
    .unwrap();
    fs::write(dom.join("index.js"), "export {version} from './shared.ts'").unwrap();
    fs::write(
            dom.join("jsx-dev-runtime.js"),
            "import {version} from './shared.ts'; export function jsxDEV(type, props) { return {type, props, runtime: version} } export const Fragment = Symbol.for('wake.fragment')",
        )
        .unwrap();

    let entry = fixture.path().join("component.test.tsx");
    let source = r#"
            import {version} from '@crab-dev/aot-dom';
            interface Props { label: string }
            const props: Props = {label: 'Wake'};
            const marker = '🦀';
            function choose(flag: boolean) {
                return flag
                    ? <button data-version={version}>{props.label}</button>
                    : <span>{marker}</span>;
            }
            const view = choose(true);
            globalThis.__wakeBrowserGraphResult = JSON.stringify(view);
        "#;
    let prelude = r#"
            globalThis.__wakeUnicodeMarker = '🦀';
            globalThis.__wakeBrowserRegistrations = [];
            globalThis.__wakeDefinitions = new Map();
            globalThis.__wakeCache = new Map();
            globalThis.__wakeDefineModule = (id, factory, resolutions) => {
                globalThis.__wakeBrowserRegistrations.push(id);
                globalThis.__wakeDefinitions.set(id, {factory, resolutions});
            };
            globalThis.__wakeLoadModule = function load(id) {
                if (globalThis.__wakeCache.has(id)) return globalThis.__wakeCache.get(id).exports;
                const definition = globalThis.__wakeDefinitions.get(id);
                if (!definition) throw new Error(`missing browser module ${id}`);
                const module = {exports: {}};
                globalThis.__wakeCache.set(id, module);
                definition.factory(
                    module,
                    module.exports,
                    name => load(definition.resolutions[name]),
                    id,
                    id.slice(0, id.lastIndexOf('/')),
                );
                return module.exports;
            };
        "#;
    let compiled = compile_commonjs_graph_script(&entry, source, prelude, "").unwrap();

    assert_eq!(compiled.modules.len(), 4);
    assert!(
        compiled
            .modules
            .windows(2)
            .all(|modules| modules[0].id < modules[1].id),
        "module registration order must be deterministic"
    );
    assert!(
        compiled
            .modules
            .iter()
            .any(|module| module.source_path.ends_with("component.test.tsx"))
    );
    assert!(
        compiled
            .modules
            .iter()
            .any(|module| module.source_path.ends_with("jsx-dev-runtime.js"))
    );
    assert!(
        compiled
            .modules
            .iter()
            .any(|module| module.source_path.ends_with("shared.ts"))
    );

    let entry_layout = compiled
        .modules
        .iter()
        .find(|module| module.source_path.ends_with("component.test.tsx"))
        .expect("entry layout");
    assert_eq!(entry_layout.original_source(), source);
    assert_eq!(
        entry_layout.original_byte_offset_for_body_utf16_offset(0),
        None,
        "the generated CommonJS prologue must not borrow the first user source location"
    );
    assert!(
        entry_layout
            .source_mappings()
            .first()
            .is_some_and(|mapping| mapping.generated_utf16_offset() > 0),
        "unmapped CommonJS fences must not be exposed as user-source anchors"
    );
    let internal_fence = entry_layout
        .source_mapping_segments
        .iter()
        .find(|segment| {
            segment.generated_utf16_offset > 0 && segment.original_byte_offset.is_none()
        })
        .expect("typed codegen must retain an internal synthetic fence");
    assert_eq!(
        entry_layout
            .original_byte_offset_for_body_utf16_offset(internal_fence.generated_utf16_offset),
        None,
        "synthetic spans between user anchors must remain unmapped"
    );
    let choose_mapping = entry_layout
        .source_mappings()
        .iter()
        .find(|mapping| mapping.original_byte_offset() as usize == source.find("choose").unwrap())
        .expect("TSX function identity must map to its original UTF-8 byte offset");
    assert!(
        entry_layout
            .source_mappings()
            .windows(2)
            .all(|pair| pair[0].generated_utf16_offset() <= pair[1].generated_utf16_offset()),
        "module-local source mappings must be deterministic"
    );

    let encoded = compiled.script.encode_utf16().collect::<Vec<_>>();
    for module in &compiled.modules {
        assert!(module.definition.utf16_start <= module.body.utf16_start);
        assert!(module.body.utf16_end <= module.definition.utf16_end);
        let definition = String::from_utf16(
            &encoded[module.definition.utf16_start..module.definition.utf16_end],
        )
        .unwrap();
        let body =
            String::from_utf16(&encoded[module.body.utf16_start..module.body.utf16_end]).unwrap();
        assert!(definition.starts_with("globalThis.__wakeDefineModule"));
        assert!(!body.is_empty());
        assert!(
            module
                .source_mappings()
                .iter()
                .all(|mapping| mapping.generated_utf16_offset() <= body.encode_utf16().count())
        );
        if module.source_path.ends_with("component.test.tsx") {
            let body_utf16 = body.encode_utf16().collect::<Vec<_>>();
            let start = choose_mapping.generated_utf16_offset();
            assert_eq!(
                String::from_utf16(&body_utf16[start..start + "choose".len()]).unwrap(),
                "choose",
                "generated UTF-16 coordinates must remain correct after an earlier emoji"
            );
            assert_eq!(
                start,
                generated_utf16_line_starts(&body)[choose_mapping.generated_line() as usize]
                    + choose_mapping.generated_utf16_column() as usize
            );
        }
    }
    let first_definition_byte = compiled
        .script
        .find("globalThis.__wakeDefineModule(\"")
        .unwrap();
    assert_eq!(
        compiled.modules[0].definition.utf16_start,
        compiled.script[..first_definition_byte]
            .encode_utf16()
            .count()
    );
    assert_ne!(
        compiled.modules[0].definition.utf16_start, first_definition_byte,
        "the mapping must not mistake UTF-8 bytes for V8 UTF-16 offsets"
    );

    let mut browser_global = Vm::with_options(VmOptions {
        inspector: true,
        ..VmOptions::default()
    });
    browser_global.start_precise_coverage().unwrap();
    let value = browser_global
            .execute_and_read(
                &ScriptSource::new(compiled.source_url.clone(), compiled.script.clone()),
                "JSON.stringify({value: JSON.parse(globalThis.__wakeBrowserGraphResult), registrations: globalThis.__wakeBrowserRegistrations.length})",
            )
            .unwrap();
    assert_eq!(
        value,
        r#"{"value":{"type":"button","props":{"data-version":"dom-test","children":"Wake"},"runtime":"dom-test"},"registrations":4}"#
    );
    let coverage = browser_global.take_precise_coverage().unwrap();
    let functions = coverage["result"]
        .as_array()
        .unwrap()
        .iter()
        .find(|script| script["url"] == compiled.source_url)
        .and_then(|script| script["functions"].as_array())
        .expect("V8 reports the generated graph under its stable source URL");
    for module in &compiled.modules {
        assert!(
            functions.iter().any(|function| {
                function["ranges"]
                    .as_array()
                    .and_then(|ranges| ranges.first())
                    .is_some_and(|range| {
                        range["startOffset"]
                            .as_u64()
                            .is_some_and(|start| start as usize >= module.definition.utf16_start)
                            && range["endOffset"]
                                .as_u64()
                                .is_some_and(|end| end as usize <= module.definition.utf16_end)
                    })
            }),
            "V8 factory coverage must fall inside the mapping for {}",
            module.id
        );
    }
}

#[test]
fn precise_coverage_is_an_explicit_runtime_opt_in() {
    let mut without_coverage = JsRuntime::new();
    assert!(
        without_coverage
            .start_precise_coverage()
            .unwrap_err()
            .to_string()
            .contains("was not enabled")
    );

    let mut runtime = JsRuntime::new_with_coverage(true);
    runtime.start_precise_coverage().unwrap();
    let value = runtime
        .execute_commonjs_and_read(
            Path::new("coverage-runtime.js"),
            "function covered(value) { return value * 2 } globalThis.coveredResult = covered(21)",
            "",
            "",
            "String(globalThis.coveredResult)",
        )
        .unwrap();
    assert_eq!(value, "42");
    let coverage = runtime.take_precise_coverage().unwrap();
    assert!(
        coverage["result"]
            .as_array()
            .is_some_and(|scripts| scripts.iter().any(|script| {
                script["url"] == "coverage-runtime.js"
                    && script["functions"]
                        .as_array()
                        .is_some_and(|functions| !functions.is_empty())
            }))
    );
}

#[test]
fn runtime_termination_handle_cancels_an_active_script() {
    let mut runtime = JsRuntime::new();
    runtime.set_execution_timeout(Duration::from_secs(5));
    let handle = runtime.termination_handle();
    let canceller = std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(25));
        handle.terminate()
    });
    let error = runtime
        .execute_commonjs_and_read(Path::new("cancel-runtime.js"), "for (;;) {}", "", "", "''")
        .unwrap_err();
    assert!(canceller.join().unwrap());
    assert!(matches!(error, RuntimeError::Vm(error) if error.is_termination()));
}

#[test]
fn package_manifest_resolution_uses_yarn_pnp_for_nested_issuers() {
    let fixture = tempfile::tempdir().unwrap();
    let package = fixture
        .path()
        .join(".yarn/cache/aot-dom/node_modules/@crab-dev/aot-dom");
    fs::create_dir_all(&package).unwrap();
    fs::write(
        package.join("package.json"),
        r#"{"name":"@crab-dev/aot-dom","version":"0.1.58"}"#,
    )
    .unwrap();
    fs::write(
        fixture.path().join(".pnp.cjs"),
        "module.exports = require('./.pnp.data.json');",
    )
    .unwrap();
    fs::write(
        fixture.path().join(".pnp.data.json"),
        serde_json::json!({
            "enableTopLevelFallback": false,
            "dependencyTreeRoots": [[null, null]],
            "packageRegistryData": [
                [null, [[null, {
                    "packageLocation": "./",
                    "packageDependencies": [["@crab-dev/aot-dom", "npm:0.1.58"]],
                }]]],
                ["@crab-dev/aot-dom", [["npm:0.1.58", {
                    "packageLocation": "./.yarn/cache/aot-dom/node_modules/@crab-dev/aot-dom/",
                    "packageDependencies": [["@crab-dev/aot-dom", "npm:0.1.58"]],
                }]]],
            ],
        })
        .to_string(),
    )
    .unwrap();
    let issuer = fixture.path().join("target/nested/dom.test.ts");
    fs::create_dir_all(issuer.parent().unwrap()).unwrap();
    fs::write(&issuer, "import {mount} from '@crab-dev/aot-dom'").unwrap();

    let metadata = resolve_package_manifest(&issuer, "@crab-dev/aot-dom").unwrap();
    assert_eq!(metadata.version, "0.1.58");
    assert_eq!(metadata.path, package.join("package.json"));
}

#[test]
fn resolves_scoped_package_export_subpaths() {
    let fixture = tempfile::tempdir().unwrap();
    let package = fixture
        .path()
        .join("node_modules")
        .join("@scope")
        .join("example");
    fs::create_dir_all(package.join("dist")).unwrap();
    fs::write(
        package.join("package.json"),
        r#"{"exports":{"./feature":"./dist/feature.js"},"type":"module"}"#,
    )
    .unwrap();
    fs::write(package.join("dist/feature.js"), "export const answer = 42").unwrap();
    let entry = fixture.path().join("entry.mjs");
    let source = "import {answer} from '@scope/example/feature'; globalThis.result = answer";
    let mut runtime = JsRuntime::new();
    let value = runtime
            .execute_commonjs_graph_and_read(
                &entry,
                source,
                "globalThis.__wakeDefinitions = new Map(); globalThis.__wakeCache = new Map(); globalThis.__wakeDefineModule = (id, factory, resolutions) => globalThis.__wakeDefinitions.set(id, {factory, resolutions}); globalThis.__wakeLoadModule = function load(id) { if (globalThis.__wakeCache.has(id)) return globalThis.__wakeCache.get(id).exports; const definition = globalThis.__wakeDefinitions.get(id); const module = {exports: {}}; globalThis.__wakeCache.set(id, module); definition.factory(module, module.exports, name => load(definition.resolutions[name]), id, '.'); return module.exports }",
                "",
                "globalThis.result",
            )
            .unwrap();
    assert_eq!(value, "42");
}

#[test]
fn resolves_array_package_export_targets() {
    let fixture = tempfile::tempdir().unwrap();
    let package = fixture
        .path()
        .join("node_modules")
        .join("@scope")
        .join("runtime");
    fs::create_dir_all(package.join("helpers")).unwrap();
    fs::write(
            package.join("package.json"),
            r#"{"exports":{"./helpers/value":[{"node":"./helpers/value.js","import":"./helpers/value.js","default":"./helpers/value.js"},"./helpers/value.js"]}}"#,
        )
        .unwrap();
    fs::write(package.join("helpers/value.js"), "module.exports = 42").unwrap();
    let entry = fixture.path().join("entry.mjs");
    let source = "import value from '@scope/runtime/helpers/value'; globalThis.result = value";
    let mut runtime = JsRuntime::new();
    let value = runtime
            .execute_commonjs_graph_and_read(
                &entry,
                source,
                "globalThis.__wakeDefinitions = new Map(); globalThis.__wakeCache = new Map(); globalThis.__wakeDefineModule = (id, factory, resolutions) => globalThis.__wakeDefinitions.set(id, {factory, resolutions}); globalThis.__wakeLoadModule = function load(id) { if (globalThis.__wakeCache.has(id)) return globalThis.__wakeCache.get(id).exports; const definition = globalThis.__wakeDefinitions.get(id); const module = {exports: {}}; globalThis.__wakeCache.set(id, module); definition.factory(module, module.exports, name => load(definition.resolutions[name]), id, '.'); return module.exports }",
                "",
                "globalThis.result",
            )
            .unwrap();
    assert_eq!(value, "42");
}

#[test]
fn resolves_root_conditional_package_exports() {
    let fixture = tempfile::tempdir().unwrap();
    let package = fixture.path().join("node_modules").join("conditional");
    fs::create_dir_all(package.join("dist")).unwrap();
    fs::write(
        package.join("package.json"),
        r#"{"exports":{"import":"./dist/index.mjs","require":"./dist/index.js"}}"#,
    )
    .unwrap();
    fs::write(package.join("dist/index.mjs"), "export default 42").unwrap();
    fs::write(package.join("dist/index.js"), "module.exports = 7").unwrap();
    let entry = fixture.path().join("entry.mjs");
    let source = "import value from 'conditional'; globalThis.result = value";
    let mut runtime = JsRuntime::new();
    let value = runtime
            .execute_commonjs_graph_and_read(
                &entry,
                source,
                "globalThis.__wakeDefinitions = new Map(); globalThis.__wakeCache = new Map(); globalThis.__wakeDefineModule = (id, factory, resolutions) => globalThis.__wakeDefinitions.set(id, {factory, resolutions}); globalThis.__wakeLoadModule = function load(id) { if (globalThis.__wakeCache.has(id)) return globalThis.__wakeCache.get(id).exports; const definition = globalThis.__wakeDefinitions.get(id); const module = {exports: {}}; globalThis.__wakeCache.set(id, module); definition.factory(module, module.exports, name => load(definition.resolutions[name]), id, '.'); return module.exports }",
                "",
                "globalThis.result",
            )
            .unwrap();
    assert_eq!(value, "42");
}

#[test]
fn one_graph_resolves_import_and_require_conditions_for_the_same_package() {
    let fixture = tempfile::tempdir().unwrap();
    let package = fixture.path().join("node_modules").join("dual");
    fs::create_dir_all(&package).unwrap();
    fs::write(
            package.join("package.json"),
            r#"{"exports":{".":{"import":"./esm.mjs","require":"./cjs.cjs","default":"./fallback.cjs"}}}"#,
        )
        .unwrap();
    fs::write(
        package.join("esm.mjs"),
        "export default function imported() { return 'esm' }",
    )
    .unwrap();
    fs::write(
        package.join("cjs.cjs"),
        "module.exports = function required() { return 'cjs' }",
    )
    .unwrap();
    fs::write(package.join("fallback.cjs"), "module.exports = 'wrong'").unwrap();

    let entry = fixture.path().join("entry.mjs");
    let source = "import imported from 'dual'; const required = require('dual'); globalThis.result = `${imported()}|${required()}`";
    let mut runtime = JsRuntime::new();
    let value = runtime
            .execute_commonjs_graph_and_read(
                &entry,
                source,
                "globalThis.__wakeDefinitions = new Map(); globalThis.__wakeCache = new Map(); globalThis.__wakeDefineModule = (id, factory, resolutions) => globalThis.__wakeDefinitions.set(id, {factory, resolutions}); globalThis.__wakeLoadModule = function load(id) { if (globalThis.__wakeCache.has(id)) return globalThis.__wakeCache.get(id).exports; const definition = globalThis.__wakeDefinitions.get(id); const module = {exports: {}}; globalThis.__wakeCache.set(id, module); definition.factory(module, module.exports, name => load(definition.resolutions[name]), id, '.'); return module.exports }",
                "",
                "globalThis.result",
            )
            .unwrap();

    assert_eq!(value, "esm|cjs");
}

#[test]
fn native_addons_fail_with_the_structured_unsupported_code_until_the_abi_gate_lands() {
    let fixture = tempfile::tempdir().unwrap();
    let entry = fixture.path().join("entry.mjs");
    fs::write(fixture.path().join("addon.node"), b"not a native addon").unwrap();
    let mut runtime = JsRuntime::new();
    let error = runtime
        .execute_commonjs_graph_and_read(
            &entry,
            "import addon from './addon.node'; globalThis.result = addon",
            "",
            "",
            "globalThis.result",
        )
        .unwrap_err();
    assert!(error.to_string().contains("WAKE_TEST_UNSUPPORTED"));
}

#[test]
fn static_dependency_scanning_ignores_strings_comments_and_templates() {
    let modules = static_requires(
        r#"require('real'); 'require(\"string\")'; `require('template')`; // require('comment')
            /* require('block') */ object.require('method')"#,
    );
    assert_eq!(modules, BTreeSet::from(["real".to_string()]));
}

#[test]
fn literal_member_module_loads_extend_the_owned_graph_without_scanning_text() {
    let fixture = tempfile::tempdir().unwrap();
    let entry = fixture.path().join("entry.ts");
    let dependency = fixture.path().join("api.ts");
    fs::write(&dependency, "export const value: number = 42").unwrap();
    let source = r#"import {mock as testMock} from '@crab-dev/wake/test';
            'testMock.import(\"./string-only\")';
            // testMock.actual('./comment-only')
            globalThis.pending = testMock.import('./api');"#;

    let compiled = compile_commonjs_graph_script(
        &entry,
        source,
        "globalThis.__wakeDefineModule = () => {}; globalThis.__wakeLoadModule = () => {};",
        "",
    )
    .unwrap();

    assert_eq!(
        static_member_module_loads(source),
        BTreeSet::from(["./api".to_string()])
    );
    assert!(
        compiled
            .modules()
            .iter()
            .any(|module| module.source_path() == canonical_module_path(&dependency)),
        "literal member loader target must be compiled into the shared graph"
    );
}

#[test]
fn nonliteral_runtime_module_loads_remain_explicitly_opaque() {
    let fixture = tempfile::tempdir().unwrap();
    let entry = fixture.path().join("entry.ts");
    let source = r#"import {mock as testMock} from '@crab-dev/wake/test';
            const requested = './api';
            globalThis.pending = testMock.import(requested);"#;

    let compiled = compile_commonjs_module_graph(&entry, source).unwrap();

    assert!(static_member_module_loads(source).is_empty());
    assert!(compiled.module_graph().opaque_dependencies);
    assert!(
        compiled
            .module_graph()
            .modules
            .iter()
            .any(|module| module.opaque_dependencies)
    );
}

#[test]
fn top_level_await_detection_ignores_nested_functions_and_strings() {
    assert!(contains_top_level_await("const value = await load()"));
    assert!(!contains_top_level_await(
        "const load = async () => { await nested() }; 'await text'"
    ));
}

#[test]
fn esm_create_require_binding_does_not_collide_with_generated_imports() {
    let source = "import {createRequire} from 'node:module'; const require = createRequire(import.meta.url); require('./value.cjs'); `require('./child.cjs')`";
    let (rewritten, _) = rewrite_esm_create_require(source);
    assert!(rewritten.contains("const __wakeCjsRequire = createRequire"));
    assert!(rewritten.contains("__wakeCjsRequire('./value.cjs')"));
    assert!(rewritten.contains("`require('./child.cjs')`"));
}

#[test]
fn graph_sidecar_maps_create_require_and_import_meta_back_to_original_source() {
    let fixture = tempfile::tempdir().unwrap();
    let entry = fixture.path().join("mapped.ts");
    fs::write(fixture.path().join("value.cjs"), "module.exports = 'yes'").unwrap();
    let source = r#"import {createRequire} from 'node:module';
const require = createRequire(import.meta.url);
const literal = 'import.meta.url';
export function branch(flag: boolean) {
    return flag ? require('./value.cjs') : '🦀';
}
globalThis.result = branch(true);"#;
    let compiled = compile_commonjs_graph_script(
        &entry,
        source,
        "globalThis.__wakeDefineModule = () => {}; globalThis.__wakeLoadModule = () => {};",
        "",
    )
    .unwrap();
    let module = compiled
        .modules()
        .iter()
        .find(|module| module.source_path() == entry)
        .expect("entry module layout");

    assert_eq!(module.original_source(), source);
    assert!(
        module.source_mappings().iter().any(|mapping| {
            mapping.original_byte_offset() as usize == source.find("branch").unwrap()
        }),
        "the longer __wakeCjsRequire spelling must not shift later original offsets"
    );
    assert!(module.source_mappings().iter().all(|mapping| {
        let offset = mapping.original_byte_offset() as usize;
        offset <= source.len() && source.is_char_boundary(offset)
    }));

    let encoded = compiled.script().encode_utf16().collect::<Vec<_>>();
    let body =
        String::from_utf16(&encoded[module.body().utf16_start..module.body().utf16_end]).unwrap();
    assert!(body.contains("__wakeCjsRequire"), "{body}");
    assert!(
        body.contains("import.meta.url"),
        "a source string containing import.meta.url must remain data: {body}"
    );
    assert!(
        body.contains(&entry.to_string_lossy().replace('\\', "/")),
        "the executable import.meta.url expression must be lowered by semantic codegen: {body}"
    );
}

#[test]
fn embedded_modules_reuse_compilation_but_never_override_supplied_source() {
    let entry = virtual_module_path("probe.js");
    let source = "import * as p from './lib/PropertySymbol.js'; export default p;";
    let first = compile_module_graph(&entry, source).unwrap();
    let second = compile_module_graph(&entry, source).unwrap();
    let find = |graph: &ModuleGraphCompilation| {
        graph
            .modules
            .iter()
            .position(|m| m.id.ends_with("/lib/PropertySymbol.js"))
            .unwrap()
    };
    let a = &first.modules[find(&first)];
    let b = &second.modules[find(&second)];
    assert!(!a.body.mappings.mappings.is_empty());
    assert!(
        Arc::ptr_eq(&a.body, &b.body),
        "recompiled an immutable DOM dependency"
    );
    let replacement = "export const value = '用户脚本';";
    let overridden = compile_module_graph(&a.source_path, replacement).unwrap();
    assert_eq!(overridden.modules[0].original_source, replacement);
    assert_ne!(overridden.modules[0].body.code, a.body.code);
    let expected = transpile_module_with_mappings(&a.source_path, &a.original_source).unwrap();
    assert_eq!(expected.code, a.body.code);
    assert_eq!(expected.mappings, a.body.mappings);
}

#[test]
fn embeds_the_pinned_npm_happy_dom_dependency_graph() {
    let entry = virtual_module_path(HAPPY_DOM_ENTRY);
    assert!(virtual_module_source(&entry).is_some());
    let graph = compile_module_graph(&entry, virtual_module_source(&entry).unwrap()).unwrap();
    assert!(
        graph.modules.len() > 400,
        "the DOM substrate must include its complete module graph"
    );
    assert!(
        graph
            .modules
            .iter()
            .any(|module| module.id.ends_with("npm/entities/dist/esm/index.js"))
    );
    assert!(
        graph
            .modules
            .iter()
            .any(|module| module.id.ends_with("npm/whatwg-mimetype/lib/mime-type.js"))
    );
    assert!(
        graph
            .modules
            .iter()
            .any(|module| module.id.ends_with("npm/buffer-image-size/lib/index.js"))
    );
    assert!(
        graph
            .modules
            .iter()
            .any(|module| module.id.ends_with("wake-websocket-policy.js"))
    );
    assert!(
        graph
            .modules
            .iter()
            .all(|module| module.id.starts_with(HAPPY_DOM_PREFIX))
    );
}

#[test]
fn wake_adapter_owns_output_reset_and_css_declaration_clone_semantics() {
    let entry = virtual_module_path("wake-happy-dom-adapter.test.js");
    let source = r#"
            import {installWakeHappyDomAdapter} from './wake-happy-dom-adapter.js';
            import CSSPropertyManager from './lib/css/declaration/property-manager/CSSPropertyManager.js';
            const PropertySymbol = {
                defaultValue: Symbol('defaultValue'),
                getFormControlItems: Symbol('getFormControlItems'),
                tagName: Symbol('tagName')
            };
            class UpstreamOutput {
                constructor(text) {
                    this.textContent = text;
                    this[PropertySymbol.defaultValue] = '';
                    this[PropertySymbol.tagName] = 'OUTPUT';
                }
                get defaultValue() { return this[PropertySymbol.defaultValue] }
                set defaultValue(value) { this[PropertySymbol.defaultValue] = value }
                get value() { return this.textContent || '' }
                set value(value) { this.textContent = value }
            }
            class UpstreamForm {
                constructor(items) { this.items = items }
                [PropertySymbol.getFormControlItems]() { return this.items }
                reset() {
                    for (const element of this[PropertySymbol.getFormControlItems]()) {
                        if (element[PropertySymbol.tagName] === 'OUTPUT') {
                            element.textContent = element[PropertySymbol.defaultValue];
                        }
                    }
                }
            }
            installWakeHappyDomAdapter({
                HTMLOutputElement: UpstreamOutput,
                HTMLFormElement: UpstreamForm
            }, PropertySymbol);
            const output = new UpstreamOutput('seed');
            const form = new UpstreamForm([output]);
            const initialDefault = output.defaultValue;
            output.value = 'changed';
            const dirtyDefault = output.defaultValue;
            output.defaultValue = 'next';
            const valueBeforeReset = output.value;
            form.reset();
            const reset = { value: output.value, defaultValue: output.defaultValue };
            output.defaultValue = 'clean';
            const declarations = new CSSPropertyManager();
            declarations.set('--tone', 'red', true);
            const clonedDeclarations = declarations.clone();
            clonedDeclarations.get('--tone').value = 'blue';
            globalThis.adapterResult = JSON.stringify({
                initialDefault,
                dirtyDefault,
                valueBeforeReset,
                reset,
                cleanValue: output.value,
                cssOriginal: declarations.get('--tone'),
                cssClone: clonedDeclarations.get('--tone'),
                globalStructuredClone: typeof globalThis.structuredClone
            });
        "#;
    let prelude = r#"
            globalThis.__wakeDefinitions = new Map();
            globalThis.__wakeCache = new Map();
            globalThis.__wakeDefineModule = (id, factory, resolutions) => {
                globalThis.__wakeDefinitions.set(id, {factory, resolutions});
            };
            globalThis.__wakeLoadModule = function load(id) {
                if (globalThis.__wakeCache.has(id)) return globalThis.__wakeCache.get(id).exports;
                const definition = globalThis.__wakeDefinitions.get(id);
                const module = {exports: {}};
                globalThis.__wakeCache.set(id, module);
                definition.factory(
                    module,
                    module.exports,
                    name => load(definition.resolutions[name]),
                    id,
                    id.slice(0, id.lastIndexOf('/'))
                );
                return module.exports;
            };
        "#;
    let mut runtime = JsRuntime::new();
    let value = runtime
        .execute_commonjs_graph_and_read(&entry, source, prelude, "", "globalThis.adapterResult")
        .unwrap();
    assert_eq!(
        value,
        r#"{"initialDefault":"seed","dirtyDefault":"seed","valueBeforeReset":"changed","reset":{"value":"next","defaultValue":"next"},"cleanValue":"clean","cssOriginal":{"value":"red","important":true},"cssClone":{"value":"blue","important":true},"globalStructuredClone":"undefined"}"#
    );
}
