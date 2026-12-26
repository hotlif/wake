use super::*;

/// mangle：parse → optimize → codegen_optimized，再 parse 校验合法。
fn mangle_gen(src: &str) -> String {
    let src = observable_expression_fixture(src);
    let it = Interner::new();
    let out = parse(&src, &it, SourceType::Module);
    assert!(
        !out.has_errors(),
        "parse errors {src:?}: {:?}",
        out.diagnostics
    );
    let js = out
        .module
        .with_ast(|p| emit_optimized_linked(p, &it, &src, true, false));
    // 产物必须能无错重解析（结构合法信号）。
    let re = parse(&js, &it, SourceType::Module);
    assert!(
        !re.has_errors(),
        "mangle 产物重解析出错:\n{js}\n{:?}",
        re.diagnostics
    );
    js
}

/// Output-inspection fixtures historically ended in a bare expression such as `f;`. Once the
/// fixed-point effect analysis correctly proves that read pure, both the expression and its whole
/// declaration closure disappear. Route the final value to an unresolved host sink so these tests
/// continue exercising mangling/codegen instead of accidentally testing DCE.
fn observable_expression_fixture(src: &str) -> String {
    let interner = Interner::new();
    let parsed = parse(src, &interner, SourceType::Module);
    if parsed.has_errors() {
        return src.to_owned();
    }
    let expression_span = parsed.module.with_ast(|program| {
        program.body.last().and_then(|statement| match statement {
            Statement::Expression(statement) => Some(statement.expression.span()),
            _ => None,
        })
    });
    let Some(span) = expression_span.filter(|span| !span.is_dummy()) else {
        return src.to_owned();
    };
    let Some(expression) = src.get(span.lo as usize..span.hi as usize) else {
        return src.to_owned();
    };
    let mut observable = src.to_owned();
    observable.replace_range(
        span.lo as usize..span.hi as usize,
        &format!("globalThis.__wake_fixture__=({expression})"),
    );
    observable
}

#[test]
fn mangle_renames_nested_locals_keeps_module_and_props() {
    // 参数 x、局部 y 被重命名；模块级 helper 名保留；成员/属性名不动。
    let js = mangle_gen(
        "function helper(longParam) {\n\
         const longLocal = longParam.value;\n\
         return longLocal + longParam.count;\n\
         }\n\
         helper;",
    );
    // 参数与局部长名消失（被短名替换）。
    assert!(!js.contains("longParam"), "参数应被重命名:\n{js}");
    assert!(!js.contains("longLocal"), "局部应被重命名:\n{js}");
    // Function#name / new.target.name are observable, so function declarations keep their name.
    assert!(js.contains("helper"), "函数声明名必须保留:\n{js}");
    // 成员属性名 .value / .count 不动。
    assert!(js.contains(".value"), "属性名 value 不应改:\n{js}");
    assert!(js.contains(".count"), "属性名 count 不应改:\n{js}");
}

#[test]
fn mangle_expands_object_shorthand() {
    // 局部 longName 被重命名 → 对象 shorthand `{ longName }` 须展开为 `longName: 新名`。
    let js = mangle_gen(
        "function f() {\n\
         const longName = 1;\n\
         return { longName };\n\
         }\n\
         f;",
    );
    // 属性名保留 longName，值是短名 → 出现 "longName:"（展开），且不是裸 `{ longName }`。
    assert!(
        js.contains("longName:"),
        "shorthand 应展开为 key: value:\n{js}"
    );
    // 值处的旧名不应再作为独立标识符出现（只剩属性名那一处 longName）。
    assert_eq!(
        js.matches("longName").count(),
        1,
        "仅剩属性名一处 longName:\n{js}"
    );
}

#[test]
fn mangle_cost_includes_object_shorthand_expansion() {
    let js = mangle_gen("function f(ab){return {ab}} f;");

    assert!(
        js.contains("{ab}"),
        "renaming a short shorthand binding would grow `{{ab}}` into `{{ab:a}}`:\n{js}"
    );
    assert!(
        !js.contains("ab:a"),
        "a growing rename was committed:\n{js}"
    );
}

