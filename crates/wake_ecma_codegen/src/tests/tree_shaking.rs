use super::*;

/// 用给定「保留导出名」列表做 shake 后的模块体。
fn shake(src: &str, keep: Option<&[&str]>) -> String {
    let it = Interner::new();
    let out = parse(src, &it, SourceType::Module);
    assert!(!out.has_errors(), "parse errors: {:?}", out.diagnostics);
    out.module.with_ast(|program| {
        let mut input = wake_ecma_minify::OptimizeInput::new(src);
        input.minify = keep.is_some();
        input.set_bundled_commonjs(true);
        if let Some(keep) = keep {
            input.linker_liveness = Some(wake_ecma_minify::LinkerExportLiveness::new(
                0,
                keep.iter().copied(),
            ));
        }
        let optimized =
            optimize_fixture(program, &it, &input).expect("tree-shaking fixture should optimize");
        crate::codegen_optimized(&optimized, &it, &NoLinker, false)
    })
}

#[test]
fn shake_drops_unused_pure_exports() {
    let src = "export const used = 1;\n\
               export const unused = 2;\n\
               export function helper() { return 3; }\n\
               export class Widget {}";
    let js = shake(src, Some(&["used"]));
    // used 保留（声明 + 绑定）。
    assert!(js.contains("=1"), "{js}");
    assert!(has_export_binding(&js, "used"), "{js}");
    // unused / helper / Widget 整体移除（纯 + 外部未用 + 内部未引用）。
    assert!(!js.contains("unused"), "unused 应被移除:\n{js}");
    assert!(!js.contains("helper"), "helper 应被移除:\n{js}");
    assert!(!js.contains("Widget"), "Widget 应被移除:\n{js}");
}

#[test]
fn shake_keeps_internally_referenced_decl() {
    // secret 外部未用，但被 pub 读取 → 保留声明，仅移除其 exports 绑定。
    let src = "export const secret = 41;\n\
               export function pub() { return secret + 1; }";
    let js = shake(src, Some(&["pub"]));
    let binding = js
        .split("const ")
        .nth(1)
        .and_then(|tail| tail.split('=').next())
        .expect("retained const binding");
    assert!(js.contains("=41"), "声明应保留:\n{js}");
    assert!(
        js.contains(&format!("return {binding}+1")),
        "内部读取必须跟随最终绑定名:\n{js}"
    );
    assert!(!has_export_binding(&js, "secret"), "绑定应移除:\n{js}");
    assert!(has_export_binding(&js, "pub"), "{js}");
}

#[test]
fn shake_keeps_side_effect_initializer() {
    // x 外部未用，但初始化器有副作用 → 保留声明（保留副作用），只移除 exports 绑定。
    let src = "export const x = sideEffect();";
    let js = shake(src, Some(&[]));
    assert!(js.contains("sideEffect();"), "副作用应保留:\n{js}");
    assert!(!has_export_binding(&js, "x"), "绑定应移除:\n{js}");
}

#[test]
fn shake_parenthesizes_preserved_object_and_class_initializers() {
    let object = shake(
        "const unused = { value: sideEffect() }; export const keep = 1;",
        Some(&["keep"]),
    );
    assert!(
        object.contains("({value:sideEffect()});") || object.contains("({ value: sideEffect() });"),
        "对象表达式必须在语句位置加括号:\n{object}"
    );

    let class = shake(
        "const unused = class { [sideEffect()]() {} }; export const keep = 1;",
        Some(&["keep"]),
    );
    assert!(
        class.contains("(class{") || class.contains("(class {"),
        "匿名类表达式必须在语句位置加括号:\n{class}"
    );
    let reparsed = parse(&class, &Interner::new(), SourceType::Module);
    assert!(!reparsed.has_errors(), "产物必须可重新解析:\n{class}");
}

#[test]
fn minified_bigint_suffix_remains_part_of_the_literal_token() {
    let interner = Interner::new();
    let source = "export const zero = 0n; export const one = 1n;";
    let parsed = parse(source, &interner, SourceType::Module);
    assert!(!parsed.has_errors(), "{:?}", parsed.diagnostics);
    let js = parsed
        .module
        .with_ast(|program| emit_optimized_linked(program, &interner, source, true, false));
    assert!(js.contains("0n"), "{js}");
    assert!(js.contains("1n"), "{js}");
    assert!(!js.contains("0 n") && !js.contains("1 n"), "{js}");

    let reparsed = parse(&js, &Interner::new(), SourceType::Script);
    assert!(!reparsed.has_errors(), "{js}: {:?}", reparsed.diagnostics);
}

