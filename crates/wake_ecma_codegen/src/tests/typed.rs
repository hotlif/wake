use super::*;

fn typed_codegen_fixture(
    source: &str,
    source_type: SourceType,
    minify: bool,
) -> (String, String, crate::ModuleMappings) {
    let interner = Interner::new();
    let parsed = parse(source, &interner, source_type);
    assert!(
        !parsed.has_errors(),
        "typed codegen fixture did not parse:\n{source}\n{:?}",
        parsed.diagnostics
    );
    parsed.module.with_ast(|program| {
        let typed = wake_ecma_minify::codegen_bridge::TypedProgram::lower(program, &interner, None)
            .expect("fixture should lower to typed IR");
        let plain = crate::codegen_typed(&typed, minify);
        let (mapped, mappings) = crate::codegen_typed_with_map(&typed, minify);
        (plain, mapped, mappings)
    })
}

#[test]
fn typed_ir_codegen_preserves_template_raw_boundaries() {
    for template in [
        r#"`word${value}`"#,
        r#"`0${value}`"#,
        r#"`_${value}`"#,
        r#"`$${value}`"#,
        r#"`+${value}`"#,
        r#"`-${value}`"#,
        r#"`/${value}`"#,
        r#"` ${value}`"#,
        r#"`${value}`"#,
        r#"`中${value}`"#,
        r#"`\n${value}`"#,
        r#"`x${value}y${value}z`"#,
        r#"`x${`y${value}`}z`"#,
        r#"inspect`x\n${value}y${value}`"#,
    ] {
        let source = format!("sink({template});");
        for minify in [false, true] {
            let (plain, mapped, _) = typed_codegen_fixture(&source, SourceType::Script, minify);
            assert_eq!(plain, mapped, "mapping changed template bytes: {template}");
            assert!(
                plain.contains(template),
                "template raw text changed (minify={minify}): {template}\n{plain}"
            );
        }
    }
}

#[test]
fn arrow_object_prefix_stays_an_expression_across_emitters() {
    for source in [
        "sink(() => ({system:b(), light:b(), dark:b()})[props.theme]);",
        "sink(() => ({get:factory}).get().value || fallback);",
        "sink(() => ({ready:check()}).ready ? yes : no);",
        "sink(() => ({value:initial()}).value++);",
    ] {
        let production = optimized_bundled_fixture(source, SourceType::Script, true);
        let readable = typed_codegen_fixture(source, SourceType::Script, false);
        let compact = typed_codegen_fixture(source, SourceType::Script, true);
        for (plain, mapped, _) in [&production, &readable, &compact] {
            assert_eq!(plain, mapped, "mapping changed bytes for {source}");
        }
        for js in [&production.0, &readable.0, &compact.0, &run(source)] {
            let parsed = parse(js, &Interner::new(), SourceType::Script);
            assert!(
                !parsed.has_errors(),
                "arrow expression failed to reparse: {js}\n{:?}",
                parsed.diagnostics
            );
        }
    }
}

#[test]
fn typed_ir_codegen_groups_problematic_expression_statement_prefixes() {
    for source in [
        "(function(value){return value})(1);",
        "({value:1}).value;",
        "(class {}).name;",
        "(function(){}).name;",
    ] {
        for minify in [false, true] {
            let (plain, mapped, _) = typed_codegen_fixture(source, SourceType::Script, minify);
            assert_eq!(plain, mapped, "mapping changed bytes for {source:?}");
            assert!(
                plain.starts_with('('),
                "statement-leading expression became declaration syntax: {plain}"
            );
            let reparsed = parse(&plain, &Interner::new(), SourceType::Script);
            assert!(
                !reparsed.has_errors(),
                "typed expression statement did not reparse: {plain}\n{:?}",
                reparsed.diagnostics
            );
        }
    }
}

#[test]
fn typed_ir_codegen_reparses_owned_js_ts_jsx_and_tsx_syntax() {
    let fixtures = [
        (
            SourceType::Module,
            concat!(
                "import main, { item as renamed } from './dep.js' with { type: \"json\" };\n",
                "export { renamed as item }; export * as ns from './other.js';\n",
                "const obj = { value: 1, method(x) { return x ?? this.value; }, ...main };\n",
                "class Box extends Base { #secret = 1; static value = 2; get size() { return this.#secret; } static { this.ready = true; } }\n",
                "async function run(values) { outer: for await (const value of values) { if (value?.ok) continue outer; try { await value.work?.(); } catch ({message}) { throw message; } finally { debugger; } } return import('./lazy.js', { with: { type: 'json' } }); }\n",
                "export default (flag => flag ? obj.method(1) : new Box().size)(true);"
            ),
        ),
        (
            SourceType::TypeScript,
            concat!(
                "interface Shape { value: number } type Choice = string | number;\n",
                "const read = <T extends Shape>(value: T): number => value.value;\n",
                "const current = ({ value: 1 } as Shape) satisfies Shape;\n",
                "export const answer: Choice = read(current!);"
            ),
        ),
        (
            SourceType::Jsx,
            "const view = <section data-kind=\"card\"><span>{value}</span>{...children}</section>; export { view };",
        ),
        (
            SourceType::Tsx,
            "type Props = { title: string }; const View = ({ title }: Props) => <main><h1>{title}</h1></main>; export default View;",
        ),
    ];

    for minify in [false, true] {
        for (source_type, source) in fixtures {
            let (plain, mapped, mappings) = typed_codegen_fixture(source, source_type, minify);
            assert_eq!(
                plain, mapped,
                "mapping changed typed output for {source_type:?}"
            );
            assert!(
                !parse(&plain, &Interner::new(), SourceType::Module).has_errors(),
                "typed output did not reparse for {source_type:?}:\n{plain}"
            );
            assert!(!mappings.is_empty(), "typed mapped output had no mappings");
        }
    }
}

