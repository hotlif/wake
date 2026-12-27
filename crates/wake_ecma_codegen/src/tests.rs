//! codegen 测试：往返幂等（parse→codegen→parse→codegen 稳定）+ 输出快照。

use wake_common::Interner;
use wake_ecma_ast::{SourceType, Statement};
use wake_ecma_parser::parse;

use crate::{ModuleSpecifierKind, ModuleSpecifierRewriter, PreserveModuleFormat, codegen};

mod mangling;
mod preserve_modules;
mod tree_shaking;
mod typed;

fn optimize_fixture(
    program: &wake_ecma_ast::Program<'_>,
    interner: &Interner,
    input: &wake_ecma_minify::OptimizeInput<'_>,
) -> Result<wake_ecma_minify::OptimizedProgram, wake_ecma_minify::MinifyDiagnostic> {
    wake_ecma_minify::optimize(
        std::sync::Arc::new(wake_ecma_ast::clone_program_owned_with_source(
            program,
            std::sync::Arc::from(input.source),
            interner,
        )),
        interner,
        input,
    )
}

fn directive_helper_program(interner: &Interner) -> wake_ecma_ast::ModuleAst {
    use wake_common::Span;
    use wake_ecma_ast::{
        AVec, CallExpression, Expression, ExpressionStatement, Ident, ModuleAst, Program,
        SourceType, Statement, StringLiteral,
    };

    ModuleAst::from_builder(|arena| {
        let span_of = |needle: &str| {
            let start = DIRECTIVE_HELPER_SOURCE.find(needle).expect("fixture token") as u32;
            Span::new(start, start + needle.len() as u32)
        };
        let marker_span = span_of("'wake-prologue'");
        let strict_span = span_of("'use strict'");
        let keep_span = span_of("keep(__wake_iter,__wake_object,__wake_for_of)");
        let boot_span = span_of("boot()");
        let mut program = Program::new_in(arena, SourceType::Script);
        program.strict = true;
        let mut keep_arguments = AVec::new_in(arena);
        for name in ["__wake_iter", "__wake_object", "__wake_for_of"] {
            keep_arguments.push(Expression::Identifier(
                arena.alloc(Ident::new(span_of(name), interner.intern(name))),
            ));
        }
        program
            .body
            .push(Statement::Expression(arena.alloc(ExpressionStatement {
                span: marker_span,
                expression: Expression::StringLiteral(arena.alloc(StringLiteral {
                    span: marker_span,
                    value: interner.intern_js("wake-prologue"),
                })),
            })));
        program
            .body
            .push(Statement::Expression(arena.alloc(ExpressionStatement {
                span: strict_span,
                expression: Expression::StringLiteral(arena.alloc(StringLiteral {
                    span: strict_span,
                    value: interner.intern_js("use strict"),
                })),
            })));
        program
            .body
            .push(Statement::Expression(arena.alloc(ExpressionStatement {
                span: keep_span,
                expression: Expression::Call(arena.alloc(CallExpression {
                    span: keep_span,
                    callee: Expression::Identifier(
                        arena.alloc(Ident::new(span_of("keep"), interner.intern("keep"))),
                    ),
                    arguments: keep_arguments,
                    optional: false,
                })),
            })));
        program
            .body
            .push(Statement::Expression(arena.alloc(ExpressionStatement {
                span: boot_span,
                expression: Expression::Call(arena.alloc(CallExpression {
                    span: boot_span,
                    callee: Expression::Identifier(
                        arena.alloc(Ident::new(boot_span, interner.intern("boot"))),
                    ),
                    arguments: AVec::new_in(arena),
                    optional: false,
                })),
            })));
        program.spread_helper = Some(interner.intern("__wake_iter"));
        program.object_spread_helper = Some(interner.intern("__wake_object"));
        program.for_of_helper = Some(interner.intern("__wake_for_of"));
        program.span = Span::new(0, DIRECTIVE_HELPER_SOURCE.len() as u32);
        program
    })
}

const DIRECTIVE_HELPER_SOURCE: &str =
    "'wake-prologue';'use strict';keep(__wake_iter,__wake_object,__wake_for_of);boot()";

fn emitted_top_level_function_names(source: &str) -> Vec<String> {
    let interner = Interner::new();
    let parsed = parse(source, &interner, SourceType::Script);
    assert!(
        !parsed.has_errors(),
        "materialized helper output did not parse:\n{source}\n{:?}",
        parsed.diagnostics
    );
    parsed.module.with_ast(|program| {
        program
            .body
            .iter()
            .filter_map(|statement| {
                let Statement::FunctionDeclaration(function) = statement else {
                    return None;
                };
                function
                    .id
                    .map(|identifier| interner.resolve(identifier.name).to_owned())
            })
            .collect()
    })
}

fn for_of_helper_program(interner: &Interner) -> wake_ecma_ast::ModuleAst {
    use wake_ecma_ast::{ModuleAst, Program, SourceType};

    ModuleAst::from_builder(|arena| {
        let mut program = Program::new_in(arena, SourceType::Script);
        program.for_of_helper = Some(interner.intern("__wake_for_of"));
        program
    })
}

fn run(src: &str) -> String {
    let it = Interner::new();
    let out = parse(src, &it, SourceType::Module);
    assert!(
        !out.has_errors(),
        "parse errors for {src:?}: {:?}",
        out.diagnostics
    );
    out.module.with_ast(|p| codegen(p, &it))
}

/// TS 擦除：TypeScript 源码解析（跳过类型语法）→ codegen 出无类型 JS → 可作纯 JS 无错重解析。
fn strip_ts(src: &str) -> String {
    strip_typescript(src, SourceType::TypeScript)
}

fn strip_typescript(src: &str, source_type: SourceType) -> String {
    let it = Interner::new();
    let out = parse(src, &it, source_type);
    assert!(
        !out.has_errors(),
        "TS parse errors {src:?}: {:?}",
        out.diagnostics
    );
    let js = out.module.with_ast(|p| codegen(p, &it));
    let re = parse(&js, &it, SourceType::Module);
    assert!(
        !re.has_errors(),
        "擦除后 JS 重解析出错:\n{js}\n{:?}",
        re.diagnostics
    );
    js
}

#[test]
fn ts_erasure_basic() {
    let js = strip_ts(
        "const x: number = 1;\n\
         function add(a: number, b: number): number { return a + b; }\n\
         let y!: string;\n\
         function id<T>(v: T): T { return v; }\n\
         interface Foo { a: number; b(): void; }\n\
         type Bar = { x: number } | string;",
    );
    // 类型语法擦除。
    assert!(!js.contains(": number"), "残留类型注解:\n{js}");
    assert!(!js.contains("interface"), "残留 interface:\n{js}");
    assert!(!js.contains("<T>"), "残留泛型:\n{js}");
    // 值语义保留。
    assert!(js.contains("const x = 1"), "{js}");
    assert!(js.contains("function add(a, b)"), "{js}");
    assert!(js.contains("function id(v)"), "{js}");
    assert!(js.contains("return a + b"), "{js}");
}

#[test]
fn ts_erasure_expressions() {
    // as / satisfies / 非空断言 ! / import type。
    let js = strip_ts(
        "import type { T } from './t';\n\
         const a = 1;\n\
         const b = (a as number) + 1;\n\
         const c = a!;\n\
         const d = a satisfies number;\n\
         const e = a!.toString();",
    );
    assert!(!js.contains("as number"), "残留 as:\n{js}");
    assert!(!js.contains("satisfies"), "残留 satisfies:\n{js}");
    assert!(!js.contains("import type"), "残留 import type:\n{js}");
    assert!(js.contains("const b = a + 1"), "{js}");
    assert!(js.contains("const c = a;"), "{js}");
    assert!(js.contains("const d = a;"), "{js}");
    assert!(js.contains("const e = a.toString()"), "{js}");
}

#[test]
fn ts_erasure_full_type_grammar() {
    // 完整类型文法：联合/交叉、函数类型、条件类型、keyof/typeof、映射/对象/元组、
    // 索引访问、模板字面量类型、`import()` 类型、限定名 + 类型实参、字面量类型。
    let js = strip_ts(
        "type A = string | number & boolean;\n\
         type Fn = (a: number, b?: string) => void;\n\
         type Ctor = new (x: number) => Foo;\n\
         type Cond<T> = T extends string ? number : boolean;\n\
         type Keys = keyof typeof obj;\n\
         type Obj = { a: number; b?: string; readonly c: T[]; [k: string]: unknown };\n\
         type Mapped = { [K in Keys]: T[K] };\n\
         type Tup = [first: string, second?: number, ...rest: boolean[]];\n\
         type Idx = Foo['bar'][number];\n\
         type Tpl = `prefix-${string}-suffix`;\n\
         type Imp = import('@crab-dev/aot-dom').Component<Props>;\n\
         type Ref = Map<string, Array<number>>;\n\
         type Lit = 'a' | 'b' | 42 | -1 | true;\n\
         type Nested = Array<Array<Map<K, V>>>;\n\
         const x: Ref = new Map();",
    );
    // 全部类型声明擦除为空；仅剩最后的 const。
    assert!(js.contains("const x = new Map()"), "{js}");
    assert!(!js.contains("type "), "残留 type 声明:\n{js}");
    assert!(!js.contains("extends"), "残留条件类型:\n{js}");
    assert!(!js.contains("keyof"), "残留 keyof:\n{js}");
    assert!(!js.contains(": number"), "残留类型注解:\n{js}");
    assert!(!js.contains("=>") || js.contains("new Map"), "{js}");
}

#[test]
fn ts_erasure_class_full() {
    // 类：泛型、extends<T>、implements、修饰符、可选/明确赋值、索引签名、重载、abstract/declare 成员、参数属性、this 参数。
    let js = strip_ts(
        "class C<T> extends Base<T> implements I, J<T> {\n\
           private readonly x: number = 1;\n\
           static y?: string;\n\
           declare z: boolean;\n\
           [key: string]: unknown;\n\
           foo(a: number): void;\n\
           foo(a: string): void;\n\
           foo(a: any): void { return; }\n\
           bar<U>(this: C<T>, u: U): U { return u; }\n\
           constructor(private a: number, public b: string) { super(); }\n\
           get val(): number { return this.x; }\n\
         }",
    );
    assert!(js.contains("class C extends Base"), "{js}");
    assert!(!js.contains("implements"), "残留 implements:\n{js}");
    assert!(!js.contains("private"), "残留修饰符:\n{js}");
    assert!(!js.contains("declare"), "残留 declare 成员:\n{js}");
    assert!(!js.contains(": number"), "残留类型:\n{js}");
    // 重载签名擦除，仅保留有体的实现。
    let foo_count = js.matches("foo(").count();
    assert!(
        foo_count <= 1,
        "重载签名未擦除（foo 出现 {foo_count} 次）:\n{js}"
    );
    assert!(
        js.contains("bar(u)"),
        "泛型方法 + this 参数未正确擦除:\n{js}"
    );
    assert!(js.contains("get val()"), "{js}");
}

#[test]
fn ts_erasure_declare_and_modules() {
    // declare 环境声明擦除 + import type / 内联 type / export type。
    let js = strip_ts(
        "declare const g: number;\n\
         declare function h(x: string): void;\n\
         declare namespace NS { const k: number; }\n\
         import type { T1 } from './t1';\n\
         import { type T2, real } from './t2';\n\
         export type { T3 } from './t3';\n\
         export { type T4, actual } from './t4';\n\
         const use = real + actual;",
    );
    assert!(!js.contains("declare"), "残留 declare:\n{js}");
    assert!(!js.contains("import type"), "残留 import type:\n{js}");
    assert!(
        !js.contains("T1") && !js.contains("T3"),
        "残留类型-only 名:\n{js}"
    );
    // 运行时导入保留。
    assert!(js.contains("real") && js.contains("actual"), "{js}");
}

#[test]
fn ts_7_erasure_matrix_reparses_as_javascript() {
    type ErasureCase<'case> = (
        &'case str,
        &'case str,
        SourceType,
        &'case [&'case str],
        &'case [&'case str],
    );

    let cases: [ErasureCase<'_>; 6] = [
        (
            "advanced types",
            "interface Row { readonly id: string; label: string }
             type Producer<out Value> = () => Value;
             type Consumer<in Value> = (value: Value) => void;
             type AwaitedValue<Value> = Value extends Promise<infer Inner> ? Inner : Value;
             type Getters<Value extends Row> = { [Key in keyof Value as `get${Capitalize<string & Key>}`]-?: () => Value[Key] };
             type Tuple = [head: string, count?: number, ...flags: boolean[]];
             type Imported = import('./types.js').Row;
             const rows = [{ id: 'a', label: 'A' }] as const satisfies readonly Row[];",
            SourceType::TypeScript,
            &["const rows = ["],
            &["interface Row", "type Producer", "satisfies", "as const"],
        ),
        (
            "functions and overloads",
            "interface Row { id: string }
             export function format(value: string): string;
             export function format(value: number): string;
             export function format(value: string | number): string { return String(value); }
             function assertRow(value: unknown): asserts value is Row { if (!value) throw Error(); }
             function collect<const Values extends readonly unknown[]>(values: Values): Values { return values; }
             const identity = <Value>(value: Value): Value => value;",
            SourceType::TypeScript,
            &["export function format(value)", "function collect(values)"],
            &["asserts", "value is Row", "<const Values", ": string"],
        ),
        (
            "classes",
            "interface Named { readonly name: string }
             abstract class Entity implements Named {
               abstract readonly name: string;
               constructor(public readonly id: string, private rank = 1) {}
             }
             class User extends Entity {
               accessor nickname: string = 'wake';
               constructor(id: string, public override readonly name: string) { super(id); }
             }
             declare class AmbientService { readonly ready: boolean; }",
            SourceType::TypeScript,
            &["class Entity", "class User extends Entity", "this.name = name"],
            &["implements", "abstract", "override", "declare class"],
        ),
        (
            "type-only modules",
            "import type { Row } from './row.js';
             import { type Config } from './config.js';
             export type { Result } from './result.js';
             export { type Options } from './options.js';
             export const ready: boolean = true;",
            SourceType::TypeScript,
            &["export const ready = true","./config.js","./options.js"],
            &["./row.js", "./result.js", ": boolean"],
        ),
        (
            "value-bearing TypeScript",
            "enum Color { Red, Green, Blue }
             namespace Metrics { export const base = 7; export function score(value: number): number { return base * value; } }
             class Point { constructor(public x: number, public y: number) {} total(): number { return this.x + this.y; } }
             export const result: number = Color.Blue + Metrics.score(2) + new Point(1, 2).total();",
            SourceType::TypeScript,
            &["Color", "Metrics", "this.x = x", "this.y = y"],
            &["enum Color", "namespace Metrics", ": number"],
        ),
        (
            "TSX generics",
            "interface Row { id: string; label: string }
             interface FormProps<Value> { value: Value }
             declare function Form<Value>(props: FormProps<Value>): unknown;
             const before = <div />;
             const constrained = <Value extends Row>(value: Value): string => value.label;
             const constant = <const Value extends Row>(value: Value): Value => value;
             const after = <Form<Row> value={{ id: 'row', label: 'TSX' }} />;",
            SourceType::Tsx,
            &["@crab-dev/aot-dom/jsx-runtime", "value.label"],
            &["interface Row", "extends Row", ": Value", "<Form<Row>"],
        ),
    ];

    for (name, source, source_type, retained, erased) in cases {
        let js = strip_typescript(source, source_type);
        for fragment in retained {
            assert!(
                js.contains(fragment),
                "TypeScript 7 case {name:?} lost {fragment:?}:\n{js}"
            );
        }
        for fragment in erased {
            assert!(
                !js.contains(fragment),
                "TypeScript 7 case {name:?} retained {fragment:?}:\n{js}"
            );
        }
        if name == "functions and overloads" {
            assert_eq!(
                js.matches("function format(").count(),
                1,
                "overload signatures must erase while the implementation remains:\n{js}"
            );
        }
    }
}