#[test]
fn mangle_cost_includes_destructuring_shorthand_expansion() {
    let js = mangle_gen("function f(object){const {ab}=object;return ab} f;");

    assert!(
        js.contains("{ab}") || js.contains("{ab:"),
        "the public destructuring key must remain `ab`:\n{js}"
    );
    assert!(!parse(&js, &Interner::new(), SourceType::Module).has_errors());
}

#[test]
fn mangle_expands_destructuring_shorthand_with_default() {
    // 解构 shorthand + 默认值：`{ longKey = 5 }` 绑定重命名 → `longKey: 新名 = 5`。
    let js = mangle_gen(
        "function f(obj) {\n\
         const { longKey = 5 } = obj;\n\
         return longKey;\n\
         }\n\
         f;",
    );
    assert!(js.contains("longKey:"), "解构 shorthand 应展开:\n{js}");
    // 属性名 longKey 保留一处（key），绑定与引用用短名。
    assert_eq!(
        js.matches("longKey").count(),
        1,
        "仅剩属性名一处 longKey:\n{js}"
    );
    assert!(js.contains("=5"), "默认值应保留:\n{js}");
}

#[test]
fn mangle_nested_shadow_stays_correct() {
    // 外层局部 outerVar 与内层局部 innerVar 同链，须不同名；内层对 outerVar 的引用一致重命名。
    let js = mangle_gen(
        "function o() {\n\
         const outerVar = 1;\n\
         function inner() {\n\
         const innerVar = 2;\n\
         return outerVar + innerVar;\n\
         }\n\
         return inner();\n\
         }\n\
         o;",
    );
    assert!(!js.contains("outerVar"), "outerVar 应被重命名:\n{js}");
    assert!(!js.contains("innerVar"), "innerVar 应被重命名:\n{js}");
    // `inner` is only a direct callee and never escapes or exposes `.name`, so its declaration
    // remains safely compressible while the captured outer binding keeps a distinct slot.
    assert!(!js.contains("inner"), "不可观察的内层函数名应被压缩:\n{js}");
}

#[test]
fn mangle_does_not_touch_globals_or_this() {
    // 全局 console / this / 属性名都不动；参数 msg 重命名。
    let js = mangle_gen(
        "function log(msg) {\n\
         console.log(msg, this.tag);\n\
         }\n\
         log;",
    );
    assert!(js.contains("console.log"), "全局 console 不动:\n{js}");
    assert!(js.contains("this.tag"), "this / 属性不动:\n{js}");
    assert!(!js.contains("msg"), "参数 msg 应被重命名:\n{js}");
}

#[test]
fn mangle_ts_namespace_enum_roundtrip() {
    // TS enum/namespace 降级用 DUMMY span 合成节点（NS.member = member 等）。mangle 必须排除它们，
    // 否则多个不同标识符按 DUMMY span 塌成同名 → 重复声明 / 引用错乱。回归守护此坑。
    let it = Interner::new();
    let src = "enum Color { Red, Green }\n\
               namespace NS { export const base = 10; export function scale(x: number){ return x * base; } }\n\
               function useIt(){ const localValueHolder = NS.scale(2); return localValueHolder + Color.Green; }\n\
               globalThis.result=useIt();";
    let out = parse(src, &it, SourceType::TypeScript);
    assert!(!out.has_errors(), "{:?}", out.diagnostics);
    let js = out
        .module
        .with_ast(|p| emit_optimized_linked(p, &it, src, true, false));
    // 产物必须能无错重解析（塌名会造成重复声明 / ReferenceError 级结构错乱）。
    let re = parse(&js, &it, SourceType::Module);
    assert!(
        !re.has_errors(),
        "TS 降级 mangle 产物重解析出错:\n{js}\n{:?}",
        re.diagnostics
    );
    // 容器局部允许缩名，但公开成员键及枚举双向映射必须保持结构。
    for member in [".Red=0", ".Green=1", ".base=", ".scale="] {
        assert!(
            js.contains(member),
            "namespace/enum 成员 {member:?} 丢失:\n{js}"
        );
    }
    // 而函数内真实局部（带真 span）应被 mangle。
    assert!(
        !js.contains("localValueHolder"),
        "真实局部应被 mangle:\n{js}"
    );
    if let Ok(output) = std::process::Command::new("node")
        .arg("-e")
        .arg(format!(
            "{js};process.stdout.write(String(globalThis.result));"
        ))
        .output()
    {
        assert!(
            output.status.success() && output.stdout == b"21",
            "namespace/enum runtime changed:\n{js}\n{}",
            String::from_utf8_lossy(&output.stderr)
        );
    }
}

