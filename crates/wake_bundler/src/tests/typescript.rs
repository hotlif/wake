use super::*;

/// TypeScript 项目：类型注解 / interface / type / 泛型 全擦除后打包。
fn ts_fixture() -> MemoryFileSystem {
    MemoryFileSystem::from_files([
        (
            "index.ts",
            "import { add } from './math.ts';\n\
             interface Point { x: number; y: number; }\n\
             type Pair = [number, number];\n\
             const p: Point = { x: 2, y: 3 };\n\
             function total<T extends number>(a: T, b: T): number { return add(a, b); }\n\
             export const result: number = total(p.x, p.y);",
        ),
        (
            "math.ts",
            "export function add(a: number, b: number): number {\n\
             const sum: number = a + b;\n\
             return sum;\n\
             }",
        ),
    ])
}

#[test]
fn typescript_project_erases_types() {
    let out = IncrementalBundler::new(Arc::new(ts_fixture())).build(Path::new("index.ts"));
    assert!(!out.has_errors(), "{:?}", out.diagnostics);
    assert_eq!(out.module_count, 2);
    // 类型语法擦除、值语义保留。
    assert!(!out.bundle.contains("interface"), "残留 interface");
    assert!(!out.bundle.contains(": number"), "残留类型注解");
    assert!(!out.bundle.contains("<T extends"), "残留泛型");
    assert!(
        out.bundle
            .contains("__wake_require__.objectDefineProperty(exports, \"result\"")
    );
}

#[test]
fn floor_preserves_exponentiation() {
    let fs = Arc::new(MemoryFileSystem::from_files([(
        "src/index.js",
        "const base = 2; console.log(base ** 3);",
    )]));
    let mut old = IncrementalBundler::new(fs);
    old.set_target_env(wake_transform_ecma_env::TargetEnv::new(vec![
        wake_transform_ecma_env::BrowserTarget::new("chrome", "69"),
    ]));
    let lowered = old.build(Path::new("src/index.js"));
    assert!(!lowered.has_errors(), "{:?}", lowered.diagnostics);
    assert!(lowered.bundle.contains("base ** 3"));
    assert!(!lowered.bundle.contains("base**3"), "{}", lowered.bundle);

    old.set_target_env(wake_transform_ecma_env::TargetEnv::new(vec![
        wake_transform_ecma_env::BrowserTarget::new("chrome", "120"),
    ]));
    let preserved = old.build(Path::new("src/index.js"));
    assert!(!preserved.has_errors(), "{:?}", preserved.diagnostics);
    assert!(
        preserved.bundle.contains("base ** 3"),
        "{}",
        preserved.bundle
    );
}

#[test]
fn browserslist_target_lowers_safe_nullish_and_logical_assignments() {
    let fs = Arc::new(MemoryFileSystem::from_files([(
        "src/index.js",
        "let a; let b = a ?? 2; a ||= 3; a &&= 4; a ??= 5; export { a, b };",
    )]));
    let mut bundler = IncrementalBundler::new(fs);
    bundler.set_target_env(wake_transform_ecma_env::TargetEnv::new(vec![
        wake_transform_ecma_env::BrowserTarget::new("chrome", "69"),
    ]));
    let out = bundler.build(Path::new("src/index.js"));
    assert!(!out.has_errors(), "{:?}", out.diagnostics);
    assert!(!out.bundle.contains("??"), "{}", out.bundle);
    assert!(!out.bundle.contains("||="), "{}", out.bundle);
    assert!(!out.bundle.contains("&&="), "{}", out.bundle);
    assert!(out.bundle.contains("a !== null"), "{}", out.bundle);
}

#[test]
fn floor_preserves_array_call_and_new_spread() {
    let fs = Arc::new(MemoryFileSystem::from_files([(
        "src/index.js",
        "const iterable=new Set([2,3]); \
         const values=[1,...iterable,4]; \
         const receiver={base:10,add(a,b,c,d){return this.base+a+b+c+d}}; \
         const called=receiver.add(...values); \
         let receiverCalls=0,keyCalls=0; \
         function getReceiver(){receiverCalls++;return receiver} \
         function getKey(){keyCalls++;return 'add'} \
         const complex=getReceiver()[getKey()](...values); \
         function Box(a,b,c,d){this.total=a+b+c+d} \
         const built=new Box(...values); \
         let closed=false; \
         const bad={ [Symbol.iterator](){return {next(){return {done:false,get value(){throw Error('stop')}}},return(){closed=true;return {done:true}}}}}; \
         try{[...bad]}catch(error){} \
         export {values,called,complex,receiverCalls,keyCalls,built,closed};",
    )]));
    let mut bundler = IncrementalBundler::new(fs);
    bundler.set_target_env(wake_transform_ecma_env::TargetEnv::new(vec![
        wake_transform_ecma_env::BrowserTarget::new("chrome", "69"),
    ]));
    let out = bundler.build(Path::new("src/index.js"));
    assert!(!out.has_errors(), "{:?}", out.diagnostics);
    assert!(out.bundle.contains("..."));
    assert!(!out.bundle.contains("Array.from"), "{}", out.bundle);
    assert!(out.bundle.contains("[Symbol.iterator]"));
    assert!(out.bundle.contains(".add(..."));
    assert!(!out.bundle.contains("Function.prototype.bind.apply"));

    if !node_available() {
        return;
    }
    let dir = std::env::temp_dir().join("wake_spread_transform_e2e");
    std::fs::create_dir_all(&dir).unwrap();
    let bundle_path = dir.join("bundle.cjs");
    std::fs::write(&bundle_path, &out.bundle).unwrap();
    let script = format!(
        "const r=require({:?}); \
         if(JSON.stringify(r.values)!=='[1,2,3,4]'||r.called!==20||r.complex!==20||r.receiverCalls!==1||r.keyCalls!==1||r.built.total!==10||r.closed)process.exit(2);",
        bundle_path.to_string_lossy()
    );
    let output = std::process::Command::new("node")
        .arg("-e")
        .arg(script)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "spread runtime failed: {}\n{}",
        String::from_utf8_lossy(&output.stderr),
        out.bundle
    );
}

