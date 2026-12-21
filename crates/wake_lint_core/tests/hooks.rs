use wake_lint_core::{LintOptions, RuleLevel, SourceType, lint_text};

fn options() -> LintOptions {
    LintOptions {
        recommended: false,
        rules: [("aot-dom/rules-of-hooks".into(), RuleLevel::Error.into())].into(),
        ..Default::default()
    }
}

fn check(source: &str) -> Vec<(String, String)> {
    let result = lint_text(source, SourceType::Tsx, &options()).unwrap();
    assert!(
        result.parse_diagnostics.is_empty(),
        "{:?}",
        result.parse_diagnostics
    );
    result
        .diagnostics
        .into_iter()
        .map(|d| {
            assert!(d.fix.is_none());
            (
                source[d.start as usize..d.end as usize].into(),
                d.message_id,
            )
        })
        .collect()
}

#[test]
fn hooks_use_original_import_and_function_identities() {
    let source = r#"import {useState as state} from '@crab-dev/aot-dom';
import * as DOM from '@crab-dev/aot-dom'; import {useStore as store} from './store';
function App() { state(0); DOM.useEffect(() => {}); store(); return <div/>; }
const Other = () => DOM.useState(1);
export default () => { state(4); return null; };
function useMine() { state(5); }
function ordinary(state) { state(6); const local = {useState(){}}; local.useState(7); }
function invalid() { state(8); }
const wrong = function named() { state(9); };
function callbackOwner() { wrap(() => state(10)); }
"#;
    assert_eq!(
        check(source),
        [
            ("state(8)".into(), "context".into()),
            ("state(9)".into(), "context".into()),
            ("state(10)".into(), "context".into())
        ]
    );
}

#[test]
fn hooks_report_paths_early_returns_short_circuit_and_optional_calls() {
    let source = r#"import {useState as h} from '@crab-dev/aot-dom';
function A(x) { if (x) h(1); }
function B(x) { if (x) return null; h(2); }
function C(x) { x && h(3); x?.f(h(4)); }
function D(x) { if (x) throw Error(); h(5); }
function E() { if (false) h(6); h(7); }
function F(x) { for (let n = h(8); x;) { h(9); break; } }
function G(x) { switch(x) { case 1: h(10); break; default: break; } }
function H(x) { (x?.f)(h(11)); }
"#;
    assert_eq!(
        check(source),
        [
            ("h(1)".into(), "conditional".into()),
            ("h(2)".into(), "conditional".into()),
            ("h(3)".into(), "conditional".into()),
            ("h(4)".into(), "conditional".into()),
            ("h(9)".into(), "loop".into()),
            ("h(10)".into(), "conditional".into()),
        ]
    );
}

#[test]
fn hooks_reject_callbacks_classes_parameters_async_and_exceptions() {
    let source = r#"import {useState as h} from '@crab-dev/aot-dom';
h(0);
function App(x = h(1)) { [1].map(() => h(2)); try { h(3); } catch { h(4); } finally { h(5); } }
async function Async() { h(6); }
function* Generator() { h(7); }
class Thing { App() { h(8); } value = h(9); static { h(10); } }
"#;
    assert_eq!(
        check(source),
        [
            ("h(0)".into(), "context".into()),
            ("h(1)".into(), "parameters".into()),
            ("h(2)".into(), "context".into()),
            ("h(3)".into(), "exception".into()),
            ("h(4)".into(), "exception".into()),
            ("h(5)".into(), "exception".into()),
            ("h(6)".into(), "async".into()),
            ("h(7)".into(), "generator".into()),
            ("h(8)".into(), "context".into()),
            ("h(9)".into(), "context".into()),
            ("h(10)".into(), "context".into()),
        ]
    );
}

#[test]
fn core_hook_identity_is_resolved_through_const_aliases_only() {
    let source = r#"import {useState as init} from '@crab-dev/aot-dom';
import * as UI from '@crab-dev/aot-dom';
import {useState as unrelated} from './foreign';
const state = init, alias = state, ref = UI.useRef;
function App(x) { if (x) { alias(1); ref(2); unrelated(3); } }
function ordinary(alias) { alias(4); }
"#;
    assert_eq!(
        check(source),
        [
            ("alias(1)".into(), "conditional".into()),
            ("ref(2)".into(), "conditional".into()),
        ]
    );
}

