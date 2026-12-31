use super::*;

struct ConditionalKindRewriter;

impl ModuleSpecifierRewriter for ConditionalKindRewriter {
    fn rewrite(&self, _specifier: &str) -> Option<String> {
        None
    }

    fn rewrite_with_kind(&self, specifier: &str, kind: ModuleSpecifierKind) -> Option<String> {
        let profile = match kind {
            ModuleSpecifierKind::Import => "import",
            ModuleSpecifierKind::Require => "require",
        };
        Some(format!("{profile}:{specifier}"))
    }

    fn lower_dynamic_import_to_require(&self) -> bool {
        true
    }
}

fn preserved_module(source: &str, format: PreserveModuleFormat, extension: &'static str) -> String {
    let interner = Interner::new();
    let parsed = parse(source, &interner, SourceType::Module);
    assert!(!parsed.has_errors(), "{:?}", parsed.diagnostics);
    parsed.module.with_ast(|program| {
        let mut input = wake_ecma_minify::OptimizeInput::new(source);
        input.minify = false;
        input.set_preserve_commonjs(format == PreserveModuleFormat::CommonJs);
        let optimized = optimize_fixture(program, &interner, &input)
            .expect("preserved-module fixture should optimize");
        crate::codegen_preserved_optimized(
            &optimized,
            &interner,
            format,
            &ExtensionRewriter(extension),
        )
    })
}

#[test]
fn preserved_commonjs_retains_import_and_require_edge_kinds_for_one_specifier() {
    let interner = Interner::new();
    let source = "import value from 'dual'; const required = require('dual'); export async function load() { return import('dual') } globalThis.result = [value, required];";
    let parsed = parse(source, &interner, SourceType::Module);
    assert!(!parsed.has_errors(), "{:?}", parsed.diagnostics);
    for minify in [false, true] {
        let generated = parsed.module.with_ast(|program| {
            let mut input = wake_ecma_minify::OptimizeInput::new(source);
            input.minify = minify;
            input.set_preserve_commonjs(true);
            let optimized = optimize_fixture(program, &interner, &input)
                .expect("conditional preserve fixture should optimize");
            crate::codegen_preserved_optimized(
                &optimized,
                &interner,
                PreserveModuleFormat::CommonJs,
                &ConditionalKindRewriter,
            )
        });

        assert!(
            generated.contains("require(\"import:dual\")"),
            "{generated}"
        );
        assert!(
            generated.contains("require(\"require:dual\")"),
            "{generated}"
        );
        assert!(
            generated.contains("Promise.resolve().then(function()")
                && generated.contains("return require(\"import:dual\")")
                && generated.matches("require(\"import:dual\")").count() == 2,
            "{generated}"
        );
        assert!(
            !generated.contains("__wake_require__.external")
                && !generated.contains("__wake_require__.promiseResolve"),
            "preserved CommonJS has no bundle runtime service owner:\n{generated}"
        );

        if std::process::Command::new("node")
            .arg("--version")
            .output()
            .is_ok_and(|output| output.status.success())
        {
            let script = format!(
                r#"
const module={{exports:{{}}}},exports=module.exports;
function require(specifier){{
  if(specifier==="import:dual")return {{__esModule:true,default:"import-value",named:"lazy-value"}};
  if(specifier==="require:dual")return "require-value";
  throw new Error("unexpected "+specifier);
}}
{generated}
Promise.resolve(module.exports.load()).then(lazy=>{{
  const actual=[globalThis.result,lazy.default,lazy.named];
  const expected=[["import-value","require-value"],"import-value","lazy-value"];
  if(JSON.stringify(actual)!==JSON.stringify(expected)){{console.error(actual);process.exitCode=2;}}
}},error=>{{console.error(error&&error.stack||error);process.exitCode=1;}});
"#
            );
            let output = std::process::Command::new("node")
                .arg("-e")
                .arg(script)
                .output()
                .expect("execute preserved CommonJS request-kind fixture");
            assert!(
                output.status.success(),
                "minify={minify}\n{generated}\n{}",
                String::from_utf8_lossy(&output.stderr)
            );
        }
    }
}