#[test]
fn optimized_dotted_namespace_merges_keep_nested_initializers() {
    // 两个点分 namespace 会降级成相邻的 `var A = ...`，从而命中 join-vars。
    // 每个外层 IIFE 内的 B/C 初始化虽由合成节点构成，仍必须按原求值顺序保留。
    let it = Interner::new();
    let src = "namespace A.B.C { export const x = 1; export function f() { return x + 1; } }\n\
               namespace A.B.C { export const y = 2; }\n\
               enum E { P = 1 }\n\
               enum E { Q = 2 }\n\
               namespace Outer { export namespace Inner { export const z = 3; } \
               const priv = 4; export const pub = priv; }\n\
               export default JSON.stringify({ x: A.B.C.x, y: A.B.C.y, f: A.B.C.f(), \
               eP: E.P, eQ: E.Q, rev: E[1], inner: Outer.Inner.z, pub: Outer.pub });";
    let out = parse(src, &it, SourceType::TypeScript);
    assert!(!out.has_errors(), "{:?}", out.diagnostics);
    let js = out.module.with_ast(|p| {
        let mut input = wake_ecma_minify::OptimizeInput::new(src);
        input.set_bundled_commonjs(true);
        let optimized = optimize_fixture(p, &it, &input).expect("optimizer");
        crate::codegen_optimized(&optimized, &it, &NoLinker, false)
    });
    let reparsed = parse(&js, &it, SourceType::Module);
    assert!(
        !reparsed.has_errors(),
        "点分 namespace 压缩产物不可重解析:\n{js}\n{:?}",
        reparsed.diagnostics
    );
    assert!(js.contains(".B="), "B 初始化被错误删除:\n{js}");
    assert!(js.contains(".C="), "C 初始化被错误删除:\n{js}");
    assert!(js.contains(".x="), "首个合并块成员丢失:\n{js}");
    assert!(js.contains(".y=2"), "第二个合并块成员丢失:\n{js}");
    if let Ok(output) = std::process::Command::new("node")
        .arg("-e")
        .arg(format!(
            "const exports={{}},__wake_require__={{objectDefineProperty:Object.defineProperty}};{js};process.stdout.write(exports.default);"
        ))
        .output()
    {
        assert!(
            output.status.success()
                && output.stdout
                    == br#"{"x":1,"y":2,"f":2,"eP":1,"eQ":2,"rev":"P","inner":3,"pub":4}"#,
            "merged namespace runtime changed:\n{js}\n{}",
            String::from_utf8_lossy(&output.stderr)
        );
    }
}

#[test]
fn mangle_roundtrip_valid_for_tricky_sources() {
    // 一批含闭包/解构/默认值/catch/for 作用域的源码——只要 mangle 产物能无错重解析即算结构合法。
    for src in [
        "function f(a, b = a) { return a + b; } f;",
        "function f() { try { g(); } catch (err) { return err; } } f;",
        "function f(items) { for (const it of items) { use(it); } } f;",
        "function f() { const { a, b: c, ...rest } = obj; return a + c + rest.x; } f;",
        "function outer() { const cb = (x) => x * factor; let factor = 2; return cb; } outer;",
        "function f() { let x = 1; { let x = 2; return x; } } f;",
        "const g = function named(n) { return n <= 1 ? 1 : n * named(n - 1); }; g;",
    ] {
        let _ = mangle_gen(src);
    }
}

#[test]
fn minify_preserves_observable_named_function_expression_name() {
    let js = mangle_gen("const f = function descriptiveName() {}; export default f.name;");

    assert!(
        js.contains("function descriptiveName"),
        "a named function expression exposes its inner name through Function#name and stacks:\n{js}"
    );
}

