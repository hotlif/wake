use super::*;

#[test]
fn minify_emits_live_getters_for_identifier_export_names() {
    let fs = MemoryFileSystem::from_files([(
        "src/index.js",
        "const value = 1; export { value as answer };",
    )]);
    let mut bundler = IncrementalBundler::new(Arc::new(fs));
    bundler.enable_minify();
    let output = bundler.build(Path::new("src/index.js"));

    assert!(!output.has_errors(), "{:?}", output.diagnostics);
    assert!(
        output
            .bundle
            .contains("$r.d($e,\"answer\",{get:function(){return"),
        "{}",
        output.bundle
    );
    assert!(
        !output.bundle.contains("exports[\"answer\"]"),
        "{}",
        output.bundle
    );
}

#[test]
fn minify_is_the_single_pipeline_and_mangles_locals() {
    let fs = MemoryFileSystem::from_files([(
        "src/index.js",
        "function compute(veryLongParameterName) { const veryLongLocalName = veryLongParameterName + 1; return veryLongLocalName; } export const result = compute(41);",
    )]);
    let mut bundler = IncrementalBundler::new(Arc::new(fs));
    bundler.enable_minify();
    let output = bundler.build(Path::new("src/index.js"));

    assert!(!output.has_errors(), "{:?}", output.diagnostics);
    assert!(
        !output.bundle.contains("veryLongParameterName")
            && !output.bundle.contains("veryLongLocalName"),
        "minify must own identifier mangling without a second switch:\n{}",
        output.bundle
    );
}

#[test]
fn minified_single_chunk_runtime_omits_the_unused_registry_temporary() {
    let fs = MemoryFileSystem::from_files([("src/index.js", "export const result = 42;")]);
    let mut bundler = IncrementalBundler::new(Arc::new(fs));
    bundler.enable_minify();

    let output = bundler.build(Path::new("src/index.js"));

    assert!(!output.has_errors(), "{:?}", output.diagnostics);
    assert!(output.bundle.contains("(function(g){var c={};function r"));
    assert!(!output.bundle.contains("var c={},q;"));
    assert!(
        !output.bundle.contains("var _m={};return function"),
        "a one-module bundle must not emit an unreachable empty concat factory:\n{}",
        output.bundle
    );
}

#[test]
fn minify_preserves_a_missing_entry_diagnostic_without_allocating_a_concat_factory() {
    let mut bundler = IncrementalBundler::new(Arc::new(MemoryFileSystem::new()));
    bundler.enable_minify();

    let output = bundler.build(Path::new("src/missing.js"));

    assert!(output.has_errors());
    assert!(
        output
            .diagnostics
            .iter()
            .any(|diagnostic| diagnostic.code.as_deref() == Some("WAKE0300")),
        "{:?}",
        output.diagnostics
    );
}

#[test]
fn enabling_minify_on_a_stable_graph_retains_namespace_identity_facts() {
    let fs = MemoryFileSystem::from_files([
        (
            "src/index.js",
            "export { named } from './values.js'; export * from './star.js'; export * as starNamespace from './star.js';",
        ),
        (
            "src/values.js",
            "export const named=1;export const unrelated=2;export default 3;",
        ),
        ("src/star.js", "export const starValue=4;"),
    ]);
    let mut bundler = IncrementalBundler::new(Arc::new(fs));
    bundler.enable_load_cache();
    let readable = bundler.build(Path::new("src/index.js"));
    assert!(!readable.has_errors(), "{:?}", readable.diagnostics);

    bundler.enable_minify();
    let optimized = bundler.build(Path::new("src/index.js"));
    assert!(!optimized.has_errors(), "{:?}", optimized.diagnostics);
    if !node_available() {
        return;
    }

    let observer = r#"
const value=module.exports;
const top=Object.keys(value).filter(key=>key!=="__esModule").sort();
const nested=Object.keys(value.starNamespace).filter(key=>key!=="__esModule").sort();
process.stdout.write(JSON.stringify([top,nested]));
"#;
    let observed = std::process::Command::new("node")
        .arg("-e")
        .arg(format!("{}\n{observer}", optimized.bundle))
        .output()
        .expect("node was available immediately before execution");
    assert!(
        observed.status.success(),
        "{}\n{}",
        String::from_utf8_lossy(&observed.stderr),
        optimized.bundle
    );
    assert_eq!(
        String::from_utf8(observed.stdout).unwrap(),
        r#"[["named","starNamespace","starValue"],["starValue"]]"#
    );
}

