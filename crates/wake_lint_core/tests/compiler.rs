use wake_lint_core::{
    LintOptions, ModuleFile, ModuleGraph, ModuleId, ModuleResolution, SourceType, lint_text,
};
fn hints(source: &str) -> Vec<(String, String)> {
    let result = lint_text(source, SourceType::Tsx, &LintOptions::default()).unwrap();
    assert!(
        result.parse_diagnostics.is_empty(),
        "{:?}",
        result.parse_diagnostics
    );
    result
        .diagnostics
        .into_iter()
        .filter(|d| d.rule_id.starts_with("compiler/"))
        .map(|d| {
            assert!(d.fix.is_none());
            assert_eq!(serde_json::to_value(d.level).unwrap(), "info");
            (
                d.rule_id,
                source[d.start as usize..d.end as usize].to_owned(),
            )
        })
        .collect()
}
#[test]
fn default_hints_preserve_exports_jsx_and_observable_initializers() {
    let h = hints(
        "import {Widget, Other} from './ui.js';const x=run();function f(){} class Gone{} export const page=<Widget/>;",
    );
    assert_eq!(
        h.iter().map(|d| d.1.as_str()).collect::<Vec<_>>(),
        ["Other", "x", "f", "Gone"]
    );
    assert!(h.iter().all(|d| d.0 == "compiler/unused-binding"));
    assert!(hints("const x=1;eval('x');").is_empty());
    assert!(
        hints("// wake-lint-disable-next-line compiler/unused-binding\nconst unused=1;").is_empty()
    );
}
#[test]
fn dead_ranges_are_exact() {
    let h = hints("export function f(){if(false){go()} return true;after();}");
    assert_eq!(
        h,
        vec![
            ("compiler/dead-branch".into(), "{go()}".into()),
            ("compiler/unreachable".into(), "after();".into())
        ]
    );
}
#[test]
fn dynamic_access_uses_resolved_import() {
    let h = hints(
        "import * as api from './a.js';api[key]();api['known']();function use(api){return api[key]} export {use};",
    );
    assert_eq!(
        h,
        vec![(
            "compiler/dynamic-namespace-access".into(),
            "api[key]".into()
        )]
    );
}
#[test]
fn explicit_unused_rule_does_not_double_report() {
    let opts = serde_json::from_str(r#"{"rules":{"js/no-unused-vars":"warn"}}"#).unwrap();
    let d = lint_text("const x=1;", SourceType::Module, &opts)
        .unwrap()
        .diagnostics;
    assert_eq!(d.len(), 1);
    assert_eq!(d[0].rule_id, "js/no-unused-vars");
}
fn project(entry: &str, dep: &str) -> ModuleGraph {
    let file = |name: &str, text: &str| {
        ModuleFile::new(name.into(), name.into(), text.into(), SourceType::Module).unwrap()
    };
    let mut root = file("entry.js", entry);
    root.resolve(
        0,
        ModuleResolution::File {
            target: ModuleId(1),
            package: None,
        },
    )
    .unwrap();
    ModuleGraph::new(vec![root, file("dep.js", dep)]).unwrap()
}
#[test]
fn export_demand_and_discarded_calls_require_link_evidence() {
    let options=serde_json::from_str(r#"{"recommended":false,"rules":{"compiler/unused-export":"info","compiler/discarded-call":"info"}}"#).unwrap();
    let dep = "export const keep=1;export function make(){return 42} export const extra=2;";
    let graph = project(
        "import {make, keep} from './dep.js';make();console.log(keep);",
        dep,
    );
    let diagnostics = graph.lint(ModuleId(0), &options).unwrap().diagnostics;
    assert_eq!(diagnostics.len(), 1);
    assert_eq!(diagnostics[0].rule_id, "compiler/discarded-call");
    let d = graph.lint(ModuleId(1), &options).unwrap().diagnostics;
    assert!(
        d.iter()
            .any(|d| &dep[d.start as usize..d.end as usize] == "extra")
    );
    assert!(
        !d.iter()
            .any(|d| &dep[d.start as usize..d.end as usize] == "keep")
    );
    let graph = project(
        "import * as api from './dep.js';console.log(api[key]);",
        dep,
    );
    assert!(
        graph
            .lint(ModuleId(1), &options)
            .unwrap()
            .diagnostics
            .is_empty()
    );
}

#[test]
fn conservative_ranges_and_effect_guards() {
    assert_eq!(
        hints("export const x=true?run():skip();while(false){skip()}")
            .iter()
            .map(|d| d.1.as_str())
            .collect::<Vec<_>>(),
        ["skip()", "{skip()}"]
    );
    assert!(hints("using resource=open(); export function run(arg){let x=1; x=2;}").is_empty());
    let result = lint_text(
        "var publicValue=1;",
        SourceType::Script,
        &LintOptions::default(),
    )
    .unwrap();
    assert!(result.diagnostics.is_empty());
}
#[test]
fn graph_respects_effects_and_public_api() {
    let options=serde_json::from_str(r#"{"recommended":false,"rules":{"compiler/unused-export":"info","compiler/discarded-call":"info"}}"#).unwrap();
    for (entry, dep) in [
        (
            "import {f} from './dep.js';f();",
            "export function f(){log()}",
        ),
        (
            "import {f} from './dep.js';f(log());",
            "export function f(){return 1}",
        ),
        (
            "import {f} from './dep.js';export const value=f();",
            "export function f(){return 1}",
        ),
        (
            "export { f } from './dep.js';",
            "export function f(){return 1}",
        ),
        ("import('./dep.js');", "export function f(){return 1}"),
    ] {
        let graph = project(entry, dep);
        for id in [0, 1] {
            let d = graph.lint(ModuleId(id), &options).unwrap().diagnostics;
            assert!(d.is_empty(), "{entry}: {d:?}");
        }
    }
}