#[test]
fn typed_ir_codegen_maps_original_names_and_generated_punctuation() {
    let source = "const descriptiveName = 1; export default descriptiveName + 2;";
    let (plain, mapped, mappings) = typed_codegen_fixture(source, SourceType::Module, true);
    assert_eq!(plain, mapped);
    assert!(mappings.names.iter().any(|name| name == "descriptiveName"));
    let original_offset = source.find("descriptiveName").unwrap() as u32;
    assert!(mappings.mappings.iter().any(|mapping| {
        !mapping.is_unmapped
            && mapping.src_offset == original_offset
            && mapping
                .name_index
                .and_then(|index| mappings.names.get(index as usize))
                .is_some_and(|name| name == "descriptiveName")
    }));
    assert!(
        mappings.mappings.iter().any(|mapping| mapping.is_unmapped),
        "generated punctuation must create source-map fences: {mappings:?}\n{mapped}"
    );
}

#[test]
fn typed_ir_codegen_reparses_operator_pattern_and_statement_matrix() {
    let fixtures = [
        concat!(
            "let a=1,b=2,c=3,obj={a:1},arr=[1,2],fn=x=>x;\n",
            "a+=b;a-=b;a*=b;a/=b;a%=b;a**=b;a<<=b;a>>=b;a>>>=b;a&=b;a|=b;a^=b;a&&=b;a||=b;a??=b;\n",
            "const binary=[a+b,a-b,a*b,a/b,a%b,a**b,a&b,a|b,a^b,a<<b,a>>b,a>>>b,a==b,a!=b,a===b,a!==b,a<b,a>b,a<=b,a>=b,'a' in obj,obj instanceof Object];\n",
            "const logical=[a&&b,a||b,a??b,(a&&b)??c]; const unary=[-a,+a,!a,~a,typeof a,void a,delete obj.a];\n",
            "a++;--b; const calls=[fn?.(a),new Date(),obj?.a,obj?.[a],(a,b,c),fn`x${a}y`,[...arr],{...obj},/a+/gi,1n,`v${a}`];\n",
            "const holes=[,,]; const [,,third]=holes; const {a:renamed=1,...rest}=obj; ({a}=obj);\n",
            "outer:{if(a){break outer}else{debugger}} for(let i=0;i<2;i++){} for(const key in obj){} for(const value of arr){} while(a){break} do{a--}while(a);\n",
            "switch(a){case 1:continueLabel:while(false){continue continueLabel}break;default:throw new Error('x')}\n",
            "try{fn()}catch({message}){console.log(message)}finally{fn()}\n",
            "function* gen(){yield 1;yield* arr} async function asyncFn(){return await import('./lazy.js')}"
        ),
        concat!(
            "class Full extends Base { #private=1; static field=2; accessor value=3; constructor(){} get size(){return this.#private} set size(v){this.#private=v} async *items(){yield this.#private} ['computed'](){} static{this.ready=true} }\n",
            "const expression = class Named { method(){} }; const callable = function named(value){return value}; const arrow = value => ({value});"
        ),
        "using resource = open(); await using asyncResource = openAsync(); export { resource, asyncResource };",
    ];

    for source in fixtures {
        for minify in [false, true] {
            let (plain, mapped, _) = typed_codegen_fixture(source, SourceType::Module, minify);
            assert_eq!(plain, mapped);
            let reparsed = parse(&plain, &Interner::new(), SourceType::Module);
            assert!(
                !reparsed.has_errors(),
                "typed syntax matrix did not reparse:\n{plain}\n{:?}",
                reparsed.diagnostics
            );
        }
    }
}