#[test]
fn minify_mangles_large_modules_without_a_source_length_bailout() {
    let padding = "x".repeat(5000);
    let source = format!(
        "/*{padding}*/ function compute(veryLongParameterName) {{ const veryLongLocalName = veryLongParameterName + 1; return veryLongLocalName; }} export const result = compute(41);"
    );
    assert!(source.len() >= 4096);
    let fs = MemoryFileSystem::from_files([("src/index.js", source)]);
    let mut bundler = IncrementalBundler::new(Arc::new(fs));
    bundler.enable_minify();
    let output = bundler.build(Path::new("src/index.js"));

    assert!(!output.has_errors(), "{:?}", output.diagnostics);
    assert!(
        !output.bundle.contains("veryLongParameterName")
            && !output.bundle.contains("veryLongLocalName"),
        "source length must not change minifier semantics:\n{}",
        output.bundle
    );
}

#[test]
fn minify_only_mangles_proven_local_properties_and_class_private_names() {
    fn bundle(source: &str) -> String {
        let fs = MemoryFileSystem::from_files([("src/index.js", source)]);
        let mut bundler = IncrementalBundler::new(Arc::new(fs));
        bundler.enable_minify();
        let output = bundler.build(Path::new("src/index.js"));
        assert!(!output.has_errors(), "{:?}", output.diagnostics);
        output.bundle
    }

    let closed = bundle(
        "const object={descriptiveProperty:41};module.exports=object.descriptiveProperty+1;",
    );
    assert!(!closed.contains("descriptiveProperty"), "{closed}");

    let escaped = bundle("const object={descriptiveProperty:41};module.exports=object;");
    assert!(escaped.contains("descriptiveProperty"), "{escaped}");

    let private = bundle(
        "class Example{#descriptiveSecret=41;publicMember(){return this.#descriptiveSecret+1}}module.exports=new Example().publicMember();",
    );
    assert!(!private.contains("descriptiveSecret"), "{private}");
    assert!(private.contains("publicMember"), "{private}");
}

#[test]
fn minify_owned_corpus_stays_within_structured_runtime_baseline() {
    // ADR0033 moved compiler-owned Object operations behind an explicit runtime capability. The
    // per-body member calls and one capability installation add bytes to small ESM fixtures, while
    // deleting the unconditional legacy interop helpers and other optimizer wins offset part of
    // that cost. Keep both baselines visible so a future size change has to explain its direction:
    // constants +53, control_flow +24, closure +63, large_module_names -35; aggregate +105 bytes.
    let cases = [
        (
            "constants",
            "const folded = 1 + 2 * 3; const unused = 9; export const result = folded;"
                .to_string(),
            489usize,
            542usize,
        ),
        (
            "control_flow",
            "function choose(flag) { if (flag) return 10; return 20; } export const result = choose(true);"
                .to_string(),
            515,
            539,
        ),
        (
            "closure",
            "function outer(longArgument) { const capturedValue = longArgument + 1; return function inner(secondLongArgument) { return capturedValue + secondLongArgument; }; } export const result = outer(2)(3);"
                .to_string(),
            546,
            609,
        ),
        (
            "large_module_names",
            format!(
                "/*{}*/ function compute(veryLongParameterName) {{ const veryLongLocalName = veryLongParameterName + 1; return veryLongLocalName; }} export const result = compute(41);",
                "x".repeat(5000)
            ),
            613,
            578,
        ),
    ];

    let legacy_total: usize = cases.iter().map(|(_, _, legacy, _)| legacy).sum();
    let structured_total: usize = cases.iter().map(|(_, _, _, structured)| structured).sum();
    let mut optimized_total = 0usize;
    for (name, source, legacy_size, structured_size) in cases {
        let fs = MemoryFileSystem::from_files([("src/index.js", source)]);
        let mut bundler = IncrementalBundler::new(Arc::new(fs));
        bundler.enable_minify();
        let output = bundler.build(Path::new("src/index.js"));
        assert!(!output.has_errors(), "{:?}", output.diagnostics);
        assert!(
            output.bundle.len() <= structured_size,
            "{name} exceeded its structured-runtime ceiling {structured_size} (legacy={legacy_size}, delta={:+}) with {} bytes:\n{}",
            structured_size as isize - legacy_size as isize,
            output.bundle.len(),
            output.bundle
        );
        optimized_total += output.bundle.len();
    }
    assert_eq!(structured_total as isize - legacy_total as isize, 105);
    assert!(
        optimized_total <= structured_total,
        "owned corpus exceeded structured runtime baseline: legacy={legacy_total}, structured={structured_total}, optimized={optimized_total}"
    );
}