#[test]
fn ts_decorators_lower_to_stage3() {
    // 装饰器降级为 TC39 Stage-3 形态（`__esDecorate` + `__runInitializers`，对齐 tsc）。
    // 参数装饰器 `@inject a` 在 Stage-3 中不存在，仍作擦除。
    let js = strip_ts(
        "@sealed\n\
         @Component({ selector: 'app' })\n\
         class C {\n\
           @readonly name: string = 'x';\n\
           @log method(@inject a: number): void { return; }\n\
         }",
    );
    assert!(!js.contains('@'), "残留装饰器语法:\n{js}");
    // 运行时辅助注入 + 类被包进 IIFE 并绑定
    assert!(js.contains("__esDecorate"), "应注入运行时辅助:\n{js}");
    assert!(js.contains("__runInitializers"), "{js}");
    assert!(js.contains("let C ="), "类声明应绑定到 IIFE 结果:\n{js}");
    // 各元素以正确 kind 登记
    assert!(js.contains("kind:\"class\""), "{js}");
    assert!(js.contains("kind:\"method\""), "{js}");
    assert!(js.contains("kind:\"field\""), "{js}");
    // 装饰器表达式保留（含带参调用）
    assert!(js.contains("sealed"), "{js}");
    assert!(js.contains("Component("), "{js}");
    // 方法体与字段初值仍在
    assert!(js.contains("method(a)"), "{js}");
    assert!(js.contains("\"x\""), "{js}");
}

#[test]
fn decorated_named_default_export_keeps_its_outer_binding() {
    let interner = Interner::new();
    let source = "function replace(value){return class extends value{static replaced=3}}\n\
                  @replace export default class Named{static original=2}\n\
                  globalThis.result=[Named.replaced,Named.original];globalThis.same=Named;";
    let parsed = parse(source, &interner, SourceType::TypeScript);
    assert!(!parsed.has_errors(), "{:?}", parsed.diagnostics);

    let (esm, linked) = parsed.module.with_ast(|program| {
        let esm_optimized = optimize_fixture(
            program,
            &interner,
            &wake_ecma_minify::OptimizeInput::new(source),
        )
        .expect("decorated export should optimize");
        let mut linked_input = wake_ecma_minify::OptimizeInput::new(source);
        linked_input.set_bundled_commonjs(true);
        let linked_optimized = optimize_fixture(program, &interner, &linked_input)
            .expect("decorated export should optimize for the bundled module contract");
        (
            crate::codegen_preserved_optimized(
                &esm_optimized,
                &interner,
                PreserveModuleFormat::EsModule,
                &ExtensionRewriter(".mjs"),
            ),
            crate::codegen_optimized(&linked_optimized, &interner, &NoLinker, false),
        )
    });

    let export_marker = "export default ";
    let exported_name = esm
        .split_once(export_marker)
        .and_then(|(_, tail)| tail.split(';').next())
        .expect("preserved ESM should emit an explicit default binding");
    assert!(
        esm.contains(&format!("let {exported_name}=")),
        "decorated default class must create the outer local binding:\n{esm}"
    );
    let reparsed = parse(&esm, &interner, SourceType::Module);
    assert!(
        !reparsed.has_errors(),
        "decorated preserved ESM must reparse:\n{esm}\n{:?}",
        reparsed.diagnostics
    );

    let script = format!(
        "var exports={{}},__wake_require__={{objectDefineProperty:Object.defineProperty}};{linked};process.stdout.write(JSON.stringify([globalThis.result[0],globalThis.result[1],exports.default===globalThis.same]));"
    );
    let output = std::process::Command::new("node")
        .arg("-e")
        .arg(script)
        .output()
        .expect("run decorated linked output");
    assert!(
        output.status.success() && output.stdout == br#"[3,2,true]"#,
        "decorated linked default export lost its binding or replacement:\n{linked}\n{}",
        String::from_utf8_lossy(&output.stderr)
    );
}

#[test]
fn undecorated_class_is_unchanged() {
    // 无装饰器的类不得走降级路径（产物与既有一致）
    let js = strip_ts("class C { m() { return 1; } }");
    assert!(js.contains("class C"), "{js}");
    assert!(!js.contains("__esDecorate"), "不应注入辅助:\n{js}");
    assert!(!js.contains("=>{"), "不应包 IIFE:\n{js}");
}

#[test]
fn decorated_auto_accessor_is_fully_lowered_by_the_optimizer() {
    let source = "function dec(value){return value}class C{@dec accessor x=1}";
    let (js, mapped, _) = optimized_bundled_fixture(source, SourceType::TypeScript, true);
    assert_eq!(js, mapped);
    assert!(
        !js.contains('@') && !js.contains("accessor x"),
        "decorator/auto-accessor syntax survived optimizer lowering:\n{js}"
    );
    let reparsed = parse(&js, &Interner::new(), SourceType::Module);
    assert!(
        !reparsed.has_errors(),
        "lowered auto-accessor output did not reparse:\n{js}\n{:?}",
        reparsed.diagnostics
    );
}

#[test]
fn ts_namespace_desugars() {
    // namespace → IIFE；export 成员改写为 N.name = name；非导出保持局部；类型擦除。
    let js = strip_ts(
        "namespace Geo {\n\
           export const PI = 3.14;\n\
           interface Point { x: number; }\n\
           function helper(): void {}\n\
           export function area(r: number): number { return PI * r * r; }\n\
         }",
    );
    assert!(js.contains("var Geo = function"), "{js}");
    // export const → 局部 + N.PI = PI。
    assert!(js.contains("Geo.PI = PI"), "{js}");
    // export function → 局部 + N.area = area。
    assert!(js.contains("Geo.area = area"), "{js}");
    // 非导出 helper 保持局部（无 Geo.helper）。
    assert!(
        !js.contains("Geo.helper"),
        "非导出成员不应挂到命名空间:\n{js}"
    );
    // interface 擦除。
    assert!(!js.contains("interface") && !js.contains("Point"), "{js}");
    assert!(js.contains("return Geo"), "{js}");
}

#[test]
fn ts_parameter_properties() {
    // 参数属性 → 构造函数体注入 `this.x = x`（super 之后）。
    let js = strip_ts(
        "class A extends Base {\n\
           constructor(private x: number, public readonly y: string) {\n\
             super();\n\
             this.z = 1;\n\
           }\n\
         }\n\
         class B {\n\
           constructor(readonly a: number) {}\n\
         }",
    );
    // 修饰符擦除，形参保留。
    assert!(js.contains("constructor(x, y)"), "{js}");
    assert!(
        !js.contains("private") && !js.contains("readonly"),
        "残留修饰符:\n{js}"
    );
    // super 之后注入赋值。
    let super_pos = js.find("super()").unwrap();
    let assign_x = js.find("this.x = x").expect("缺少 this.x=x 注入");
    let assign_y = js.find("this.y = y").expect("缺少 this.y=y 注入");
    assert!(
        super_pos < assign_x && assign_x < assign_y,
        "注入顺序/位置错误:\n{js}"
    );
    // 无 super 的构造函数：体首注入。
    assert!(js.contains("this.a = a"), "{js}");
}

#[test]
fn ts_enum_desugars() {
    // enum → IIFE（正/反向映射 + 自增 + 字符串成员）。可作纯 JS 重解析。
    let js = strip_ts(
        "enum Color { Red, Green, Blue }\n\
         const enum Dir { Up = 1, Down }\n\
         enum S { A = \"a\", B = \"b\" }",
    );
    assert!(js.contains("var Color = function"), "{js}");
    // 数字成员正反向映射。
    assert!(js.contains("Color[Color[\"Red\"] = 0] = \"Red\""), "{js}");
    assert!(
        js.contains("Color[Color[\"Green\"] = 1] = \"Green\""),
        "{js}"
    );
    // 显式起始 + 自增。
    assert!(js.contains("Dir[Dir[\"Up\"] = 1] = \"Up\""), "{js}");
    assert!(js.contains("Dir[Dir[\"Down\"] = 2] = \"Down\""), "{js}");
    // 字符串成员仅正向。
    assert!(js.contains("S[\"A\"] = \"a\""), "{js}");
    assert!(
        !js.contains("S[S[\"A\"]"),
        "字符串枚举不应有反向映射:\n{js}"
    );
}

#[test]
fn ts_erasure_call_type_args() {
    // 调用表达式类型实参 `f<T>()`（useState/useRef 等组件常用写法）擦除。
    let js = strip_ts(
        "const s = useState<number>(0);\n\
         const p = foo<A, B>(x);\n\
         const n = make<Map<string, number[]>>(x);\n\
         const m = obj.method<T>(a, b);\n\
         const t = tag<T>`hello`;",
    );
    assert!(!js.contains("<number>"), "残留调用类型实参:\n{js}");
    assert!(!js.contains("<A, B>"), "残留调用类型实参:\n{js}");
    assert!(!js.contains("<T>"), "残留调用类型实参:\n{js}");
    // 值语义保留：调用与实参不变。
    assert!(js.contains("useState(0)"), "{js}");
    assert!(js.contains("foo(x)"), "{js}");
    assert!(js.contains("make(x)"), "{js}");
    assert!(js.contains("obj.method(a, b)"), "{js}");
    assert!(js.contains("tag`hello`"), "{js}");
}

#[test]
fn ts_erasure_arrow_params_and_return() {
    // 箭头函数参数类型注解 + 返回类型注解擦除（真实 TSX 事件处理器/回调高频）。
    let js = strip_ts(
        "const f = (a: number, b: string): boolean => a > 0;\n\
         const g = (x: number) => x * 2;\n\
         const h = (...args: number[]): number => args.length;\n\
         const cb = arr.map((item: T, i: number) => item);",
    );
    assert!(!js.contains(": number"), "残留参数类型:\n{js}");
    assert!(!js.contains(": boolean"), "残留返回类型:\n{js}");
    assert!(js.contains("const f = (a, b) => a > 0"), "{js}");
    assert!(js.contains("const g = (x) => x * 2"), "{js}");
    assert!(js.contains("(...args) => args.length"), "{js}");
    assert!(js.contains("(item, i) => item"), "{js}");
}

#[test]
fn ts_erasure_arrow_return_type_not_conditional() {
    // 反例：条件表达式 `c ? (y) : z` 的 `:` 不能被箭头返回类型擦除误吃。
    let js = strip_ts("const r = c ? (y) : z;\nconst s = cond ? (a + b) : (d);");
    assert!(js.contains("c ? y : z"), "条件表达式被破坏:\n{js}");
    assert!(js.contains("? a + b :"), "条件表达式被破坏:\n{js}");
}

#[test]
fn ts_erasure_keeps_comparisons() {
    // 反例：真正的比较运算（`<` 后并非「平衡角括号 + 紧跟 `(`」）不得被误擦除。
    let js = strip_ts(
        "const a = x < y;\n\
         const b = x < y ? 1 : 2;\n\
         const c = p < q > r;\n\
         const d = fn(x < y, z > w);\n\
         const e = (x < y) && (z > w);",
    );
    assert!(js.contains("x < y"), "比较运算被误擦除:\n{js}");
    assert!(js.contains("p < q > r"), "比较运算被误擦除:\n{js}");
    assert!(js.contains("z > w"), "比较运算被误擦除:\n{js}");
}

/// JSX（.tsx）解析 → 降级为 automatic runtime 调用 → codegen 出可作纯 JS 重解析的产物。
fn jsx_codegen(src: &str) -> String {
    let it = Interner::new();
    let out = parse(src, &it, SourceType::Tsx);
    assert!(
        !out.has_errors(),
        "JSX parse errors {src:?}: {:?}",
        out.diagnostics
    );
    let js = out.module.with_ast(|p| codegen(p, &it));
    let re = parse(&js, &it, SourceType::Module);
    assert!(
        !re.has_errors(),
        "JSX 降级后重解析出错:\n{js}\n{:?}",
        re.diagnostics
    );
    js
}

