use super::*;

#[test]
fn aot_barrel_forwards_a_named_namespace() {
    let fs = Arc::new(MemoryFileSystem::from_files([
        (
            "src/index.js",
            r#"import { api } from './barrel';
            function Counter(){const [n, set] = api.useState(1); set(n+2); return n}
            globalThis.total = Counter();"#,
        ),
        ("src/barrel.js", "export * as api from '@crab-dev/aot-dom'"),
        (
            "node_modules/@crab-dev/aot-dom/index.js",
            "export function useState(v) {return [() => v, n => {v = n}]}",
        ),
    ]));
    let mut bundler = IncrementalBundler::new(fs);
    bundler.enable_tree_shaking().enable_minify();
    let output = bundler.build(Path::new("src/index.js"));
    assert!(!output.has_errors(), "{:?}", output.diagnostics);
    if node_available() {
        let run = std::process::Command::new("node")
            .args([
                "-e",
                &format!("{};console.log(globalThis.total)", output.bundle),
            ])
            .output()
            .unwrap();
        assert!(
            run.status.success(),
            "{}",
            String::from_utf8_lossy(&run.stderr)
        );
        assert_eq!(String::from_utf8_lossy(&run.stdout).trim(), "3");
    }
}

#[test]
fn aot_barrel_follows_export_identity_across_edits_without_rewriting_unrelated_bindings() {
    let fs = Arc::new(MemoryFileSystem::from_files([
        (
            "src/index.js",
            r#"import { start } from './barrel';
            import * as hooks from './barrel';
            import { useState } from './other';
            function Counter() {
              const [n, set] = start(1);
              const [m, update] = hooks.start(2);
              const [plain] = useState(3);
              set(n + 1); update(m + 2);
              return [n, m, plain, ((start) => start(5))(v => v)];
            }
            globalThis.values = Counter();"#,
        ),
        ("src/barrel.js", "export { make as start } from './hooks';"),
        (
            "src/other.js",
            "export function useState(v){return [v, () => {}]}",
        ),
        (
            "node_modules/@crab-dev/aot-dom/index.js",
            "export function useState(v) { return [() => v, n => {v = n}]; }",
        ),
    ]));
    for production in [false, true] {
        let mut bundler = IncrementalBundler::new(fs.clone());
        if production {
            bundler.enable_tree_shaking().enable_minify();
        }
        for (target, expected) in [
            ("@crab-dev/aot-dom", "[2,4,3,5]"),
            ("./other", "[1,2,3,5]"),
            ("@crab-dev/aot-dom", "[2,4,3,5]"),
        ] {
            fs.insert(
                "src/hooks.js",
                format!("export {{ useState as make }} from '{target}'"),
            );
            bundler.invalidate_paths(&["src/hooks.js".into()], false);
            let output = bundler.build(Path::new("src/index.js"));
            assert!(!output.has_errors(), "{:?}", output.diagnostics);
            if node_available() {
                let run = std::process::Command::new("node")
                    .arg("-e")
                    .arg(format!(
                        "{};console.log(JSON.stringify(globalThis.values))",
                        output.bundle
                    ))
                    .output()
                    .unwrap();
                assert!(
                    run.status.success(),
                    "{}",
                    String::from_utf8_lossy(&run.stderr)
                );
                assert_eq!(
                    String::from_utf8_lossy(&run.stdout).trim(),
                    expected,
                    "{}",
                    output.bundle
                );
            }
        }
    }
}

#[test]
fn aot_barrel_keeps_helpers_for_an_aliased_state_derivation() {
    let fs = Arc::new(MemoryFileSystem::from_files([
        (
            "src/index.jsx",
            r#"import {start} from './barrel';
            function List() {
                const [items, set] = start([1,2]);
                const labels = items.map(n => n * 2);
                const read = <p>{labels.join(',')}</p>;
                set([3,4]); return read();
            }
            globalThis.result = List();"#,
        ),
        (
            "src/barrel.js",
            "import {useState as make} from '@crab-dev/aot-dom'; export {make as start};",
        ),
        (
            "node_modules/@crab-dev/aot-dom/index.js",
            "export function useState(v) {return [() => v, n => {v = n}]}",
        ),
        (
            "node_modules/@crab-dev/aot-dom/jsx-runtime.js",
            "export function jsx(t,p){return p.children} export function derive(fn){return fn}",
        ),
    ]));
    let mut bundler = IncrementalBundler::new(fs);
    bundler.enable_tree_shaking().enable_minify();
    let output = bundler.build(Path::new("src/index.jsx"));
    assert!(!output.has_errors(), "{:?}", output.diagnostics);
    if node_available() {
        let run = std::process::Command::new("node")
            .arg("-e")
            .arg(format!("{};console.log(globalThis.result)", output.bundle))
            .output()
            .unwrap();
        assert!(
            run.status.success(),
            "{}",
            String::from_utf8_lossy(&run.stderr)
        );
        assert_eq!(String::from_utf8_lossy(&run.stdout).trim(), "6,8");
    }
}

