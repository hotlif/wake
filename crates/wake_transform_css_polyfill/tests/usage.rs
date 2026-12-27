use wake_browserslist::{BrowserTarget, TargetEnv};
use wake_transform_css_polyfill::CssPolyfills;
fn target(name: &str, version: &str) -> TargetEnv {
    TargetEnv::new(vec![BrowserTarget::new(name, version)]).with_polyfills(true)
}
const INPUT: &str = ".panel:has(> .ready){height:50dvh}";
#[test]
fn targets_and_usage_are_both_required() {
    for (browser, version, viewport, has) in [
        ("chrome", "69", true, true),
        ("edge", "105", true, false),
        ("and_chr", "108", false, false),
        ("firefox", "100", true, true),
        ("and_ff", "101", false, true),
        ("firefox", "121", false, false),
        ("safari", "15.3-15.5", true, true),
        ("ios_saf", "15.4", false, false),
        ("node", "18", false, false),
    ] {
        let env = target(browser, version);
        let out = CssPolyfills::new(&env).transform(INPUT.into());
        assert_eq!(
            out.runtime.contains("__wake_css_viewport__"),
            viewport,
            "{browser} {version}"
        );
        assert_eq!(
            out.runtime.contains("__wake_css_has__"),
            has,
            "{browser} {version}"
        );
        let off = env.with_polyfills(false);
        let disabled = CssPolyfills::new(&off).transform(INPUT.into());
        assert_eq!(disabled.css, INPUT);
        assert!(disabled.runtime.is_empty());
    }
}
#[test]
fn mixed_engines_combine_independent_gaps() {
    let env = TargetEnv::new(vec![
        BrowserTarget::new("firefox", "120"),
        BrowserTarget::new("chrome", "105"),
    ])
    .with_polyfills(true);
    let out = CssPolyfills::new(&env).transform(INPUT.into());
    assert!(
        out.runtime.contains("__wake_css_viewport__") && out.runtime.contains("__wake_css_has__")
    );
}
#[test]
fn ignore_lookalikes_and_unsupported_predicates() {
    let plan = CssPolyfills::new(&target("chrome", "69"));
    for input in [
        r#"/* 50dvh */.x{content:":has(.ok)";background:url(100dvh)}"#,
        "@supports (height:1dvh){.x{height:10vh}}",
        ".a:not(.b){opacity:0}",
        ".x{height:10vh;--dvh:1px}",
    ] {
        let original = input.to_owned();
        let ptr = original.as_ptr();
        let result = plan.transform(original);
        assert_eq!(result.css, input);
        assert_eq!(result.css.as_ptr(), ptr);
        assert!(result.runtime.is_empty());
    }
}
#[test]
fn viewport_only_rewrites_dimension_tokens() {
    let input = "@media screen{.a{--h:50DVH;height:calc(100svh - 2px);margin:-3.5lvw!important;width:20dvw}}";
    let out = CssPolyfills::new(&target("chrome", "69")).transform(input.into());
    for unit in ["dvh", "svh", "lvw", "dvw"] {
        assert!(
            out.css.contains(&format!("var(--wake-{unit}, 1{unit})")),
            "{}",
            out.css
        );
    }
    assert!(!out.runtime.contains("__wake_css_has__"));
    assert!(out.css.contains("!important"));
}
#[test]
fn has_only_preserves_native_rules_and_deduplicates_predicates() {
    let input = ".a:has(.ok){color:red}.b:has(.ok){color:blue}";
    let out = CssPolyfills::new(&target("chrome", "69")).transform(input.into());
    assert_eq!(out.runtime.matches("\".ok\"").count(), 1);
    assert_eq!(out.css.matches(":has(.ok)").count(), 2);
    assert_eq!(out.css.matches("[data-wake-has-").count(), 2);
    assert!(!out.runtime.contains("__wake_css_viewport__"));
}

#[test]
fn selective_fallbacks_are_safe_in_inline_scripts() {
    let plan = CssPolyfills::new(&target("chrome", "69"));
    let input = r#".x:has(> .子.active,+ [title="</script>"]){width:min(var(--w),50vw)}"#;
    let out = plan.transform(input.into());
    assert!(out.css.contains("[data-wake-has-") && out.css.contains("--wake-math-"));
    assert!(!out.runtime.contains("</script>"));
    assert!(out.runtime.contains("子.active"));
    assert!(!out.runtime.contains("installSubgrid"));
    let out =
        plan.transform(".a{width:clamp(1px,var(--n),30px);color:oklch(var(--l) .1 20)}".into());
    assert!(out.runtime.contains("installMath") && out.runtime.contains("installColors"));
    assert_eq!(out.runtime.matches("function watch(").count(), 1);
    assert!(!out.runtime.contains("installHas"));
    let modern = CssPolyfills::new(&target("chrome", "130")).transform(input.into());
    assert!(modern.runtime.is_empty());
    assert_eq!(modern.css, input);
}