#[test]
fn typescript_bundle_runs_in_node() {
    if std::process::Command::new("node")
        .arg("--version")
        .output()
        .is_err()
    {
        eprintln!("node 不可用，跳过 TS e2e");
        return;
    }
    let out = IncrementalBundler::new(Arc::new(ts_fixture())).build(Path::new("index.ts"));
    assert!(!out.has_errors(), "{:?}", out.diagnostics);

    let dir = std::env::temp_dir().join("wake_bundle_ts_e2e");
    std::fs::create_dir_all(&dir).unwrap();
    let bundle_path = dir.join("bundle.cjs");
    std::fs::write(&bundle_path, &out.bundle).unwrap();

    // result = total(2, 3) = add(2, 3) = 5。
    let script = format!(
        "const r = require({:?}); if (r.result !== 5) {{ console.error('result=', r.result); process.exit(2); }} process.stdout.write('OK');",
        bundle_path.to_string_lossy()
    );
    let output = std::process::Command::new("node")
        .arg("-e")
        .arg(&script)
        .output()
        .unwrap();
    assert!(
        output.status.success() && output.stdout == b"OK",
        "node 执行失败 status={:?} stderr={}\n--- bundle ---\n{}",
        output.status.code(),
        String::from_utf8_lossy(&output.stderr),
        out.bundle
    );
}

fn typescript_7_fixture() -> MemoryFileSystem {
    MemoryFileSystem::from_files([
        (
            "src/index.tsx",
            "import legacy from './legacy.cts';\n\
             import { scale } from './math.mjs';\n\
             import type { MissingType } from './missing-types.ts';\n\
             interface Row { readonly id: string; label: string }\n\
             export function format(value: string): number;\n\
             export function format(value: number): number;\n\
             export function format(value: string | number): number { return Number(value); }\n\
             enum Color { Red, Green, Blue }\n\
             namespace Metrics { export const base = 7; }\n\
             namespace Metrics { export function score(value: number): number { return Metrics.base * value; } }\n\
             class Point { constructor(public x: number, public y: number) {} total(): number { return this.x + this.y; } }\n\
             const same = <Value extends Row>(left: Readonly<Value>, right: Readonly<Value>): boolean => left.id === right.id;\n\
             const row = { id: 'row-7', label: 'TypeScript 7' } as const satisfies Row;\n\
             export const result: number = scale(4) + legacy.legacy + Color.Blue + Metrics.score(3) + new Point(1, 2).total() + format(6) + (same(row, row) ? 1 : 0);\n\
             export const view = <section data-version=\"7\"><span>{result}</span></section>;",
        ),
        (
            "src/math.mts",
            "export function scale(value: number): number { return value * 2; }",
        ),
        (
            "src/legacy.cts",
            "const legacy: number = 5; export = { legacy };",
        ),
        (
            "node_modules/@crab-dev/aot-dom/package.json",
            r#"{"name":"@crab-dev/aot-dom","main":"index.js"}"#,
        ),
        (
            "node_modules/@crab-dev/aot-dom/jsx-runtime.js",
            "function element(type, props, key) { return { runtime: 'production', type, props: props || {}, key: key == null ? null : key }; }\n\
             exports.jsx = element; exports.jsxs = element; exports.Fragment = '#fragment';",
        ),
        (
            "node_modules/@crab-dev/aot-dom/jsx-dev-runtime.js",
            "exports.jsxDEV = function(type, props, key, isStaticChildren, source) {\n\
               return { runtime: 'development', type, props: props || {}, key: key == null ? null : key, isStaticChildren, source };\n\
             }; exports.Fragment = '#fragment';",
        ),
    ])
}

#[test]
fn typescript_7_project_bundles_all_supported_extensions() {
    for development in [false, true] {
        let mut bundler = IncrementalBundler::new(Arc::new(typescript_7_fixture()));
        bundler.set_jsx_runtime(development, "@crab-dev/aot-dom");
        let out = bundler.build(Path::new("src/index.tsx"));
        assert!(!out.has_errors(), "{:?}", out.diagnostics);
        assert_eq!(
            out.module_count, 4,
            "type-only imports must not enter the graph and exactly one JSX runtime is expected"
        );
        assert!(out.bundle.contains("Metrics"), "{}", out.bundle);
        assert!(out.bundle.contains("this.x = x"), "{}", out.bundle);
        if development {
            assert!(out.bundle.contains("jsxDEV"), "{}", out.bundle);
            assert!(out.bundle.contains("src/index.tsx"), "{}", out.bundle);
        } else {
            assert!(!out.bundle.contains("jsxDEV"), "{}", out.bundle);
            assert!(!out.bundle.contains("lineNumber"), "{}", out.bundle);
        }
    }
}

#[test]
fn typescript_7_bundle_runs_in_node_for_production_and_development_jsx() {
    assert!(
        node_available(),
        "TypeScript 7 runtime matrix requires Node.js"
    );

    for (development, expected_runtime) in [(false, "production"), (true, "development")] {
        let mut bundler = IncrementalBundler::new(Arc::new(typescript_7_fixture()));
        bundler.set_jsx_runtime(development, "@crab-dev/aot-dom");
        let out = bundler.build(Path::new("src/index.tsx"));
        assert!(!out.has_errors(), "{:?}", out.diagnostics);

        let dir = std::env::temp_dir().join(format!("wake_typescript_7_{expected_runtime}"));
        std::fs::create_dir_all(&dir).unwrap();
        let bundle_path = dir.join("bundle.cjs");
        std::fs::write(&bundle_path, &out.bundle).unwrap();
        let script = format!(
            "const value=require({:?});\
             if(value.result!==46)throw Error('result='+value.result);\
             if(value.view.runtime!=={:?})throw Error('runtime='+value.view.runtime);\
             if(value.view.type!=='section'||value.view.props['data-version']!=='7')throw Error('section');\
             const child=value.view.props.children;\
             if(child.runtime!=={:?}||child.type!=='span'||child.props.children!==46)throw Error('child');\
             if({}&&(!value.view.source||!value.view.source.fileName.endsWith('src/index.tsx')))throw Error('source');\
             process.stdout.write('OK');",
            bundle_path.to_string_lossy(),
            expected_runtime,
            expected_runtime,
            development,
        );
        let output = std::process::Command::new("node")
            .arg("-e")
            .arg(script)
            .output()
            .unwrap();
        assert!(
            output.status.success() && output.stdout == b"OK",
            "TypeScript 7 {expected_runtime} bundle failed: {}\n{}",
            String::from_utf8_lossy(&output.stderr),
            out.bundle
        );
    }
}

/// 一个真实的 JSX（.tsx）项目：入口用 JSX，自带极简 `@crab-dev/aot-dom/jsx-runtime`（node_modules 解析）。
fn jsx_fixture() -> MemoryFileSystem {
    MemoryFileSystem::from_files([
        (
            "index.tsx",
            "import { render } from './r';\n\
             interface Row { id: string }\n\
             const areRowsEqual = <T extends Row>(prev: Readonly<T>, next: Readonly<T>): boolean => prev.id === next.id;\n\
             const el = <div id=\"root\"><span>hi</span>{2 + 3}</div>;\n\
             export const out = render(el);\n\
             export const same = areRowsEqual({ id: 'row' }, { id: 'row' });",
        ),
        (
            "r.ts",
            "export function render(n: any): string {\n\
               if (n == null || n === false) return \"\";\n\
               if (typeof n === \"string\" || typeof n === \"number\") return String(n);\n\
               if (Array.isArray(n)) return n.map(render).join(\"\");\n\
               const t = n.type; const p = n.props || {}; const kids = p.children;\n\
               const inner = Array.isArray(kids) ? kids.map(render).join(\"\") : render(kids);\n\
               if (t === \"#frag\") return inner;\n\
               if (typeof t === \"function\") return render(t(p));\n\
               return \"<\" + t + \">\" + inner + \"</\" + t + \">\";\n\
             }",
        ),
        (
            "node_modules/@crab-dev/aot-dom/jsx-runtime.js",
            "function h(type, props) { return { type: type, props: props || {} }; }\n\
             exports.jsx = h;\n\
             exports.jsxs = h;\n\
             exports.Fragment = \"#frag\";",
        ),
    ])
}