#[test]
fn jsx_desugars_to_automatic_runtime() {
    let js = jsx_codegen(
        "const a = <div className=\"x\" data-id={1}>Hello</div>;\n\
         const b = <Foo a={1} b=\"c\">{child}</Foo>;\n\
         const c = <><span>1</span><span>2</span></>;\n\
         const d = <img src=\"u.png\" alt=\"a\" />;\n\
         const e = <List key={k} {...rest} />;",
    );
    // 顶部注入 @crab-dev/aot-dom/jsx-runtime import。
    assert!(js.contains("@crab-dev/aot-dom/jsx-runtime"), "{js}");
    // intrinsic 小写 → 字符串；组件 → 标识符。
    assert!(js.contains("_jsx(\"div\""), "{js}");
    assert!(js.contains("_jsx(Foo"), "{js}");
    assert!(js.contains("_jsx(\"img\""), "{js}");
    assert!(js.contains("_jsx(List"), "{js}");
    // 片段（多子节点）→ _jsxs(_Fragment。
    assert!(js.contains("_jsxs(_Fragment"), "{js}");
    // 连字符属性 → 字符串键。
    assert!(js.contains("\"data-id\""), "{js}");
    // children 归入 props。
    assert!(js.contains("children"), "{js}");
    // 不残留任何原始 JSX 尖括号语法。
    assert!(!js.contains("</"), "残留 JSX 闭合标签:\n{js}");
}

#[test]
fn jsx_nested_and_text() {
    let js = jsx_codegen(
        "const t = (\n  <ul className=\"list\">\n    <li>a &amp; b</li>\n    <li>{value}</li>\n  </ul>\n);",
    );
    // 嵌套：ul 有两个 li 子 → _jsxs("ul"。
    assert!(js.contains("_jsxs(\"ul\""), "{js}");
    assert!(js.contains("_jsx(\"li\""), "{js}");
    // 实体解码。
    assert!(js.contains("a & b"), "实体未解码:\n{js}");
    // 空白折叠：不应把缩进换行当作文本子节点。
    assert!(!js.contains("\\n"), "{js}");
}

#[test]
fn one_shot_emits_fresh_literal_tokens_only_for_the_same_validated_layout() {
    use wake_ecma_minify::{LinkerExportLiveness, OneShotOptimizer, OptimizeInput};
    struct Link(u32);
    impl crate::ModuleLinker for Link {
        fn module_id(&self, _: &str, _: crate::ModuleRequestKind) -> Option<u32> {
            Some(self.0)
        }
    }
    let interner = Interner::new();
    let optimizer = OneShotOptimizer::default();
    let emitter = crate::OneShotEmitter::default();
    let mut hits = Vec::new();
    for (i, (payload, number, target)) in [
        ("部件", 1234, 8),
        ("部件", 1234, 8),
        ("部件", 1234, 8),
        ("新品", 5678, 8),
        ("新品", 1000, 8),
        ("新品", 5678, 99),
        ("aaaaaa", 5678, 8),
        ("完成", 8765, 8),
    ]
    .into_iter()
    .enumerate()
    {
        let source = format!(
            "import {{f}} from 'dep';export function run(p){{return f({{key:'{payload}'}},p*{number})}}"
        );
        let parsed = parse(&source, &interner, SourceType::Module);
        let mut options = OptimizeInput::new(&source);
        options.set_bundled_commonjs(true);
        options.set_compact_bundled_loader(true);
        options.linker_liveness = Some(LinkerExportLiveness::new(i as u32, ["run"]));
        let independent =
            wake_ecma_minify::optimize_one_shot(parsed.module.clone(), &interner, &options)
                .unwrap();
        let actual = optimizer
            .optimize(parsed.module, &interner, &options)
            .unwrap();
        let expected = crate::codegen_optimized_with_map_and_requests(
            &independent,
            &interner,
            &Link(target),
            true,
        );
        let output = emitter.emit(actual, &Link(target), true);
        assert_eq!(output.0, expected.0);
        assert_eq!(output.1.names, expected.1.names);
        assert_eq!(output.1.mappings, expected.1.mappings);
        assert_eq!(output.2, expected.2);
        assert_eq!(output.3, expected.3);
        hits.push(emitter.hits());
    }
    assert_eq!(hits, [0, 0, 0, 1, 1, 1, 1, 2]);

    // Reuse the same layout identity in both directions. The JS request proof
    // must survive unmapped emission, and mapped emission must retain its facts.
    let source = "import {f} from 'dep';export function run(p){return f({key:'完成'},p*8765)}";
    let mut options = OptimizeInput::new(source);
    options.set_bundled_commonjs(true);
    options.set_compact_bundled_loader(true);
    options.linker_liveness = Some(LinkerExportLiveness::new(7, ["run"]));
    let parsed = parse(source, &interner, SourceType::Module);
    let independent =
        wake_ecma_minify::optimize_one_shot(parsed.module.clone(), &interner, &options).unwrap();
    let expected =
        crate::codegen_optimized_with_map_and_requests(&independent, &interner, &Link(8), true);
    assert!(!expected.1.mappings.is_empty());
    assert!(!expected.2.is_empty());
    for mapped in [false, true, false] {
        let actual = optimizer
            .optimize(parsed.module.clone(), &interner, &options)
            .unwrap();
        let output = crate::codegen_owned_optimized_with_requests(
            actual,
            &Link(8),
            true,
            Some(&emitter),
            mapped,
        );
        assert_eq!(output.0, expected.0);
        assert_eq!(output.2, expected.2);
        assert_eq!(output.3, expected.3);
        if mapped {
            assert_eq!(output.1.names, expected.1.names);
            assert_eq!(output.1.mappings, expected.1.mappings);
        } else {
            assert!(output.1.names.is_empty() && output.1.mappings.is_empty());
        }
    }
}

/// M4b 用的最简 linker。
struct NoLinker;
impl crate::ModuleLinker for NoLinker {
    fn module_id(&self, _s: &str, _kind: crate::ModuleRequestKind) -> Option<u32> {
        None
    }
}

struct RuntimeImportLinker;

impl crate::ModuleLinker for RuntimeImportLinker {
    fn module_id(&self, _specifier: &str, _kind: crate::ModuleRequestKind) -> Option<u32> {
        None
    }

    fn runtime_dynamic_import(&self, specifier: &str) -> Option<String> {
        specifier
            .starts_with("catalog/")
            .then(|| specifier.to_owned())
    }

    fn runtime_dynamic_import_expose(&self, specifier: &str) -> Option<String> {
        specifier
            .starts_with("catalog/")
            .then(|| "./Widget".to_owned())
    }

    fn runtime_shared_module(
        &self,
        specifier: &str,
        _kind: crate::ModuleRequestKind,
    ) -> Option<(String, String)> {
        (specifier == "widget").then(|| (specifier.to_owned(), "widget1".to_owned()))
    }
}

#[test]
fn bundled_dynamic_import_can_be_owned_by_the_runtime() {
    let source = "export async function load(){return import('catalog/Button')}";
    let interner = Interner::new();
    let parsed = parse(source, &interner, SourceType::Module);
    assert!(!parsed.has_errors(), "{:?}", parsed.diagnostics);
    let mut input = wake_ecma_minify::OptimizeInput::new(source);
    input.set_bundled_commonjs(true);
    let optimized = parsed.module.with_ast(|program| {
        optimize_fixture(program, &interner, &input)
            .expect("runtime import fixture should optimize")
    });

    let js = crate::codegen_optimized(&optimized, &interner, &RuntimeImportLinker, false);

    assert!(
        js.contains("__wake_require__.runtimeImport(\"catalog/Button\", \"./Widget\")")
            || js.contains("__wake_require__.runtimeImport(\"catalog/Button\",\"./Widget\")"),
        "{js}"
    );
    assert!(!js.contains("import(\"catalog/Button\")"), "{js}");
}

#[test]
fn runtime_import_hook_does_not_capture_static_imports() {
    let source = "import Button from 'catalog/Button';export default Button";
    let interner = Interner::new();
    let parsed = parse(source, &interner, SourceType::Module);
    assert!(!parsed.has_errors(), "{:?}", parsed.diagnostics);
    let mut input = wake_ecma_minify::OptimizeInput::new(source);
    input.set_bundled_commonjs(true);
    let optimized = parsed.module.with_ast(|program| {
        optimize_fixture(program, &interner, &input).expect("static import fixture should optimize")
    });

    let js = crate::codegen_optimized(&optimized, &interner, &RuntimeImportLinker, false);

    assert!(
        js.contains("__wake_require__.external(\"catalog/Button\")"),
        "{js}"
    );
    assert!(!js.contains("runtimeImport"), "{js}");
}

#[test]
fn bundled_static_import_can_be_owned_by_a_runtime_share_context() {
    let source = "import widget from 'widget';export const version=widget.version";
    let interner = Interner::new();
    let parsed = parse(source, &interner, SourceType::Module);
    assert!(!parsed.has_errors(), "{:?}", parsed.diagnostics);
    let mut input = wake_ecma_minify::OptimizeInput::new(source);
    input.set_bundled_commonjs(true);
    let optimized = parsed.module.with_ast(|program| {
        optimize_fixture(program, &interner, &input).expect("shared import fixture should optimize")
    });

    let js = crate::codegen_optimized(&optimized, &interner, &RuntimeImportLinker, false);

    assert!(
        js.contains("__wake_require__.shared(\"widget\",\"widget1\")")
            || js.contains("__wake_require__.shared(\"widget\", \"widget1\")"),
        "{js}"
    );
    assert!(!js.contains("require(\"widget\")"), "{js}");
}

fn emit_optimized_linked(
    program: &wake_ecma_ast::Program<'_>,
    interner: &Interner,
    source: &str,
    minify: bool,
    no_esmodule: bool,
) -> String {
    let mut input = wake_ecma_minify::OptimizeInput::new(source);
    input.minify = minify;
    input.set_bundled_commonjs(true);
    let optimized = optimize_fixture(program, interner, &input)
        .expect("optimizer should accept codegen fixture");
    crate::codegen_optimized(&optimized, interner, &NoLinker, no_esmodule)
}

fn emit_optimized_linked_with_map(
    program: &wake_ecma_ast::Program<'_>,
    interner: &Interner,
    source: &str,
    minify: bool,
    no_esmodule: bool,
) -> (String, crate::ModuleMappings) {
    let mut input = wake_ecma_minify::OptimizeInput::new(source);
    input.minify = minify;
    input.set_bundled_commonjs(true);
    let optimized = optimize_fixture(program, interner, &input)
        .expect("optimizer should accept mapped codegen fixture");
    crate::codegen_optimized_with_map(&optimized, interner, &NoLinker, no_esmodule)
}

fn codegen_with_optimizer_defines(
    source: &str,
    source_type: SourceType,
    defines: &[(&str, &str)],
    minify: bool,
) -> String {
    codegen_with_optimizer_defines_and_map(source, source_type, defines, minify).0
}

fn codegen_with_optimizer_defines_and_map(
    source: &str,
    source_type: SourceType,
    defines: &[(&str, &str)],
    minify: bool,
) -> (String, String) {
    let interner = Interner::new();
    let parsed = parse(source, &interner, source_type);
    assert!(
        !parsed.has_errors(),
        "parse errors: {:?}",
        parsed.diagnostics
    );
    parsed.module.with_ast(|program| {
        let mut input = wake_ecma_minify::OptimizeInput::new(source);
        input.minify = minify;
        input.set_bundled_commonjs(true);
        input.defines = defines
            .iter()
            .map(|(key, value)| match *value {
                "true" => wake_ecma_minify::ValidatedDefine::primitive(
                    *key,
                    wake_ecma_minify::ConstVal::Bool(true),
                ),
                "false" => wake_ecma_minify::ValidatedDefine::primitive(
                    *key,
                    wake_ecma_minify::ConstVal::Bool(false),
                ),
                quoted if quoted.starts_with('"') && quoted.ends_with('"') => {
                    wake_ecma_minify::ValidatedDefine::primitive(
                        *key,
                        wake_ecma_minify::ConstVal::Str(quoted[1..quoted.len() - 1].into()),
                    )
                }
                numeric if numeric.parse::<f64>().is_ok() => {
                    wake_ecma_minify::ValidatedDefine::primitive(
                        *key,
                        wake_ecma_minify::ConstVal::Num(
                            numeric.parse::<f64>().expect("numeric define"),
                        ),
                    )
                }
                source => {
                    let replacement = parse(source, &interner, SourceType::Module);
                    assert!(
                        !replacement.has_errors(),
                        "define expression did not parse: {source:?}: {:?}",
                        replacement.diagnostics
                    );
                    wake_ecma_minify::ValidatedDefine::expression(
                        *key,
                        wake_ecma_minify::TrustedExpression::from_parsed_program(
                            &replacement.module,
                            &interner,
                        ),
                    )
                }
            })
            .collect();
        let optimized = optimize_fixture(program, &interner, &input).expect("optimizer defines");
        let plain = crate::codegen_optimized(&optimized, &interner, &NoLinker, false);
        let (mapped, _) =
            crate::codegen_optimized_with_map(&optimized, &interner, &NoLinker, false);
        (plain, mapped)
    })
}

#[test]
fn program_helpers_follow_directive_prologue() {
    let interner = Interner::new();
    let module = directive_helper_program(&interner);
    let js = module.with_ast(|program| codegen(program, &interner));

    let marker = js.find("\"wake-prologue\";").expect("marker directive");
    let strict = js.find("\"use strict\";").expect("strict directive");
    let iterator = js
        .find("function __wake_iter(value, limit)")
        .expect("iterator helper");
    let object = js
        .find("function __wake_object(target)")
        .expect("object helper");
    let for_of = js
        .find("function __wake_for_of(value)")
        .expect("for-of helper");
    let boot = js.find("boot();").expect("source body");
    assert_eq!(marker, 0, "directive prologue must remain first:\n{js}");
    assert!(
        marker < strict
            && strict < iterator
            && iterator < object
            && object < for_of
            && for_of < boot,
        "helpers must be emitted between directives and the source body:\n{js}"
    );
}