#[test]
fn minify_preserves_observable_recursive_function_expression_name() {
    let js = mangle_gen(
        "const f = function descriptiveName(n) { return n ? descriptiveName(n - 1) : 0; }; export default [f(2), f.name];",
    );

    assert!(
        js.contains("function descriptiveName"),
        "a live recursive inner binding must not change the observable Function#name:\n{js}"
    );
}

#[test]
fn minify_preserves_inferred_function_and_class_binding_names() {
    for source in [
        "const descriptiveFunction = function() {}; export default descriptiveFunction.name;",
        "const descriptiveArrow = () => 1; export default descriptiveArrow.name;",
        "const DescriptiveClass = class {}; export default DescriptiveClass.name;",
    ] {
        let js = mangle_gen(source);
        let expected = if source.contains("descriptiveFunction") {
            "descriptiveFunction"
        } else if source.contains("descriptiveArrow") {
            "descriptiveArrow"
        } else {
            "DescriptiveClass"
        };
        assert!(
            js.contains(expected),
            "binding-name inference makes the original spelling observable through `.name`:\n{js}"
        );
    }
}

#[test]
fn minify_preserves_declaration_names_when_runtime_name_is_observable() {
    for source in [
        "function DescriptiveConstructor(){this.seen=new.target.name}export default new DescriptiveConstructor().seen;",
        "function descriptiveCallback(){}export default {descriptiveCallback};",
    ] {
        let js = mangle_gen(source);
        let expected = if source.contains("DescriptiveConstructor") {
            "function DescriptiveConstructor"
        } else {
            "function descriptiveCallback"
        };
        assert!(
            js.contains(expected),
            "an observable declaration runtime name must survive mangling:\n{js}"
        );
    }
}

/// prop_mangle: parse → optimize → codegen_optimized，再 parse 校验合法。
fn prop_mangle_gen(src: &str) -> String {
    let src = observable_expression_fixture(src);
    let it = Interner::new();
    let out = parse(&src, &it, SourceType::Module);
    assert!(
        !out.has_errors(),
        "parse errors {src:?}: {:?}",
        out.diagnostics
    );
    let js = out
        .module
        .with_ast(|p| emit_optimized_linked(p, &it, &src, true, false));
    let re = parse(&js, &it, SourceType::Module);
    assert!(
        !re.has_errors(),
        "prop_mangle 产物重解析出错:\n{js}\n{:?}",
        re.diagnostics
    );
    js
}

#[test]
fn optimized_program_emits_after_the_source_ast_owner_is_dropped() {
    let source = "export function answer(descriptiveParameter){return descriptiveParameter+1}";
    let interner = Interner::new();
    let parsed = parse(source, &interner, SourceType::Module);
    assert!(!parsed.has_errors(), "{:?}", parsed.diagnostics);
    let mut input = wake_ecma_minify::OptimizeInput::new(source);
    input.set_bundled_commonjs(true);
    let optimized = wake_ecma_minify::optimize(parsed.module.clone(), &interner, &input)
        .expect("owned optimization");

    drop(parsed);
    let generated = crate::codegen_optimized(&optimized, &interner, &NoLinker, false);
    assert!(!generated.contains("descriptiveParameter"), "{generated}");
    assert!(!parse(&generated, &interner, SourceType::Script).has_errors());
}

#[test]
fn optimized_late_peephole_omits_only_effect_free_undefined_returns() {
    let source =
        "export function empty(){return void 0}export function effect(){return void sideEffect()}";
    let (generated, _) = optimized_codegen(source, false);

    assert!(
        generated.contains("function empty(){return}"),
        "{generated}"
    );
    assert!(
        generated.contains("return void sideEffect()"),
        "an effectful void expression must remain at its evaluation site: {generated}"
    );
    assert!(!parse(&generated, &Interner::new(), SourceType::Module).has_errors());
}