#[test]
fn production_static_mount_links_both_generated_callees() {
    let fs = MemoryFileSystem::from_files([
        (
            "index.tsx",
            r#"import {mount} from "@crab-dev/aot-dom";
            mount(root,<main><h1>Wake</h1><p>Ready</p></main>);"#,
        ),
        (
            "node_modules/@crab-dev/aot-dom/package.json",
            r#"{"name":"@crab-dev/aot-dom","main":"index.js"}"#,
        ),
        (
            "node_modules/@crab-dev/aot-dom/static.js",
            "export function mountStatic(parent, child){parent.output=child} export function jsxStatic(name,props){return [name,props.children]}",
        ),
    ]);
    let mut bundler = IncrementalBundler::new(Arc::new(fs));
    bundler.enable_minify();
    let out = bundler.build(Path::new("index.tsx"));
    assert!(!out.has_errors(), "{:?}", out.diagnostics);
    assert!(out.bundle.contains("Ready"), "{}", out.bundle);
}

#[test]
fn jsx_project_bundles() {
    let mut bundler = IncrementalBundler::new(Arc::new(jsx_fixture()));
    let out = bundler.build(Path::new("index.tsx"));
    assert!(!out.has_errors(), "{:?}", out.diagnostics);
    // index.tsx + r.ts + @crab-dev/aot-dom/jsx-runtime = 3 模块（JSX runtime 被自动扇出）。
    assert_eq!(out.module_count, 3, "JSX runtime 应作为依赖进入模块图");
    assert!(!out.bundle.contains("mergeProps"), "{}", out.bundle);
    assert!(
        out.bundle.contains("[\"jsx\"]") && out.bundle.contains("[\"jsxs\"]"),
        "JSX runtime named imports must be emitted as live namespace reads: {}",
        out.bundle
    );
}

#[test]
fn jsx_bundle_runs_in_node() {
    if std::process::Command::new("node")
        .arg("--version")
        .output()
        .is_err()
    {
        eprintln!("node 不可用，跳过 JSX e2e");
        return;
    }
    let mut bundler = IncrementalBundler::new(Arc::new(jsx_fixture()));
    let out = bundler.build(Path::new("index.tsx"));
    assert!(!out.has_errors(), "{:?}", out.diagnostics);

    let dir = std::env::temp_dir().join("wake_bundle_jsx_e2e");
    std::fs::create_dir_all(&dir).unwrap();
    let bundle_path = dir.join("bundle.cjs");
    std::fs::write(&bundle_path, &out.bundle).unwrap();

    // 泛型箭头类型已擦除，运行时仍应保留比较逻辑与 JSX 输出。
    let script = format!(
        "const r = require({:?}); const want='<div><span>hi</span>5</div>'; if (r.out !== want || r.same !== true) {{ console.error('out=', r.out, 'same=', r.same); process.exit(2); }} process.stdout.write('OK');",
        bundle_path.to_string_lossy()
    );
    let output = std::process::Command::new("node")
        .arg("-e")
        .arg(&script)
        .output()
        .unwrap();
    assert!(
        output.status.success() && output.stdout == b"OK",
        "node 执行失败 status={:?} stderr={}\n--- bundle ---\n{}",
        output.status.code(),
        String::from_utf8_lossy(&output.stderr),
        out.bundle
    );
}

#[test]
fn edit_string_literal_updates_bundle() {
    // 回归：只改字符串字面量（不改 AST 结构）时，早期截断不得误判「输出未变」而跳过 codegen。
    let fs = Arc::new(MemoryFileSystem::from_files([(
        "index.js",
        "export const msg = 'HELLO_ORIGINAL';",
    )]));
    let mut b = IncrementalBundler::new(fs.clone());
    let out1 = b.build(Path::new("index.js"));
    assert!(out1.bundle.contains("HELLO_ORIGINAL"));

    fs.insert("index.js", "export const msg = 'HELLO_CHANGED';");
    let out2 = b.build(Path::new("index.js"));
    assert!(
        out2.bundle.contains("HELLO_CHANGED"),
        "字符串字面量改动未反映到产物（早期截断误判）:\n{}",
        out2.bundle
    );
    assert!(
        !out2.bundle.contains("HELLO_ORIGINAL"),
        "残留旧字符串:\n{}",
        out2.bundle
    );
}

#[test]
fn ts_value_transforms_run_in_node() {
    // enum（正/反向）+ namespace（export 成员）+ 参数属性（this 赋值）在 node 真实运行。
    if std::process::Command::new("node")
        .arg("--version")
        .output()
        .is_err()
    {
        eprintln!("node 不可用，跳过 TS 值转换 e2e");
        return;
    }
    let fs = MemoryFileSystem::from_files([(
        "index.ts",
        "enum Color { Red, Green, Blue }\n\
         namespace Geo { export const PI = 3; export function area(r: number): number { return PI * r * r; } }\n\
         class Point { constructor(public x: number, public y: number) {} sum(): number { return this.x + this.y; } }\n\
         const p = new Point(3, 4);\n\
         export const result = Color.Blue * 100 + Geo.area(2) + p.sum() + (Color[2] === \"Blue\" ? 1 : 0);",
    )]);
    let mut bundler = IncrementalBundler::new(Arc::new(fs));
    let out = bundler.build(Path::new("index.ts"));
    assert!(!out.has_errors(), "{:?}", out.diagnostics);

    let dir = std::env::temp_dir().join("wake_bundle_tsvalue_e2e");
    std::fs::create_dir_all(&dir).unwrap();
    let bundle_path = dir.join("bundle.cjs");
    std::fs::write(&bundle_path, &out.bundle).unwrap();

    // Color.Blue=2 →200; Geo.area(2)=3*4=12; p.sum()=7; Color[2]==="Blue" →1; 合计 220。
    let script = format!(
        "const r = require({:?}); if (r.result !== 220) {{ console.error('result=', r.result); process.exit(2); }} process.stdout.write('OK');",
        bundle_path.to_string_lossy()
    );
    let output = std::process::Command::new("node")
        .arg("-e")
        .arg(&script)
        .output()
        .unwrap();
    assert!(
        output.status.success() && output.stdout == b"OK",
        "node 执行失败 status={:?} stderr={}\n--- bundle ---\n{}",
        output.status.code(),
        String::from_utf8_lossy(&output.stderr),
        out.bundle
    );
}