#[test]
fn aot_dom_links_only_helpers_used_by_the_binding_plan() {
    for (body, needs_memo) in [
        ("const label = 'fixed'; return <p>{label}</p>", false),
        (
            "const label = props.items.map(String); return <p>{label.length}</p>",
            true,
        ),
    ] {
        let entry =
            format!("function View(props){{{body}}} globalThis.result=View({{items:[1,2]}});");
        let runtime = r#"
            export function jsx(tag, props){return typeof props.children === "function" ? props.children() : props.children}
            export function derive(read){globalThis.memoWasUsed=true;return read}
        "#;
        let fs = Arc::new(MemoryFileSystem::from_files([
            ("src/index.jsx", entry.as_str()),
            ("node_modules/@crab-dev/aot-dom/jsx-runtime.js", runtime),
        ]));
        let mut bundler = IncrementalBundler::new(fs);
        bundler.enable_tree_shaking();
        bundler.enable_minify();
        let output = bundler.build(Path::new("src/index.jsx"));
        assert!(!output.has_errors(), "{:?}", output.diagnostics);
        assert_eq!(
            output.bundle.contains("memoWasUsed"),
            needs_memo,
            "{}",
            output.bundle
        );
        if node_available() {
            let expected = if needs_memo { "2" } else { "'fixed'" };
            let executed = std::process::Command::new("node")
                .arg("-e")
                .arg(format!("{};if(globalThis.result!=={expected} || !!globalThis.memoWasUsed!=={needs_memo})throw Error('wrong child or memo')", output.bundle))
                .output()
                .unwrap();
            assert!(
                executed.status.success(),
                "{}",
                String::from_utf8_lossy(&executed.stderr)
            );
        }
    }
}

#[test]
fn custom_jsx_attribute_spread_follows_object_spread_target_and_order() {
    let fs = Arc::new(MemoryFileSystem::from_files([
        (
            "src/index.jsx",
            "const symbol=Symbol('value');let gets=0; \
             function Widget(){} \
             const source={get value(){gets++;return 2},[symbol]:3}; \
             Object.defineProperty(source,'hidden',{value:9,enumerable:false}); \
             const element=<Widget before={1} {...null} {...source} value={4}>child</Widget>; \
             export {element,symbol,gets};",
        ),
        (
            "node_modules/custom-jsx/jsx-runtime.js",
            "function h(type,props,key){return {type:type,props:props||{},key:key}} \
             exports.jsx=h;exports.jsxs=h;exports.Fragment='#frag';",
        ),
    ]));

    let mut old = IncrementalBundler::new(fs.clone());
    old.set_jsx_runtime(false, "custom-jsx");
    old.set_target_env(wake_transform_ecma_env::TargetEnv::new(vec![
        wake_transform_ecma_env::BrowserTarget::new("chrome", "69"),
    ]));
    let lowered = old.build(Path::new("src/index.jsx"));
    assert!(!lowered.has_errors(), "{:?}", lowered.diagnostics);
    assert!(lowered.bundle.contains("...source"));
    assert!(!lowered.bundle.contains("getOwnPropertySymbols"));

    let modern = IncrementalBundler::new(fs)
        .set_jsx_runtime(false, "custom-jsx")
        .build(Path::new("src/index.jsx"));
    assert!(!modern.has_errors(), "{:?}", modern.diagnostics);
    assert!(modern.bundle.contains("...source"), "{}", modern.bundle);

    if !node_available() {
        return;
    }
    let dir = std::env::temp_dir().join("wake_jsx_spread_transform_e2e");
    std::fs::create_dir_all(&dir).unwrap();
    let bundle_path = dir.join("bundle.cjs");
    std::fs::write(&bundle_path, &lowered.bundle).unwrap();
    let script = format!(
        "const r=require({:?}),p=r.element.props;if(p.before!==1||p.value!==4||p.children!=='child'||p[r.symbol]!==3||'hidden' in p||r.gets!==1)process.exit(2);",
        bundle_path.to_string_lossy()
    );
    let output = std::process::Command::new("node")
        .arg("-e")
        .arg(script)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "JSX spread runtime failed: {}\n{}",
        String::from_utf8_lossy(&output.stderr),
        lowered.bundle
    );
}