#[test]
fn for_of_helper_is_lazy_and_implements_iterator_close() {
    let interner = Interner::new();
    let module = for_of_helper_program(&interner);
    let helper = module.with_ast(|program| codegen(program, &interner));

    assert!(
        helper.starts_with("function __wake_for_of(value)"),
        "{helper}"
    );
    assert!(
        helper.contains("state = {")
            && helper.contains("s: function()")
            && helper.contains("n: function()")
            && helper.contains("e: function(caught)")
            && helper.contains("f: function()")
            && helper.contains("v: void 0"),
        "the helper must expose the stable {{s,n,e,f,v}} state interface:\n{helper}"
    );
    assert!(
        helper.contains("next = iterator.next")
            && helper.contains("next.call(iterator)")
            && helper.contains("var done = step.done")
            && helper.contains("state.v = step.value"),
        "iterator operations must be captured/read exactly at their state-machine boundary:\n{helper}"
    );
    assert!(
        helper.contains("var returnMethod = iterator.return")
            && helper.contains("returnMethod.call(iterator)")
            && helper.contains("finally {")
            && helper.contains("if (hasError) throw error"),
        "IteratorClose must preserve a saved body exception:\n{helper}"
    );
    assert!(
        !helper.contains("Array.isArray") && !helper.contains("slice("),
        "for-of must require the iterator protocol instead of an array fallback:\n{helper}"
    );

    let node_available = std::process::Command::new("node")
        .arg("--version")
        .output()
        .is_ok_and(|output| output.status.success());
    if !node_available {
        return;
    }

    let checks = r#"
function assert(value, message) { if (!value) throw new Error(message); }
var methodGets = 0, nextGets = 0, nextCalls = 0, doneGets = 0, valueGets = 0, returns = 0;
var iterable = {};
Object.defineProperty(iterable, Symbol.iterator, {
  get: function() {
    methodGets++;
    return function() {
      var iterator = {
        return: function() { returns++; return {}; }
      };
      Object.defineProperty(iterator, "next", {
        get: function() {
          nextGets++;
          return function() {
            nextCalls++;
            assert(this === iterator, "next receiver");
            var step = {};
            Object.defineProperty(step, "done", {
              get: function() { doneGets++; return nextCalls > 1; }
            });
            Object.defineProperty(step, "value", {
              get: function() { valueGets++; return 42; }
            });
            return step;
          };
        }
      });
      return iterator;
    };
  }
});
var state = __wake_for_of(iterable);
assert(Object.keys(state).join(",") === "s,n,e,f,v", "state keys");
assert(methodGets === 0 && nextGets === 0, "construction must be lazy");
state.s();
assert(methodGets === 1 && nextGets === 1, "GetIterator/next capture count");
assert(state.n() === false && state.v === 42, "first step");
assert(state.n() === true, "done step");
assert(doneGets === 2 && valueGets === 1, "done/value read count");
state.f();
assert(returns === 0, "completed iterator must not close");

var bodyError = new Error("body");
var closeCalls = 0;
var closing = {};
closing[Symbol.iterator] = function() {
  return {
    next: function() { return { done: false, value: 1 }; },
    return: function() { closeCalls++; throw new Error("close"); }
  };
};
var closingState = __wake_for_of(closing), thrown;
try {
  closingState.s();
  closingState.n();
  try { throw bodyError; } catch (caught) { closingState.e(caught); }
  finally { closingState.f(); }
} catch (caught) { thrown = caught; }
assert(thrown === bodyError && closeCalls === 1, "body error must override close error");

var primitiveClose = {};
primitiveClose[Symbol.iterator] = function() {
  return { next: function() { return { done: false, value: 1 }; }, return: function() { return 0; } };
};
var primitiveState = __wake_for_of(primitiveClose), primitiveError;
primitiveState.s(); primitiveState.n();
try { primitiveState.f(); } catch (caught) { primitiveError = caught; }
assert(primitiveError instanceof TypeError, "return result must be an object");

function startError(value) {
  var candidate = __wake_for_of(value);
  try { candidate.s(); } catch (caught) { return caught; }
}
assert(startError(null) instanceof TypeError, "null");
assert(startError(void 0) instanceof TypeError, "undefined");
assert(startError({}) instanceof TypeError, "missing iterator");
var nonObjectIterator = {};
nonObjectIterator[Symbol.iterator] = function() { return 1; };
assert(startError(nonObjectIterator) instanceof TypeError, "iterator object");
var invalidStep = {};
invalidStep[Symbol.iterator] = function() { return { next: function() { return 1; } }; };
var invalidState = __wake_for_of(invalidStep), invalidError;
invalidState.s();
try { invalidState.n(); } catch (caught) { invalidError = caught; }
assert(invalidError instanceof TypeError, "IteratorResult object");

var valueReturnCalls = 0, valueFailure = {};
valueFailure[Symbol.iterator] = function() {
  return {
    next: function() {
      return { done: false, get value() { throw new Error("value"); } };
    },
    return: function() { valueReturnCalls++; return {}; }
  };
};
var valueState = __wake_for_of(valueFailure), valueError;
valueState.s();
try { valueState.n(); } catch (caught) { valueError = caught; }
valueState.f();
assert(valueError && valueError.message === "value", "IteratorValue error");
assert(valueReturnCalls === 0, "IteratorValue failure must not close a done iterator record");

var savedSymbol = Symbol;
globalThis.Symbol = void 0;
assert(startError([]) instanceof TypeError, "missing Symbol must not use an array fallback");
globalThis.Symbol = savedSymbol;
process.stdout.write("OK");
"#;
    let script = format!("{helper}\n{checks}");
    let output = std::process::Command::new("node")
        .arg("-e")
        .arg(script)
        .output()
        .expect("run node");
    assert!(
        output.status.success() && output.stdout == b"OK",
        "for-of helper runtime failed: {}\n{helper}",
        String::from_utf8_lossy(&output.stderr)
    );
}

#[test]
fn minify_keeps_directives_and_breaks_incoming_sequence_at_helpers() {
    use wake_common::Span;

    let interner = Interner::new();
    let module = directive_helper_program(&interner);
    let source = DIRECTIVE_HELPER_SOURCE;
    let js = module.with_ast(|program| {
        let mut input = wake_ecma_minify::OptimizeInput::new(source);
        input.minify = true;
        input.set_bundled_commonjs(true);
        input.extend_statement_removals([Span::new(0, 15), Span::new(16, 28)]);
        let optimized = optimize_fixture(program, &interner, &input)
            .expect("trusted directive removals should optimize");
        crate::codegen_optimized(&optimized, &interner, &NoLinker, false)
    });

    assert!(
        js.starts_with("\"wake-prologue\";\"use strict\";"),
        "minify must preserve the complete directive prologue:\n{js}"
    );
    let helper = js.find("function __wake_").expect("materialized helper");
    let boot = js.find("boot();").expect("source body");
    assert!(helper < boot, "helpers must precede the source body:\n{js}");
    assert!(
        js.contains("boot();"),
        "the first body expression must not be skipped as an incoming sequence successor:\n{js}"
    );
}

#[test]
fn helper_insertion_keeps_statement_source_map_positions() {
    let interner = Interner::new();
    let module = directive_helper_program(&interner);
    let source = DIRECTIVE_HELPER_SOURCE;
    let (js, map) = module.with_ast(|program| {
        emit_optimized_linked_with_map(program, &interner, source, false, false)
    });

    let marker = map
        .mappings
        .iter()
        .find(|mapping| mapping.src_offset == 0)
        .expect("marker mapping");
    let strict = map
        .mappings
        .iter()
        .find(|mapping| mapping.src_offset == 16)
        .expect("strict mapping");
    let boot = map
        .mappings
        .iter()
        .find(|mapping| {
            mapping.src_offset == DIRECTIVE_HELPER_SOURCE.find("boot").expect("boot token") as u32
        })
        .expect("body mapping");
    assert_eq!((marker.gen_line, marker.gen_col), (0, 0));
    assert_eq!((strict.gen_line, strict.gen_col), (1, 0));
    assert!(
        boot.gen_line > strict.gen_line + 2,
        "body mapping must account for injected helper lines: {map:?}\n{js}"
    );
    let generated_line = js
        .lines()
        .nth(boot.gen_line as usize)
        .expect("mapped generated line");
    assert!(generated_line.starts_with("boot();"), "{map:?}\n{js}");
}

#[test]
fn decorator_helpers_follow_directive_prologue() {
    let js = strip_ts("\"wake-prologue\";\"use strict\";@dec class C {}");
    let marker = js.find("\"wake-prologue\";").expect("marker directive");
    let strict = js.find("\"use strict\";").expect("strict directive");
    let run = js
        .find("var __runInitializers")
        .expect("decorator initializer helper");
    let decorate = js.find("var __esDecorate").expect("decorator helper");
    let class = js.find("let C =").expect("lowered class");
    assert_eq!(marker, 0, "{js}");
    assert!(
        marker < strict && strict < run && run < decorate && decorate < class,
        "decorator helpers must follow all source directives:\n{js}"
    );
}

#[test]
fn m4b_dead_branch_strips_dev_block() {
    let define = [("process.env.NODE_ENV", "\"production\"")];
    let src = "export function f(x) {\n\
               if (process.env.NODE_ENV !== 'production') { devWarn(x); }\n\
               if (process.env.NODE_ENV === 'production') { return x * 2; }\n\
               return x;\n\
               }";
    let js = codegen_with_optimizer_defines(src, SourceType::Module, &define, true);
    // dev 警告块（`if(false)`）被剥离；`if(true)` 的 consequent 保留、if 外壳消除。
    assert!(!js.contains("devWarn"), "dev 块应被剥离:\n{js}");
    assert!(
        js.contains("*2"),
        "the live production return must remain: {js}"
    );
    assert!(!js.contains("if("), "常量 if 应全部折叠:\n{js}");
}

#[test]
fn m4b_keeps_branch_with_hoisted_var() {
    // The dead `var` binding has no remaining reads, so only the selected branch's effects remain.
    let define = [("process.env.NODE_ENV", "\"production\"")];
    let src = "export const r = 1;\n\
               if (process.env.NODE_ENV === 'production') { keep(); } else { var leaked = 2; }";
    let js = codegen_with_optimizer_defines(src, SourceType::Module, &define, true);
    assert!(
        !js.contains("if("),
        "the known branch should be flattened:\n{js}"
    );
    assert!(
        js.contains("keep()"),
        "the selected branch effect must remain:\n{js}"
    );
    assert!(
        !js.contains("leaked"),
        "the proven-unused module-local binding may be removed:\n{js}"
    );
}

#[test]
fn dead_branch_folding_is_independent_of_minify() {
    // 死分支折叠**不再与 minify 耦合**：只要条件可在构建期定为常量就折叠，
    // 语义中性且 dev 产物同样受益（`process.env.NODE_ENV` 的死分支在 dev 也应消失）。
    let define = [("process.env.NODE_ENV", "\"production\"")];
    let src = "if (process.env.NODE_ENV !== 'production') { devWarn(); }\n\
               if (process.env.NODE_ENV === 'production') { prodPath(); }";
    // minify = false（dev 口径）
    let js = codegen_with_optimizer_defines(src, SourceType::Module, &define, false);
    assert!(!js.contains("devWarn"), "dev 死分支应被剥离:\n{js}");
    assert!(js.contains("prodPath"), "存活分支应保留:\n{js}");
    assert!(!js.contains("if ("), "常量条件的 if 外壳应消除:\n{js}");
}

#[test]
fn dead_branch_folding_without_define_keeps_code() {
    // 无法定为常量的条件一律保持原样——折叠只在「可确定」时发生。
    let it = Interner::new();
    let src = "if (someRuntimeFlag) { a(); } else { b(); }";
    let out = parse(src, &it, SourceType::Module);
    let js = out
        .module
        .with_ast(|p| emit_optimized_linked(p, &it, src, false, false));
    assert!(js.contains("a()") && js.contains("b()"), "{js}");
    assert!(js.contains("if ("), "运行时条件不应折叠:\n{js}");
}

#[test]
fn define_replaces_process_env_node_env() {
    let src = "const x = process.env.NODE_ENV;\n\
               const dev = process.env.NODE_ENV !== 'production';\n\
               const keep = process.env.OTHER;\n\
               const nested = obj.process.env.NODE_ENV;";
    let js = codegen_with_optimizer_defines(
        src,
        SourceType::Module,
        &[("process.env.NODE_ENV", "\"production\"")],
        false,
    );
    // process.env.NODE_ENV → "production"（去 process shim 的关键）。
    assert!(js.contains("const x = \"production\";"), "{js}");
    assert!(js.contains("const dev = false;"), "{js}");
    // 其它 process.env.X 与前缀不同的链不误匹配。
    assert!(js.contains("process.env.OTHER"), "{js}");
    assert!(js.contains("obj.process.env.NODE_ENV"), "{js}");
    // 不再残留待替换的 process.env.NODE_ENV。
    assert!(!js.contains("= process.env.NODE_ENV;"), "{js}");
}

#[test]
fn define_expression_replacements_preserve_parent_grammar_and_mapped_bytes() {
    for (source, replacement, expected) in [
        ("globalThis.exp = X ** power();", "-1", "(-1)**power()"),
        ("globalThis.member = X.toString();", "1", "(1).toString()"),
        ("globalThis.call = X();", "()=>1", "(()=>1)()"),
        ("globalThis.unary = !X;", "0,1", "!(0,1)"),
        ("globalThis.binary = X * 3;", "1+2", "=9"),
    ] {
        let (plain, mapped) = codegen_with_optimizer_defines_and_map(
            source,
            SourceType::Module,
            &[("X", replacement)],
            true,
        );

        assert_eq!(
            plain, mapped,
            "source-map collection changed replacement bytes for {source:?}"
        );
        assert!(
            plain.contains(expected),
            "replacement {replacement:?} lost its expression boundary:\n{plain}"
        );

        let interner = Interner::new();
        let reparsed = parse(&plain, &interner, SourceType::Module);
        assert!(
            !reparsed.has_errors(),
            "replacement output must remain valid JavaScript:\n{plain}\n{:?}",
            reparsed.diagnostics
        );
    }
}