#[test]
fn minified_and_readable_bundles_have_identical_observable_semantics() {
    if !node_available() {
        return;
    }

    let source = r#"
        const events=[];
        function record(value){events.push(value);return value}

        let unresolved;
        try{missingGlobal}catch(error){unresolved=error.name}

        let temporalDeadZone;
        try{{record(typeof later);let later=1}}catch(error){temporalDeadZone=error.name}

        let mixedBigInt;
        try{mixedBigInt=1n+1}catch(error){mixedBigInt=error.name}

        let invalidSuperclass;
        try{class Invalid extends 1{}}catch(error){invalidSuperclass=error.name}

        const accessed={get value(){events.push("getter");return 7}};
        const proxied=new Proxy({value:9},{get(target,key){events.push("proxy:"+key);return target[key]}});
        const process={env:{NODE_ENV:"shadowed"}};
        const selected="ready"||record("wrong-or");
        const stopped=0&&record("wrong-and");
        const parsed=JSON.parse("{\"ok\":true}");
        const result={
          unresolved,
          temporalDeadZone,
          mixedBigInt,
          invalidSuperclass,
          getter:accessed.value,
          proxy:proxied.value,
          process:process.env.NODE_ENV,
          selected,
          stopped,
          truthy:!!{},
          parsed:parsed.ok,
          events
        };
        console.log(JSON.stringify(result));
    "#;

    fn build(source: &str, minify: bool) -> String {
        let fs = MemoryFileSystem::from_files([("src/index.js", source)]);
        let mut bundler = IncrementalBundler::new(Arc::new(fs));
        if minify {
            bundler.enable_minify();
        }
        let output = bundler.build(Path::new("src/index.js"));
        assert!(!output.has_errors(), "{:?}", output.diagnostics);
        output.bundle
    }

    fn execute(bundle: &str) -> std::process::Output {
        std::process::Command::new("node")
            .arg("-e")
            .arg(bundle)
            .output()
            .expect("node must execute a generated bundle")
    }

    let readable = execute(&build(source, false));
    let minified = execute(&build(source, true));
    assert!(
        readable.status.success(),
        "readable bundle failed: {}",
        String::from_utf8_lossy(&readable.stderr)
    );
    assert!(
        minified.status.success(),
        "minified bundle failed: {}",
        String::from_utf8_lossy(&minified.stderr)
    );
    assert_eq!(minified.stdout, readable.stdout);
    assert_eq!(
        String::from_utf8(readable.stdout).unwrap().trim(),
        r#"{"unresolved":"ReferenceError","temporalDeadZone":"ReferenceError","mixedBigInt":"TypeError","invalidSuperclass":"TypeError","getter":7,"proxy":9,"process":"shadowed","selected":"ready","stopped":0,"truthy":true,"parsed":true,"events":["getter","proxy:value"]}"#
    );
}

fn build_runtime_differential_bundle(path: &str, source: &str, minify: bool) -> String {
    let fs = MemoryFileSystem::from_files([(path, source)]);
    let mut bundler = IncrementalBundler::new(Arc::new(fs));
    if minify {
        bundler.enable_minify();
    }
    let output = bundler.build(Path::new(path));
    assert!(
        !output.has_errors(),
        "[{path}] build failed: {:?}",
        output.diagnostics
    );
    output.bundle
}

