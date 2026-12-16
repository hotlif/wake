use wake_lint_core::{LintDiagnostic, LintOptions, RuleLevel, SourceType, lint_text};
const RULE: &str = "aot-dom/exhaustive-deps";
fn check_with(source: &str, custom: &str) -> Vec<LintDiagnostic> {
    let mut options = LintOptions {
        recommended: false,
        ..Default::default()
    };
    options.rules.insert(
        RULE.into(),
        serde_json::from_value(
            serde_json::json!({"level":"error", "options":{"additional_effect_hooks":custom}}),
        )
        .unwrap(),
    );
    let result = lint_text(source, SourceType::Tsx, &options).unwrap();
    assert!(
        result.parse_diagnostics.is_empty(),
        "{:?}",
        result.parse_diagnostics
    );
    assert!(result.diagnostics.iter().all(|d| d.fix.is_none()));
    result.diagnostics
}
fn check(source: &str) -> Vec<LintDiagnostic> {
    check_with(source, "")
}
fn messages(source: &str) -> Vec<String> {
    check(source).into_iter().map(|d| d.message).collect()
}

#[test]
fn captures_use_original_symbols_static_paths_and_nested_callbacks() {
    let source = r#"import {useLayoutEffect as effect} from '@crab-dev/aot-dom'; const external = 1;
function App(props, key) { const local = props.value;
 effect(() => { consume(props.user.name, local, external); const inside = 1; consume(inside); queue(() => consume(props.extra)); }, [props.user]);
 effect(() => { consume(props.user.name); }, [props]);
 effect(() => { consume(props[key]); }, [props]);
}"#;
    let diagnostics = messages(source);
    assert_eq!(diagnostics.len(), 3, "{diagnostics:?}");
    assert!(diagnostics.iter().any(|d| d.contains("'local'")));
    assert!(diagnostics.iter().any(|d| d.contains("'props.extra'")));
    assert!(diagnostics.iter().any(|d| d.contains("'key'")));
}

#[test]
fn string_ambient_names_do_not_hide_local_hook_captures() {
    let source = r#"declare module 'ambient' { const value:number; }
import {useLayoutEffect} from '@crab-dev/aot-dom';
function App() { const value = 1; useLayoutEffect(() => consume(value), [value]); }"#;
    assert!(check(source).is_empty());
}

#[test]
fn stable_aot_dom_outputs_literals_and_capture_free_function_groups_are_exempt() {
    let source = r#"import {useLayoutEffect as effect, useState as state, useCell, useRef} from '@crab-dev/aot-dom';
function App(p) { const [value, set] = state(0); const [s, dispatch] = useCell(0);
 const ref = useRef(null); const literal = 1;
 function first() { return second(); } function second() { return first(); }
 const helper = () => external();
 effect(() => { set(1); dispatch(1); consume(ref.current, literal, first, helper); }, []);
 effect(() => consume(value, s, p), []);
}"#;
    let diagnostics = messages(source);
    assert_eq!(diagnostics.len(), 3, "{diagnostics:?}");
    for name in ["value", "s", "p"] {
        assert!(diagnostics.iter().any(|d| d.contains(&format!("'{name}'"))));
    }
}

#[test]
fn dependency_entries_distinguish_effect_extras_duplicates_mutable_and_external_values() {
    let source = r#"import {useLayoutEffect, useRef} from '@crab-dev/aot-dom'; const moduleValue = 1;
function App(p, extra) { const ref = useRef(null);
 useLayoutEffect(() => consume(p), [p, extra]);
 useLayoutEffect(() => consume(p), [p, p, moduleValue, ref.current]);
}"#;
    let result = check(source);
    assert_eq!(
        result
            .iter()
            .map(|d| d.message_id.as_str())
            .collect::<Vec<_>>(),
        ["duplicate", "external", "mutable"]
    );
}

#[test]
fn dynamic_arrays_unknown_callbacks_and_async_effects_report() {
    let source = r#"import {useLayoutEffect} from '@crab-dev/aot-dom';
function App(p, callback, deps) {
 useLayoutEffect(() => consume(p)); const named=[p]; useLayoutEffect(()=>consume(p),named); useLayoutEffect(() => p, () => [p]);
 useLayoutEffect(callback, []); useLayoutEffect(() => p, deps); useLayoutEffect(() => p, [...deps]);
 useLayoutEffect(async () => { await consume(p); }, [p]);
}"#;
    let result = check(source);
    assert_eq!(
        result
            .iter()
            .map(|d| d.message_id.as_str())
            .collect::<Vec<_>>(),
        ["unknown-callback", "dynamic", "dynamic", "async"]
    );
}

#[test]
fn local_callbacks_shadowing_and_custom_effect_aliases_keep_real_identities() {
    let source = r#"import {useLayoutEffect as effect} from '@crab-dev/aot-dom'; import {useObserve as observe} from 'store';
function App(props) {
 const callback = () => consume(props.name);
 effect(callback, []); observe(() => consume(props.age), []);
 function shadow(effect) { effect(() => consume(props), []); }
 const fake = {useLayoutEffect(){}}; fake.useLayoutEffect(() => consume(props), []);
}"#;
    assert_eq!(check(source).len(), 1);
    let custom = check_with(source, "^useObserve$");
    assert_eq!(custom.len(), 2);
    assert!(custom[0].message.contains("'props.name'"));
    assert!(custom[1].message.contains("'props.age'"));
    let options = LintOptions {
        recommended: false,
        rules: [(
            RULE.into(),
            serde_json::from_value(
                serde_json::json!({"level":"off", "options":{"additional_effect_hooks":"["}}),
            )
            .unwrap(),
        )]
        .into(),
        ..Default::default()
    };
    assert!(lint_text("", SourceType::Module, &options).is_err());
}