#[test]
fn preserved_modules_rewrite_every_module_edge_without_a_wake_runtime() {
    let source = r#"
import value, { named as local } from "./dep.js";
import * as namespace from "./namespace.js";
export { item } from "./other.js";
export * from "external";
export const legacy = require("./legacy.js");
export async function load() { return import("./lazy.js"); }
export default value + local + namespace.value;
"#;

    let esm = preserved_module(source, PreserveModuleFormat::EsModule, ".mjs");
    assert!(esm.contains("from \"./dep.mjs\""), "{esm}");
    assert!(esm.contains("from \"./other.mjs\""), "{esm}");
    assert!(esm.contains("from \"external\""), "{esm}");
    assert!(esm.contains("require(\"./legacy.mjs\")"), "{esm}");
    assert!(esm.contains("import(\"./lazy.mjs\")"), "{esm}");
    assert!(esm.contains("export default"), "{esm}");
    assert!(!esm.contains("__wake_"), "{esm}");
    assert!(!esm.contains("Object.defineProperty(exports"), "{esm}");

    let cjs = preserved_module(source, PreserveModuleFormat::CommonJs, ".cjs");
    assert!(cjs.contains("require(\"./dep.cjs\")"), "{cjs}");
    assert!(cjs.contains("require(\"./other.cjs\")"), "{cjs}");
    assert!(cjs.contains("require(\"external\")"), "{cjs}");
    assert!(cjs.contains("require(\"./legacy.cjs\")"), "{cjs}");
    assert!(cjs.contains("import(\"./lazy.cjs\")"), "{cjs}");
    assert!(has_export_binding(&cjs, "default"), "{cjs}");
    assert!(!cjs.contains("__wake_modules__"), "{cjs}");
    assert_eq!(
        cjs.matches("function __wake_interop_default(").count(),
        0,
        "a single default import uses the optimizer-owned inline interop read:\n{cjs}"
    );
    assert_eq!(
        cjs.matches(".__esModule ?").count(),
        2,
        "default and namespace interop each need one marker-safe read:\n{cjs}"
    );
    assert_eq!(
        cjs.matches("Object.assign({},").count(),
        1,
        "the namespace wrapper must be constructed exactly once:\n{cjs}"
    );
    assert!(
        !cjs.contains("function __wake_interop_star("),
        "typed finalization must not depend on a free legacy helper:\n{cjs}"
    );
}

#[test]
fn preserve_commonjs_mapping_uses_the_same_emitter_output() {
    let source = "import value from './dep.js';\nexport const label: string = `🦀${value}`;";
    let interner = Interner::new();
    let parsed = parse(source, &interner, SourceType::TypeScript);
    assert!(!parsed.has_errors(), "{:?}", parsed.diagnostics);

    let (plain, mapped, mappings) = parsed.module.with_ast(|program| {
        let mut input = wake_ecma_minify::OptimizeInput::new(source);
        input.minify = false;
        input.set_preserve_commonjs(true);
        let optimized = optimize_fixture(program, &interner, &input)
            .expect("mapped preserve fixture should optimize");
        let plain = crate::codegen_preserved_optimized(
            &optimized,
            &interner,
            PreserveModuleFormat::CommonJs,
            &ExtensionRewriter(".cjs"),
        );
        let (mapped, mappings) = crate::codegen_preserved_optimized_with_map(
            &optimized,
            &interner,
            PreserveModuleFormat::CommonJs,
            &ExtensionRewriter(".cjs"),
        );
        (plain, mapped, mappings)
    });

    assert_eq!(
        mapped, plain,
        "source-map collection must not change codegen"
    );
    assert!(!mappings.is_empty());
    assert!(
        mappings
            .mappings
            .windows(2)
            .all(|pair| (pair[0].gen_line, pair[0].gen_col) <= (pair[1].gen_line, pair[1].gen_col)),
        "preserve-module mappings must be generated in deterministic order"
    );
    assert!(
        mappings
            .mappings
            .iter()
            .any(|mapping| mapping.src_offset as usize == source.find("label").unwrap())
    );
}