#[test]
fn minified_runtime_differential_matrix_preserves_control_and_function_semantics() {
    if !node_available() {
        eprintln!("node unavailable; skipping minifier runtime differential matrix");
        return;
    }

    let cases = [
        (
            "try-finally-label-switch-loop",
            "src/control.js",
            r#"
                const events = [];
                function classify(limit) {
                  let value = 0;
                  outer: for (let index = 0; index < limit; index++) {
                    try {
                      switch (index) {
                        case 0:
                          value += 1;
                          continue outer;
                        case 1:
                          value += 10;
                          break;
                        default:
                          value += 100;
                          break outer;
                      }
                    } finally {
                      events.push("finally:" + index);
                      value += 1000;
                    }
                  }
                  return value;
                }
                let thrown;
                try {
                  try { throw new RangeError("owned"); }
                  finally { events.push("throw-finally"); }
                } catch (error) {
                  thrown = error.name;
                }
                console.log(JSON.stringify({ value: classify(4), thrown, events }));
            "#,
            r#"{"value":3111,"thrown":"RangeError","events":["throw-finally","finally:0","finally:1","finally:2"]}"#,
        ),
        (
            "default-parameters-and-destructuring",
            "src/parameters.js",
            r#"
                const calls = [];
                function defaults() {
                  calls.push("defaults");
                  return { left: 2, nested: { right: 3 } };
                }
                function compute(
                  { left, nested: { right } = { right: 9 } } = defaults(),
                  total = left + right,
                  ...rest
                ) {
                  const [first, ...tail] = rest;
                  return { left, right, total, first, tail, calls };
                }
                console.log(JSON.stringify(compute(undefined, undefined, 4, 5, 6)));
            "#,
            r#"{"left":2,"right":3,"total":5,"first":4,"tail":[5,6],"calls":["defaults"]}"#,
        ),
        (
            "async-await-finally",
            "src/async.js",
            r#"
                const events = [];
                async function compute({ value } = { value: 1 }) {
                  try {
                    events.push("before");
                    return await Promise.resolve(value + 2);
                  } finally {
                    events.push("after");
                  }
                }
                compute({ value: 40 }).then(
                  value => console.log(JSON.stringify({ value, events })),
                  error => console.log(JSON.stringify({ error: error.name, events }))
                );
            "#,
            r#"{"value":42,"events":["before","after"]}"#,
        ),
        (
            "generator-yield-finally",
            "src/generator.js",
            r#"
                const events = [];
                function* values(seed = 3) {
                  try {
                    yield seed;
                    yield* [seed + 1];
                    return seed + 2;
                  } finally {
                    events.push("closed");
                  }
                }
                const iterator = values();
                const steps = [iterator.next(), iterator.next(), iterator.next()];
                console.log(JSON.stringify({ steps, events }));
            "#,
            r#"{"steps":[{"value":3,"done":false},{"value":4,"done":false},{"value":5,"done":true}],"events":["closed"]}"#,
        ),
        (
            "stage3-decorator",
            "src/decorator.ts",
            r#"
                const events: string[] = [];
                function mark(value: any, context: any) {
                  events.push(context.kind + ":" + context.name);
                  return value;
                }
                @mark class Example {
                  @mark method({ value = 6 }: { value?: number } = {}) { return value + 1; }
                }
                const result = new Example().method();
                console.log(JSON.stringify({ result, events }));
                export { result };
            "#,
            r#"{"result":7,"events":["method:method","class:Example"]}"#,
        ),
    ];

    for (name, path, source, expected_stdout) in cases {
        let readable_bundle = build_runtime_differential_bundle(path, source, false);
        let minified_bundle = build_runtime_differential_bundle(path, source, true);
        assert_generated_bundle_reparses(name, "readable", &readable_bundle);
        assert_generated_bundle_reparses(name, "minified", &minified_bundle);

        let readable = execute_runtime_differential_bundle(&readable_bundle);
        let minified = execute_runtime_differential_bundle(&minified_bundle);
        assert_eq!(
            minified.status.code(),
            readable.status.code(),
            "[{name}] exit status changed under minification\nreadable stderr: {}\nminified stderr: {}",
            String::from_utf8_lossy(&readable.stderr),
            String::from_utf8_lossy(&minified.stderr)
        );
        assert!(
            readable.status.success(),
            "[{name}] readable bundle failed: {}\n--- bundle ---\n{}",
            String::from_utf8_lossy(&readable.stderr),
            readable_bundle
        );
        assert!(
            minified.status.success(),
            "[{name}] minified bundle failed: {}\n--- bundle ---\n{}",
            String::from_utf8_lossy(&minified.stderr),
            minified_bundle
        );
        assert_eq!(
            minified.stdout, readable.stdout,
            "[{name}] stdout changed under minification"
        );
        assert_eq!(
            String::from_utf8(readable.stdout).unwrap().trim(),
            expected_stdout,
            "[{name}] unexpected observable result"
        );
    }
}