/// TS `namespace` 的点分名 / 声明合并 / 嵌套，以及 `enum` 合并——须在 **prod 压缩路径**下正确。
///
/// 回归点：各嵌套层曾共用同一 span，而压缩器侧表以 span 为键 → 对某层的「未用绑定消除」
/// 判定连带命中其它层，把整个嵌套削平（第二个 `namespace A.B.C` 块整体消失、合并失效）。
#[test]
fn ts_namespace_dotted_merged_and_nested_survive_minify() {
    if std::process::Command::new("node")
        .arg("--version")
        .output()
        .is_err()
    {
        return;
    }
    let fs = MemoryFileSystem::from_files([(
        "src/index.ts",
        "namespace A.B.C { export const x = 1; export function f() { return x + 1; } }\n\
         namespace A.B.C { export const y = 2; }\n\
         enum E { P = 1 }\n\
         enum E { Q = 2 }\n\
         namespace Outer { export namespace Inner { export const z = 3; } \
         const priv = 4; export const pub = priv; }\n\
         export default JSON.stringify({ x: A.B.C.x, y: A.B.C.y, f: A.B.C.f(), \
         eP: E.P, eQ: E.Q, rev: E[1], inner: Outer.Inner.z, pub: Outer.pub });",
    )]);
    let mut b = IncrementalBundler::new(Arc::new(fs));
    b.enable_minify();
    b.enable_tree_shaking();
    let out = b.build(Path::new("src/index.ts"));
    assert!(!out.has_errors(), "{:?}", out.diagnostics);

    let dir = std::env::temp_dir().join("wake_ns_regression");
    std::fs::create_dir_all(&dir).unwrap();
    let p = dir.join("bundle.cjs");
    std::fs::write(&p, &out.bundle).unwrap();
    let script = format!(
        "const r = require({:?}); const v = JSON.parse(r.default ?? r); \
         const want = {{x:1,y:2,f:2,eP:1,eQ:2,rev:'P',inner:3,pub:4}}; \
         for (const k of Object.keys(want)) if (v[k] !== want[k]) {{ \
           console.error(k, '=', v[k], 'want', want[k]); process.exit(2); }} \
         process.stdout.write('OK');",
        p.to_string_lossy()
    );
    let o = std::process::Command::new("node")
        .arg("-e")
        .arg(&script)
        .output()
        .unwrap();
    assert!(
        o.status.success() && o.stdout == b"OK",
        "namespace/enum 降级在压缩后语义不符 stderr={}",
        String::from_utf8_lossy(&o.stderr)
    );
}

/// JSX dev runtime 经 bundler 接线：dev 口径产 `jsxDEV` + 源位置，prod 口径不受影响。
#[test]
fn jsx_dev_runtime_wired_through_bundler() {
    let files = [
        (
            "node_modules/@crab-dev/aot-dom/package.json",
            r#"{"name":"@crab-dev/aot-dom","main":"index.js"}"#,
        ),
        ("node_modules/@crab-dev/aot-dom/index.js", "exports.x = 1;"),
        (
            "node_modules/@crab-dev/aot-dom/jsx-runtime.js",
            "exports.jsx=()=>0;exports.jsxs=()=>0;exports.Fragment=0;",
        ),
        (
            "node_modules/@crab-dev/aot-dom/jsx-dev-runtime.js",
            "exports.jsxDEV=()=>0;exports.Fragment=0;",
        ),
        (
            "src/index.tsx",
            "interface Item { label: string }\n\
             const render = <T extends Item>(value: T) => <div className=\"x\">{value.label}</div>;\n\
             export default render({ label: 'hi' });",
        ),
    ];

    // dev 口径
    let mut dev = IncrementalBundler::new(Arc::new(MemoryFileSystem::from_files(files)));
    dev.set_jsx_runtime(true, "@crab-dev/aot-dom");
    let out = dev.build(Path::new("src/index.tsx"));
    assert!(!out.has_errors(), "{:?}", out.diagnostics);
    assert!(out.bundle.contains("jsxDEV"), "dev 应用 jsxDEV");
    assert!(
        out.bundle.contains("src/index.tsx"),
        "dev 应带 fileName（正斜杠）"
    );
    assert!(out.bundle.contains("lineNumber"), "dev 应带源位置");

    // prod 口径（默认）——不应出现 dev runtime
    let out2 = IncrementalBundler::new(Arc::new(MemoryFileSystem::from_files(files)))
        .build(Path::new("src/index.tsx"));
    assert!(!out2.has_errors(), "{:?}", out2.diagnostics);
    assert!(!out2.bundle.contains("jsxDEV"), "prod 不应用 dev runtime");
    assert!(!out2.bundle.contains("lineNumber"), "prod 不应带源位置");
}