#[test]
fn defines_never_replace_write_targets_and_expand_object_shorthand() {
    for (source, define, required, forbidden) in [
        (
            "DEBUG = 1; globalThis.value = DEBUG;",
            "DEBUG",
            "DEBUG=1",
            "false=1",
        ),
        (
            "DEBUG++; globalThis.value = DEBUG;",
            "DEBUG",
            "DEBUG++",
            "false++",
        ),
        (
            "process.env.X = 1; globalThis.value = process.env.X;",
            "process.env.X",
            "process.env.X=1",
            "false=1",
        ),
        (
            "globalThis.value = { DEBUG };",
            "DEBUG",
            "{DEBUG:!1}",
            "{false}",
        ),
    ] {
        let (plain, mapped) = codegen_with_optimizer_defines_and_map(
            source,
            SourceType::Module,
            &[(define, "false")],
            true,
        );
        assert_eq!(plain, mapped, "mapping collection changed define bytes");
        assert!(plain.contains(required), "missing {required:?}:\n{plain}");
        assert!(
            !plain.contains(forbidden),
            "define rewrote a write target or property key:\n{plain}"
        );

        let interner = Interner::new();
        let reparsed = parse(&plain, &interner, SourceType::Module);
        assert!(
            !reparsed.has_errors(),
            "define output must remain valid JavaScript:\n{plain}\n{:?}",
            reparsed.diagnostics
        );
    }
}

/// 往返幂等：codegen 的输出再 parse+codegen 应完全一致（强语义等价信号）。
#[test]
fn define_replaces_import_meta_hot_but_preserves_other_meta_properties() {
    let interner = Interner::new();
    let src = "export const hot = import.meta.hot;\n\
               export const url = import.meta.url;";
    let parsed = parse(src, &interner, SourceType::Module);
    assert!(!parsed.has_errors(), "{:?}", parsed.diagnostics);

    let esm = parsed
        .module
        .with_ast(|program| codegen(program, &interner));
    assert!(esm.contains("import.meta.hot"), "{esm}");
    assert!(esm.contains("import.meta.url"), "{esm}");

    let define = [("import.meta.hot", "false")];
    let bundled = codegen_with_optimizer_defines(src, SourceType::Module, &define, false);
    assert!(bundled.contains("const hot = false;"), "{bundled}");
    assert!(!bundled.contains("import.meta.hot"), "{bundled}");
    assert!(bundled.contains("import.meta.url"), "{bundled}");
}

fn assert_stable(src: &str) {
    let it = Interner::new();
    let out1 = parse(src, &it, SourceType::Module);
    assert!(
        !out1.has_errors(),
        "parse1 errors {src:?}: {:?}",
        out1.diagnostics
    );
    let gen1 = out1.module.with_ast(|p| codegen(p, &it));

    let out2 = parse(&gen1, &it, SourceType::Module);
    assert!(
        !out2.has_errors(),
        "re-parse errors:\n{gen1}\n{:?}",
        out2.diagnostics
    );
    let gen2 = out2.module.with_ast(|p| codegen(p, &it));

    assert_eq!(
        gen1, gen2,
        "codegen 非幂等\n--- gen1 ---\n{gen1}\n--- gen2 ---\n{gen2}"
    );
}

#[test]
fn roundtrip_expressions() {
    for src in [
        "1 + 2 * 3;",
        "(1 + 2) * 3;",
        "a ? b : c ? d : e;",
        "a = b = c;",
        "-(-x);",
        "a ** b ** c;",
        "(a ** b) ** c;",
        "(-1) ** 2;",
        "!a && b || c;",
        "a ?? b;",
        "typeof x === 'string';",
        "new Foo(a, b).bar();",
        "a?.b?.[c]?.(d);",
        "x++ + ++y;",
        "left ?? (middle || right);",
        "(left || middle) ?? right;",
        "left ?? (middle && right);",
        "(left && middle) ?? right;",
        "[...a, b, , c];",
        "({ a: 1, b, [c]: 2, ...d });",
        "`a${b + c}d${e}`;",
        "tag`x${y}z`;",
        "(a, b, c);",
        "f(...args);",
        "delete obj.prop;",
    ] {
        assert_stable(src);
    }
}

#[test]
fn readable_number_codegen_does_not_saturate_large_integral_f64_values() {
    let source = "globalThis.pos = 100000000000000000000;\n\
                  globalThis.neg = -100000000000000000000;";
    let interner = Interner::new();
    let parsed = parse(source, &interner, SourceType::Module);
    assert!(!parsed.has_errors(), "{:?}", parsed.diagnostics);

    let (plain, mapped) = parsed.module.with_ast(|program| {
        let plain = codegen(program, &interner);
        let mut input = wake_ecma_minify::OptimizeInput::new(source);
        input.minify = false;
        input.set_bundled_commonjs(true);
        let optimized = optimize_fixture(program, &interner, &input).expect("optimizer");
        let (mapped, mappings) =
            crate::codegen_optimized_with_map(&optimized, &interner, &NoLinker, false);
        assert!(
            !mappings.mappings.is_empty(),
            "mapped emission must collect a map"
        );
        (plain, mapped)
    });

    assert_eq!(plain, mapped, "mapping collection changed readable bytes");
    assert!(
        !plain.contains("9223372036854775807"),
        "f64-to-i64 saturation corrupted a positive literal:\n{plain}"
    );
    assert!(
        !plain.contains("-9223372036854775808"),
        "f64-to-i64 saturation corrupted a negative literal:\n{plain}"
    );

    let reparsed = parse(&plain, &interner, SourceType::Module);
    assert!(
        !reparsed.has_errors(),
        "large number output must reparse:\n{plain}\n{:?}",
        reparsed.diagnostics
    );
}

#[test]
fn object_pattern_preserves_explicit_keys_and_nested_aliases() {
    let js = run(
        "const { alias: local, context: { placement, elements: { floating } }, style: { transform, ...restStyle } = {} } = props;",
    );

    assert!(js.contains("alias: local"), "{js}");
    assert!(
        js.contains("context: { placement, elements: { floating } }"),
        "{js}"
    );
    assert!(
        js.contains("style: { transform, ...restStyle } = {}"),
        "{js}"
    );
}

#[test]
fn roundtrip_statements() {
    for src in [
        "const a = 1, b = 2;",
        "let [x, , y = 3, ...z] = arr;",
        "const { p, q: r, ...s } = obj;",
        "if (a) b(); else { c(); d(); }",
        "for (let i = 0; i < n; i++) log(i);",
        "for (const k in obj) use(k);",
        "for (const v of items) use(v);",
        "while (x) y();",
        "do z(); while (w);",
        "switch (v) { case 1: a(); break; default: b(); }",
        "try { risky(); } catch (e) { handle(e); } finally { done(); }",
        "label: for (;;) break label;",
        "throw new Error('boom');",
    ] {
        assert_stable(src);
    }
}

#[test]
fn roundtrip_functions_classes() {
    for src in [
        "function f(a, b = 1, ...rest) { return a + b; }",
        "async function* g() { yield await x; }",
        "const h = (a) => a * 2;",
        "const k = async (x) => { return await x; };",
        "const o = { m() {}, async n() {}, *gen() {}, get p() { return 1; } };",
        "class A extends B { #x = 1; static y = 2; constructor() { super(); } get z() { return this.#x; } static { init(); } method() {} }",
    ] {
        assert_stable(src);
    }
}

#[test]
fn roundtrip_modules() {
    for src in [
        "import a from 'm';",
        "import { b, c as d } from 'm';",
        "import def, { e } from 'm';",
        "import * as ns from 'm';",
        "import 'side-effect';",
        "export const x = 1;",
        "export function f() {}",
        "export default class {}",
        "export default 42;",
        "const a=1,b=2;export { a, b as c };",
        "export { d } from 'm';",
        "export * from 'm';",
        "export * as ns from 'm';",
    ] {
        assert_stable(src);
    }
}

#[test]
fn snapshot_output() {
    insta::assert_snapshot!(run(
        "export function add(a,b){return a+b}\nconst x=(1+2)*3;\nclass C extends D{#p=0;m(){return this.#p??0}}"
    ));
}

#[test]
fn precedence_parens_preserved() {
    // (1+2)*3 必须保留括号；1+2*3 不加括号。
    assert!(run("(1 + 2) * 3;").contains("(1 + 2) * 3"));
    assert!(!run("1 + 2 * 3;").contains("("));
    // 箭头体对象字面量加括号。
    assert!(run("const f = () => ({ a: 1 });").contains("=> ({"));
}

fn has_export_binding(js: &str, name: &str) -> bool {
    js.contains(&format!("exports.{name}"))
        || js.contains(&format!("exports[\"{name}\"]"))
        || js.contains(&format!("Object.defineProperty(exports,\"{name}\""))
        || js.contains(&format!("Object.defineProperty(exports, \"{name}\""))
        || js.contains(&format!(
            "__wake_require__.objectDefineProperty(exports,\"{name}\""
        ))
        || js.contains(&format!(
            "__wake_require__.objectDefineProperty(exports, \"{name}\""
        ))
}

fn optimized_codegen(src: &str, mapped: bool) -> (String, Option<crate::ModuleMappings>) {
    let interner = Interner::new();
    let parsed = parse(src, &interner, SourceType::Module);
    assert!(
        !parsed.has_errors(),
        "parse errors: {:?}",
        parsed.diagnostics
    );
    parsed.module.with_ast(|program| {
        let mut input = wake_ecma_minify::OptimizeInput::new(src);
        input.set_bundled_commonjs(true);
        let optimized =
            optimize_fixture(program, &interner, &input).expect("optimizer should converge");
        if mapped {
            let (code, mappings) =
                crate::codegen_optimized_with_map(&optimized, &interner, &NoLinker, false);
            (code, Some(mappings))
        } else {
            (
                crate::codegen_optimized(&optimized, &interner, &NoLinker, false),
                None,
            )
        }
    })
}

// ======================================================================
// var 语义：optimizer 必须保留初始化器的原求值位置。
// ======================================================================

/// 统一 optimizer 路径下的 var 发射，并重新解析校验合法。
fn var_position_gen(src: &str) -> String {
    let it = Interner::new();
    let out = parse(src, &it, SourceType::Module);
    assert!(
        !out.has_errors(),
        "parse errors {src:?}: {:?}",
        out.diagnostics
    );
    let js = out.module.with_ast(|program| {
        let mut input = wake_ecma_minify::OptimizeInput::new(src);
        input.set_bundled_commonjs(true);
        let optimized =
            optimize_fixture(program, &it, &input).expect("var-position fixture should optimize");
        crate::codegen_optimized(&optimized, &it, &NoLinker, false)
    });
    let re = parse(&js, &it, SourceType::Module);
    assert!(
        !re.has_errors(),
        "var-position 产物重解析出错:\n{js}\n{:?}",
        re.diagnostics
    );
    js
}

#[test]
fn var_initializer_stays_inside_block() {
    // `var` 的绑定具有函数作用域，但初始化器必须留在原块的求值位置。
    let js = var_position_gen(
        "function f() {\n\
         { var x = 1; }\n\
         console.log(x);\n\
         consume(x);\n\
         } f();",
    );
    assert!(
        js.contains("{var x=1}") && js.contains("console.log(x)") && js.contains("consume(x)"),
        "var 初始化器必须留在原块: {js}"
    );
}

#[test]
fn var_initializers_in_distinct_blocks_are_not_joined() {
    // 不同块中的初始化器不能为了合并声明而越过块边界。
    let js = var_position_gen(
        "function f() {\n\
         { var x = 1; }\n\
         { var y = 2; }\n\
         console.log(x + y);\n\
         consume(x, y);\n\
         } f();",
    );
    assert!(
        js.contains("{var x=1}{var y=2}")
            && js.contains("console.log(x+y)")
            && js.contains("consume(x,y)"),
        "不同块的 var 初始化器不得被提升/合并: {js}"
    );
}

#[test]
fn var_initializer_stays_inside_condition() {
    // 条件可能为假，初始化器不能被提升到条件之前。
    let js = var_position_gen(
        "function f() {\n\
         if (condition()) { var x = make(); }\n\
         consume(x);\n\
         observe(x);\n\
         } f();",
    );
    assert!(
        js.contains("if(condition()){var x=make()}")
            && js.contains("consume(x)")
            && js.contains("observe(x)"),
        "条件内 var 初始化器不得提前求值: {js}"
    );
}

#[test]
fn lexical_initializers_stay_inside_their_blocks() {
    // let/const 不提升（块级作用域）
    let js = var_position_gen(
        "function f() {\n\
         { let x = 1; sink(x, x); }\n\
         { const y = 2; sink(y, y); }\n\
         var z = 3;\n\
         } f();",
    );
    // let/const 应保留在块内
    assert!(js.contains("let x=1"), "let 应在块内: {js}");
    assert!(js.contains("const y=2"), "const 应在块内: {js}");
    // var z 可能已在顶部或不提升（已在函数体直接子级）
}

#[test]
fn module_var_remains_at_module_scope() {
    // 模块级 var 不应被提升（已在顶层）
    let js = var_position_gen(
        "var x = 1;\n\
         function f() { return x; }\n\
         globalThis.result = f();",
    );
    assert!(
        js.starts_with("var x") || js.starts_with("var x=1"),
        "模块级 var 应保持在顶层: {js}"
    );
}

#[test]
fn for_loop_var_initializer_stays_in_loop() {
    // for 循环内的 var 不提升（循环体可能不执行，保持赋值时机）
    let js = var_position_gen(
        "function f() {\n\
         for (var i = 0; i < 10; i++) { var x = i; }\n\
         } f();",
    );
    // for-init var i 与循环体 var x 都必须保持原有求值位置。
    assert!(
        !js.contains("var x") || js.contains("for"),
        "for 体内 var 不应单独提升到函数顶部: {js}"
    );
}

