use std::process::Command;
use wake_compiler::{
    BrowserTarget, Language, SourceText, Target, TranspileOptions, transpile_module,
};

fn compile(version: &str, source: &str) -> String {
    let options = TranspileOptions::new(Language::JavaScript).with_target(Target::Browsers(vec![
        BrowserTarget::new("chrome", version),
    ]));
    transpile_module(SourceText::new("case.js", source), &options)
        .unwrap()
        .code()
        .to_owned()
}
fn run(code: &str) -> String {
    let result = Command::new("node")
        .args(["--input-type=module", "-e", code])
        .output()
        .unwrap();
    assert!(
        result.status.success(),
        "{code}\n{}",
        String::from_utf8_lossy(&result.stderr)
    );
    String::from_utf8(result.stdout).unwrap()
}
fn verify_native(target: &str, source: &str, expected: &[&str]) {
    let code = compile(target, source);
    for pattern in expected {
        assert!(code.contains(pattern), "{code}")
    }
    verify(target, source, &[]);
}
fn verify(target: &str, source: &str, banned: &[&str]) {
    let code = compile(target, source);
    for pattern in banned {
        assert!(!code.contains(pattern), "found {pattern} in {code}")
    }
    if Command::new("node").arg("--version").output().is_ok() {
        assert_eq!(run(&code), run(source), "{code}")
    }
}
#[test]
fn block_function_hoisted_and_local() {
    verify_native(
        "69",
        "{console.log(f(3));function f(n){return n?n*f(n-1):1}} console.log(typeof f)",
        &["function f("],
    );
}
#[test]
fn bindings_keep_shadow_and_closure() {
    verify_native(
        "69",
        "let x=2;let read;{let x=4;read=()=>x;}console.log(x,read());",
        &["let x", "let read"],
    );
}
#[test]
fn classes_keep_descriptors_and_receivers() {
    verify_native(
        "69",
        r#"class C{constructor(x){this.x=x}m(y){return this.x+y}static create(x){return new C(x)}} const a=C.create(3); console.log(a.m(4),a instanceof C,Object.keys(C.prototype).length);try{C()}catch(e){console.log(e.name)}"#,
        &["class C"],
    );
}
#[test]
fn object_super_uses_home_and_actual_receiver() {
    verify_native(
        "69",
        r#"const p={get x(){return this.y},m(z){return this.y+z}};const o={__proto__:p,f(){return super.x+super.m(1)}};const a={y:3}; console.log(o.f.call(a));Object.setPrototypeOf(o,{x:5,m(){return 2}});console.log(o.f.call(a))"#,
        &["super."],
    );
}
#[test]
fn new_target_distinguishes_call_from_construction() {
    verify_native(
        "69",
        r#"function F(){console.log(new.target===F)}F();new F()"#,
        &["new.target"],
    );
}
#[test]
fn generators_suspend_resume_and_close() {
    verify_native(
        "69",
        r#"function* f(a){const b=yield a;yield b+1;return a+b}const it=f(2);console.log(JSON.stringify([it.next(),it.next(4),it.next(),it.next()])); const j=f(5);console.log(j.next().value,j.return(6).value,j.next().done);try{f().throw(3)}catch(e){console.log(e)}"#,
        &["function*", "yield "],
    );
}
#[test]
fn private_methods_check_brand_and_keep_this() {
    verify(
        "70",
        r#"class C{#f(a){return this.x+a}g(){return this.#f(4)}} const a=new C();a.x=2;console.log(a.g(),Object.keys(a).join());try{a.g.call({})}catch(e){console.log(e.name)}"#,
        &["#f"],
    );
}
#[test]
fn private_in_rejects_primitives_and_preserves_forward_reference() {
    verify(
        "80",
        r#"class C{static check(a){return #x in a} #x;}const a=new C();console.log(C.check(a),C.check({}),C.check(Object.create(a)));try{C.check(3)}catch(e){console.log(e.name)}"#,
        &["#x in"],
    );
}
#[test]
fn native_keeps_all() {
    let s = "let x=1;{function f(){}}class C{#f(){}m(){return #f in this}} function* g(){yield x}function F(){return new.target}const o={m(){return super.x}}";
    let code = compile("120", s);
    for pattern in [
        "let x",
        "function f(",
        "class C",
        "#f in",
        "function*",
        "yield x",
        "new.target",
        "super.x",
    ] {
        assert!(code.contains(pattern), "{code}")
    }
}

#[test]
fn inherited_methods_and_static_super_use_their_receiver() {
    verify_native(
        "69",
        r#"class A{constructor(x){this.x=x}get value(){return this.x} static base(){return this.name}}class B extends A{read(){return super.value+1}static who(){return super.base()}}const b=new B(2);console.log(b.read(),b instanceof A,b instanceof B,B.who())"#,
        &["class A", "class B", "super."],
    );
}
#[test]
fn slots_are_fresh_for_each_evaluation_and_methods_precede_fields() {
    verify(
        "70",
        r#"function make(){return class C{#x=this.#f();#f(){return 3} inc(){return ++this.#x}static #n=4;static test(a){return [#f in a,#x in a,this.#n++]}}}const A=make(),B=make(),a=new A();console.log(a.inc(),A.test(a),B.test(a),A.test(new B()))"#,
        &["#x", "#n", "#f"],
    );
}
#[test]
fn generator_finally_runs_once_on_close_and_throw() {
    verify_native(
        "69",
        r#"function* g(x){try{yield x;yield x+1}finally{console.log('cleanup',x)}}const a=g(1),b=g(3);console.log(a.next().value,b.next().value);a.return();a.return();try{b.throw(5)}catch(e){console.log(e)}g(4).return()"#,
        &["function*", "yield "],
    );
}
#[test]
fn preserve_unsafe_bindings_and_nested_suspension() {
    let s = r#"try{console.log(x);let x=1}catch(e){console.log(e.name)}const a=2;try{a=3}catch(e){console.log(e.name)} function* g(){for(let x of [1,2])yield x}console.log(g().next().value)"#;
    verify_native("69", s, &[]);
}

#[test]
fn block_class_preserves_shadowed_binding() {
    verify_native(
        "69",
        "let X=1;{class X{m(){return 1}}console.log(new X().m())}console.log(X)",
        &["class X", "let X"],
    );
}
#[test]
fn generator_never_turns_const_writes_into_mutable_state() {
    verify_native(
        "69",
        "function* g(){const x=1;yield x;x++;yield x}const it=g();console.log(it.next());try{console.log(it.next())}catch(e){console.log(e.name)}",
        &[],
    );
}
#[test]
fn named_default_class_keeps_local_name() {
    verify(
        "69",
        "export default class C{#m(){return 4}f(){return this.#m()}}console.log(new C().f())",
        &["class C", "#m"],
    );
}
