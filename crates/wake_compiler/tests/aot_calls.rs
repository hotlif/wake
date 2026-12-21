use wake_compiler::{
    AutomaticJsxOptions, Language, SourceText, TranspileOptions, transpile_module,
};

fn compile(source: &str, jsx: AutomaticJsxOptions) -> String {
    transpile_module(
        SourceText::new("calls.tsx", source),
        &TranspileOptions::new(Language::TypeScript).with_jsx(jsx),
    )
    .expect("AOT DOM output")
    .code()
    .to_owned()
}

#[test]
fn standalone_forwarders_preserve_value_hook_imports_across_rebundling() {
    let source = r#"import {useState as state, useSyncExternalStore as store} from '@crab-dev/aot-dom'
        export {state as start, store as snapshot, state as default}
        export function shadow(state, store) { return [state(), store()] }
    "#;
    let first = compile(source, AutomaticJsxOptions::production());
    let second = compile(&first, AutomaticJsxOptions::production());
    for output in [first, second] {
        for expected in [
            "useState as state",
            "useSyncExternalStore as store",
            "state as start",
            "store as snapshot",
            "state as default",
        ] {
            assert!(output.contains(expected), "{expected}\n{output}");
        }
    }
}

#[test]
fn standalone_value_hooks_need_distinct_bindings_for_calls_and_forwarding() {
    for (api, setup) in [
        ("useState", "const [n, set] = read(1)"),
        (
            "useSyncExternalStore",
            "const n = read(subscribe, snapshot)",
        ),
    ] {
        let source = format!(
            "import {{ {api} as read }} from '@crab-dev/aot-dom'; export {{ read as start }}; export function App() {{ {setup}; return <b>{{n + 1}}</b> }}"
        );
        let error = transpile_module(
            SourceText::new("mixed.tsx", &source),
            &TranspileOptions::new(Language::TypeScript)
                .with_jsx(AutomaticJsxOptions::production()),
        )
        .expect_err("rewriting a shared binding would also change its exported API");
        assert!(
            error.to_string().contains("from '@crab-dev/aot-dom'"),
            "{error}"
        );

        let split = source.replace(
            "export { read as start }",
            &format!("export {{ {api} as start }} from '@crab-dev/aot-dom'"),
        );
        let output = compile(&split, AutomaticJsxOptions::production());
        assert!(output.contains(&format!("{api} as start")), "{output}");
        assert!(output.contains("n() + 1"), "{output}");
    }
}

#[test]
fn callback_factories_are_values_and_dynamic_handlers_remain_getters() {
    let source = r#"import {useState, useCell} from '@crab-dev/aot-dom'
    export function App(props) {
        const [n, set] = useState(0)
        const [current, replace] = useCell(() => props.first)
        const action = current
        return <button ref={factory(n, set)} onClick={factory(n, set)}
            onFocusCapture={props.create(n)} onKeyDown={props.key}
            onBlur={n ? props.first : props.second} onInput={current()} onFocus={action()}
            title={format(n)}>{n}</button>
    }"#;
    for jsx in [
        AutomaticJsxOptions::production(),
        AutomaticJsxOptions::development(),
    ] {
        let code = compile(source, jsx);
        for eager in [
            "ref: factory(n(), set)",
            "onClick: factory(n(), set)",
            "onFocusCapture: props.create(n())",
        ] {
            assert!(code.contains(eager), "{eager}\n{code}");
        }
        for live in ["onKeyDown", "onBlur", "onInput", "onFocus", "title"] {
            assert!(code.contains(&format!("get {live}()")), "{live}\n{code}");
        }
    }
}

#[test]
fn spread_and_component_event_factories_keep_initial_evaluation() {
    let code = compile(
        r#"import {useState} from '@crab-dev/aot-dom'
        export function App(props) {
            const [n, set] = useState(0)
            return <View {...props} onChange={make(n, set)} onSubmit={props.submit} />
        }"#,
        AutomaticJsxOptions::production(),
    );
    assert!(code.contains("onChange: make(n(), set)"), "{code}");
    assert!(code.contains("get onSubmit()"), "{code}");
}

#[test]
fn setter_aliases_and_wrappers_run_even_when_their_results_are_unused() {
    let code = compile(
        r#"import {useState} from '@crab-dev/aot-dom'
        export function App() {
            const [n, set] = useState(0)
            const write = set
            const again = write
            function forward(value) { return again(value) }
            const a = set(n + 1)
            const b = again(n + 1)
            const c = forward(n + 1)
            const pure = format
            const label = pure(n)
            return <p>{label}</p>
        }"#,
        AutomaticJsxOptions::production(),
    );
    for eager in [
        "const a = set(n() + 1)",
        "const b = again(n() + 1)",
        "const c = forward(n() + 1)",
    ] {
        assert!(code.contains(eager), "{eager}\n{code}");
    }
    assert!(code.contains("const label = _derive("), "{code}");
}

#[test]
fn list_setter_and_swap_are_writers_even_when_aliased() {
    let code = compile(
        r#"import {useList as entries} from '@crab-dev/aot-dom'
        export function App() {
            const [rows, set, swap] = entries([1,2])
            const replace = set
            const exchange = swap
            const a = replace(rows().slice())
            const b = swap(0, rows().length - 1)
            const c = exchange(0, rows().length - 1)
            return <p>{rows().length}</p>
        }"#,
        AutomaticJsxOptions::production(),
    );
    assert!(!code.contains("derive as "), "{code}");
}

#[test]
fn writer_effects_flow_through_forward_references_and_explicit_receivers() {
    let code = compile(
        r#"import * as dom from '@crab-dev/aot-dom'
        export function App() {
            const [n, set] = dom.useState(0)
            function relay(value) { return put(value) }
            const invoke = relay
            const put = set
            const bound = put.bind(null)
            const a = invoke(n + 1)
            const b = put.call(null, n + 1)
            const c = bound(n + 1)
            const d = set.apply(null, [n + 1])
            return <p>{n}</p>
        }"#,
        AutomaticJsxOptions::production(),
    );
    assert!(!code.contains("derive as "), "{code}");
}

#[test]
fn a_possible_writer_cannot_be_elided_by_lazy_evaluation() {
    let code = compile(
        r#"import {useState} from '@crab-dev/aot-dom'
        export function App() {
            const [n, set] = useState(0)
            const selected = enabled ? set : ignore
            const fallback = external ?? selected
            const last = (prepare(), set)
            const first = selected(n + 1)
            const second = fallback(n + 1)
            const third = last(n + 1)
            return <p>{n}</p>
        }"#,
        AutomaticJsxOptions::production(),
    );
    assert!(!code.contains("derive as "), "{code}");
}