#[test]
fn shake_drops_unused_default() {
    let src = "export default function App() { return 1; }\nexport const keep = 2;";
    let js = shake(src, Some(&["keep"]));
    assert!(
        !js.contains("exports.default"),
        "未用 default 应移除:\n{js}"
    );
    assert!(!js.contains("App"), "App 应整体移除:\n{js}");
    assert!(has_export_binding(&js, "keep"), "{js}");
}

#[test]
fn shake_none_keeps_everything() {
    // keep=None（入口 / import*）→ 全保留（回归）。
    let src = "export const a = 1;\nexport function b() {}";
    let js = shake(src, None);
    assert!(has_export_binding(&js, "a"), "{js}");
    assert!(has_export_binding(&js, "b"), "{js}");
    assert!(js.contains("function b"), "{js}");
}

#[test]
fn shake_none_keeps_recursive_export_name() {
    let js = shake(
        "export function factorial(n){return n?factorial(n-1)*n:1}",
        None,
    );
    assert!(js.contains("function factorial"), "{js}");
    assert!(has_export_binding(&js, "factorial"), "{js}");
}

#[test]
fn shake_filters_export_specifiers() {
    // export { a, b }：只保留被用的。
    let src = "const a = 1;\nconst b = 2;\nexport { a, b };";
    let js = shake(src, Some(&["a"]));
    assert!(has_export_binding(&js, "a"), "{js}");
    assert!(!has_export_binding(&js, "b"), "未用 b 绑定应移除:\n{js}");
    // 无其它读取的纯局部声明随未用导出一起移除。
    assert!(!js.contains("const b = 2;"), "{js}");
}

#[test]
fn shake_prunes_locals_only_read_by_dropped_exports() {
    let src = "const state={value:1};const listeners=new Set();\
               export function read(){return state.value}\
               export function subscribe(fn){listeners.add(fn)}";
    let js = shake(src, Some(&[]));
    assert!(!js.contains("state"), "{js}");
    assert!(js.contains("new Set()"), "构造求值必须保留:\n{js}");
    assert!(!js.contains("listeners"), "{js}");
}

#[test]
fn shake_keeps_local_used_by_live_aliased_export() {
    let src = "const local={value:1};export {local as publicName};";
    let js = shake(src, Some(&["publicName"]));
    assert!(js.contains("{value:1}"), "{js}");
    assert!(has_export_binding(&js, "publicName"), "{js}");
}

#[test]
fn shake_keeps_local_with_non_export_reader() {
    let src = "const state={value:1};export function dropped(){return state.value}\
               console.log(state);";
    let js = shake(src, Some(&[]));
    assert!(js.contains("const ") && js.contains("={value:1}"), "{js}");
    assert!(js.contains("console.log("), "{js}");
    assert!(!has_export_binding(&js, "dropped"), "{js}");
}

#[test]
fn shake_prunes_self_recursive_and_helper_functions_in_dead_chain() {
    let src = "export function flatten(xs){return xs.map(flatten)}\
               function process(){return 1}\
               export function enqueue(){return process()}";
    let js = shake(src, Some(&[]));
    assert!(!js.contains("function flatten"), "{js}");
    assert!(!js.contains("function process"), "{js}");
    assert!(!js.contains("function enqueue"), "{js}");
}

#[test]
fn shake_live_function_uses_optimizer_owned_declaration_and_binding() {
    let js = shake("export function answer(){return 42}", Some(&["answer"]));
    assert!(js.contains("function"), "{js}");
    assert!(has_export_binding(&js, "answer"), "{js}");
}

#[test]
fn shake_keeps_named_recursive_live_export() {
    let js = shake(
        "export function factorial(n){return n?factorial(n-1)*n:1}",
        Some(&["factorial"]),
    );
    assert!(js.contains("function factorial"), "{js}");
    assert!(has_export_binding(&js, "factorial"), "{js}");
}
