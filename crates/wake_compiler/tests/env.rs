use std::process::Command;
use wake_compiler::{
    BrowserTarget, Language, SourceText, Target, TranspileOptions, transpile_module,
};

fn compile(version: &str, source: &str) -> String {
    let options = TranspileOptions::new(Language::JavaScript).with_target(Target::Browsers(vec![
        BrowserTarget::new("chrome", version),
    ]));
    transpile_module(SourceText::new("fixture.js", source), &options)
        .unwrap()
        .code()
        .to_owned()
}
fn run(code: &str, want: &str) {
    if Command::new("node").arg("--version").output().is_err() {
        return;
    }
    let out = Command::new("node")
        .args(["--input-type=module", "-e", code])
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{code}\n{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert_eq!(String::from_utf8_lossy(&out.stdout).trim(), want, "{code}");
}
#[test]
fn bigint_separators() {
    let code = compile("70", "console.log(String(0xFF_FFn+1_000n))");
    assert!(!code.contains('_'), "{code}");
    run(&code, "66535");
}
#[test]
fn dotall_escapes_and_classes() {
    let code = compile(
        "60",
        r#"console.log(/^[.]\.a.b$/s.test("..a\nb"),/a.b/.test("a\nb"))"#,
    );
    assert!(code.contains("/s"), "{code}");
    run(&code, "true false");
}
#[test]
fn regex_sets_and_modifiers() {
    let code = compile(
        "100",
        r#"console.log(/[[a-z]&&[b-d]]/v.test('c'),/(?s:a.b)c.d/.test("a\nbc\nd"),/(?i:ab)z/.test('Abz'))"#,
    );
    assert!(
        !code.contains("/v") && !code.contains("(?s:") && !code.contains("(?i:"),
        "{code}"
    );
    run(&code, "true false true");
}
#[test]
fn disposal_on_return_and_throw() {
    let code = compile(
        "120",
        r#"const log=[]; function item(x){return {[Symbol.dispose](){log.push(x);throw x}}} function f(){using a=item(1),b=item(2);throw 3} try{f()}catch(e){log.push(e.error,e.suppressed.error,e.suppressed.suppressed)} function g(){using x={[Symbol.dispose](){log.push(4)}};return 5} log.push(g()); console.log(log.join())"#,
    );
    assert!(!code.contains("using "), "{code}");
    run(&code, "2,1,1,2,3,4,5");
}
#[test]
fn asynchronous_disposal() {
    let code = compile(
        "120",
        r#"const log=[]; async function f(){await using a={[Symbol.asyncDispose]:async function(){await 0;log.push(2)}};using b={[Symbol.dispose](){log.push(1)}}} await f();log.push(3);console.log(log.join())"#,
    );
    assert!(!code.contains("using "), "{code}");
    run(&code, "1,2,3");
}
#[test]
fn class_field_uses_define_semantics() {
    let code = compile(
        "70",
        r#"class A { x=1; y=this.x+1; z; set x(v){throw 4} } const a=new A(); console.log(a.x,a.y,Object.keys(a).join())"#,
    );
    assert!(code.contains("defineProperty"), "{code}");
    run(&code, "1 2 x,y,z");
}
#[test]
fn native_syntax_remains_for_supported_targets() {
    let code = compile(
        "145",
        r#"function f(){using r=open();return /(?s:.)/} const n=1_000n;"#,
    );
    assert!(
        code.contains("using ") && code.contains("(?s:.)") && code.contains("1_000n"),
        "{code}"
    );
}
#[test]
fn namespace_reexport_preserves_request() {
    let code = compile("70", r#"export * as ns from "./test.js";"#);
    assert!(
        code.contains("import * as") && code.contains("as ns") && !code.contains("export *"),
        "{code}"
    );
}
#[test]
fn async_functions_observe_receivers_arguments_defaults_and_rejections() {
    let code = compile(
        "54",
        r#"async function f(a,b=1){try{return this.x+arguments[0]+(await Promise.resolve(b))}finally{await 0}} async function g(){try{await Promise.reject(4)}catch(e){return e}} Promise.all([f.call({x:2},3),g()]).then(x=>console.log(f.length,x.join()))"#,
    );
    assert!(code.contains("async function") && code.contains("await "));
    run(&code, "1 6,4");
}
#[test]
fn async_arrow_maintains_lexical_this() {
    let code = compile(
        "54",
        r#"const obj={x:3,read(){return async a=>this.x+await a}};obj.read()(4).then(x=>console.log(x))"#,
    );
    assert!(code.contains("async ") && code.contains("await "));
    run(&code, "7");
}
#[test]
fn derived_class_and_parameter_side_effects() {
    let code = compile(
        "70",
        r#"class Base {constructor(x){this.x=x}} class A extends Base { y=this.x+2; } console.log(new A(5).y)"#,
    );
    assert!(code.contains("defineProperty"), "{code}");
    run(&code, "7");
}

#[test]
fn async_short_circuit_keeps_suspension_in_generator() {
    let code = compile(
        "54",
        r#"function empty(){return null} async function read(){const x=empty() ?? await Promise.resolve(4);return [x,empty()?.[await Promise.reject(1)]]} read().then(x=>console.log(JSON.stringify(x)))"#,
    );
    run(&code, "[4,null]");
}

#[test]
fn regexp_group_names_indices_and_replacements() {
    let code = compile(
        "60",
        r#"const r=/(?<first>a)(b)(?<last>c)/; const m=r.exec("abc");console.log(m.groups.first,m.groups.last,"abc".replace(r,"$<last>$<first>"))"#,
    );
    assert!(code.contains("(?<"), "{code}");
    run(&code, "a c ca");
}
#[test]
fn duplicate_named_alternatives() {
    let code = compile(
        "120",
        r#"const r=/(?<key>a)|(?<key>b)/d;const m=r.exec("b");console.log(m.groups.key,m.indices.groups.key.join())"#,
    );
    assert!(!code.contains("(?<"), "{code}");
    run(&code, "b 0,1");
}
#[test]
fn sticky_and_unicode_regex() {
    let code = compile(
        "45",
        r#"const r=/a/y;r.lastIndex=1;console.log(r.test("ba"),/^.$/u.test("😀"),/^.$/u.test("aa"))"#,
    );
    assert!(code.contains("/y") && code.contains("/u"), "{code}");
    run(&code, "true true false");
}
#[test]
fn computed_keys_order_and_duplicates() {
    let code = compile(
        "40",
        r#"const log=[];function k(){log.push(1);return 'x'}const o={[k()]:log.push(2),x:log.push(3),x:4};console.log(log.join(),o.x)"#,
    );
    assert!(code.contains("[k()]"), "{code}");
    run(&code, "1,2,3 4");
}
#[test]
fn anonymous_function_name() {
    let code = compile("45", "const f=function(){};console.log(f.name)");
    assert!(!code.contains("function f("), "{code}");
    run(&code, "f");
}
#[test]
fn queued_async_generator_steps_and_errors() {
    let code = compile(
        "60",
        r#"async function* seq(){try{yield await Promise.resolve(2);yield Promise.reject(3)}catch(e){yield e}return 4} const it=seq();Promise.all([it.next(),it.next(),it.next()]).then(a=>console.log(a.map(x=>x.value).join(),a[2].done))"#,
    );
    assert!(code.contains("async function*"), "{code}");
    run(&code, "2,3,4 true");
}
#[test]
fn computed_key_conversion_and_symbol() {
    let code = compile(
        "40",
        r#"const s=Symbol();const log=[];const k={ [Symbol.toPrimitive](){log.push(1);return s} };const a={[k]:log.push(2)};console.log(log.join(),a[s])"#,
    );
    run(&code, "1,2 2");
}
#[test]
fn preserves_names_captured_from_the_outer_scope() {
    let code = compile(
        "45",
        r#"let f=function(){return f};const old=f;f=3;console.log(old())"#,
    );
    run(&code, "3");
}
#[test]
fn disposal_helper_does_not_break_directives_or_top_level_modules() {
    let code = compile(
        "120",
        r#""use client"; const log=[];{using a={[Symbol.dispose](){log.push(1)}}} console.log(log.join())"#,
    );
    assert!(code.starts_with("\"use client\""), "{code}");
    run(&code, "1");
}

#[test]
fn native_typeof_ignores_shadowed_symbol() {
    let code = compile(
        "45",
        r#"function Symbol(){}const x=new Symbol();console.log(typeof x,typeof missing,typeof Symbol.prototype)"#,
    );
    run(&code, "object undefined object");
}
#[test]
fn escaped_bindings_do_not_collide_with_helpers() {
    let code = compile(
        "54",
        r#"const __wake_\u00740=1; async function f(){return await 2} f().then(console.log)"#,
    );
    run(&code, "2");
}