/// 生产包保留实际依赖提供的开发入口，同时验证 ESM 和 CJS 调用。
#[test]
fn production_dependency_owns_its_dev_runtime() {
    let fs = MemoryFileSystem::from_files([
        (
            "node_modules/@crab-dev/aot-dom/package.json",
            r#"{"name":"@crab-dev/aot-dom","main":"index.js"}"#,
        ),
        (
            "node_modules/@crab-dev/aot-dom/jsx-dev-runtime.js",
            "'use strict';module.exports=require('./cjs/dom-jsx-dev-runtime.production.js');",
        ),
        (
            "node_modules/@crab-dev/aot-dom/cjs/dom-jsx-dev-runtime.production.js",
            "exports.Fragment='fragment';exports.jsxDEV=(type,props,key,many)=>({factory:many?'jsxs':'jsx',type,props,key});",
        ),
        (
            "node_modules/@crab-dev/aot-dom/jsx-runtime.js",
            "'use strict';module.exports=require('./cjs/dom-jsx-runtime.production.js');",
        ),
        (
            "node_modules/@crab-dev/aot-dom/cjs/dom-jsx-runtime.production.js",
            "exports.Fragment='fragment';exports.jsx=(type,props,key)=>({factory:'jsx',type,props,key});exports.jsxs=(type,props,key)=>({factory:'jsxs',type,props,key});",
        ),
        (
            "node_modules/broken-esm/package.json",
            r#"{"name":"broken-esm","module":"index.mjs"}"#,
        ),
        (
            "node_modules/broken-esm/index.mjs",
            "import{jsxDEV as h,Fragment as F}from'@crab-dev/aot-dom/jsx-dev-runtime';\n\
             export const single=h('span',{ref:'single-ref'},'single-key',false);\n\
             export const multiple=h(F,{children:['a','b']},'multi-key',true);",
        ),
        (
            "node_modules/broken-cjs/package.json",
            r#"{"name":"broken-cjs","main":"index.js"}"#,
        ),
        (
            "node_modules/broken-cjs/index.js",
            "const h=require('@crab-dev/aot-dom/jsx-dev-runtime').jsxDEV;exports.value=h('i',{children:'cjs'},'cjs-key',false);",
        ),
        (
            "src/index.js",
            "import{single,multiple}from'broken-esm';import{value}from'broken-cjs';export{single,multiple,value};",
        ),
    ]);
    let mut bundler = IncrementalBundler::new(Arc::new(fs));
    bundler.enable_minify();
    let out = bundler.build(Path::new("src/index.js"));
    assert!(!out.has_errors(), "{:?}", out.diagnostics);
    assert!(!out.bundle.contains("jsxDEV=undefined"), "{}", out.bundle);
    assert!(!out.bundle.contains("};,,;function __wake_interop_default"));

    if std::process::Command::new("node")
        .arg("--version")
        .output()
        .is_err()
    {
        return;
    }
    let dir = std::env::temp_dir().join("wake_production_jsxdev_compat_e2e");
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("bundle.cjs");
    std::fs::write(&path, &out.bundle).unwrap();
    let script = format!(
        "const r=require({:?});if(r.single.factory!=='jsx'||r.single.key!=='single-key'||r.single.props.ref!=='single-ref'||r.multiple.factory!=='jsxs'||r.multiple.type!=='fragment'||r.value.factory!=='jsx'||r.value.key!=='cjs-key')process.exit(2);",
        path.to_string_lossy()
    );
    let output = std::process::Command::new("node")
        .arg("-e")
        .arg(script)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "stdout={} stderr={} bundle={}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr),
        out.bundle
    );
}

/// TC39 **Stage-3 装饰器**端到端：编译产物在 node 中的**可观察行为**须与 tsc 一致。
///
/// 覆盖：类/方法/静态方法/取值器/设值器/字段/静态字段装饰器、多装饰器倒序应用、
/// 装饰器返回值替换、`addInitializer`、继承、显式构造函数、字段 extraInitializers 串联。
/// 期望值取自 `tsc --target es2022` 对同一源码产物的实际运行结果。
#[test]
fn stage3_decorators_match_tsc_behavior() {
    if std::process::Command::new("node")
        .arg("--version")
        .output()
        .is_err()
    {
        return;
    }
    let cases: &[(&str, &str, &str)] = &[
        (
            "kinds_and_order",
            "const log=[];\
             function mdec(v,c){log.push('dec:'+c.kind+':'+c.name);return v;}\
             @mdec class C{ @mdec m(){return 'm';} @mdec static sm(){return 'sm';} \
             @mdec f='f'; @mdec get g(){return 'g';} }\
             const c=new C();\
             export default JSON.stringify({log,m:c.m(),sm:C.sm(),f:c.f,g:c.g});",
            r#"{"log":["dec:method:sm","dec:method:m","dec:getter:g","dec:field:f","dec:class:C"],"m":"m","sm":"sm","f":"f","g":"g"}"#,
        ),
        (
            "replace_init_inherit",
            "const log=[];\
             function twice(v,c){return function(...a){return v.apply(this,a)+v.apply(this,a);};}\
             function init(v,c){c.addInitializer(function(){log.push('init:'+c.name);});return v;}\
             function plus(v,c){return (x)=>x+'!';}\
             function tag(n){return (v,c)=>{log.push('apply:'+n);return v;};}\
             class Base{ base(){return 'B';} }\
             @tag('c1') @tag('c2') class D extends Base{\
               @twice m(){return 'x';} @init n(){return 'n';} @plus f='f';\
               @tag('m1') @tag('m2') k(){return 'k';} }\
             const d=new D();\
             export default JSON.stringify({log,m:d.m(),f:d.f,base:d.base(),k:d.k()});",
            r#"{"log":["apply:m2","apply:m1","apply:c2","apply:c1","init:n"],"m":"xx","f":"f!","base":"B","k":"k"}"#,
        ),
        (
            "static_field_and_explicit_ctor",
            "const log=[];\
             function d(v,c){log.push(c.kind+':'+c.name+':'+c.static);return v;}\
             function sfd(v,c){return (x)=>'S'+x;}\
             class E{ @d static sf='sf'; @d static get sg(){return 'sg';} \
               @d set s(v){log.push('set:'+v);} @sfd g1='a'; @sfd g2='b';\
               constructor(){log.push('ctor');} }\
             const e=new E(); e.s='v';\
             export default JSON.stringify({log,sf:E.sf,sg:E.sg,g1:e.g1,g2:e.g2});",
            r#"{"log":["getter:sg:true","setter:s:false","field:sf:true","ctor","set:v"],"sf":"sf","sg":"sg","g1":"Sa","g2":"Sb"}"#,
        ),
    ];

    for (name, src, expected) in cases {
        let fs = MemoryFileSystem::from_files([("src/index.ts", *src)]);
        let mut b = IncrementalBundler::new(Arc::new(fs));
        b.enable_minify();
        let out = b.build(Path::new("src/index.ts"));
        assert!(!out.has_errors(), "[{name}] {:?}", out.diagnostics);

        let dir = std::env::temp_dir().join(format!("wake_stage3_{name}"));
        std::fs::create_dir_all(&dir).unwrap();
        let p = dir.join("bundle.cjs");
        std::fs::write(&p, &out.bundle).unwrap();
        let script = format!(
            "const r=require({:?});process.stdout.write(String(r.default??r));",
            p.to_string_lossy()
        );
        let o = std::process::Command::new("node")
            .arg("-e")
            .arg(&script)
            .output()
            .unwrap();
        assert!(
            o.status.success(),
            "[{name}] node 执行失败: {}",
            String::from_utf8_lossy(&o.stderr)
        );
        let got = String::from_utf8_lossy(&o.stdout);
        assert_eq!(got, *expected, "[{name}] 行为与 tsc 不一致");
    }
}

/// `import x = require(..)` + `export = ..` + `.json` 引入属性的混合项目。
fn ts_cjs_interop_fixture() -> MemoryFileSystem {
    MemoryFileSystem::from_files([
        (
            "index.ts",
            // `import = require` 拿到的是目标模块的整个 exports（即 `export =` 赋出的那个对象），
            // 与 TS/Node 的 CJS 语义一致。
            //
            // JSON 走普通默认导入 + 引入属性：wake 的 loader 把 `.json` 转成
            // `export default <json>`（loader.rs `json_to_js_module`），故 `require('./x.json')`
            // 得到的是 `{ default: … }` 而非裸对象——JSON 应当用 ESM 导入，属性子句仅作标注。
            "import api = require('./api.ts');\n\
             import cfg from './cfg.json' with { type: 'json' };\n\
             export const sum: number = api.add(2, 3) + cfg.bonus;",
        ),
        (
            "api.ts",
            "const api = { add(a: number, b: number): number { return a + b; } };\n\
             export = api;",
        ),
        ("cfg.json", "{ \"bonus\": 4 }"),
    ])
}