#[test]
fn aot_dom_tree_shaken_state_import_matches_the_live_barrel_export() {
    let fs = Arc::new(MemoryFileSystem::from_files([
        (
            "src/index.js",
            r#"import { useState as init } from "@crab-dev/aot-dom";
            function Counter(){ const [n, set] = init(41); set(n + 1); return n; }
            if (Counter() !== 42) throw new Error("stale cell");"#,
        ),
        (
            "node_modules/@crab-dev/aot-dom/index.js",
            "export { useCell, useCell as useState } from './scope.js';",
        ),
        (
            "node_modules/@crab-dev/aot-dom/scope.js",
            "export function useCell(v) { return [() => v, n => {v = n}]; }",
        ),
    ]));
    let mut bundler = IncrementalBundler::new(fs);
    bundler.enable_tree_shaking();
    let output = bundler.build(Path::new("src/index.js"));
    assert!(!output.has_errors(), "{:?}", output.diagnostics);
    assert!(output.bundle.contains("useState"), "{}", output.bundle);
    if node_available() {
        let executed = std::process::Command::new("node")
            .arg("-e")
            .arg(&output.bundle)
            .output()
            .unwrap();
        assert!(
            executed.status.success(),
            "{}",
            String::from_utf8_lossy(&executed.stderr)
        );
    }
}

#[test]
fn aot_dom_repeated_rest_tracks_fresh_keys_after_tree_shaking() {
    let fs = Arc::new(MemoryFileSystem::from_files([
        (
            "src/index.jsx",
            r#"const props = { columns: 4, label: "before", title: "old" };
            const read = Grid(props);
            function Grid({ columns, rows, onSelect, appearance, direction, width, ...rest }) {
                return <View inspect={() => [rest, rest, rest.label, rest.title]}/>;
            }
            function View() {}
            props.label = "after"; delete props.title; props.fresh = true;
            const [first, second, label, title] = read();
            if (first === second || "columns" in first || !second.fresh || label !== "after" || title !== undefined)
                throw new Error("stale rest props");"#,
        ),
        (
            "node_modules/@crab-dev/aot-dom/jsx-runtime.js",
            "export function jsx(type, props) { return props.inspect; }",
        ),
    ]));
    let mut bundler = IncrementalBundler::new(fs);
    bundler.enable_tree_shaking();
    bundler.set_jsx_runtime(false, "@crab-dev/aot-dom");
    let output = bundler.build(Path::new("src/index.jsx"));
    assert!(!output.has_errors(), "{:?}", output.diagnostics);
    assert_eq!(
        output.bundle.matches("...rest").count(),
        1,
        "{}",
        output.bundle
    );
    if node_available() {
        let run = std::process::Command::new("node")
            .arg("-e")
            .arg(&output.bundle)
            .output()
            .unwrap();
        assert!(
            run.status.success(),
            "{}",
            String::from_utf8_lossy(&run.stderr)
        );
    }
}