#[test]
fn list_core_hook_requires_the_dom_import_even_under_aliases() {
    let source = r#"import * as UI from '@crab-dev/aot-dom';
import {useList as foreign} from './other';
const rows = UI.useList;
function App(ok) { if (ok) { rows([]); foreign([]); } }
function Fake(rows) { if (ok) { rows([]); } }
"#;
    assert_eq!(check(source), [("rows([])".into(), "conditional".into())]);
}

#[test]
fn use_event_from_a_user_module_follows_custom_hook_rules() {
    let source = r#"import {useEvent as listen} from './events';
function App(enabled) { if (enabled) listen(); }
"#;
    assert_eq!(check(source), [("listen()".into(), "conditional".into())]);
}

#[test]
fn hook_conventions_and_original_ts_bindings_exclude_synthetic_lowering() {
    let source = r#"function useLocal() {} function use1() {}
function App<T>(p: T) { useLocal(); use1(); const useLocal = () => {}; }
function ordinary() { useLocal(); use1(); }
namespace N { export const value = 1; }
declare function useMissing(): void;
function Incomplete() { if (flag) useMissing(); }
"#;
    assert_eq!(
        check(source),
        [
            ("useLocal()".into(), "context".into()),
            ("use1()".into(), "context".into())
        ]
    );
}

#[test]
fn call_analysis_budget_failure_is_typed_and_disabled_rules_do_not_build_graphs() {
    let source = format!("function App() {{ {} }}", "ordinary();".repeat(60_000));
    let error = lint_text(&source, SourceType::Module, &options()).unwrap_err();
    assert!(
        matches!(error, wake_lint_core::LintError::Analysis(_)),
        "{error}"
    );
    let options = LintOptions {
        recommended: false,
        ..Default::default()
    };
    assert!(
        lint_text(&source, SourceType::Module, &options)
            .unwrap()
            .diagnostics
            .is_empty()
    );
}

#[test]
fn wrappers_do_not_grant_hook_context_and_assigned_or_for_bound_components_keep_it() {
    let source = r#"import {useState as h} from '@crab-dev/aot-dom';
const First = wrap(function render(props, ref) { h(0); return null; });
const Second = wrap(() => { h(1); return null; });
let App; App = () => { h(2); };
for (const Other = () => { h(3); }; false;) {}
const Invalid = function plain() { h(4); };
"#;
    assert_eq!(
        check(source),
        [
            ("h(0)".into(), "context".into()),
            ("h(1)".into(), "context".into()),
            ("h(4)".into(), "context".into()),
        ]
    );
}