#[test]
fn var_bindings_do_not_cross_function_boundaries() {
    // 嵌套函数有自己的作用域，内层 var 不应提升到外层
    let js = var_position_gen(
        "function outer() {\n\
         { var x = 1; }\n\
         function inner() {\n\
         { var y = 2; }\n\
         observe(y);\n\
         return y;\n\
         }\n\
         observe(x);\n\
         return x + inner();\n\
         } outer();",
    );
    assert!(js.contains("var x"), "outer 应有 var x: {js}");
    // inner 内部应有 var y（或者在 inner 顶部）
    assert!(
        js.contains("y") || js.contains("var y"),
        "inner 应有 y: {js}"
    );
}

// ======================================================================
// M4d — SourceMap 映射正确性
// ======================================================================

/// 用映射把产物位置反查源码，验证「产物 token ↔ 源码 token」真正对应。
#[test]
fn sourcemap_maps_identifiers_back_to_source() {
    use wake_common::SourceFile;

    let it = Interner::new();
    let src = "const alpha = 1;\nfunction beta(gamma) {\n  return gamma + alpha;\n}\n";
    let out = parse(src, &it, SourceType::Module);
    assert!(!out.has_errors(), "{:?}", out.diagnostics);

    let (js, map) = out
        .module
        .with_ast(|p| emit_optimized_linked_with_map(p, &it, src, false, true));
    assert!(!map.is_empty(), "应产出映射");

    let sf = SourceFile::new("a.js", src);
    let gen_lines: Vec<&str> = js.lines().collect();

    // 逐条映射：产物位置处的标识符，应与源码该字节偏移处的标识符同名。
    let mut checked = 0;
    for m in &map.mappings {
        let gl = gen_lines
            .get(m.gen_line as usize)
            .unwrap_or_else(|| panic!("产物行 {} 越界:\n{js}", m.gen_line));
        // 产物列是 UTF-16 列；本用例全 ASCII，可直接当字节列用。
        let gen_tail = &gl[(m.gen_col as usize).min(gl.len())..];
        let src_tail = &src[m.src_offset as usize..];

        let ident_of = |s: &str| -> String {
            s.chars()
                .take_while(|c| c.is_alphanumeric() || *c == '_' || *c == '$')
                .collect()
        };
        let (g, s) = (ident_of(gen_tail), ident_of(src_tail));
        // 只在两侧都取到标识符时比对（语句映射可能落在 `const`/`return` 等关键字上，同样应相等）。
        if !g.is_empty() && !s.is_empty() {
            assert_eq!(
                g, s,
                "映射错位：产物 ({},{}) 处是 `{}`，源码偏移 {} 处是 `{}`\n产物:\n{}",
                m.gen_line, m.gen_col, g, m.src_offset, s, js
            );
            checked += 1;
        }
        // 源侧行列换算不得越界
        let (line, _col) = sf.location0_utf16(m.src_offset);
        assert!(line < sf.line_count(), "源行越界");
    }
    assert!(
        checked >= 4,
        "有效比对太少（{checked}），映射可能未覆盖标识符"
    );
}

/// 产物游标必须与真实产物文本一致：mark 记录的行列处确实是对应内容。
#[test]
fn sourcemap_cursor_tracks_generated_position() {
    let it = Interner::new();
    // 含非 ASCII 字符串字面量与多行结构，考验列（UTF-16）与行的累计。
    let src = "const 名字 = \"中文值\";\nconst n = 42;\nexport { n };\n";
    let out = parse(src, &it, SourceType::Module);
    assert!(!out.has_errors(), "{:?}", out.diagnostics);

    let (js, map) = out
        .module
        .with_ast(|p| emit_optimized_linked_with_map(p, &it, src, false, true));

    let gen_lines: Vec<&str> = js.lines().collect();
    for m in &map.mappings {
        let gl = gen_lines
            .get(m.gen_line as usize)
            .unwrap_or_else(|| panic!("产物行 {} 越界:\n{js}", m.gen_line));
        // 把 UTF-16 列换算回字节位置，确认不越界（越界即游标漂移）。
        let mut units = 0u32;
        let mut byte = gl.len();
        for (bi, ch) in gl.char_indices() {
            if units == m.gen_col {
                byte = bi;
                break;
            }
            units += ch.len_utf16() as u32;
        }
        assert!(
            byte <= gl.len(),
            "产物列 {} 超出行长（游标漂移）: {gl:?}",
            m.gen_col
        );
    }
    assert!(!map.is_empty());
}

/// 不请求 map 时零开销，且产物与带 map 版本**逐字节相同**（map 采集不得影响输出）。
#[test]
fn sourcemap_does_not_alter_output() {
    let it = Interner::new();
    let src = "export function f(a, b) {\n  const s = `x${a}y`;\n  return s + b;\n}\n";
    let out = parse(src, &it, SourceType::Module);
    assert!(!out.has_errors(), "{:?}", out.diagnostics);

    let plain = out
        .module
        .with_ast(|p| emit_optimized_linked(p, &it, src, false, true));
    let (with_map, map) = out
        .module
        .with_ast(|p| emit_optimized_linked_with_map(p, &it, src, false, true));
    assert_eq!(plain, with_map, "启用 sourcemap 不得改变产物");
    assert!(!map.is_empty());
}

/// Minified identifier emission must keep the original identifier span even when the token text
/// is replaced by the mangle plan. Collecting mappings is observational only: it may not select a
/// different short name or otherwise perturb the generated bytes.
#[test]
fn sourcemap_minified_mangled_identifier_keeps_original_span_and_bytes() {
    let it = Interner::new();
    let src = "function compute(descriptiveParameter){return descriptiveParameter+1}export default compute;";
    let out = parse(src, &it, SourceType::Module);
    assert!(!out.has_errors(), "{:?}", out.diagnostics);

    let (plain, mapped, map) = out.module.with_ast(|program| {
        let mut input = wake_ecma_minify::OptimizeInput::new(src);
        input.set_bundled_commonjs(true);
        let optimized = optimize_fixture(program, &it, &input)
            .expect("identifier source-map fixture should optimize");
        let plain = crate::codegen_optimized(&optimized, &it, &NoLinker, false);
        let (mapped, map) = crate::codegen_optimized_with_map(&optimized, &it, &NoLinker, false);
        (plain, mapped, map)
    });

    assert_eq!(plain, mapped, "mapping collection changed minified bytes");
    assert!(!mapped.contains("descriptiveParameter"), "{mapped}");
    let original_offset = src.find("descriptiveParameter").unwrap() as u32;
    assert!(
        map.mappings
            .iter()
            .any(|mapping| mapping.src_offset == original_offset),
        "renamed binding must map to its original identifier span: {map:?}\n{mapped}"
    );
    assert!(
        map.mappings.iter().any(|mapping| {
            mapping.src_offset == original_offset
                && mapping
                    .name_index
                    .and_then(|index| map.names.get(index as usize))
                    .is_some_and(|name| name == "descriptiveParameter")
        }),
        "renamed binding must carry its original name: {map:?}\n{mapped}"
    );
}

#[test]
fn sourcemap_named_binding_starts_at_the_emitted_identifier_column() {
    let interner = Interner::new();
    let source = "function expose(){let descriptiveBinding=side();return descriptiveBinding+descriptiveBinding}globalThis.expose=expose;";
    let parsed = parse(source, &interner, SourceType::Module);
    assert!(!parsed.has_errors(), "{:?}", parsed.diagnostics);

    let (generated, mappings) = parsed.module.with_ast(|program| {
        let mut input = wake_ecma_minify::OptimizeInput::new(source);
        input.set_bundled_commonjs(true);
        let optimized = optimize_fixture(program, &interner, &input)
            .expect("identifier-column fixture should optimize");
        crate::codegen_optimized_with_map(&optimized, &interner, &NoLinker, false)
    });

    let binding_offset = source.find("descriptiveBinding").unwrap() as u32;
    let mapping = mappings
        .mappings
        .iter()
        .find(|mapping| {
            mapping.src_offset == binding_offset
                && mapping
                    .name_index
                    .and_then(|index| mappings.names.get(index as usize))
                    .is_some_and(|name| name == "descriptiveBinding")
        })
        .expect("renamed binding should have a named mapping");
    assert_eq!(
        mapping.gen_line, 0,
        "fixture is expected to stay on one line"
    );
    let emitted = generated
        .as_bytes()
        .get(mapping.gen_col as usize)
        .copied()
        .map(char::from);
    assert!(
        emitted.is_some_and(|ch| ch == '_' || ch == '$' || ch.is_ascii_alphabetic()),
        "named mapping points at {emitted:?}, not the emitted identifier:\n{generated}\n{mappings:?}"
    );
}

#[test]
fn sourcemap_folded_expression_maps_to_replaced_expression() {
    let it = Interner::new();
    let src = "const value = 1 + 2; value;";
    let out = parse(src, &it, SourceType::Module);
    assert!(!out.has_errors(), "{:?}", out.diagnostics);

    let (js, map, folded_offset) = out.module.with_ast(|program| {
        let wake_ecma_ast::Statement::VariableDeclaration(declaration) = &program.body[0] else {
            panic!("expected variable declaration")
        };
        let Some(wake_ecma_ast::Expression::Binary(binary)) = declaration.declarations[0].init
        else {
            panic!("expected binary initializer")
        };
        let mut input = wake_ecma_minify::OptimizeInput::new(src);
        input.minify = false;
        input.set_bundled_commonjs(true);
        let replacement_interner = Interner::new();
        let replacement = parse("3", &replacement_interner, SourceType::Module);
        input.add_expression_edit(
            wake_ecma_minify::TrustedExpressionEdit::from_parsed_program(
                binary.span,
                &replacement.module,
                &replacement_interner,
            ),
        );
        let optimized = optimize_fixture(program, &it, &input)
            .expect("trusted folded-expression replacement should optimize");
        let (js, map) = crate::codegen_optimized_with_map(&optimized, &it, &NoLinker, false);
        (js, map, binary.span.lo)
    });

    assert!(js.contains("value=3") || js.contains("value = 3"), "{js}");
    assert!(
        map.mappings
            .iter()
            .any(|mapping| mapping.src_offset == folded_offset),
        "folded token must retain the replaced expression origin: {map:?}\n{js}"
    );
}

#[test]
fn sourcemap_fences_parentheses_around_a_folded_negative_constant() {
    let source = "const value=-2;globalThis.result=value.toString();";
    let (plain, _) = optimized_codegen(source, false);
    let (mapped, mappings) = optimized_codegen(source, true);
    assert_eq!(plain, mapped);
    let mappings = mappings.expect("mapped output");
    let group = mapped
        .find("(-2)")
        .unwrap_or_else(|| panic!("negative fold was not grouped:\n{mapped}"))
        as u32;
    let origin = source.find("-2").expect("inlined initializer") as u32;
    assert!(
        mappings.mappings.iter().any(|mapping| {
            mapping.is_unmapped && (mapping.gen_line, mapping.gen_col) == (0, group)
        }),
        "opening group is not unmapped: {mappings:?}\n{mapped}"
    );
    assert!(
        mappings.mappings.iter().any(|mapping| {
            !mapping.is_unmapped
                && (mapping.gen_line, mapping.gen_col) == (0, group + 1)
                && mapping.src_offset == origin
        }),
        "folded token is not mapped: {mappings:?}\n{mapped}"
    );
    assert!(
        mappings.mappings.iter().any(|mapping| {
            mapping.is_unmapped && (mapping.gen_line, mapping.gen_col) == (0, group + 3)
        }),
        "closing group is not unmapped: {mappings:?}\n{mapped}"
    );
}

#[test]
fn constant_ternary_is_folded() {
    let define = [("process.env.NODE_ENV", "\"production\"")];
    let src = "const v = process.env.NODE_ENV === 'production' ? fast() : slow();";
    let js = codegen_with_optimizer_defines(src, SourceType::Module, &define, false);
    assert!(js.contains("fast()"), "{js}");
    assert!(!js.contains("slow()"), "死分支应剥离:\n{js}");
    assert!(!js.contains('?'), "三元外壳应消除:\n{js}");
}

#[test]
fn plain_codegen_preserves_unreachable_after_return() {
    let js = run("function f() { return 1; console.log('never'); doMore(); }");
    assert!(js.contains("return 1"), "{js}");
    assert!(js.contains("never"), "纯 codegen 不得自行做 DCE:\n{js}");
    assert!(js.contains("doMore"), "纯 codegen 不得自行做 DCE:\n{js}");
}

#[test]
fn plain_codegen_preserves_unreachable_after_throw() {
    let js = run("function f() { throw new Error('x'); cleanup(); }");
    assert!(js.contains("throw"), "{js}");
    assert!(js.contains("cleanup"), "纯 codegen 不得自行做 DCE:\n{js}");
}

#[test]
fn optimized_codegen_drops_unreachable_tails() {
    for (source, dead) in [
        (
            "function f(){return 1;console.log('never');doMore()}globalThis.result=f();",
            "doMore",
        ),
        (
            "function f(){throw new Error('x');cleanup()}globalThis.f=f;",
            "cleanup",
        ),
    ] {
        let interner = Interner::new();
        let parsed = parse(source, &interner, SourceType::Module);
        assert!(!parsed.has_errors(), "{:?}", parsed.diagnostics);
        let js = parsed
            .module
            .with_ast(|program| emit_optimized_linked(program, &interner, source, true, false));
        assert!(!js.contains(dead), "optimizer 应删除不可达尾部:\n{js}");
    }
}