#[test]
fn optimizer_owned_primitives_use_codegen_shortest_tokens_and_precedence() {
    let (inlined, _) = optimized_codegen(
        "function read(){const descriptiveFlag=true;return consume(descriptiveFlag)}read();",
        false,
    );
    assert!(inlined.contains("consume(!0)"), "{inlined}");
    assert!(!inlined.contains("descriptiveFlag"), "{inlined}");

    let source = "globalThis.value=BUILD_VALUE.property;";
    let interner = Interner::new();
    let parsed = parse(source, &interner, SourceType::Module);
    let generated = parsed.module.with_ast(|program| {
        let mut input = wake_ecma_minify::OptimizeInput::new(source);
        input.set_bundled_commonjs(true);
        input
            .defines
            .push(wake_ecma_minify::ValidatedDefine::primitive(
                "BUILD_VALUE",
                wake_ecma_minify::ConstVal::Undefined,
            ));
        let optimized =
            optimize_fixture(program, &interner, &input).expect("undefined define should optimize");
        crate::codegen_optimized(&optimized, &interner, &NoLinker, false)
    });
    assert!(generated.contains("(void 0).property"), "{generated}");
    assert!(!parse(&generated, &interner, SourceType::Script).has_errors());
}

#[test]
fn optimized_entry_emits_only_proof_backed_property_renames() {
    let (closed, _) = optimized_codegen(
        "const closedShape={descriptiveProperty:1};globalThis.answer=closedShape.descriptiveProperty;",
        false,
    );
    assert!(!closed.contains("descriptiveProperty"), "{closed}");

    let (escaped, _) = optimized_codegen(
        "const escapedShape={descriptiveProperty:1};globalThis.answer=escapedShape;",
        false,
    );
    assert!(escaped.contains("descriptiveProperty"), "{escaped}");

    let (private, _) = optimized_codegen(
        "class Example{#descriptiveSecret=1;read(){return this.#descriptiveSecret}}globalThis.answer=new Example().read();",
        false,
    );
    assert!(!private.contains("descriptiveSecret"), "{private}");
    assert!(!parse(&private, &Interner::new(), SourceType::Module).has_errors());
}

#[test]
fn optimized_defines_respect_shadowed_roots() {
    let source = "globalThis.mode=process.env.NODE_ENV;function read(process){return process.env.NODE_ENV}globalThis.local=read({env:{NODE_ENV:'local'}});";
    let interner = Interner::new();
    let parsed = parse(source, &interner, SourceType::Script);
    assert!(
        !parsed.has_errors(),
        "parse errors: {:?}",
        parsed.diagnostics
    );
    let generated = parsed.module.with_ast(|program| {
        let mut input = wake_ecma_minify::OptimizeInput::new(source);
        input.minify = false;
        input.set_bundled_commonjs(true);
        input
            .defines
            .push(wake_ecma_minify::ValidatedDefine::primitive(
                "process.env.NODE_ENV",
                wake_ecma_minify::ConstVal::Str("production".into()),
            ));
        let optimized = optimize_fixture(program, &interner, &input).expect("binding-aware define");
        crate::codegen_optimized(&optimized, &interner, &NoLinker, false)
    });
    assert!(generated.contains("\"production\""), "{generated}");
    assert!(
        generated.contains("return process.env.NODE_ENV"),
        "a parameter named process must suppress the global define: {generated}"
    );
}

#[test]
fn optimized_unused_initializers_preserve_possible_exceptions() {
    for source in [
        "const unused=missingGlobal;globalThis.done=1;",
        "const unused=1n+1;globalThis.done=1;",
        "class Unused extends 1{}globalThis.done=1;",
    ] {
        let (generated, _) = optimized_codegen(source, false);
        assert!(
            generated.contains("missingGlobal")
                || generated.contains("1n+1")
                || generated.contains("extends 1"),
            "a possibly throwing initializer/class evaluation was removed: {source}\n{generated}"
        );
    }
}

#[test]
fn optimized_boolean_and_short_circuit_rewrites_preserve_values() {
    let source = "globalThis.bool=!!{};globalThis.orValue='ready'||fallback();globalThis.andValue=0&&fallback();";
    let (generated, _) = optimized_codegen(source, false);
    assert!(
        generated.contains("!!{}"),
        "boolean coercion must remain boolean: {generated}"
    );
    assert!(
        generated.contains("\"ready\""),
        "logical OR must return its left value: {generated}"
    );
    assert!(
        generated.contains("=0"),
        "logical AND must return numeric zero: {generated}"
    );
    assert!(
        !generated.contains("fallback"),
        "short-circuited calls must not be emitted: {generated}"
    );
}

