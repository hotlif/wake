use super::*;
#[test]
fn improvements_cannot_hide_regressions() {
    let before = [("a", "pass"), ("b", "fail"), ("c", "pass")];
    let after = [("a", "skip"), ("b", "pass"), ("d", "pass")];
    assert_eq!(
        changes(
            &before
                .into_iter()
                .map(|(a, b)| (a.to_owned(), b.to_owned()))
                .collect(),
            &after
                .into_iter()
                .map(|(a, b)| (a.to_owned(), b.to_owned()))
                .collect()
        ),
        ["a", "c", "d"]
    );
}

#[test]
fn rewriting_baseline_does_not_hide_lost_passes() {
    let make = |status: &str| Baseline {
        revision: "pinned".into(),
        inputs: String::new(),
        results: BTreeMap::from([("x".into(), status.into())]),
    };
    let base = make("pass");
    assert_eq!(base.lost_passes(&make("fail:parse")), ["x"]);
    assert_eq!(base.lost_passes(&make("skip:options")), ["x"]);
    let mut removed = make("pass");
    removed.results.clear();
    assert_eq!(base.lost_passes(&removed), ["x"]);
    assert!(make("fail:parse").lost_passes(&base).is_empty());
}

#[test]
fn prior_pass_filter_is_babel_specific() {
    assert!(!suites::in_scope("babel", "flow/expect-plugin/input.js"));
    assert!(suites::in_scope(
        "babel",
        "es2022/nested-control-flow/input.js"
    ));
    assert!(suites::in_scope("babel", "jsx/errors/no-flow/input.js"));
    assert!(suites::in_scope("typescript", "compiler/flow/input.ts"));
}