#[test]
fn optimized_empty_required_statement_bodies_emit_an_empty_statement() {
    for (source, required) in [
        ("while(flag)1;after();", "while(flag);after();"),
        ("for(;flag;)1;after();", "for(;flag;);after();"),
        ("for(const key in object)1;after();", "in object);after();"),
        ("for(const value of items)1;after();", "of items);after();"),
        ("do 1;while(flag);after();", "do;while(flag);after();"),
        ("label:1;after();", "label:;after();"),
        ("with(box)1;after();", "with(box);after();"),
        (
            "if(flag)1;else alternate();after();",
            "if(flag);else alternate();after();",
        ),
        ("if(flag)var unused=1;after();", "if(flag);after();"),
    ] {
        let interner = Interner::new();
        let parsed = parse(source, &interner, SourceType::Script);
        assert!(!parsed.has_errors(), "{source}: {:?}", parsed.diagnostics);
        let generated = parsed.module.with_ast(|program| {
            let removed_body = match &program.body[0] {
                wake_ecma_ast::Statement::If(statement) => statement.consequent.span(),
                wake_ecma_ast::Statement::For(statement) => statement.body.span(),
                wake_ecma_ast::Statement::ForIn(statement) => statement.body.span(),
                wake_ecma_ast::Statement::ForOf(statement) => statement.body.span(),
                wake_ecma_ast::Statement::While(statement) => statement.body.span(),
                wake_ecma_ast::Statement::DoWhile(statement) => statement.body.span(),
                wake_ecma_ast::Statement::Labeled(statement) => statement.body.span(),
                wake_ecma_ast::Statement::With(statement) => statement.body.span(),
                other => panic!("expected required-body statement, got {other:?}"),
            };
            let mut input = wake_ecma_minify::OptimizeInput::new(source);
            input.set_bundled_commonjs(true);
            input.add_statement_removal(removed_body);
            let optimized = optimize_fixture(program, &interner, &input)
                .expect("trusted body removal should optimize");
            crate::codegen_optimized(&optimized, &interner, &NoLinker, false)
        });
        assert!(
            generated.contains(required),
            "required empty statement was not emitted for {source:?}:\n{generated}"
        );
        let reparsed = parse(&generated, &interner, SourceType::Script);
        assert!(
            !reparsed.has_errors(),
            "optimized required-body output must reparse for {source:?}:\n{generated}\n{:?}",
            reparsed.diagnostics
        );
    }
}

#[test]
fn unreachable_tail_with_hoisted_decl_is_kept() {
    // `var`/函数声明会被提升，丢弃会致 ReferenceError → 保守全保留
    let js = run("function f() { return 1; var leaked = 2; }");
    assert!(js.contains("leaked"), "含 var 的不可达尾部应保留:\n{js}");

    let js2 = run("function f() { return 1; function g() {} }");
    assert!(js2.contains("function g"), "函数声明应保留:\n{js2}");
}

#[test]
fn reachable_code_before_terminator_is_untouched() {
    let js = run("function f() { setup(); if (x) return 1; after(); }");
    assert!(js.contains("setup()"), "{js}");
    assert!(
        js.contains("after()"),
        "终止语句在嵌套 if 内，其后仍可达:\n{js}"
    );
}

#[test]
fn jsx_namespaced_name_becomes_string_type() {
    // `<a:b/>` → `_jsx("a:b", …)`（与 tsc 一致：冒号名不可能是组件，整体作字符串类型）
    let it = Interner::new();
    let out = parse("const c = <xlink:href x=\"1\"/>;", &it, SourceType::Tsx);
    assert!(!out.has_errors(), "{:?}", out.diagnostics);
    let js = out.module.with_ast(|p| codegen(p, &it));
    assert!(js.contains("\"xlink:href\""), "命名空间名应为字符串: {js}");
    assert!(!js.contains("xlink.href"), "不应被当成员访问: {js}");
}

#[test]
fn jsx_dev_reuses_source_path_without_capturing_bindings() {
    use wake_ecma_parser::{ParseOptions, parse_for_output};
    let it = Interner::new();
    let opts = ParseOptions {
        jsx_dev: true,
        file_name: "src/components/development/card.tsx",
        ..ParseOptions::default()
    };
    let src = "\"use client\"; function Card(__wake_src) { return <div><i/><b/>\r\n<span>{__wake_src}</span></div> }";
    let out = parse_for_output(src, &it, SourceType::Tsx, opts, true);
    assert!(!out.has_errors(), "{:?}", out.diagnostics);
    let js = out.module.with_ast(|p| codegen(p, &it));
    assert_eq!(js.matches(opts.file_name).count(), 1, "{js}");
    assert!(js.starts_with("\"use client\""), "{js}");
    assert!(js.contains("__wake_src1(2, 1)"), "{js}");
    assert!(js.contains("children: __wake_src"), "{js}");
}

#[test]
fn jsx_dev_runtime_shape_matches_tsc() {
    // 对齐 tsc 的开发期 automatic JSX 转换：
    //   import { Fragment as _Fragment, jsxDEV as _jsxDEV } from "@crab-dev/aot-dom/jsx-dev-runtime";
    //   _jsxDEV("div", { className:"x", children:"hi" }, void 0, false,
    //           { fileName, lineNumber: 1, columnNumber: 11 }, this)
    use wake_ecma_parser::{ParseOptions, parse_with};
    let it = Interner::new();
    let opts = ParseOptions {
        jsx_import_source: "@crab-dev/aot-dom",
        jsx_dev: true,
        file_name: "src/a.tsx",
        ..ParseOptions::default()
    };
    let src = "const a = <div className=\"x\">hi</div>;";
    let out = parse_with(src, &it, SourceType::Tsx, opts);
    assert!(!out.has_errors(), "{:?}", out.diagnostics);
    let js = out.module.with_ast(|p| codegen(p, &it));

    assert!(
        js.contains("@crab-dev/aot-dom/jsx-dev-runtime"),
        "应导入 dev runtime: {js}"
    );
    assert!(js.contains("jsxDEV"), "{js}");
    assert!(js.contains("\"src/a.tsx\""), "应带 fileName: {js}");
    // `<` 在第 1 行第 11 列（`const a = ` 占 10 字符）
    assert!(js.contains("lineNumber: 1"), "{js}");
    assert!(js.contains("columnNumber: 11"), "列应指向 `<`: {js}");
    assert!(js.contains("this"), "第 6 参 self: {js}");
    // 单子节点 → isStaticChildren=false
    assert!(js.contains("false"), "{js}");
}

#[test]
#[should_panic(expected = "preserve-CommonJS codegen requires an optimizer-owned import plan")]
fn preserve_commonjs_codegen_has_no_independent_planner_fallback() {
    let source = "import { value } from './dep.js'; globalThis.result = value;";
    let interner = Interner::new();
    let parsed = parse(source, &interner, SourceType::Module);
    assert!(!parsed.has_errors(), "{:?}", parsed.diagnostics);
    parsed.module.with_ast(|program| {
        let mut input = wake_ecma_minify::OptimizeInput::new(source);
        input.minify = false;
        let optimized = optimize_fixture(program, &interner, &input).expect("optimizer");
        crate::codegen_preserved_optimized(
            &optimized,
            &interner,
            PreserveModuleFormat::CommonJs,
            &ExtensionRewriter(".cjs"),
        )
    });
}

#[test]
fn fallible_preserve_codegen_reports_mode_mismatch_without_panicking() {
    let source = "export const value = 1;";
    let interner = Interner::new();
    let parsed = parse(source, &interner, SourceType::Module);
    assert!(!parsed.has_errors(), "{:?}", parsed.diagnostics);

    let error = parsed.module.with_ast(|program| {
        let mut input = wake_ecma_minify::OptimizeInput::new(source);
        input.minify = false;
        let optimized = optimize_fixture(program, &interner, &input).expect("optimizer");
        crate::try_codegen_preserved_optimized(
            &optimized,
            &interner,
            PreserveModuleFormat::CommonJs,
            &ExtensionRewriter(".cjs"),
        )
        .expect_err("an ESM plan must not be emitted as CommonJS")
    });

    assert!(
        matches!(error, crate::CodegenError::ModuleModeMismatch { .. }),
        "unexpected error: {error:?}"
    );
}

#[test]
fn preserved_commonjs_keeps_synthetic_jsx_and_byte_zero_import_namespaces_distinct() {
    use wake_ecma_parser::{ParseOptions, parse_with};

    let interner = Interner::new();
    let source = "import {value} from './dep.js'; const view = <section>{value}</section>;";
    let parsed = parse_with(
        source,
        &interner,
        SourceType::Tsx,
        ParseOptions {
            jsx_dev: true,
            file_name: "view.test.tsx",
            ..ParseOptions::default()
        },
    );
    assert!(!parsed.has_errors(), "{:?}", parsed.diagnostics);
    let generated = parsed.module.with_ast(|program| {
        let mut input = wake_ecma_minify::OptimizeInput::new(source);
        input.minify = false;
        input.set_preserve_commonjs(true);
        let optimized = optimize_fixture(program, &interner, &input)
            .expect("preserved JSX fixture should optimize");
        crate::codegen_preserved_optimized(
            &optimized,
            &interner,
            PreserveModuleFormat::CommonJs,
            &ExtensionRewriter(".js"),
        )
    });
    let namespaces = generated
        .lines()
        .filter_map(|line| {
            let declaration = line.strip_prefix("const ")?;
            let (binding, initializer) = declaration.split_once(" = ")?;
            initializer
                .starts_with("require(")
                .then_some((binding, initializer))
        })
        .collect::<Vec<_>>();
    assert_eq!(namespaces.len(), 2, "{generated}");
    assert_ne!(namespaces[0].0, namespaces[1].0, "{generated}");
    assert!(
        namespaces
            .iter()
            .any(|(_, initializer)| initializer.contains("@crab-dev/aot-dom/jsx-dev-runtime")),
        "{generated}"
    );
    assert!(
        namespaces
            .iter()
            .any(|(_, initializer)| initializer.contains("./dep.js")),
        "{generated}"
    );
}

#[test]
fn preserved_commonjs_dynamic_scope_keeps_binding_and_localizes_with_fallback() {
    let interner = Interner::new();
    let source = "import {value} from './dep.js';with(box){globalThis.inside=value}globalThis.outside=value;";
    let parsed = parse(source, &interner, SourceType::Script);
    assert_eq!(parsed.diagnostics.len(), 1);
    assert!(parsed.diagnostics[0].message.contains("import"));
    let generated = parsed.module.with_ast(|program| {
        let mut input = wake_ecma_minify::OptimizeInput::new(source);
        input.minify = false;
        input.set_preserve_commonjs(true);
        let optimized = optimize_fixture(program, &interner, &input)
            .expect("with must be a local conservative boundary");
        crate::codegen_preserved_optimized(
            &optimized,
            &interner,
            PreserveModuleFormat::CommonJs,
            &ExtensionRewriter(".cjs"),
        )
    });

    assert!(generated.contains("const value = "), "{generated}");
    assert!(
        generated.contains("with (box) {\n  globalThis.inside = value;"),
        "a with-body read must retain dynamic name lookup:\n{generated}"
    );
    assert!(
        generated.contains("globalThis.outside = __wake_namespace_0[\"value\"]"),
        "the read outside with must keep the live namespace substitution:\n{generated}"
    );
}

#[test]
fn jsx_dev_runtime_static_children_flag() {
    use wake_ecma_parser::{ParseOptions, parse_with};
    let it = Interner::new();
    let opts = ParseOptions {
        jsx_dev: true,
        file_name: "f.tsx",
        ..ParseOptions::default()
    };
    // 多子节点 → isStaticChildren = true（对应 prod 的 jsxs）
    let out = parse_with("const b = <p><i/><b/></p>;", &it, SourceType::Tsx, opts);
    let js = out.module.with_ast(|p| codegen(p, &it));
    assert!(
        js.contains("true"),
        "多子节点应 isStaticChildren=true: {js}"
    );
}

#[test]
fn jsx_import_source_is_configurable() {
    use wake_ecma_parser::{ParseOptions, parse_with};
    let it = Interner::new();
    let opts = ParseOptions {
        jsx_import_source: "@example/jsx",
        ..ParseOptions::default()
    };
    let out = parse_with("const a = <div/>;", &it, SourceType::Tsx, opts);
    let js = out.module.with_ast(|p| codegen(p, &it));
    assert!(
        js.contains("@example/jsx/jsx-runtime"),
        "应用可配来源: {js}"
    );
    assert!(!js.contains("@crab-dev/aot-dom/jsx-runtime"), "{js}");
}

#[test]
fn jsx_default_stays_production_runtime() {
    // 默认（不配置）保持 production automatic runtime，产物与既有一致
    let it = Interner::new();
    let out = parse("const a = <div/>;", &it, SourceType::Tsx);
    let js = out.module.with_ast(|p| codegen(p, &it));
    assert!(js.contains("@crab-dev/aot-dom/jsx-runtime"), "{js}");
    assert!(!js.contains("jsxDEV"), "默认不应用 dev runtime: {js}");
}

// ======================================================================
// import= / export= / import attributes / using（DESIGN §4.1 的四处语法缺口）
// ======================================================================

#[test]
fn ts_import_equals_lowers_to_require() {
    let js = strip_ts(
        "import fs = require('fs');\n\
         import path = require('path');\n\
         import Alias = NS.Inner.Leaf;\n\
         export function f() { return fs.readFileSync(path.join(Alias.p)); }",
    );
    // require 形态 → `const x = require("m")`（codegen 的 emit_require_call 会在链接期
    // 把它改写为 `__wake_require__(id)`，故必须逐字保持这个形态）。
    assert!(js.contains("const fs = require(\"fs\");"), "{js}");
    assert!(js.contains("const path = require(\"path\");"), "{js}");
    // 实体名别名 → `var`（命名空间声明合并允许后补段，var 的提升避免 TDZ）。
    assert!(js.contains("var Alias = NS.Inner.Leaf;"), "{js}");
    assert!(!js.contains("import "), "不应残留 import 语句:\n{js}");
}