#[test]
fn reactive_function_captures_reassignments_and_writes_keep_their_identity() {
    let source = r#"import {useLayoutEffect} from '@crab-dev/aot-dom';
function App(p) { let value = 0; const callback = () => consume(p);
 function first() { second(); } function second() { first(); consume(p); }
 useLayoutEffect(() => { callback(); first(); value = 1; }, []);
 let changed = () => consume(p); changed = external; useLayoutEffect(changed, []);
}"#;
    let result = check(source);
    assert_eq!(result.len(), 3, "{result:?}");
    assert_eq!(
        result.iter().filter(|d| d.message_id == "missing").count(),
        2
    );
    assert_eq!(
        result
            .iter()
            .filter(|d| d.message_id == "unknown-callback")
            .count(),
        1
    );
}

#[test]
fn optional_paths_receiver_calls_readers_and_tsx_captures_are_original() {
    let source = r#"import * as R from '@crab-dev/aot-dom'; import {useLayoutEffect} from '@crab-dev/aot-dom';
function App<T>(props: T, ref) {
 useLayoutEffect(() => { props.service?.start(); consume(props.user?.name); }, [props.service, props.user]);
 useLayoutEffect(() => consume(props.id), () => []);
 R.useBeforeUpdate(() => <span>{props.title}</span>, []);
}"#;
    let result = messages(source);
    assert_eq!(result.len(), 2, "{result:?}");
    assert!(result[0].contains("'props.id'"));
    assert!(result[1].contains("'props.title'"));
}

#[test]
fn nested_ambient_value_captures_report_missing_when_scope_is_represented() {
    let source = "import {useLayoutEffect} from '@crab-dev/aot-dom'; function App() { { declare const ambient: number; useLayoutEffect(() => consume(ambient), []); } }";
    assert_eq!(
        check(source)
            .iter()
            .map(|d| d.message_id.as_str())
            .collect::<Vec<_>>(),
        ["missing"]
    );
    let options = LintOptions {
        recommended: false,
        rules: [(RULE.into(), RuleLevel::Off.into())].into(),
        ..Default::default()
    };
    assert!(
        lint_text(source, SourceType::TypeScript, &options)
            .unwrap()
            .diagnostics
            .is_empty()
    );
}

#[test]
fn ordinary_current_properties_callback_identity_and_parent_captures_are_precise() {
    let source = r#"import {useLayoutEffect} from '@crab-dev/aot-dom';
function App(props) {
 useLayoutEffect(() => consume(props.current), [props.current]);
 const callback = () => props.value;
 useLayoutEffect(callback, [callback]);
 useLayoutEffect(() => consume(props, props.value), []);
}"#;
    let result = messages(source);
    assert_eq!(result, ["Missing dependency 'props'."]);
}

#[test]
fn ordinary_locals_remain_live_across_effects() {
    let source = r#"import {useLayoutEffect} from '@crab-dev/aot-dom'; declare const ambient: number;
function App() { let value = 0; useLayoutEffect(() => { value = 1; }); useLayoutEffect(() => consume(ambient)); }"#;
    assert!(check(source).is_empty());
}

#[test]
fn explicit_cell_reader_dependencies_match_the_actual_binding() {
    let source = r#"import {useCell, useLayoutEffect} from '@crab-dev/aot-dom';
function App() {
 const [read, update] = useCell(0);
 useLayoutEffect(() => consume(read()), () => [read()]);
 useLayoutEffect(() => consume(read()), () => []);
 useLayoutEffect(() => consume(read()), () => [other()]);
}"#;
    let diagnostics = check(source);
    let ids: Vec<_> = diagnostics.iter().map(|d| d.message_id.as_str()).collect();
    assert_eq!(ids, ["missing", "dynamic"]);
}

#[test]
fn list_readers_match_their_effect_dependencies_only_by_identity() {
    let source = r#"import {useLayoutEffect as effect, useList as rows} from '@crab-dev/aot-dom';
import * as UI from '@crab-dev/aot-dom';
function App() {
 const [items, write, swap] = rows([]);
 const [other] = UI.useList([]);
 effect(() => { write([]); swap(0, 1); }, []);
 effect(() => consume(items(), other()), () => [items(), other()]);
 effect(() => consume(other()), () => [items()]);
 effect(() => consume(items()), () => [other()]);
}"#;
    assert_eq!(
        messages(source),
        ["Missing dependency 'other'.", "Missing dependency 'items'."]
    );
}

#[test]
fn foreign_and_reassigned_list_bindings_are_not_exempt() {
    let source = r#"import {useLayoutEffect as effect, useList} from '@crab-dev/aot-dom';
import {useList as rows} from './foreign';
function App() {
 const [items, write, swap] = rows([]);
 let [read, set] = useList([]);
 read = other;
 set = replace;
 effect(() => consume(read()), () => [read()]);
 effect(() => consume(items()), () => [items()]);
 effect(() => { set([]); swap(1, 2); }, []);
}"#;
    let diagnostics = check(source);
    let ids: Vec<_> = diagnostics.iter().map(|d| d.message_id.as_str()).collect();
    assert_eq!(ids, ["dynamic", "dynamic", "missing", "missing"]);
}

#[test]
fn effect_tracks_automatically_or_captures_once() {
    let result = check(
        r#"import {useEffect as run} from '@crab-dev/aot-dom';
    function App({price}) {
        run(()=>show(price)); run(()=>show(price), []);
        run(()=>show(price), [price]); run(()=>show(price), ()=>[price]);
        run(async ()=>show(price));
    }"#,
    );
    assert_eq!(
        result
            .iter()
            .map(|d| d.message_id.as_str())
            .collect::<Vec<_>>(),
        ["manual-deps", "manual-deps", "async"]
    );
}