#[test]
fn ts_import_equals_and_export_assign_bundle_in_node() {
    if std::process::Command::new("node")
        .arg("--version")
        .output()
        .is_err()
    {
        eprintln!("node 不可用，跳过 import=/export= e2e");
        return;
    }
    let out =
        IncrementalBundler::new(Arc::new(ts_cjs_interop_fixture())).build(Path::new("index.ts"));
    assert!(!out.has_errors(), "{:?}", out.diagnostics);
    // `import = require('./api.ts')` 走既有 Require 依赖链路 → 目标进模块图并被改写。
    assert_eq!(out.module_count, 3, "api.ts / cfg.json 都应进模块图");
    assert!(
        !out.bundle.contains("require(\"./api.ts\")"),
        "内部 require 未被改写为 __wake_require__:\n{}",
        out.bundle
    );

    let dir = std::env::temp_dir().join("wake_bundle_import_equals_e2e");
    std::fs::create_dir_all(&dir).unwrap();
    let bundle_path = dir.join("bundle.cjs");
    std::fs::write(&bundle_path, &out.bundle).unwrap();

    // sum = add(2,3) + 4 = 9。
    let script = format!(
        "const r = require({:?}); if (r.sum !== 9) {{ console.error('sum=', r.sum); process.exit(2); }} process.stdout.write('OK');",
        bundle_path.to_string_lossy()
    );
    let output = std::process::Command::new("node")
        .arg("-e")
        .arg(&script)
        .output()
        .unwrap();
    assert!(
        output.status.success() && output.stdout == b"OK",
        "node 执行失败 status={:?} stderr={}\n--- bundle ---\n{}",
        output.status.code(),
        String::from_utf8_lossy(&output.stderr),
        out.bundle
    );
}

/// `using` / `await using`：资源在离开作用域时必须被 dispose——包括**零引用**的绑定。
fn using_fixture() -> MemoryFileSystem {
    MemoryFileSystem::from_files([(
        "index.ts",
        "const log: string[] = [];\n\
         function res(name: string) { return { [Symbol.dispose]() { log.push(name); } }; }\n\
         function ares(name: string) { return { async [Symbol.asyncDispose]() { log.push(name); } }; }\n\
         export async function run(): Promise<string> {\n\
         {\n\
           using a = res('a');\n\
           using _unused = res('unused');\n\
           await using b = ares('b');\n\
           log.push('body');\n\
           void a;\n\
         }\n\
         return log.join(',');\n\
         }",
    )])
}

#[test]
fn using_declarations_dispose_in_node() {
    // 无论宿主 Node 是否已实现 Explicit Resource Management，都先验证 Wake 能构建并
    // 重新解析 readable/minified 两份产物。Node 只决定能否执行最后的运行时对拍。
    let mut bundles = Vec::new();
    for (label, minify) in [("plain", false), ("minified", true)] {
        let mut bundler = IncrementalBundler::new(Arc::new(using_fixture()));
        if minify {
            bundler.enable_minify();
        }
        let output = bundler.build(Path::new("index.ts"));
        assert!(!output.has_errors(), "[{label}] {:?}", output.diagnostics);
        assert_generated_bundle_reparses("using-and-await-using", label, &output.bundle);
        bundles.push((label, output.bundle));
    }

    // 不能只检查 node 是否存在：Node 22 暴露 Symbol.dispose，但解析器仍不接受
    // using / await using。先探测测试真正依赖的语法能力，避免 runner 预装版本变化
    // 导致与 bundler 无关的 SyntaxError。
    let probe = std::process::Command::new("node")
        .arg("-e")
        .arg(
            "async function __wake_using_probe(){using a={ [Symbol.dispose](){} };await using b={ async [Symbol.asyncDispose](){} };}",
        )
        .output();
    let Ok(probe) = probe else {
        eprintln!("node 不可用，跳过 using e2e");
        return;
    };
    if !probe.status.success() {
        eprintln!(
            "当前 node 不支持 using / await using，跳过 e2e：{}",
            String::from_utf8_lossy(&probe.stderr)
        );
        return;
    }
    // 关闭/开启 minify 各跑一遍：未用绑定消除、变量重命名都不得破坏 dispose 语义。
    // 两份产物还必须能由 Wake 自身重新解析，并具有完全相同的退出状态与 stdout。
    let mut readable_observation = None;
    for (label, bundle) in bundles {
        let dir = std::env::temp_dir().join(format!("wake_bundle_using_e2e_{label}"));
        std::fs::create_dir_all(&dir).unwrap();
        let bundle_path = dir.join("bundle.cjs");
        std::fs::write(&bundle_path, &bundle).unwrap();

        // dispose 逆声明序执行：body → b → unused → a。
        let script = format!(
            "require({:?}).run().then(s => {{ if (s !== 'body,b,unused,a') {{ console.error('got=', s); process.exit(2); }} process.stdout.write('OK'); }}).catch(e => {{ console.error(e); process.exit(3); }});",
            bundle_path.to_string_lossy()
        );
        let output = std::process::Command::new("node")
            .arg("-e")
            .arg(&script)
            .output()
            .unwrap();
        assert!(
            output.status.success() && output.stdout == b"OK",
            "[{label}] node 执行失败 status={:?} stderr={}\n--- bundle ---\n{}",
            output.status.code(),
            String::from_utf8_lossy(&output.stderr),
            bundle
        );
        let observation = (output.status.code(), output.stdout);
        if let Some(readable) = &readable_observation {
            assert_eq!(
                &observation, readable,
                "using / await using semantics changed under minification"
            );
        } else {
            readable_observation = Some(observation);
        }
    }
}