#[test]
fn warn_only_for_real_unsupported_declarations() {
    let input =
        ".x{content:'subgrid';scrollbar-gutter:stable;text-wrap:balance;content-visibility:auto}";
    let out = CssPolyfills::new(&target("chrome", "69")).transform(input.into());
    assert_eq!(out.warnings.len(), 3);
    assert!(out.runtime.contains("installBalance"));
    assert!(out.css.contains("data-wake-balance"));
    assert!(!out.runtime.contains("installSubgrid"));
    assert!(out.css.starts_with(input));
    assert!(
        CssPolyfills::new(&target("firefox", "130"))
            .transform(input.into())
            .warnings
            .is_empty()
    );
}

#[test]
fn subgrid_is_gated_per_engine() {
    let css = ".c{grid-template-columns:subgrid;grid-column:span 2}";
    for (browser, version, needed) in [
        ("chrome", "116", true),
        ("chrome", "117", false),
        ("firefox", "71", false),
        ("safari", "15", true),
        ("safari", "16", false),
    ] {
        let out = CssPolyfills::new(&target(browser, version)).transform(css.into());
        assert_eq!(out.runtime.contains("installSubgrid"), needed);
        assert_eq!(out.css.contains("--wake-grid-"), needed);
    }
}

#[test]
fn balance_only_ships_for_real_usage_on_missing_targets() {
    let input = ".title{text-wrap:balance}";
    for (engine, version, usage, expected) in [
        ("chrome", "69", true, true),
        ("chrome", "114", true, false),
        ("firefox", "120", true, true),
        ("firefox", "121", true, false),
        ("safari", "17.4", true, true),
        ("safari", "17.5", true, false),
        ("chrome", "69", false, false),
    ] {
        let plan = CssPolyfills::new(&target(engine, version).with_polyfills(usage));
        let out = plan.transform(input.into());
        assert_eq!(
            out.runtime.contains("installBalance"),
            expected,
            "{engine} {version}"
        );
        assert_eq!(out.css.contains("data-wake-balance"), expected);
        for untouched in [
            ".x{content:'text-wrap:balance'}",
            ".x{text-wrap:nowrap}",
            ".x{overflow:clip;content-visibility:hidden;scrollbar-gutter:stable}",
        ] {
            assert!(plan.transform(untouched.into()).runtime.is_empty());
        }
    }
}

#[test]
fn size_queries_require_valid_conditions_and_an_unsupported_target() {
    let plan = CssPolyfills::new(&target("chrome", "69"));
    let css = "@container panel (100px <= inline-size < 200px) and (height > 0){.x,.y{color:red}}";
    let out = plan.transform(css.into());
    assert!(out.runtime.contains("installQueries") && out.runtime.contains("inline-size"));
    assert!(
        out.css.contains(".x[data-wake-container-") && out.css.contains(".y[data-wake-container-")
    );
    assert!(out.warnings.is_empty());
    for invalid in [
        "(100px < width > 180px)",
        "(width > 5deg)",
        "(width > 0) and",
        "style(--foo: bar)",
    ] {
        let src = format!("@container {invalid}{{.x{{color:red}}}}");
        let out = plan.transform(src.clone());
        assert_eq!(out.css, src);
        assert!(out.runtime.is_empty());
        assert!(!out.warnings.is_empty());
    }
    for (engine, v) in [("chrome", "105"), ("safari", "16"), ("firefox", "110")] {
        let out = CssPolyfills::new(&target(engine, v)).transform(css.into());
        assert_eq!(out.css, css);
        assert!(out.runtime.is_empty());
    }
}