#[test]
fn preserve_commonjs_receiver_strip_punctuation_is_unmapped_but_the_read_is_named() {
    fn generated_position(source: &str, byte_offset: usize) -> (u32, u32) {
        let prefix = &source[..byte_offset];
        let line = prefix.bytes().filter(|byte| *byte == b'\n').count() as u32;
        let column = prefix
            .rsplit_once('\n')
            .map_or(prefix, |(_, tail)| tail)
            .encode_utf16()
            .count() as u32;
        (line, column)
    }

    let source = "import {named as local} from './dep.js';globalThis.answer=local();";
    let interner = Interner::new();
    let parsed = parse(source, &interner, SourceType::Module);
    assert!(!parsed.has_errors(), "{:?}", parsed.diagnostics);

    let (plain, mapped, mappings) = parsed.module.with_ast(|program| {
        let mut input = wake_ecma_minify::OptimizeInput::new(source);
        input.set_preserve_commonjs(true);
        let optimized = optimize_fixture(program, &interner, &input)
            .expect("receiver-strip fixture should optimize");
        let plain = crate::codegen_preserved_optimized(
            &optimized,
            &interner,
            PreserveModuleFormat::CommonJs,
            &ExtensionRewriter(".cjs"),
        );
        let (mapped, mappings) = crate::codegen_preserved_optimized_with_map(
            &optimized,
            &interner,
            PreserveModuleFormat::CommonJs,
            &ExtensionRewriter(".cjs"),
        );
        (plain, mapped, mappings)
    });

    assert_eq!(plain, mapped, "mapping collection changed generated bytes");
    let receiver = mapped
        .find("(0,")
        .unwrap_or_else(|| panic!("fixture emitted no receiver strip:\n{mapped}"));
    let (prefix_line, prefix_col) = generated_position(&mapped, receiver);
    let (zero_line, zero_col) = generated_position(&mapped, receiver + 1);
    let (read_line, read_col) = generated_position(&mapped, receiver + 3);
    assert!(mappings.mappings.iter().any(|mapping| {
        mapping.is_unmapped && (mapping.gen_line, mapping.gen_col) == (prefix_line, prefix_col)
    }));
    assert!(mappings.mappings.iter().all(|mapping| {
        (mapping.gen_line, mapping.gen_col) != (zero_line, zero_col) || mapping.is_unmapped
    }));
    assert!(mappings.mappings.iter().all(|mapping| {
        mapping.gen_line != prefix_line
            || mapping.gen_col < prefix_col
            || mapping.gen_col >= read_col
            || mapping.is_unmapped
    }));

    let reference_offset = source.rfind("local").expect("local reference") as u32;
    assert!(
        mappings.mappings.iter().any(|mapping| {
            !mapping.is_unmapped
                && (mapping.gen_line, mapping.gen_col) == (read_line, read_col)
                && mapping.src_offset == reference_offset
                && mapping
                    .name_index
                    .and_then(|index| mappings.names.get(index as usize))
                    .is_some_and(|name| name == "local")
        }),
        "source read must begin a named mapping after `(0,`: {mappings:?}\n{mapped}"
    );
}

#[test]
fn preserve_commonjs_maps_source_function_boundaries_but_not_synthetic_export_getters() {
    fn generated_position(source: &str, byte_offset: usize) -> (u32, u32) {
        let prefix = &source[..byte_offset];
        let line = prefix.bytes().filter(|byte| *byte == b'\n').count() as u32;
        let column = prefix
            .rsplit_once('\n')
            .map_or(prefix, |(_, tail)| tail)
            .chars()
            .map(char::len_utf16)
            .sum::<usize>() as u32;
        (line, column)
    }

    let source = concat!(
        "export function declared() {}\n",
        "export const arrow = () => 0;\n",
        "export const object = { method() {} };\n",
        "export class Box { classMethod() {} }",
    );
    let interner = Interner::new();
    let parsed = parse(source, &interner, SourceType::Module);
    assert!(!parsed.has_errors(), "{:?}", parsed.diagnostics);

    let (generated, mappings) = parsed.module.with_ast(|program| {
        let mut input = wake_ecma_minify::OptimizeInput::new(source);
        input.minify = false;
        input.set_preserve_commonjs(true);
        let optimized = optimize_fixture(program, &interner, &input)
            .expect("function-boundary fixture should optimize");
        crate::codegen_preserved_optimized_with_map(
            &optimized,
            &interner,
            PreserveModuleFormat::CommonJs,
            &ExtensionRewriter(".cjs"),
        )
    });

    for (generated_needle, source_needle) in [
        ("function declared", "function declared"),
        ("() => 0", "() => 0"),
        ("method()", "method()"),
        ("classMethod()", "classMethod()"),
    ] {
        let generated_offset = generated
            .find(generated_needle)
            .unwrap_or_else(|| panic!("missing {generated_needle:?} in:\n{generated}"));
        let source_offset = source.find(source_needle).unwrap() as u32;
        let (gen_line, gen_col) = generated_position(&generated, generated_offset);
        assert!(
            mappings.mappings.iter().any(|mapping| {
                mapping.gen_line == gen_line
                    && mapping.gen_col == gen_col
                    && mapping.src_offset == source_offset
            }),
            "source function boundary {source_needle:?} has no exact generated anchor:\n{generated}\n{mappings:?}"
        );
    }

    let synthetic_getters = generated
        .match_indices("get: function()")
        .map(|(offset, _)| offset + "get: ".len())
        .collect::<Vec<_>>();
    assert!(
        !synthetic_getters.is_empty(),
        "fixture emitted no export getter:\n{generated}"
    );
    for getter_offset in synthetic_getters {
        let (gen_line, gen_col) = generated_position(&generated, getter_offset);
        assert!(
            mappings
                .mappings
                .iter()
                .all(|mapping| mapping.gen_line != gen_line || mapping.gen_col != gen_col),
            "synthetic export getter unexpectedly owns a source function anchor:\n{generated}\n{mappings:?}"
        );
    }
}