#[test]
fn synchronous_null_write_invalidates_only_the_matched_state_guard() {
    let source = r#"import {useState as state} from '@crab-dev/aot-dom';
function App() {
  const [user, clear] = state<User | null>(null);
  const [other, reset] = state<User | null>(null);
  function selected() {
    if (user) { clear(null); consume(user.name) }
    if (other) { reset(null); return other["title"] }
  }
  function avoidFalsePositives(clear) {
    if (user) { clear(null); user.first }
    if (user) { reset(null); user.second }
    if (other) { const old = other; reset(null); consume(old.name) }
    if (other) { reset(null); consume(other?.name) }
    if (other) { reset(null); if (other) consume(other.name) }
    if (other) { reset(null); reset(old); consume(other.name) }
    if (other) { reset(null); queue(() => other.name) }
    if (other) { reset(null); work(); consume(other.name) }
  }
}
"#;
    let opts = LintOptions {
        recommended: false,
        presets: vec!["aot-dom@1".into()],
        ..Default::default()
    };
    let result = lint_text(source, SourceType::Tsx, &opts).unwrap();
    assert!(
        result.parse_diagnostics.is_empty(),
        "{:?}",
        result.parse_diagnostics
    );
    let found: Vec<_> = result
        .diagnostics
        .iter()
        .map(|d| {
            assert_eq!(d.rule_id, "aot-dom/no-stale-narrowing");
            assert!(d.fix.is_none());
            &source[d.start as usize..d.end as usize]
        })
        .collect();
    assert_eq!(found, ["user.name", r#"other["title"]"#]);
}

#[test]
fn dynamic_hook_targets_are_diagnosed_but_plain_functions_remain_values() {
    let source = r#"import {useState as state, useRef} from '@crab-dev/aot-dom';
function useOwn() { return state(1); }
function App(condition) {
  const choose = condition ? state : useRef;
  const alias = choose;
  alias(0);
  (condition ? useOwn : useRef)(0);
  const ordinary = condition ? read : write;
  ordinary();
  if (false) choose(2);
}"#;
    assert_eq!(
        check(source),
        [
            ("alias(0)".into(), "dynamic".into()),
            ("(condition ? useOwn : useRef)(0)".into(), "dynamic".into()),
        ]
    );
}

#[test]
fn mutation_checks_use_symbol_identity_and_only_follow_member_writes() {
    let source = r#"import * as dom from '@crab-dev/aot-dom';
function App() {
  const [profile, update] = dom.useState({user: {name:'example'}, age: 0});
  const [list] = dom.useState([]);
  const ref = dom.useRef(null);
  function onClick() {
    profile.user.name = 'no';
    profile.age++;
    delete profile.user;
    list[0] += 1;
    update({...profile, age: 1});
    ref.current = 1;
    const snapshot = {...profile};
    snapshot.age++;
  }
  function shadow(profile) { profile.user.name = 'ok'; }
}"#;
    let opts = LintOptions {
        recommended: false,
        presets: vec!["aot-dom".into()],
        ..Default::default()
    };
    let result = lint_text(source, SourceType::Tsx, &opts).unwrap();
    assert!(
        result.parse_diagnostics.is_empty(),
        "{:?}",
        result.parse_diagnostics
    );
    let found: Vec<_> = result
        .diagnostics
        .iter()
        .map(|d| {
            assert_eq!(d.rule_id, "aot-dom/no-state-mutation");
            assert_eq!(d.message_id, "mutation");
            &source[d.start as usize..d.end as usize]
        })
        .collect();
    assert_eq!(
        found,
        [
            "profile.user.name",
            "profile.age",
            "profile.user",
            "list[0]"
        ]
    );
}

#[test]
fn explicit_null_guards_catch_invalidated_narrowing_and_keep_snapshots() {
    let source = r#"import {useState} from '@crab-dev/aot-dom'
    function View(){
        const [name,set]=useState<string|null>('a')
        function clear(){
            if(name!==null){set(null);name.toUpperCase()}
            if(null!=name){const old=name;set(null);old.toUpperCase()}
            if(null!=name){set(null);return name.length}
        }
    }"#;
    let opts = LintOptions {
        recommended: false,
        presets: vec!["aot-dom@1".into()],
        ..Default::default()
    };
    let result = lint_text(source, SourceType::Tsx, &opts).unwrap();
    assert_eq!(
        result
            .diagnostics
            .iter()
            .filter(|d| d.rule_id == "aot-dom/no-stale-narrowing")
            .count(),
        2,
        "{:?}",
        result.diagnostics
    );
}

#[test]
fn shared_dom_semantics_examples_pass_the_aot_preset() {
    let source = include_str!("../../wake_test/tests/aot_dom_conformance/semantics.test.tsx");
    let opts = LintOptions {
        recommended: false,
        presets: vec!["aot-dom@1".into()],
        ..Default::default()
    };
    let result = lint_text(source, SourceType::Tsx, &opts).unwrap();
    assert!(
        result.parse_diagnostics.is_empty(),
        "{:?}",
        result.parse_diagnostics
    );
    assert!(result.diagnostics.is_empty(), "{:?}", result.diagnostics);
}

#[test]
fn implicit_snapshot_warnings_distinguish_global_calls_from_imported_calculations() {
    let source = r#"import {useState} from '@crab-dev/aot-dom'
    import {format} from './utils'
    function Page(){
      const [n,set]=useState(1)
      const double=n*2
      const stale=register(double)
      const ticket=service.register(n)
      const subscribed=source.subscribe(n)
      const live=format(n)
      const previous=() => {const saved=format(n);set(n+1);return saved}
      return <p>{stale}{live}</p>
    }"#;
    let opts = LintOptions {
        recommended: false,
        presets: vec!["aot-dom@1".into()],
        ..Default::default()
    };
    let result = lint_text(source, SourceType::Tsx, &opts).unwrap();
    let found: Vec<_> = result
        .diagnostics
        .iter()
        .filter(|d| d.rule_id == "aot-dom/no-implicit-snapshot")
        .map(|d| &source[d.start as usize..d.end as usize])
        .collect();
    assert_eq!(
        found,
        [
            "register(double)",
            "service.register(n)",
            "source.subscribe(n)"
        ]
    );
}