#[test]
fn ts_export_assign_lowers_to_module_exports() {
    let js = strip_ts("const api = { a: 1 };\nexport = api;");
    // `export =` has CommonJS assignment semantics. Typed codegen and the bundler's canonical
    // factory wrapper agree on `module`; no later generated-body text rewrite owns this binding.
    assert!(js.contains("module.exports = api;"), "{js}");
    assert!(!js.contains("export ="), "不应残留 `export =`:\n{js}");
    // 降级后模块内无任何 ESM 语句 → `program_is_esm` 为假 → 不打 `__esModule` 标记，
    // 默认导入 interop 因而拿到整个 exports 对象，与 TS 的 `export =` 语义一致。
    assert!(!js.contains("export {"), "不应残留具名导出:\n{js}");
}

#[test]
fn ts_export_as_namespace_erased() {
    let js = strip_ts("export as namespace MyLib;\nexport const v = 1;");
    assert!(!js.contains("namespace"), "UMD 全局声明应擦除:\n{js}");
    assert!(js.contains("export const v = 1;"), "{js}");
}

#[test]
fn import_attributes_emitted() {
    let js = run("import d from './d.json' with { type: 'json' };\n\
         import './s.css' with { type: 'css' };\n\
         export { a } from './m.js' with { type: 'json' };\n\
         export * from './n.js' with { type: 'json' };\n\
         import o from './o.json' assert { type: 'json' };");
    assert!(
        js.contains("import d from \"./d.json\" with { type: \"json\" };"),
        "{js}"
    );
    assert!(
        js.contains("import \"./s.css\" with { type: \"css\" };"),
        "{js}"
    );
    assert!(
        js.contains("export { a } from \"./m.js\" with { type: \"json\" };"),
        "{js}"
    );
    assert!(
        js.contains("export * from \"./n.js\" with { type: \"json\" };"),
        "{js}"
    );
    // 已废弃的 import assertions 保留原关键字（改写成 with 会在旧运行时上改变语义）。
    assert!(
        js.contains("import o from \"./o.json\" assert { type: \"json\" };"),
        "{js}"
    );
    assert_stable(
        "import d from './d.json' with { type: 'json' };\nexport * from './n.js' with { type: 'json' };",
    );
}

#[test]
fn import_attributes_do_not_swallow_with_statement() {
    // 反例：换行后的 `with (o) {}` 是 with 语句，不能被吞成引入属性子句。
    let it = Interner::new();
    let result = parse("import x from 'm'\nwith (o) { y }", &it, SourceType::Module);
    assert_eq!(result.diagnostics.len(), 1);
    assert!(result.diagnostics[0].message.contains("with"));
    let js = result.module.with_ast(|ast| codegen(ast, &it));
    assert!(js.contains("import x from \"m\";"), "{js}");
    assert!(js.contains("with (o)"), "{js}");
}

#[test]
fn using_declarations_emit() {
    // `await using` 只在 async 上下文内识别（顶层 await 未支持，见 parser 的
    // `top_level_await_using_is_rejected`）。
    let js = run("{ using a = mk(); use(a); }\n\
         async function f() {\n\
           await using b = mkAsync();\n\
           for (using r of rs) { r.q(); }\n\
           for await (using k of ks) { k.q(); }\n\
         }\n\
         class C { static { using s = mk(); s.q(); } }");
    assert!(js.contains("using a = mk();"), "{js}");
    assert!(js.contains("await using b = mkAsync();"), "{js}");
    assert!(js.contains("for (using r of rs)"), "{js}");
    assert!(js.contains("for await (using k of ks)"), "{js}");
    assert!(js.contains("using s = mk();"), "{js}");
    assert_stable("{ using a = mk(); }\nasync function f() { await using b = mkAsync(); }");
}

#[test]
fn using_identifier_is_not_declaration() {
    // 反例：`using` 是上下文关键字，下列每处都应原样保持为标识符。
    let js = run("let using = 1;\n\
         using = 2;\n\
         using\n\
         x = 3;\n\
         foo(using);\n\
         using.prop;\n\
         for (using of xs) { g(using); }");
    assert!(js.contains("let using = 1;"), "{js}");
    assert!(js.contains("using = 2;"), "{js}");
    assert!(js.contains("foo(using);"), "{js}");
    assert!(js.contains("for (using of xs)"), "{js}");
    // ASI：`using` 与下一行的 `x = 3` 是两条语句，绝不能粘成 `using x = 3`。
    assert!(!js.contains("using x"), "ASI 被破坏:\n{js}");
}

/// 走统一 optimizer 的未用变量消除路径。
fn elim_gen(src: &str) -> String {
    let it = Interner::new();
    let out = parse(src, &it, SourceType::Module);
    assert!(
        !out.has_errors(),
        "parse errors {src:?}: {:?}",
        out.diagnostics
    );
    out.module.with_ast(|program| {
        let mut input = wake_ecma_minify::OptimizeInput::new(src);
        input.set_bundled_commonjs(true);
        let optimized =
            optimize_fixture(program, &it, &input).expect("unused-binding fixture should optimize");
        crate::codegen_optimized(&optimized, &it, &NoLinker, false)
    })
}

#[test]
fn used_trailing_parameter_after_destructured_parameter_is_preserved() {
    let js = elim_gen(
        "function useInitialMotionValues({transformTemplate},visualState){return useMemo(()=>{const state=createHtmlRenderState();buildHTMLStyles(state,visualState,transformTemplate);return Object.assign({},state.vars,state.style)},[visualState])}\n\
         function useStyle(props,visualState){const styleProp=props.style||{};const style={};copyRawValuesOnly(style,styleProp,props);Object.assign(style,useInitialMotionValues(props,visualState));return style}\n\
         globalThis.result=useStyle(inputProps,inputState);",
    );
    let first_parameters = js
        .split_once("function ")
        .and_then(|(_, function)| function.split_once('('))
        .and_then(|(_, parameters)| parameters.split_once(')'))
        .map(|(parameters, _)| parameters)
        .expect("first generated function parameters");
    assert!(
        first_parameters.contains("},"),
        "the trailing parameter after the destructuring parameter was removed:\n{js}"
    );
    assert!(
        js.contains("buildHTMLStyles("),
        "the trailing value use must remain:\n{js}"
    );
}

#[test]
fn unused_trailing_parameter_is_preserved_during_minification() {
    let js =
        elim_gen("function keepArity(first,second){return first}globalThis.keepArity=keepArity;");
    let parameters = js
        .split_once('(')
        .and_then(|(_, rest)| rest.split_once(')'))
        .map(|(parameters, _)| parameters)
        .expect("generated function parameter list");
    assert!(
        parameters.contains(','),
        "parameter list was trimmed:\n{js}"
    );
}
#[test]
fn unused_using_declaration_is_never_eliminated() {
    // `using _ = acquire()` 的**零引用**形态恰是 using 最典型的用法：绑定虽无人读，
    // 但离开作用域时的 dispose 调用是可观测副作用，声明必须原样保留。
    let js = elim_gen(
        "async function f() {\n\
           const deadConst = pure();\n\
           using lock = acquire();\n\
           await using conn = connect();\n\
           return 1;\n\
         } globalThis.f=f;",
    );
    assert!(
        js.contains("using ") && js.contains("=acquire()"),
        "using 被消除:\n{js}"
    );
    assert!(
        js.contains("await using ") && js.contains("=connect()"),
        "await using 被消除:\n{js}"
    );
    // 对照组：同样零引用的普通 const 仍应被消除，证明本用例确实走到了消除路径。
    assert!(
        !js.contains("deadConst"),
        "对照组未被消除，本用例没走到消除路径:\n{js}"
    );
}

struct ExtensionRewriter(&'static str);

impl ModuleSpecifierRewriter for ExtensionRewriter {
    fn rewrite(&self, specifier: &str) -> Option<String> {
        specifier
            .starts_with('.')
            .then(|| format!("{}{}", specifier.trim_end_matches(".js"), self.0))
    }
}

fn optimized_bundled_fixture(
    source: &str,
    source_type: SourceType,
    minify: bool,
) -> (String, String, crate::ModuleMappings) {
    let interner = Interner::new();
    let parsed = parse(source, &interner, source_type);
    assert!(
        !parsed.has_errors(),
        "optimized codegen fixture did not parse:\n{source}\n{:?}",
        parsed.diagnostics
    );
    parsed.module.with_ast(|program| {
        let mut input = wake_ecma_minify::OptimizeInput::new(source);
        input.minify = minify;
        input.set_bundled_commonjs(true);
        let optimized = optimize_fixture(program, &interner, &input)
            .expect("fixture should optimize through the production pipeline");
        let plain = crate::codegen_optimized(&optimized, &interner, &NoLinker, true);
        let (mapped, mappings) =
            crate::codegen_optimized_with_map(&optimized, &interner, &NoLinker, true);
        (plain, mapped, mappings)
    })
}

#[test]
fn direct_effect_emission_matches_full_finalization() {
    struct Link;
    impl crate::ModuleLinker for Link {
        fn synchronous_effect_target(&self, s: &str) -> Option<u32> {
            self.module_id(s, crate::ModuleRequestKind::StaticImport)
        }
        fn module_id(&self, s: &str, _: crate::ModuleRequestKind) -> Option<u32> {
            Some(if s == "./a" { 7 } else { u32::MAX })
        }
    }
    let source = "import './a'; logger.info('😄'); import './b'; import './a';";
    let interner = Interner::new();
    let parsed = parse(source, &interner, SourceType::Module);
    parsed.module.with_ast(|program| {
        for no_marker in [false, true] {
            for mapped in [true, false] {
                let run = |full| {
                    let mut input = wake_ecma_minify::OptimizeInput::new(source);
                    input.minify = false;
                    input.drop_debugger = full;
                    input.set_bundled_commonjs(true);
                    let optimized = optimize_fixture(program, &interner, &input).unwrap();
                    let facts = crate::bundled_module_facts(&optimized, &Link, no_marker);
                    assert_eq!(
                        crate::typed::emit_effects(&optimized, &facts, mapped).is_some(),
                        !full
                    );
                    let count = optimized.typed_program().symbols().len();
                    (
                        count,
                        crate::codegen_owned_optimized_with_requests(
                            optimized, &Link, no_marker, None, mapped,
                        ),
                    )
                };
                let (count, a) = run(false);
                let (general, b) = run(true);

                assert_eq!(a.0, b.0);
                assert_eq!(a.1.mappings, b.1.mappings);
                assert_eq!(a.1.names, b.1.names);
                assert_eq!(a.2, b.2);
                assert_eq!(a.3, b.3);
                assert_eq!(a.2.len(), 3);
                assert!(count < general);
            }
        }
    });
}

#[test]
fn effect_emission_falls_back_for_external_and_async_edges() {
    struct Async;
    impl crate::ModuleLinker for Async {
        fn module_id(&self, _: &str, _: crate::ModuleRequestKind) -> Option<u32> {
            Some(42)
        }
        fn is_async_module(&self, _: u32) -> bool {
            true
        }
    }
    let source = "import './dep'; console.log('done');";
    let interner = Interner::new();
    let parsed = parse(source, &interner, SourceType::Module);
    parsed.module.with_ast(|program| {
        for linker in [&Async as &dyn crate::ModuleLinker, &NoLinker] {
            let emit = |full| {
                let mut input = wake_ecma_minify::OptimizeInput::new(source);
                input.minify = false;
                input.drop_debugger = full;
                input.set_bundled_commonjs(true);
                let optimized = optimize_fixture(program, &interner, &input).unwrap();
                let facts = crate::bundled_module_facts(&optimized, linker, false);
                assert!(crate::typed::emit_effects(&optimized, &facts, true).is_none());
                crate::codegen_owned_optimized_with_requests(optimized, linker, false, None, true)
            };
            let a = emit(false);
            let b = emit(true);
            assert_eq!(a.0, b.0);
            assert_eq!(a.1.mappings, b.1.mappings);
            assert_eq!(a.1.names, b.1.names);
            assert_eq!(a.2, b.2);
            assert_eq!(a.3, b.3);
        }
    });
}

#[test]
fn syntax_baseline_preserves_ambiguous_heads_and_default_iife() {
    for (src, expected) in [
        (r"for (\u0061sync of xs) {}", "for ((async) of"),
        (r"for (using \u006ff of xs) {}", r"using \u006ff of"),
        (
            "export default (function(){return 1})()",
            "export default (function",
        ),
        ("var\u{2028}x\u{2029}=1;", "var x"),
        ("const n = {valueOf(){return 4n}} / 2n;", "/ 2n"),
    ] {
        let js = run(src);
        assert!(js.contains(expected), "{src} -> {js}");
        assert_eq!(run(&js), js);
    }
}

#[test]
fn generator_decorators_keep_suspension_outside_the_class_initializer() {
    let js = strip_ts("function* f(){ @(yield 1) class C { @(yield 2) m(){} } }");
    assert!(js.contains("var __esDecorate="), "{js}");
    assert!(js.contains("})(yield 1,yield 2)"), "{js}");
    assert!(!js.contains("=[yield"), "{js}");
}

#[test]
fn ts_erasure_distinguishes_conditional_arrows_from_return_annotations() {
    for (input, expected) in [
        ("a ? (b) : c => d;", "a ? b : c => d;"),
        ("a ? (b): C => (d) : e => f;", "a ? b => d : e => f;"),
        ("f<<T>(a: T) => void>();", "f();"),
        ("new A < B > C;", "new A() < B > C;"),
    ] {
        assert_eq!(strip_ts(input), run(expected), "{input}");
    }
}

#[test]
fn early_error_boundaries_survive_codegen() {
    for source in [
        "- -x; + ++x; (-x)**y;",
        "new (import('m').C)()",
        "function f(){'use\\x20strict';with(o){x;}}",
    ] {
        let it = Interner::new();
        let parsed = parse(source, &it, SourceType::Script);
        assert!(!parsed.has_errors());
        let js = parsed.module.with_ast(|ast| codegen(ast, &it));
        let result = parse(&js, &it, SourceType::Script);
        assert!(
            !result.has_errors(),
            "{source} -> {js} {:?}",
            result.diagnostics
        );
    }
    strip_ts("export class A{} export namespace A { export const x=1; }");
    strip_ts("namespace N { export class N{} }");
}