#[test]
fn typescript_erased_dependencies_do_not_hide_runtime_side_effects() {
    let fs = MemoryFileSystem::from_files([
        (
            "index.ts",
            r#"
            import type { Missing } from './types-only';
            export type { AlsoMissing } from './exports-only';
            import {} from './init';
            import { type Shape, value } from './values';
            enum Level { First = 4, Next, Label = "ok" }
            class Base {}
            class View extends Base {
                constructor(public level: number = Level.Next) { super(); }
            }
            const view = new View() satisfies View;
            console.log(globalThis.started, value, Level[view.level], Level.Label);
        "#,
        ),
        ("init.ts", "globalThis.started = 'ready';"),
        (
            "values.ts",
            "export interface Shape {} export const value: number = 7;",
        ),
    ]);
    let mut bundler = IncrementalBundler::new(Arc::new(fs));
    bundler.enable_sourcemap();
    let out = bundler.build(Path::new("index.ts"));
    assert!(!out.has_errors(), "{:?}", out.diagnostics);
    assert_eq!(out.module_count, 3);
    let map: serde_json::Value =
        serde_json::from_str(out.entry().source_map.as_deref().unwrap()).unwrap();
    assert!(
        map["sources"]
            .as_array()
            .unwrap()
            .iter()
            .any(|s| s.as_str().unwrap().ends_with("index.ts"))
    );
    if !node_available() {
        return;
    }
    let result = std::process::Command::new("node")
        .arg("-e")
        .arg(out.bundle.as_str())
        .output()
        .unwrap();
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    assert_eq!(
        String::from_utf8_lossy(&result.stdout).trim(),
        "ready 7 Next ok"
    );
}

#[test]
fn typescript_cache_invalidates_when_check_mode_or_source_changes() {
    let fs = Arc::new(MemoryFileSystem::from_files([(
        "index.ts",
        "export const value: number = 'wrong';",
    )]));
    let mut b = IncrementalBundler::new(fs.clone());
    let entry = Path::new("index.ts");
    let output = b.build(entry);
    assert!(output.has_errors(), "{:?}", output.diagnostics);
    b.set_script_options(
        false,
        "react",
        wake_common::ScriptOptions {
            no_check: true,
            ..Default::default()
        },
    );
    let output = b.build(entry);
    assert!(!output.has_errors(), "{:?}", output.diagnostics);
    b.set_script_options(false, "react", Default::default());
    assert!(b.build(entry).has_errors());
    fs.insert("index.ts", "export const value: number = 42;");
    let output = b.build(entry);
    assert!(!output.has_errors(), "{:?}", output.diagnostics);
}

#[test]
fn executable_bundle_finishes_preserved_jsx() {
    let mut b = IncrementalBundler::new(Arc::new(jsx_fixture()));
    b.set_script_options(
        false,
        "@crab-dev/aot-dom",
        wake_common::ScriptOptions {
            jsx: wake_common::JsxMode::Preserve,
            ..Default::default()
        },
    );
    let out = b.build(Path::new("index.tsx"));
    assert!(!out.has_errors(), "{:?}", out.diagnostics);
    assert!(!out.bundle.contains("<span>"), "{}", out.bundle);
    let parsed = wake_ecma_parser::parse(
        &out.bundle,
        &wake_common::Interner::new(),
        wake_ecma_ast::SourceType::Script,
    );
    assert!(!parsed.has_errors(), "{:?}", parsed.diagnostics);
}

#[test]
fn typescript_cross_module_inference() {
    let fs = Arc::new(MemoryFileSystem::from_files([
        (
            "index.ts",
            "import { get as read } from './barrel'; export const value:number=read();",
        ),
        ("barrel.ts", "export { get } from './dep';"),
        ("dep.ts", "export function get(){return 1}"),
    ]));
    let mut b = IncrementalBundler::new(fs.clone());
    let entry = Path::new("index.ts");
    assert!(!b.build(entry).has_errors());
    fs.insert("dep.ts", "export function get(){return 'bad'}");
    let out = b.build(entry);
    assert!(out.has_errors(), "{:?}", out.diagnostics);
    b.set_script_options(
        false,
        "react",
        wake_common::ScriptOptions {
            no_check: true,
            ..Default::default()
        },
    );
    assert!(!b.build(entry).has_errors());
    b.set_script_options(false, "react", Default::default());
    fs.insert("dep.ts", "export function get(){return 42}");
    assert!(!b.build(entry).has_errors());
}

#[test]
fn typescript_type_import_is_not_a_runtime_edge() {
    let fs = Arc::new(MemoryFileSystem::from_files([
        (
            "index.ts",
            "import type { User as Profile } from './types'; export const u:Profile={id:1};",
        ),
        (
            "types.ts",
            "export interface User {id:number} console.log('not-in-runtime');",
        ),
    ]));
    let mut b = IncrementalBundler::new(fs.clone());
    let entry = Path::new("index.ts");
    let out = b.build(entry);
    assert!(!out.has_errors() && !out.bundle.contains("not-in-runtime"));
    fs.insert("types.ts", "export interface User {id:string}");
    let out = b.build(entry);
    assert!(
        out.diagnostics
            .iter()
            .any(|d| d.code.as_deref() == Some("TS2322") && d.path.as_deref() == Some("index.ts")),
        "{:?}",
        out.diagnostics
    );
}

#[test]
fn typescript_generic_interface_across_modules() {
    let fs = Arc::new(MemoryFileSystem::from_files([
        (
            "index.ts",
            "import {unwrap} from './lib'; export const value:number=unwrap({item:'bad'});",
        ),
        (
            "lib.ts",
            "import type {Box} from './model'; export function unwrap<T>(box:Box<T>):T{return box.item}",
        ),
        ("model.ts", "export interface Box<T> {item:T}"),
    ]));
    let mut b = IncrementalBundler::new(fs.clone());
    let entry = Path::new("index.ts");
    let out = b.build(entry);
    assert!(
        out.diagnostics
            .iter()
            .any(|d| d.code.as_deref() == Some("TS2322") && d.path.as_deref() == Some("index.ts")),
        "{:?}",
        out.diagnostics
    );
    fs.insert(
        "index.ts",
        "import {unwrap} from './lib'; export const value:number=unwrap({item:42});",
    );
    assert!(!b.build(entry).has_errors());
}

#[test]
fn typescript_persistent_cache_rechecks_consumers() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("types.bin");
    let fs = Arc::new(MemoryFileSystem::from_files([
        (
            "index.ts",
            "import {score} from './dep'; export const value:number=score;",
        ),
        ("dep.ts", "export const score=3;"),
    ]));
    let entry = Path::new("index.ts");
    let cached = || {
        IncrementalBundler::new(fs.clone())
            .enable_persistent_cache(path.clone())
            .build(entry)
    };
    let first = cached();
    assert!(!first.has_errors());
    assert!(path.is_file());
    assert_eq!(cached().bundle, first.bundle);
    fs.insert("dep.ts", "export const score='oops';");
    let restored = cached();
    let cold = IncrementalBundler::new(fs.clone()).build(entry);
    for out in [restored, cold] {
        assert!(
            out.diagnostics
                .iter()
                .any(|d| d.code.as_deref() == Some("TS2322")
                    && d.path.as_deref() == Some("index.ts")),
            "{:?}",
            out.diagnostics
        );
    }
}