#[test]
fn optimized_mapped_and_unmapped_entry_are_byte_identical() {
    let source = "const closedShape={descriptiveProperty:1};globalThis.answer=closedShape.descriptiveProperty;";
    let (plain, _) = optimized_codegen(source, false);
    let (mapped, mappings) = optimized_codegen(source, true);
    assert_eq!(plain, mapped);
    let mappings = mappings.expect("mapped output");
    assert!(!mappings.mappings.is_empty());
    let property_offsets: Vec<u32> = source
        .match_indices("descriptiveProperty")
        .map(|(offset, _)| offset as u32)
        .collect();
    assert!(
        property_offsets.iter().all(|offset| mappings
            .mappings
            .iter()
            .any(|mapping| mapping.src_offset == *offset)),
        "renamed key and access must map to their original identifiers: {:?}",
        mappings.mappings
    );
    assert!(
        mappings
            .names
            .iter()
            .any(|name| name == "descriptiveProperty"),
        "proof-backed property rename must retain the original name: {mappings:?}"
    );
}

#[test]
fn consuming_module_finalizer_matches_atomic_emission() {
    let source = "import value from 'dep';export const answer=value;";
    let interner = Interner::new();
    let parsed = parse(source, &interner, SourceType::Module);
    assert!(!parsed.has_errors(), "{:?}", parsed.diagnostics);

    parsed.module.with_ast(|program| {
        let mut input = wake_ecma_minify::OptimizeInput::new(source);
        input.minify = true;
        input.set_bundled_commonjs(true);
        let optimized = optimize_fixture(program, &interner, &input).unwrap();
        let facts = crate::bundled_module_facts(&optimized, &NoLinker, false);

        let mut atomic_program = optimized.typed_program().clone();
        let mut atomic_plan = optimized.typed_module_plan().clone();
        wake_ecma_minify::codegen_bridge::finalize_typed_modules(
            &mut atomic_program,
            &mut atomic_plan,
            &facts,
        )
        .unwrap();
        let atomic = crate::codegen_typed(&atomic_program, optimized.minify());

        let (finalized, _) = wake_ecma_minify::codegen_bridge::finalize_owned_typed_modules(
            optimized.typed_program().clone(),
            optimized.typed_module_plan().clone(),
            &facts,
        )
        .unwrap();
        let consuming = crate::typed::codegen_finalized_typed(&finalized, optimized.minify());

        assert_eq!(consuming, atomic);
    });
}

#[test]
fn optimized_private_renames_carry_the_original_name() {
    let source = "class Example{#descriptiveSecret=1;read(){return this.#descriptiveSecret}}globalThis.answer=new Example().read();";
    let (generated, mappings) = optimized_codegen(source, true);
    assert!(!generated.contains("descriptiveSecret"), "{generated}");
    let mappings = mappings.expect("mapped output");
    assert!(
        mappings
            .names
            .iter()
            .any(|name| name == "descriptiveSecret"),
        "private rename must retain the original name: {mappings:?}"
    );
    assert!(
        mappings
            .mappings
            .iter()
            .filter_map(|mapping| mapping.name_index)
            .any(|index| mappings.names[index as usize] == "descriptiveSecret"),
        "private declaration/access must use a named mapping: {mappings:?}"
    );
}

#[test]
fn closed_function_inline_is_byte_identical_and_maps_to_definition_literal() {
    let source =
        "function outer(){function answer(){return 1}return answer()}globalThis.result=outer();";
    let (plain, _) = optimized_codegen(source, false);
    let (mapped, mappings) = optimized_codegen(source, true);
    assert_eq!(plain, mapped);
    assert!(
        plain.contains("=1"),
        "definition literal should inline: {plain}"
    );
    assert!(
        !plain.contains("function answer"),
        "the inner declaration should be removed after every call is inlined: {plain}"
    );

    let definition_literal = source.find("return 1").expect("definition return") as u32 + 7;
    let mappings = mappings.expect("mapped output");
    let literal = plain.find("=1").expect("inlined literal") as u32 + 1;
    assert!(
        mappings.mappings.iter().any(|mapping| {
            mapping.gen_line == 0
                && mapping.gen_col == literal
                && !mapping.is_unmapped
                && mapping.src_offset == definition_literal
        }),
        "inlined source token must map to the definition literal: {mappings:?}"
    );
    assert!(
        mappings
            .mappings
            .iter()
            .any(|mapping| !mapping.is_unmapped && mapping.src_offset == definition_literal),
        "the inlined token must map to the literal in the function definition: {:?}",
        mappings.mappings
    );
}