#[test]
fn relative_branches_and_counting_do_not_split_quoted_selectors() {
    let input = r#".panel:has(> [title="a > b, c"] + .item .leaf){opacity:.5}.panel:nth-last-child(-n+2 of .item){color:red}"#;
    let out = CssPolyfills::new(&target("chrome", "69")).transform(input.into());
    assert!(out.runtime.contains("a > b, c") && out.runtime.contains(r#""+",".item"," ",".leaf""#));
    assert!(out.css.contains("data-wake-nth-"));
    assert!(!out.runtime.contains("installMath"));
    let modern = CssPolyfills::new(&target("chrome", "130")).transform(input.into());
    assert_eq!(modern.css, input);
    assert!(modern.runtime.is_empty());
}

#[test]
fn nested_math_is_selective_and_does_not_overlap_viewport_edits() {
    let plan = CssPolyfills::new(&target("chrome", "69"));
    let out = plan.transform(
        ".box{width:min(10dvw, calc(3 * var(--n, 5px) + 2px));height:calc(2lh + 1dvh)}".into(),
    );
    assert_eq!(out.css.matches("var(--wake-math-").count(), 2);
    assert!(out.runtime.contains("installMath") && out.runtime.contains("installViewport"));
    assert!(out.css.contains("var(--wake-dvh") && !out.css.contains("var(--wake-dvw"));
    for input in [
        ".x{width:calc(2px + 3px)}",
        ".x{content:'min(10px,20px)'}",
        ".x{width:min(2px,unknown(2px))}",
    ] {
        assert!(plan.transform(input.into()).runtime.is_empty());
    }
}

#[test]
fn missing_container_units_inside_native_functions_load_only_math() {
    let plan = CssPolyfills::new(&target("chrome", "100"));
    let out = plan.transform(".panel{width:min(200px, 50cqi)}".into());
    assert!(out.css.contains("min(200px, var(--wake-math-"));
    assert!(out.runtime.contains("installMath"));
    assert!(!out.runtime.contains("installQueries") && !out.runtime.contains("installViewport"));
}

#[test]
fn clip_runtime_only_for_eligible_dual_axis_rules() {
    let plan = CssPolyfills::new(&target("chrome", "69"));
    let output = plan.transform_split(".panel{overflow:clip}".into(), "/", true);
    assert!(output.runtime.contains("supports('overflow','clip')"));
    assert!(output.css.contains(".panel[data-wake-clip-"));
    assert_eq!(output.assets.len(), 2);
    assert!(output.assets[0].0.starts_with("wake-css-clip-"));
    for input in [
        ".panel{overflow-x:clip}",
        ".panel{overflow:clip;contain:size}",
        ".panel{overflow:clip;overflow:auto}",
    ] {
        assert!(plan.transform(input.into()).runtime.is_empty());
    }
    assert!(
        CssPolyfills::new(&target("chrome", "156"))
            .transform(".panel{overflow:clip}".into())
            .runtime
            .is_empty()
    );
}

#[test]
fn inactive_gutter_only_for_stable_auto_on_missing_targets() {
    let plan = CssPolyfills::new(&target("chrome", "69"));
    let css = ".box{overflow:auto;scrollbar-gutter:stable}";
    let out = plan.transform_split(css.into(), "/", true);
    assert_eq!(out.assets.len(), 2);
    assert!(out.assets[0].0.starts_with("wake-css-gutter-"));
    assert!(out.css.contains("[data-wake-gutter-"));
    assert!(
        out.runtime
            .contains("supports('scrollbar-gutter','stable')")
    );
    for other in [
        ".box{overflow:auto;scrollbar-gutter:stable;overflow-y:hidden}",
        ".box{scrollbar-gutter:stable}",
        ".box{overflow:auto;scrollbar-gutter:auto}",
        ".box{overflow:scroll;scrollbar-gutter:stable}",
    ] {
        assert!(plan.transform(other.into()).runtime.is_empty());
    }
    assert!(
        CssPolyfills::new(&target("chrome", "156"))
            .transform(css.into())
            .runtime
            .is_empty()
    );
}

#[test]
fn split_installers_share_one_content_addressed_observer() {
    let plan = CssPolyfills::new(&target("chrome", "69"));
    let out = plan.transform_split(
        ".a{overflow:clip}.b{text-wrap:balance}".into(),
        "/assets/",
        true,
    );
    let (watch, source) = out
        .assets
        .iter()
        .find(|(name, _)| name.starts_with("wake-css-watch-"))
        .unwrap();
    assert_eq!(out.assets.len(), 3);
    assert!(String::from_utf8_lossy(source).contains("new w.MutationObserver"));
    for (name, bytes) in &out.assets {
        if name != watch {
            let js = String::from_utf8_lossy(bytes);
            assert!(js.contains(&format!("./{watch}")));
            assert!(!js.contains("new w.MutationObserver"));
        }
    }
    assert!(!out.runtime.contains(watch));
    let viewport = plan.transform_split(".a{height:10dvh}".into(), "/assets/", true);
    assert_eq!(viewport.assets.len(), 1);
    assert!(viewport.assets[0].0.starts_with("wake-css-viewport-"));
}