#[test]
fn explicit_type_edits_refresh_runtime_edges() {
    let fs = Arc::new(MemoryFileSystem::from_files([(
        "effect.ts",
        "export type T = string; console.log('source-effect');",
    )]));
    let mut b = IncrementalBundler::new(fs.clone());
    b.enable_tree_shaking().enable_minify();
    for (request, expected) in [
        ("import type {T}", false),
        ("import {type T}", true),
        ("export type {T}", false),
        ("export {type T}", true),
        ("import type {T}", false),
    ] {
        fs.insert(
            "index.ts",
            format!("{request} from './effect.js'; export const n=1;"),
        );
        let out = b.build(Path::new("index.ts"));
        assert!(!out.has_errors(), "{:?}", out.diagnostics);
        let output = std::process::Command::new("node")
            .arg("-e")
            .arg(&out.bundle)
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        assert_eq!(
            String::from_utf8_lossy(&output.stdout).trim(),
            if expected { "source-effect" } else { "" },
            "{request}"
        );
    }
}

#[test]
fn esm_verbatim_type_diagnostics_track_export_changes() {
    let fs = Arc::new(MemoryFileSystem::from_files([
        (
            "index.ts",
            "import {User as U} from './types.js'; export {User} from './types.js';",
        ),
        ("types.ts", "export interface User {id: number}"),
    ]));
    let mut b = IncrementalBundler::new(fs.clone());
    let entry = Path::new("index.ts");
    let out = b.build(entry);
    for code in ["TS1484", "TS1205"] {
        assert!(
            out.diagnostics
                .iter()
                .any(|d| d.code.as_deref() == Some(code)),
            "{:?}",
            out.diagnostics
        );
    }
    fs.insert(
        "types.ts",
        "export interface User {id: number} export const User = 1;",
    );
    let out = b.build(entry);
    assert!(!out.has_errors(), "{:?}", out.diagnostics);
}

#[test]
fn esm_tsx_runtime_uses_js_requests_in_both_modes() {
    let fs = Arc::new(typescript_7_fixture());
    fs.insert(
        "src/index.tsx",
        "import {view} from './Button.js'; export const result = view;",
    );
    fs.insert("src/Button.tsx", "import {scale} from './math.mjs'; import {value} from './value.js'; export const view = <button>{scale(value)}</button>;");
    fs.insert("src/value.ts", "export const value: number = 7;");
    for dev in [false, true] {
        let mut b = IncrementalBundler::new(fs.clone());
        b.set_jsx_runtime(dev, "@crab-dev/aot-dom");
        let out = b.build(Path::new("src/index.tsx"));
        assert!(!out.has_errors(), "{:?}", out.diagnostics);
        let result=std::process::Command::new("node").arg("-e").arg(format!("{}\nconst r=module.exports.result; if(r.type!=='button'||r.props.children!==14||r.runtime!=={:?}) throw Error(JSON.stringify(r));",out.bundle,if dev {"development"} else {"production"})).output().unwrap();
        assert!(
            result.status.success(),
            "{}\n{}",
            String::from_utf8_lossy(&result.stderr),
            out.bundle
        );
    }
}

#[test]
fn esm_extra_roots_are_checked_without_runtime_edges() {
    let fs = Arc::new(MemoryFileSystem::from_files([
        ("index.ts", "export const main = 1;"),
        (
            "other.ts",
            "import {id} from './id.js'; const other: number = id; console.log('type-root-only');",
        ),
        ("id.ts", "export const id='oops';"),
    ]));
    let mut b = IncrementalBundler::new(fs.clone());
    b.typescript_files = vec!["other.ts".into()];
    let entry = Path::new("index.ts");
    let out = b.build(entry);
    assert!(
        out.diagnostics
            .iter()
            .any(|d| d.code.as_deref() == Some("TS2322")),
        "{:?}",
        out.diagnostics
    );
    fs.insert("id.ts", "export const id=1;");
    let out = b.build(entry);
    assert!(!out.has_errors(), "{:?}", out.diagnostics);
    assert_eq!(out.module_count, 1);
    assert!(!out.bundle.contains("type-root-only"));
    fs.insert("other.ts", "const broken: number = 'bad';");
    assert!(b.build(entry).has_errors());
}

#[test]
fn typescript_erased_reexports_invalidate_consumers_without_runtime_edges() {
    let fs = Arc::new(MemoryFileSystem::from_files([
        (
            "index.ts",
            "import type { Profile } from './api.js'; export const user:Profile={id:1};",
        ),
        (
            "api.ts",
            "export type { User as Profile } from './model.js'; console.log('api-side-effect');",
        ),
        (
            "model.ts",
            "export interface User {id:number} console.log('model-side-effect');",
        ),
    ]));
    let mut bundler = IncrementalBundler::new(fs.clone());
    let entry = Path::new("index.ts");
    let initial = bundler.build(entry);
    assert!(!initial.has_errors(), "{:?}", initial.diagnostics);
    assert!(!initial.bundle.contains("-side-effect"));
    fs.insert("model.ts", "export interface User {id:string}");
    let changed = bundler.build(entry);
    assert!(
        changed
            .diagnostics
            .iter()
            .any(|d| d.code.as_deref() == Some("TS2322") && d.path.as_deref() == Some("index.ts")),
        "{:?}",
        changed.diagnostics
    );
    fs.insert("model.ts", "export interface User {id:number}");
    let restored = bundler.build(entry);
    assert!(!restored.has_errors() && !restored.bundle.contains("-side-effect"));
}

#[test]
fn typescript_type_stars_refresh_without_runtime_edges() {
    let fs = Arc::new(MemoryFileSystem::from_files([
        (
            "index.ts",
            "import type { Count } from './api.js'; export const n:Count=42;",
        ),
        (
            "api.ts",
            "export type * from './model.js'; console.log('barrel-effect');",
        ),
        (
            "model.ts",
            "export type Count=number; console.log('model-effect');",
        ),
    ]));
    let mut bundler = IncrementalBundler::new(fs.clone());
    let dir = tempfile::tempdir().unwrap();
    let cache = dir.path().join("type-stars.bin");
    for (ty, errors) in [("number", 0), ("string", 1), ("number", 0)] {
        fs.insert(
            "model.ts",
            format!("export type Count={ty}; console.log('model-effect');"),
        );
        let entry = Path::new("index.ts");
        let cold = IncrementalBundler::new(fs.clone()).build(entry);
        let restored = IncrementalBundler::new(fs.clone())
            .enable_persistent_cache(cache.clone())
            .build(entry);
        for out in [bundler.build(entry), restored, cold] {
            assert_eq!(
                out.diagnostics
                    .iter()
                    .filter(|d| d.code.as_deref() == Some("TS2322"))
                    .count(),
                errors,
                "{:?}",
                out.diagnostics
            );
            assert!(!out.bundle.contains("-effect"));
        }
    }
}