#[test]
fn typed_ir_codegen_preserves_elisions_precedence_and_helper_directives() {
    let source = concat!(
        "'use strict';",
        "const holes=[,,];const [,,third]=holes;",
        "const power=(-a)**b;const mixed=(a&&b)??c;",
        "for((a in object,c);;){break}",
        "const made=new (factory())();",
        "const boolText=true.toString();",
        "({value}=source);"
    );
    for minify in [false, true] {
        let (plain, mapped, _) = typed_codegen_fixture(source, SourceType::Module, minify);
        assert_eq!(plain, mapped);
        assert!(
            plain.replace(' ', "").contains("[,,]"),
            "trailing elision was lost: {plain}"
        );
        assert!(
            !parse(&plain, &Interner::new(), SourceType::Module).has_errors(),
            "precedence fixture did not reparse:\n{plain}"
        );
    }

    let interner = Interner::new();
    let module = directive_helper_program(&interner);
    let (plain, mapped) = module.with_ast(|program| {
        let mut input = wake_ecma_minify::OptimizeInput::new(DIRECTIVE_HELPER_SOURCE);
        input.minify = true;
        input.set_bundled_commonjs(true);
        let optimized = optimize_fixture(program, &interner, &input)
            .expect("helper fixture should optimize through the production pipeline");
        let plain = crate::codegen_optimized(&optimized, &interner, &NoLinker, true);
        let (mapped, _) = crate::codegen_optimized_with_map(&optimized, &interner, &NoLinker, true);
        (plain, mapped)
    });
    assert_eq!(plain, mapped);
    let strict = plain.find("\"use strict\"").expect("strict directive");
    let helper_names = emitted_top_level_function_names(&plain);
    assert_eq!(
        helper_names.len(),
        3,
        "expected all runtime helpers: {plain}"
    );
    let helper = plain
        .find(&format!("function {}", helper_names[0]))
        .expect("spread helper definition");
    assert!(
        strict < helper,
        "helper broke the directive prologue: {plain}"
    );
    assert!(
        !parse(&plain, &Interner::new(), SourceType::Script).has_errors(),
        "typed helper output did not reparse"
    );
}

#[test]
fn typed_runtime_helpers_match_legacy_runtime_and_mapping_is_inert() {
    let interner = Interner::new();
    let module = directive_helper_program(&interner);
    let legacy = module.with_ast(|program| codegen(program, &interner));
    let (typed, mapped, mappings) = module.with_ast(|program| {
        let mut input = wake_ecma_minify::OptimizeInput::new(DIRECTIVE_HELPER_SOURCE);
        input.minify = true;
        input.set_bundled_commonjs(true);
        let optimized = optimize_fixture(program, &interner, &input)
            .expect("helper fixture should optimize through the production pipeline");
        let plain = crate::codegen_optimized(&optimized, &interner, &NoLinker, true);
        let (mapped, mappings) =
            crate::codegen_optimized_with_map(&optimized, &interner, &NoLinker, true);
        (plain, mapped, mappings)
    });
    assert_eq!(
        typed, mapped,
        "source maps must not change the JS token walk"
    );
    assert!(
        !parse(&typed, &Interner::new(), SourceType::Script).has_errors(),
        "materialized helper output must reparse:\n{typed}"
    );
    let expected_source_offsets = [
        "'wake-prologue'",
        "'use strict'",
        "keep",
        "__wake_iter",
        "__wake_object",
        "__wake_for_of",
        "boot",
    ]
    .into_iter()
    .map(|token| DIRECTIVE_HELPER_SOURCE.find(token).expect("fixture token") as u32)
    .chain(std::iter::once(0))
    .collect::<std::collections::BTreeSet<_>>();
    assert_eq!(
        mappings
            .mappings
            .iter()
            .map(|mapping| mapping.src_offset)
            .collect::<std::collections::BTreeSet<_>>(),
        expected_source_offsets,
        "synthetic helper syntax must stay unmapped: {mappings:?}"
    );

    let helper_names = emitted_top_level_function_names(&typed);
    assert_eq!(
        helper_names.len(),
        3,
        "expected spread, object-spread, and for-of helper declarations: {typed}"
    );
    let iter_name = &helper_names[0];
    let object_name = &helper_names[1];
    let for_of_name = &helper_names[2];
    let checks = r#"
function keep() {}
function boot() {}
function probe() {
  var spreadClosed = 0, spreadIterable = {};
  spreadIterable[Symbol.iterator] = function() {
    var index = 0;
    return {
      next: function() { return index < 3 ? { done: false, value: ++index } : { done: true }; },
      return: function() { spreadClosed++; return {}; }
    };
  };
  var limited = __ITER__(spreadIterable, 2);
  var unicode = __ITER__("😀x", 2);
  var spreadNull = false;
  try { __ITER__(null); } catch (error) { spreadNull = error instanceof TypeError; }

  var symbol = Symbol("visible"), hidden = Symbol("hidden"), source = { a: 1 };
  source[symbol] = 2;
  Object.defineProperty(source, hidden, { value: 3, enumerable: false });
  var copied = __OBJECT__({}, null, source);
  var previous = {};
  Object.defineProperty(previous, "pair", { get: function() { return 7; }, configurable: true });
  var accessor = {};
  Object.defineProperty(accessor, "pair", { set: function(value) {}, enumerable: true, configurable: true });
  __OBJECT__.define(previous, accessor);
  var merged = Object.getOwnPropertyDescriptor(previous, "pair");
  var prototype = { marker: 9 }, child = __OBJECT__.proto({}, prototype);
  var rest = __OBJECT__.rest(source, ["a", symbol]);

  var forClosed = 0, forIterable = {};
  forIterable[Symbol.iterator] = function() {
    return {
      next: function() { return { done: false, value: 11 }; },
      return: function() { forClosed++; return {}; }
    };
  };
  var state = __FOR_OF__(forIterable);
  var lazy = forClosed === 0;
  state.s();
  var advanced = state.n() === false && state.v === 11;
  state.f();

  return JSON.stringify({
    limited: limited,
    unicode: unicode,
    spreadClosed: spreadClosed,
    spreadNull: spreadNull,
    copied: [copied.a, copied[symbol], Object.prototype.hasOwnProperty.call(copied, hidden)],
    descriptor: [typeof merged.get, typeof merged.set, merged.enumerable],
    prototype: Object.getPrototypeOf(child) === prototype,
    rest: [Object.keys(rest).length, Object.getOwnPropertySymbols(rest).length],
    forOf: [lazy, advanced, forClosed]
  });
}

process.stdout.write(probe());
"#;
    let typed_checks = checks
        .replace("__ITER__", iter_name)
        .replace("__OBJECT__", object_name)
        .replace("__FOR_OF__", for_of_name);
    let legacy_checks = checks
        .replace("__ITER__", "__wake_iter")
        .replace("__OBJECT__", "__wake_object")
        .replace("__FOR_OF__", "__wake_for_of");

    let node_available = std::process::Command::new("node")
        .arg("--version")
        .output()
        .is_ok_and(|output| output.status.success());
    if !node_available {
        return;
    }
    let execute = |helper: &str, checks: &str| {
        // The fixture calls `boot()` after the helper declarations. Hoisted function syntax in
        // the probe tail provides that binding before execution reaches the call.
        let output = std::process::Command::new("node")
            .arg("-e")
            .arg(format!("{helper}\n{checks}"))
            .output()
            .expect("run helper differential");
        assert!(
            output.status.success(),
            "helper runtime failed:\n{}\n{helper}",
            String::from_utf8_lossy(&output.stderr)
        );
        output.stdout
    };
    let legacy_result = execute(&legacy, &legacy_checks);
    let typed_result = execute(&typed, &typed_checks);
    assert_eq!(
        typed_result, legacy_result,
        "typed helper behavior diverged from the previous implementation"
    );
}