#[test]
fn minify_preserves_void_call_side_effects() {
    let fs = MemoryFileSystem::from_files([(
        "src/index.js",
        "void globalThis.vscode.commands.executeCommand('editor.action.triggerSuggest');",
    )]);
    let mut bundler = IncrementalBundler::new(Arc::new(fs));
    bundler.enable_minify();
    let output = bundler.build(Path::new("src/index.js"));

    assert!(!output.has_errors(), "{:?}", output.diagnostics);
    assert!(
        output.bundle.contains("editor.action.triggerSuggest"),
        "void operand side effect was removed:\n{}",
        output.bundle
    );
}

#[test]
fn env_helpers_survive_bundling_and_minification() {
    for minimize in [false, true] {
        let fs = MemoryFileSystem::from_files([
            (
                "src/index.js",
                r#"import { ns } from "./barrel.js"; import {read} from "./async.js";
                function f(){using r={ [Symbol.dispose](){console.log("disposed")} };return /(?<x>a)/.exec("a").groups.x}
                console.log(ns.x,f());read().then(console.log);"#,
            ),
            ("src/barrel.js", r#"export * as ns from "./dep.js";"#),
            ("src/dep.js", "export const x=2;"),
            (
                "src/async.js",
                "export async function read(){return await Promise.resolve(3)}",
            ),
        ]);
        let mut bundler = IncrementalBundler::new(Arc::new(fs));
        bundler.set_target_env(TargetEnv::new(vec![
            wake_transform_ecma_env::BrowserTarget::new("chrome", "69"),
        ]));
        if minimize {
            bundler.enable_minify();
        }
        let output = bundler.build(Path::new("src/index.js"));
        assert!(!output.has_errors(), "{:?}", output.diagnostics);
        assert!(!output.bundle.contains("using r") && output.bundle.contains("async function"));
        if node_available() {
            let result = std::process::Command::new("node")
                .args(["-e", &output.bundle])
                .output()
                .unwrap();
            assert!(
                result.status.success(),
                "{}",
                String::from_utf8_lossy(&result.stderr)
            );
            assert_eq!(
                String::from_utf8_lossy(&result.stdout).trim(),
                "disposed\n2 a\n3"
            );
        }
    }
}

#[test]
fn private_brands_survive_module_linking_and_minification() {
    for minimize in [false, true] {
        let fs = MemoryFileSystem::from_files([
            (
                "src/index.js",
                r#"import {C,values} from "./model.js";const a=new C();console.log(C.test(a),values(a).next().value)"#,
            ),
            (
                "src/model.js",
                r#"export class C{#read(){return 7}static test(x){return #read in x}get(){return this.#read()}}export function* values(a){yield a.get()}"#,
            ),
        ]);
        let mut bundler = IncrementalBundler::new(Arc::new(fs));
        bundler.set_target_env(TargetEnv::new(vec![
            wake_transform_ecma_env::BrowserTarget::new("chrome", "69"),
        ]));
        if minimize {
            bundler.enable_minify();
        }
        let output = bundler.build(Path::new("src/index.js"));
        assert!(!output.has_errors(), "{:?}", output.diagnostics);
        assert!(!output.bundle.contains("#read") && output.bundle.contains("yield"));
        if node_available() {
            let result = std::process::Command::new("node")
                .args(["-e", &output.bundle])
                .output()
                .unwrap();
            assert!(
                result.status.success(),
                "{}\n{}",
                String::from_utf8_lossy(&result.stderr),
                output.bundle
            );
            assert_eq!(String::from_utf8_lossy(&result.stdout).trim(), "true 7");
        }
    }
}