#[test]
fn closed_identity_function_inline_maps_selected_argument_to_call_site() {
    let source = "function outer(){function pick(left,right){return right}return pick(1,2)}globalThis.result=outer();";
    let (plain, _) = optimized_codegen(source, false);
    let (mapped, mappings) = optimized_codegen(source, true);
    assert_eq!(plain, mapped);
    assert!(
        plain.contains("=2"),
        "selected literal argument should inline: {plain}"
    );
    assert!(
        !plain.contains("function pick"),
        "closed helper should be removed: {plain}"
    );

    let call_argument = source.find("1,2").expect("call arguments") as u32 + 2;
    let literal = plain.find("=2").expect("inlined argument") as u32 + 1;
    let mappings = mappings.expect("mapped output");
    assert!(
        mappings.mappings.iter().any(|mapping| {
            mapping.gen_line == 0
                && mapping.gen_col == literal
                && !mapping.is_unmapped
                && mapping.src_offset == call_argument
        }),
        "the substituted argument token must map to the call-site argument: {mappings:?}"
    );
}

#[test]
fn prop_mangle_returned_object_literal_key_is_preserved() {
    // 返回值会逃逸当前函数，不能证明所有属性访问都封闭在本地。
    let js = prop_mangle_gen("function f() { return { longName: 1 }; } f;");
    assert!(js.contains("longName"), "逃逸对象属性名必须保留:\n{js}");
    assert!(js.contains(":1"), "属性值 1 应保留:\n{js}");
}

#[test]
fn prop_mangle_unknown_parameter_member_is_preserved() {
    // 参数可能来自外部，无法证明其形状封闭。
    let js = prop_mangle_gen("function f(obj) { return obj.longPropertyName; } f;");
    assert!(
        js.contains("longPropertyName"),
        "未知参数属性名必须保留:\n{js}"
    );
    assert!(js.contains("."), "成员访问语法保留:\n{js}");
}

#[test]
fn prop_mangle_computed_not_mangled() {
    // 计算属性访问 `obj[expr]` 不动（括号语法保留）。
    let js = prop_mangle_gen("function f(o, k) { return o[k]; } f;");
    assert!(js.contains("["), "计算属性括号应保留:\n{js}");
    assert!(js.contains("]"), "计算属性括号应保留:\n{js}");
}

#[test]
fn prop_mangle_optional_chain_not_mangled() {
    // 可选链 `obj?.prop` 不动。
    let js = prop_mangle_gen("function f(obj) { return obj?.prop; } f;");
    assert!(js.contains("?."), "可选链应保留:\n{js}");
    assert!(js.contains("prop"), "可选链属性名应保留:\n{js}");
}

#[test]
fn prop_mangle_well_known_not_mangled() {
    // well-known 属性名不缩短：`length`, `toString`, `constructor`
    let js = prop_mangle_gen("function f(arr) { return arr.length + arr.toString(); } f;");
    assert!(js.contains("length"), "length 应保留:\n{js}");
    assert!(js.contains("toString"), "toString 应保留:\n{js}");
}

#[test]
fn prop_mangle_well_known_in_object_literal() {
    // 对象字面量中的 well-known 名保留
    let js = prop_mangle_gen("function f() { return { length: 1, constructor: 2 }; } f;");
    assert!(js.contains("length"), "length 键应保留:\n{js}");
    assert!(js.contains("constructor"), "constructor 键应保留:\n{js}");
}

#[test]
fn prop_mangle_method_not_mangled() {
    // 对象方法的键不缩短
    let js = prop_mangle_gen("function f() { return { myMethod() { return 1; } }; } f;");
    assert!(js.contains("myMethod"), "方法名应保留:\n{js}");
}

