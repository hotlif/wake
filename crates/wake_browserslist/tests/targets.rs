use wake_browserslist::{BrowserTarget, EcmaFeature, PolyfillSet, Targets};

#[cfg(feature = "query")]
#[test]
fn queries_keep_only_the_lowest_version_for_planning() {
    let targets = Targets::resolve(["chrome >= 70", "firefox 74"]).unwrap();
    assert_eq!(
        targets.targets(),
        [
            BrowserTarget::new("chrome", "70"),
            BrowserTarget::new("firefox", "74")
        ]
    );
    assert!(
        targets
            .required_syntax()
            .contains(EcmaFeature::OptionalChaining)
    );
    assert!(
        !Targets::resolve(["> 0.5%", "last 2 versions", "not dead"])
            .unwrap()
            .targets()
            .is_empty()
    );
    assert!(Targets::resolve(["invalid browser"]).is_err());
}
#[test]
fn usage_intersects_missing_capabilities() {
    let old = Targets::new(vec![BrowserTarget::new("chrome", "70")]);
    let missing = old.required_polyfills();
    let used = PolyfillSet::from_modules([
        "es.array.to-sorted",
        "es.object.from-entries",
        "es.promise.all-settled",
    ])
    .unwrap();
    assert_eq!(
        (used & missing).iter().collect::<Vec<_>>(),
        [
            "es.array.to-sorted",
            "es.object.from-entries",
            "es.promise.all-settled"
        ]
    );
    assert!(PolyfillSet::from_modules(["es.typo"]).is_err());
    assert!(
        !Targets::new(vec![BrowserTarget::new("firefox", "115")])
            .required_polyfills()
            .contains("es.array.to-sorted")
    );
    assert!(
        Targets::new(vec![
            BrowserTarget::new("firefox", "115"),
            BrowserTarget::new("ios_saf", "15.2-15.3")
        ])
        .required_polyfills()
        .contains("es.array.to-sorted")
    );
}
#[test]
fn conservative_targets_and_esnext() {
    assert_eq!(Targets::esnext().required_polyfills().iter().count(), 0);
    let unknown = Targets::new(vec![BrowserTarget::new("other", "1")]);
    assert_eq!(unknown.required_polyfills().iter().count(), 109);
    assert!(
        unknown
            .required_syntax()
            .contains(EcmaFeature::PrivateFields)
    );
}

#[test]
fn every_pinned_module_is_addressable_by_name() {
    let names = PolyfillSet::modules();
    assert_eq!(names.len(), 109);
    assert!(names.windows(2).all(|pair| pair[0] < pair[1]));
    assert!(names.iter().all(|name| name.starts_with("es.")));
    let all = PolyfillSet::from_modules(names).unwrap();
    assert_eq!(all.iter().collect::<Vec<_>>(), names);
    assert!((all & Targets::esnext().required_polyfills()).is_empty());
    assert!((PolyfillSet::default() & Targets::baseline().required_polyfills()).is_empty());
}

#[test]
fn syntax_overrides_do_not_change_runtime_support() {
    let mut target = Targets::new(vec![BrowserTarget::new("chrome", "70")]);
    let runtime = target.required_polyfills();
    let key = target.fingerprint();
    target
        .apply_overrides([] as [&str; 0], ["transform-optional-chaining"])
        .unwrap();
    assert!(
        !target
            .required_syntax()
            .contains(EcmaFeature::OptionalChaining)
    );
    assert_ne!(target.fingerprint(), key);
    assert_eq!(runtime, target.required_polyfills());
}

#[cfg(feature = "query")]
#[test]
fn query_results_reach_the_same_syntax_and_api_planner() {
    let selected = Targets::resolve(["chrome 70", "chrome 85", "not chrome 70"]).unwrap();
    assert_eq!(selected.targets(), [BrowserTarget::new("chrome", "85")]);
    assert!(
        !selected
            .required_syntax()
            .contains(EcmaFeature::OptionalChaining)
    );
    assert!(
        !selected
            .required_polyfills()
            .contains("es.promise.all-settled")
    );
    assert!(selected.required_polyfills().contains("es.array.to-sorted"));
    assert!(Targets::resolve(["chrome 70", "not chrome 70"]).is_err());
}

#[test]
fn chrome_69_bounds_all_engines() {
    let floor = Targets::new(vec![BrowserTarget::new("chrome", "69")]);
    for engine in ["chrome", "safari", "firefox", "unknown"] {
        let old = Targets::new(vec![BrowserTarget::new(engine, "1")]);
        assert_eq!(old.required_syntax(), floor.required_syntax());
        assert_eq!(old.required_polyfills(), floor.required_polyfills());
    }
    assert!(!floor.required_polyfills().contains("es.promise"));
    assert!(
        floor
            .required_polyfills()
            .contains("es.promise.all-settled")
    );
    assert!(EcmaFeature::from_babel_plugin("transform-arrow-functions").is_none());
}