#[test]
fn typed_decorator_lowering_reparses_maps_and_matches_legacy_runtime() {
    let source = concat!(
        "'use strict';\n",
        "let events=[];\n",
        "function dec(value,context){\n",
        " events.push('decorate:'+context.kind+':'+context.name);\n",
        " context.addInitializer(function(){events.push('extra:'+context.name)});\n",
        " if(context.kind==='field')return function(initial){return initial+10};\n",
        " if(context.kind==='method')return function(arg){events.push('call:'+context.name);return value.call(this,arg)+1};\n",
        " if(context.kind==='getter')return function(){return value.call(this)+2};\n",
        " if(context.kind==='setter')return function(arg){return value.call(this,arg*2)};\n",
        "}\n",
        "function classDec(value,context){events.push('decorate:'+context.kind+':'+context.name);context.addInitializer(function(){events.push('extra:class')});return class extends value{static replacement=7}}\n",
        "@classDec class Example{\n",
        " @dec field=1;\n",
        " @dec static staticField=2;\n",
        " @dec method(arg){return this.field+arg}\n",
        " @dec get current(){return this.field}\n",
        " @dec set next(arg){this.field=arg}\n",
        "}\n",
        "let instance=new Example;instance.next=3;globalThis.decoratorResult=[events,instance.method(4),instance.current,Example.staticField,Example.replacement];"
    );
    let interner = Interner::new();
    let parsed = parse(source, &interner, SourceType::TypeScript);
    assert!(!parsed.has_errors(), "{:?}", parsed.diagnostics);
    let legacy = parsed
        .module
        .with_ast(|program| codegen(program, &interner));
    let (typed, mapped, mappings) = optimized_bundled_fixture(source, SourceType::TypeScript, true);

    assert_eq!(
        typed, mapped,
        "source maps changed the decorator token walk"
    );
    assert!(
        !typed.contains('@'),
        "supported decorator syntax survived production lowering: {typed}"
    );
    assert!(
        typed.find("use strict").expect("directive")
            < typed
                .find("Function expected")
                .expect("materialized decorator helper"),
        "decorator helpers broke the directive prologue: {typed}"
    );
    let reparsed = parse(&typed, &Interner::new(), SourceType::Module);
    assert!(
        !reparsed.has_errors(),
        "materialized decorator output did not reparse:\n{typed}\n{:?}",
        reparsed.diagnostics
    );
    for source_offset in [
        source.find("class Example").expect("class definition") as u32,
        source.find("@classDec").expect("class decorator") as u32 + 1,
        source.find("@dec field").expect("field decorator") as u32 + 1,
    ] {
        assert!(
            mappings
                .mappings
                .iter()
                .any(|mapping| !mapping.is_unmapped && mapping.src_offset == source_offset),
            "source decorator/definition offset {source_offset} was not mapped: {mappings:?}\n{typed}"
        );
    }
    assert!(
        mappings.mappings.iter().any(|mapping| mapping.is_unmapped),
        "synthetic helper/wrapper punctuation must be fenced from source mappings"
    );

    let run = |javascript: &str| {
        let script = format!(
            "{javascript};process.stdout.write(JSON.stringify(globalThis.decoratorResult));"
        );
        let output = std::process::Command::new("node")
            .arg("-e")
            .arg(script)
            .output()
            .expect("run decorator output with Node");
        assert!(
            output.status.success(),
            "decorator output failed in Node:\n{javascript}\n{}",
            String::from_utf8_lossy(&output.stderr)
        );
        output.stdout
    };
    assert_eq!(
        run(&typed),
        run(&legacy),
        "typed and legacy decorator runtimes differ"
    );
}