#[test]
fn prop_mangle_getter_setter_not_mangled() {
    // getter/setter 键不缩短
    let js = prop_mangle_gen(
        "function f() { return { get myProp() { return 1; }, set myProp(v) {} }; } f;",
    );
    assert!(js.contains("myProp"), "getter/setter 名应保留:\n{js}");
}

#[test]
fn prop_mangle_shorthand_not_mangled() {
    // shorthand `{ longName }` 不动（key 与 value 同一名，不能单独改 key）
    let js = prop_mangle_gen("function f() { const longName = 1; return { longName }; } f;");
    assert!(js.contains("longName"), "shorthand 的 key 应保留:\n{js}");
}

#[test]
fn prop_mangle_class_member_not_mangled() {
    // 类成员名不缩短
    let js = prop_mangle_gen("class C { myMethod() {} myField = 1; } C;");
    assert!(js.contains("myMethod"), "类方法名应保留:\n{js}");
    assert!(js.contains("myField"), "类字段名应保留:\n{js}");
}

#[test]
fn prop_mangle_same_spelling_without_shape_proof_is_preserved() {
    // 相同拼写不代表相同封闭形状；未知参数和逃逸返回值都必须保守。
    let js = prop_mangle_gen(
        "function f(obj) { return obj.longName; } function g() { return { longName: 1 }; } globalThis.f=f; g;",
    );
    assert_eq!(
        js.matches("longName").count(),
        2,
        "无局部形状证明时两处属性名都必须保留:\n{js}"
    );
    assert_eq!(
        js.matches(":1").count(),
        1,
        "对象字面量键被缩短后值保留:\n{js}"
    );
}

#[test]
fn prop_mangle_export_names_preserved() {
    // export 名不动（模块级语法安全）
    let js = prop_mangle_gen("export { foo }; const foo = 1;");
    assert!(js.contains("foo"), "export 名应保留:\n{js}");
}

#[test]
fn prop_mangle_runtime_names_not_mangled() {
    // runtime 注入名不动
    let js = prop_mangle_gen("function f() { return exports.foo + module.bar; } f;");
    assert!(js.contains("exports"), "exports 应保留:\n{js}");
    assert!(js.contains("module"), "module 应保留:\n{js}");
}

#[test]
fn prop_mangle_roundtrip_valid() {
    // 一组含属性访问的源码——产物必须可重解析
    for src in [
        "function f(o) { return o.a + o.b; } f;",
        "function f() { return { a: 1, b: 2 }; } f;",
        "function f(o) { return o?.a; } f;",
        "function f(o) { return o[a]; } f;",
        "function f() { return { [key]: 1 }; } f;",
        "function f() { const x = 1; return { x }; } f;",
        "var result = { longName: 1, anotherName: 2 }; result.longName;",
    ] {
        let js = prop_mangle_gen(src);
        // 必须能无错重解析
        let it = Interner::new();
        let re = parse(&js, &it, SourceType::Module);
        assert!(
            !re.has_errors(),
            "prop_mangle 重解析出错: {src}\n{js}\n{:?}",
            re.diagnostics
        );
    }
}

#[test]
fn prop_mangle_computed_object_key_not_mangled() {
    // 计算属性键 `{ [expr]: val }` 不动（括号语法保留，参数名可能被 identifier mangle）
    let js = prop_mangle_gen("function f(k) { return { [k]: 1 }; } f;");
    assert!(js.contains("["), "计算键括号应保留:\n{js}");
    assert!(js.contains("]:1"), "计算键值对保留:\n{js}");
}

#[test]
fn prop_mangle_cannot_rewrite_object_prototype_setter() {
    let source = "const base = {}; globalThis.value = { __proto__: base };";
    let it = Interner::new();
    let out = parse(source, &it, SourceType::Module);
    assert!(!out.has_errors(), "{:?}", out.diagnostics);
    let js = out
        .module
        .with_ast(|program| emit_optimized_linked(program, &it, source, true, false));
    assert!(js.contains("__proto__"), "{js}");
    assert!(!js.contains("renamed:"), "{js}");
}