#[test]
fn aot_dom_collection_keeps_the_generated_derive_import() {
    let fs = Arc::new(MemoryFileSystem::from_files([
        (
            "src/index.js",
            "import { List } from './list.tsx'; export const count = List({ items: [{ active: true }, { active: false }] })",
        ),
        (
            "src/list.tsx",
            r#"export function List({ items }) {
                const visible = items.filter(item => item.active)
                return <Label count={visible.length} />
            }
            function Label({ count }) { return count }"#,
        ),
        (
            "node_modules/@crab-dev/aot-dom/jsx-runtime.js",
            "export const jsx = (fn, props) => fn(props); export { createMemo as derive } from './memo.js'",
        ),
        (
            "node_modules/@crab-dev/aot-dom/jsx-dev-runtime.js",
            "export const jsxDEV = (fn, props) => fn(props); export { createMemo as derive } from './memo.js'",
        ),
        (
            "node_modules/@crab-dev/aot-dom/memo.js",
            "export function createMemo(read) { return read }",
        ),
    ]));
    for development in [false, true] {
        let mut bundler = IncrementalBundler::new(fs.clone());
        bundler.set_jsx_runtime(development, "@crab-dev/aot-dom");
        bundler
            .enable_minify()
            .enable_tree_shaking()
            .enable_dead_module_elimination();
        let output = bundler.build(Path::new("src/index.js"));
        assert!(!output.has_errors(), "{:?}", output.diagnostics);
        assert!(output.bundle.contains(r#""derive""#), "{}", output.bundle);
        if node_available() {
            let run = std::process::Command::new("node")
                .arg("-e")
                .arg(format!(
                    "{}\nif (module.exports.count !== 1) throw Error('count')",
                    output.bundle
                ))
                .output()
                .unwrap();
            assert!(
                run.status.success(),
                "{}",
                String::from_utf8_lossy(&run.stderr)
            );
        }
    }
}

#[test]
fn aot_dom_jsx_spread_preserves_live_getters_and_honors_overrides() {
    let fs = Arc::new(MemoryFileSystem::from_files([
        (
            "src/index.jsx",
            r#"import { mount } from "@crab-dev/aot-dom";
            const source = {
                label: "initial",
                get live() { return this.label; },
                get shadowed() { throw new Error("read an overridden property"); }
            };
            export const result = [];
            function Widget(p) {
                result.push(p.before, p.live, p.shadowed, p.children);
                return null;
            }
            const view = <Widget before="first" {...source} shadowed="last">child</Widget>;
            source.label = "updated";
            mount({}, view)();"#,
        ),
        (
            "node_modules/@crab-dev/aot-dom/index.js",
            include_str!("../../../../npm/aot-dom/dist/index.mjs"),
        ),
        (
            "node_modules/@crab-dev/aot-dom/jsx-runtime.js",
            include_str!("../../../../npm/aot-dom/dist/jsx-runtime.mjs"),
        ),
        (
            "node_modules/@crab-dev/aot-dom/jsx-dev-runtime.js",
            include_str!("../../../../npm/aot-dom/dist/jsx-dev-runtime.mjs"),
        ),
        (
            "node_modules/@crab-dev/aot-dom/hook-inputs.mjs",
            include_str!("../../../../npm/aot-dom/dist/hook-inputs.mjs"),
        ),
        (
            "node_modules/@crab-dev/aot-dom/dom.mjs",
            include_str!("../../../../npm/aot-dom/dist/dom.mjs"),
        ),
        (
            "node_modules/@crab-dev/aot-dom/microtask.mjs",
            include_str!("../../../../npm/aot-dom/dist/microtask.mjs"),
        ),
        (
            "node_modules/@crab-dev/aot-dom/scope.mjs",
            include_str!("../../../../npm/aot-dom/dist/scope.mjs"),
        ),
        (
            "node_modules/@crab-dev/aot-dom/reactivity.mjs",
            include_str!("../../../../npm/aot-dom/dist/reactivity.mjs"),
        ),
        (
            "node_modules/@crab-dev/aot-dom/refs.mjs",
            include_str!("../../../../npm/aot-dom/dist/refs.mjs"),
        ),
    ]));
    for development in [false, true] {
        let mut bundler = IncrementalBundler::new(fs.clone());
        bundler.set_jsx_runtime(development, "@crab-dev/aot-dom");
        let output = bundler.build(Path::new("src/index.jsx"));
        assert!(!output.has_errors(), "{:?}", output.diagnostics);
        assert!(
            output.bundle.contains(r#"["mergeProps"]"#),
            "{}",
            output.bundle
        );
        if node_available() {
            let dir = tempfile::tempdir().unwrap();
            let path = dir.path().join("bundle.cjs");
            std::fs::write(&path, &output.bundle).unwrap();
            let executed = std::process::Command::new("node")
                .args([
                    "-e",
                    "process.stdout.write(JSON.stringify(require(process.argv[1]).result))",
                ])
                .arg(path)
                .output()
                .unwrap();
            assert!(
                executed.status.success(),
                "{}",
                String::from_utf8_lossy(&executed.stderr)
            );
            assert_eq!(executed.stdout, br#"["first","updated","last","child"]"#);
        }
    }
}