#[test]
fn typed_decorator_lowering_is_per_class_and_never_preserves_decorator_syntax() {
    let source = concat!(
        "function dec(value){return value}\n",
        "class Lowered{@dec field=1}\n",
        "class Preserved{@dec accessor value=2}\n"
    );
    let interner = Interner::new();
    let parsed = parse(source, &interner, SourceType::TypeScript);
    assert!(!parsed.has_errors(), "{:?}", parsed.diagnostics);
    let (plain, mapped, _) = optimized_bundled_fixture(source, SourceType::TypeScript, true);
    assert_eq!(plain, mapped);
    assert!(
        !plain.contains("@dec"),
        "decorator syntax survived: {plain}"
    );
    let reparsed = parse(&plain, &Interner::new(), SourceType::Module);
    assert!(
        !reparsed.has_errors(),
        "fully lowered output did not reparse:\n{plain}\n{:?}",
        reparsed.diagnostics
    );
}

#[test]
fn typed_decorator_lowering_handles_private_fields_and_all_class_contexts() {
    let runtime_source = concat!(
        "let contexts=[];function dec(value,context){contexts.push([context.name,context.private,context.static]);return initial=>initial+1}\n",
        "class PrivateFields{@dec #value=1;@dec static #staticValue=2;read(){return this.#value}static read(){return this.#staticValue}}\n",
        "globalThis.privateDecoratorResult=[new PrivateFields().read(),PrivateFields.read(),contexts];"
    );
    let interner = Interner::new();
    let parsed = parse(runtime_source, &interner, SourceType::TypeScript);
    assert!(!parsed.has_errors(), "{:?}", parsed.diagnostics);
    let (runtime, mapped, _) =
        optimized_bundled_fixture(runtime_source, SourceType::TypeScript, true);
    assert_eq!(runtime, mapped);
    assert!(
        !runtime.contains('@'),
        "private decorators survived: {runtime}"
    );
    assert!(
        !parse(&runtime, &Interner::new(), SourceType::Module).has_errors(),
        "private decorator output did not reparse: {runtime}"
    );
    let output = std::process::Command::new("node")
        .arg("-e")
        .arg(format!(
            "{runtime};process.stdout.write(JSON.stringify(globalThis.privateDecoratorResult));"
        ))
        .output()
        .expect("run private-field decorators");
    assert!(
        output.status.success(),
        "private-field output failed:\n{runtime}\n{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(
        output.stdout,
        br##"[2,3,[["#staticValue",true,true],["#value",true,false]]]"##
    );

    let contexts_source = concat!(
        "let classNames=[];function dec(value,context){if(context.kind==='class')classNames.push(context.name);return value}\n",
        "@dec class Named{}\n",
        "const Expression=class Inner{@dec item=1};\n",
        "globalThis.classDecoratorNames=classNames;\n",
        "@dec export default class {@dec item=2};"
    );
    let interner = Interner::new();
    let parsed = parse(contexts_source, &interner, SourceType::TypeScript);
    assert!(!parsed.has_errors(), "{:?}", parsed.diagnostics);
    let (output, mapped, _) =
        optimized_bundled_fixture(contexts_source, SourceType::TypeScript, true);
    assert_eq!(output, mapped);
    assert!(
        !output.contains('@'),
        "class decorator syntax survived: {output}"
    );
    let reparsed = parse(&output, &Interner::new(), SourceType::Module);
    assert!(
        !reparsed.has_errors(),
        "class expression/default export output did not reparse:\n{output}\n{:?}",
        reparsed.diagnostics
    );
    let runtime = std::process::Command::new("node")
        .arg("-e")
        .arg(format!(
            "var exports={{}},__wake_require__={{objectDefineProperty:Object.defineProperty}};{output};process.stdout.write(JSON.stringify(globalThis.classDecoratorNames));"
        ))
        .output()
        .expect("run named and anonymous class decorator contexts");
    assert!(
        runtime.status.success(),
        "class decorator context output failed:\n{output}\n{}",
        String::from_utf8_lossy(&runtime.stderr)
    );
    assert_eq!(runtime.stdout, br#"["Named",null]"#);
}

#[test]
fn typed_decorator_lowering_executes_private_methods_accessors_and_auto_accessors() {
    let source = concat!(
        "let methodAccess,getterAccess,accessorAccess,getterReads=0,inputFacts=[];",
        "function canConstruct(value){try{Reflect.construct(function(){},[],value);return true}catch{return false}}",
        "function dec(value,context){",
        "if(context.kind==='method'){inputFacts.push(value.name,canConstruct(value));methodAccess=context.access;return function(v){return value.call(this,v)+10}}",
        "if(context.kind==='getter'){inputFacts.push(value.name,canConstruct(value));getterAccess=context.access;return function(){getterReads++;return value.call(this)+1}};",
        "if(context.kind==='setter'){inputFacts.push(value.name,canConstruct(value));return function(v){return value.call(this,v*2)}};",
        "if(context.kind==='accessor'){inputFacts.push(value.get.name,canConstruct(value.get),value.set.name,canConstruct(value.set));accessorAccess=context.access;return {get(){getterReads++;return value.get.call(this)+1},set(v){value.set.call(this,v*2)},init(v){return v+3}}};",
        "return value}\n",
        "class PrivateElements{#back=1;\n@dec #method(v){return this.#back+v}\n",
        "@dec get #read(){return this.#back}\n@dec set #write(v){this.#back=v}\n",
        "@dec accessor #auto=2;\nmethodValue(){return this.#method}\n",
        "run(){this.#write=3;this.#auto=4;return [this.#method(5),this.#read,this.#auto]}}",
        "let instance=new PrivateElements,result=instance.run(),reads=getterReads;",
        "globalThis.privateElementDecoratorResult=[result,methodAccess.get(instance)===instance.methodValue(),",
        "getterAccess.has(instance),accessorAccess.has(instance),!getterAccess.has({}),!accessorAccess.has({}),getterReads===reads,inputFacts];"
    );
    let interner = Interner::new();
    let parsed = parse(source, &interner, SourceType::TypeScript);
    assert!(!parsed.has_errors(), "{:?}", parsed.diagnostics);
    let (output, mapped, _) = optimized_bundled_fixture(source, SourceType::TypeScript, true);
    assert_eq!(output, mapped);
    assert!(
        !output.contains('@'),
        "private decorators survived: {output}"
    );
    let reparsed = parse(&output, &Interner::new(), SourceType::Module);
    assert!(
        !reparsed.has_errors(),
        "private decorator output did not reparse:\n{output}\n{:?}",
        reparsed.diagnostics
    );
    let runtime = std::process::Command::new("node")
        .arg("-e")
        .arg(format!(
            "{output};process.stdout.write(JSON.stringify(globalThis.privateElementDecoratorResult));"
        ))
        .output()
        .expect("run private method/accessor decorators");
    assert!(
        runtime.status.success(),
        "private decorator output failed:\n{output}\n{}",
        String::from_utf8_lossy(&runtime.stderr)
    );
    assert_eq!(
        runtime.stdout,
        br##"[[21,7,9],true,true,true,true,true,true,["#method",false,"get #read",false,"set #write",false,"get #auto",false,"set #auto",false]]"##
    );
}

#[test]
fn typed_decorator_lowering_preserves_decorator_and_computed_key_evaluation_order() {
    let source = concat!(
        "let String=()=>{throw Error('shadowed String called')},events=[];function make(label){events.push('decorator-expression:'+label);",
        "return function(value,context){events.push('apply:'+context.name+':'+typeof context.name);return initial=>initial+1}}",
        "function key(label){events.push('key:'+label);return {toString(){events.push('coerce:'+label);return label}}}",
        "class C{@make('computed') [key('decorated')]=1;[key('plain')]=2}",
        "let instance=new C;globalThis.computedDecoratorResult=[events,[instance.decorated,instance.plain]];"
    );
    let interner = Interner::new();
    let parsed = parse(source, &interner, SourceType::TypeScript);
    assert!(!parsed.has_errors(), "{:?}", parsed.diagnostics);
    let (output, mapped, _) = optimized_bundled_fixture(source, SourceType::TypeScript, true);
    assert_eq!(output, mapped);
    let reparsed = parse(&output, &Interner::new(), SourceType::Module);
    assert!(
        !reparsed.has_errors(),
        "computed decorator output did not reparse:\n{output}\n{:?}",
        reparsed.diagnostics
    );
    let runtime = std::process::Command::new("node")
        .arg("-e")
        .arg(format!(
            "{output};process.stdout.write(JSON.stringify(globalThis.computedDecoratorResult));"
        ))
        .output()
        .expect("run computed decorators");
    assert!(
        runtime.status.success(),
        "computed decorator output failed:\n{output}\n{}",
        String::from_utf8_lossy(&runtime.stderr)
    );
    assert_eq!(
        runtime.stdout,
        br#"[["decorator-expression:computed","key:decorated","coerce:decorated","key:plain","coerce:plain","apply:decorated:string"],[2,2]]"#
    );
}

#[test]
fn typed_decorator_lowering_orders_initializers_across_plain_runtime_elements() {
    let source = concat!(
        "let events=[];function dec(value,context){events.push('decorate:'+context.name);",
        "context.addInitializer(function(){events.push('extra:'+context.name)});",
        "if(context.kind==='field')return function(initial){events.push('init:'+context.name);return initial};return value}",
        "class Base{}class C extends Base{",
        "@dec method(){}plain=(events.push('plain'),1);",
        "@dec field=(events.push('field-value'),2);later=(events.push('later'),3);",
        "static plainStatic=(events.push('static-plain'),1);",
        "@dec static decoratedStatic=(events.push('static-value'),2);",
        "static{events.push('static-block')}accessor automatic=(events.push('plain-accessor'),4);",
        "constructor(){super();events.push('body')}}new C;",
        "let privateFieldAccess;function capture(value,context){privateFieldAccess=context.access;return initial=>initial}",
        "function check(value,context){context.addInitializer(function(){events.push('private-before:'+privateFieldAccess.has(this))});return value}",
        "class P{@check method(){}@capture #field=1}new P;globalThis.decoratorInitializerOrder=events;"
    );
    let (output, mapped, _) = optimized_bundled_fixture(source, SourceType::TypeScript, true);
    assert_eq!(output, mapped);
    assert!(
        !output.contains('@') && !output.contains("accessor automatic"),
        "decorator/auto-accessor syntax survived:\n{output}"
    );
    let reparsed = parse(&output, &Interner::new(), SourceType::Module);
    assert!(
        !reparsed.has_errors(),
        "initializer-order output did not reparse:\n{output}\n{:?}",
        reparsed.diagnostics
    );
    let runtime = std::process::Command::new("node")
        .arg("-e")
        .arg(format!(
            "{output};process.stdout.write(JSON.stringify(globalThis.decoratorInitializerOrder));"
        ))
        .output()
        .expect("run decorator initializer ordering fixture");
    assert!(
        runtime.status.success(),
        "decorator initializer output failed:\n{output}\n{}",
        String::from_utf8_lossy(&runtime.stderr)
    );
    assert_eq!(
        runtime.stdout,
        br#"["decorate:method","decorate:decoratedStatic","decorate:field","static-plain","static-value","init:decoratedStatic","extra:decoratedStatic","static-block","extra:method","plain","field-value","init:field","extra:field","later","plain-accessor","body","private-before:false"]"#
    );
}

#[test]
fn typed_ir_codegen_expands_renamed_shorthand_and_maps_the_original_name() {
    use wake_ecma_minify::codegen_bridge::{IrNodeData, NameRole, TypedProgram};

    let source = concat!(
        "function make(descriptiveName){return {descriptiveName};}",
        "function read({descriptiveName}){return descriptiveName;}"
    );
    let interner = Interner::new();
    let parsed = parse(source, &interner, SourceType::Module);
    assert!(!parsed.has_errors(), "{:?}", parsed.diagnostics);
    let (plain, mapped, mappings) = parsed.module.with_ast(|program| {
        let mut typed = TypedProgram::lower(program, &interner, None).expect("typed lowering");
        let rename = typed
            .nodes()
            .iter()
            .filter_map(|node| {
                let IrNodeData::Name { name } = node.data() else {
                    return None;
                };
                let record = typed.name(*name)?;
                (record.original() == "descriptiveName"
                    && matches!(
                        record.role(),
                        NameRole::Binding | NameRole::Reference | NameRole::AssignmentTarget
                    ))
                .then_some(*name)
            })
            .collect::<Vec<_>>();
        for name in rename {
            typed
                .set_emitted_name(name, "a")
                .expect("rename occurrence");
        }
        let plain = crate::codegen_typed(&typed, true);
        let (mapped, mappings) = crate::codegen_typed_with_map(&typed, true);
        (plain, mapped, mappings)
    });
    assert_eq!(plain, mapped);
    assert!(
        plain.matches("descriptiveName:a").count() >= 2,
        "renamed shorthand was not expanded: {plain}"
    );
    assert!(mappings.names.iter().any(|name| name == "descriptiveName"));
    let colon =
        plain.find("descriptiveName:a").expect("expanded shorthand") + "descriptiveName".len();
    let prefix = &plain[..colon];
    let colon_line = prefix.bytes().filter(|byte| *byte == b'\n').count() as u32;
    let colon_col = prefix
        .rsplit_once('\n')
        .map_or(prefix, |(_, tail)| tail)
        .encode_utf16()
        .count() as u32;
    assert!(mappings.mappings.iter().any(|mapping| {
        mapping.is_unmapped && (mapping.gen_line, mapping.gen_col) == (colon_line, colon_col)
    }));
    assert!(
        !parse(&plain, &Interner::new(), SourceType::Module).has_errors(),
        "renamed shorthand output did not reparse: {plain}"
    );
}

#[test]
fn typed_ir_codegen_maps_derived_module_names_to_their_anchor() {
    let source = "import value from './dep.js'; export { value };";
    let (_, generated, mappings) = typed_codegen_fixture(source, SourceType::Module, true);
    let specifier = generated.find("'./dep.js'").unwrap_or_else(|| {
        generated
            .find("\"./dep.js\"")
            .expect("generated module specifier")
    });
    let prefix = &generated[..specifier];
    let line = prefix.bytes().filter(|byte| *byte == b'\n').count() as u32;
    let column = prefix
        .rsplit_once('\n')
        .map_or(prefix, |(_, tail)| tail)
        .encode_utf16()
        .count() as u32;
    let active = mappings
        .mappings
        .iter()
        .rfind(|mapping| {
            (mapping.gen_line < line) || (mapping.gen_line == line && mapping.gen_col <= column)
        })
        .expect("mapping active at module specifier");
    assert!(!active.is_unmapped && active.src_offset == 0, "{active:?}");
}

#[test]
fn typed_ir_codegen_does_not_turn_parenthesized_strings_into_directives() {
    let source = "(\"use strict\"); function receiver(){ return this; }";
    for minify in [false, true] {
        let (plain, mapped, _) = typed_codegen_fixture(source, SourceType::Script, minify);
        assert_eq!(plain, mapped);
        assert!(
            plain.contains("(\"use strict\")") || plain.contains("('use strict')"),
            "parenthesized string lost its non-directive provenance: {plain}"
        );
        let reparsed = parse(&plain, &Interner::new(), SourceType::Script);
        assert!(
            !reparsed.has_errors(),
            "{:?}\n{plain}",
            reparsed.diagnostics
        );
        reparsed.module.with_ast(|program| {
            assert!(
                !program.strict,
                "parenthesized string became a strict-mode directive: {plain}"
            );
        });
    }
}

#[test]
fn typed_ir_codegen_maps_trusted_synthetic_tokens_but_fences_optimizer_syntax() {
    use wake_common::Span;
    use wake_ecma_minify::codegen_bridge::{
        IrNodeData, IrOrigin, SyntheticOriginKind, TypedProgram,
    };

    let source = "const trusted = 1, optimized = 2;";
    let interner = Interner::new();
    let parsed = parse(source, &interner, SourceType::Module);
    assert!(!parsed.has_errors(), "{:?}", parsed.diagnostics);
    let (generated, mappings) = parsed.module.with_ast(|program| {
        let mut typed = TypedProgram::lower(program, &interner, None).expect("typed lowering");
        let numbers = typed
            .nodes()
            .iter()
            .filter_map(|node| {
                matches!(node.data(), IrNodeData::NumberLiteral { .. }).then_some(node.id())
            })
            .collect::<Vec<_>>();
        assert_eq!(numbers.len(), 2);
        typed
            .set_origin(
                numbers[0],
                IrOrigin::Synthetic {
                    anchor: Some(Span::new(
                        source.find('1').expect("trusted literal") as u32,
                        source.find('1').expect("trusted literal") as u32 + 1,
                    )),
                    kind: SyntheticOriginKind::TrustedEdit,
                },
            )
            .expect("trusted origin");
        typed
            .set_origin(
                numbers[1],
                IrOrigin::Synthetic {
                    anchor: Some(Span::new(
                        source.find('2').expect("optimizer literal") as u32,
                        source.find('2').expect("optimizer literal") as u32 + 1,
                    )),
                    kind: SyntheticOriginKind::Optimization,
                },
            )
            .expect("optimizer origin");
        crate::codegen_typed_with_map(&typed, true)
    });

    let active_mapping = |byte_offset: usize| {
        let prefix = &generated[..byte_offset];
        let line = prefix.bytes().filter(|byte| *byte == b'\n').count() as u32;
        let column = prefix
            .rsplit_once('\n')
            .map_or(prefix, |(_, tail)| tail)
            .encode_utf16()
            .count() as u32;
        mappings
            .mappings
            .iter()
            .rfind(|mapping| {
                mapping.gen_line < line || (mapping.gen_line == line && mapping.gen_col <= column)
            })
            .copied()
            .expect("active mapping")
    };
    let trusted = generated.find("=1").expect("trusted output") + 1;
    let optimized = generated.find("=2").expect("optimizer output") + 1;
    let trusted_mapping = active_mapping(trusted);
    assert!(
        !trusted_mapping.is_unmapped
            && trusted_mapping.src_offset == source.find('1').unwrap() as u32,
        "{trusted_mapping:?}\n{generated}"
    );
    assert!(
        active_mapping(optimized).is_unmapped,
        "optimizer-created token must stay unmapped: {mappings:?}\n{generated}"
    );
}

#[test]
fn preserved_optimized_mapping_uses_optimizer_state_and_keeps_identical_bytes() {
    let source = "globalThis.compute=function(descriptiveParameter){return process.env.NODE_ENV==='production'?descriptiveParameter:0}";
    let interner = Interner::new();
    let parsed = parse(source, &interner, SourceType::Module);
    assert!(!parsed.has_errors(), "{:?}", parsed.diagnostics);

    let (plain, mapped, mappings) = parsed.module.with_ast(|program| {
        let mut input = wake_ecma_minify::OptimizeInput::new(source);
        input.minify = true;
        input.set_preserve_commonjs(true);
        input
            .defines
            .push(wake_ecma_minify::ValidatedDefine::primitive(
                "process.env.NODE_ENV",
                wake_ecma_minify::ConstVal::Str("production".into()),
            ));
        let optimized = optimize_fixture(program, &interner, &input).expect("optimizer");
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

    assert_eq!(plain, mapped, "mapping collection changed optimized bytes");
    assert!(!mapped.contains("process.env.NODE_ENV"), "{mapped}");
    assert!(
        !mappings.is_empty(),
        "optimized preserve output must be mapped"
    );
}

#[test]
fn compact_block_terminators_preserve_empty_control_bodies() {
    let source =
        "function f(x){while(x--);if(x);return x;}function g(){a();b();}function h(){for(;;);}";
    let (compact, mapped, _) = typed_codegen_fixture(source, SourceType::Script, true);
    assert_eq!(compact, mapped);
    assert!(compact.contains("return x}"), "{compact}");
    assert!(compact.contains("a();b()}"), "{compact}");
    assert!(compact.contains("while(x--);if(x);"), "{compact}");
    assert!(compact.contains("for(;;);}"), "{compact}");
    assert!(
        typed_codegen_fixture(source, SourceType::Script, false)
            .0
            .contains("return x;")
    );
}
