use wake_transform_css_env::{BrowserTarget, CssEnv, TargetEnv};

fn targets(list: &[(&str, &str)]) -> CssEnv {
    CssEnv::new(&TargetEnv::new(
        list.iter()
            .map(|&(n, v)| BrowserTarget::new(n, v))
            .collect(),
    ))
}

fn chrome(css: &str) -> String {
    targets(&[("chrome", "69")]).transform(css.to_owned())
}

#[test]
fn no_work_keeps_original_bytes_and_allocation() {
    for (plan, text) in [
        (
            CssEnv::new(&TargetEnv::esnext()),
            ".a{inset:1px;&:hover{color:red}}",
        ),
        (targets(&[("node", "18")]), ".a{inset:1px}"),
        (
            targets(&[("chrome", "69")]),
            "/* untouched */ .a { display: flex; gap: 2px; }",
        ),
        (
            targets(&[("chrome", "130")]),
            ".a { inset: 0; &:hover { color: red } }",
        ),
    ] {
        let input = text.to_owned();
        let ptr = input.as_ptr();
        let result = plan.transform(input);
        assert_eq!(result, text);
        assert_eq!(result.as_ptr(), ptr);
    }
}

#[test]
fn alias_range_and_engine_union() {
    let input = ".a {user-select:none;inset:2px}";
    for (name, v, web, moz, inset) in [
        ("chrome", "69", false, false, true),
        ("and_chr", "87", false, false, false),
        ("edge", "86", false, false, true),
        ("firefox", "68", false, true, false),
        ("and_ff", "69", false, false, false),
        ("safari", "14.0-14.1", true, false, true),
        ("ios_saf", "14.4", true, false, true),
        ("ios", "14.5", true, false, false),
        ("safari", "tp", true, false, true),
    ] {
        let css = targets(&[("chrome", "135"), (name, v)]).transform(input.into());
        for (key, expected) in [
            ("-webkit-user-select", web),
            ("-moz-user-select", moz),
            ("top:", inset),
        ] {
            assert_eq!(css.contains(key), expected, "{name} {v} {key} {css}");
        }
    }
}

#[test]
fn chrome_floor_and_no_legacy_prefixes() {
    let input = ".box{display:flex;appearance:none;inset:2px;user-select:none}";
    let css = chrome(input);
    assert_eq!(targets(&[("chrome", "15")]).transform(input.into()), css);
    assert!(
        css.contains("-webkit-appearance:")
            && !css.contains("-webkit-box")
            && !css.contains("-ms-"),
        "{css}"
    );
}

#[test]
fn declaration_order_importance_and_literals() {
    let css = chrome(
        r#".box{content:"inset:1px";background:url("/x?q=inset#id");inset:2px 4px!important;top:8px!important}"#,
    );
    for fragment in [
        "inset:1px",
        "/x?q=inset#id",
        "top: 8px !important",
        "right: 4px !important",
        "bottom: 2px !important",
    ] {
        assert!(css.contains(fragment), "{fragment} {css}");
    }
}

#[test]
fn media_and_nested_rules() {
    let css =
        chrome("@media (400px <= width <= 900px){.box{&:hover{color:red} .child{color:blue}}}");
    for value in [
        "min-width: 400px",
        "max-width: 900px",
        ".box:hover",
        ".box .child",
    ] {
        assert!(css.contains(value), "{value} {css}");
    }
    assert!(!css.contains('&'));
}

#[test]
fn invalid_selector_preserves_complete_input() {
    let css = ".a{inset:2px} .b,,.c{color:red}";
    assert_eq!(chrome(css), css);
}

#[test]
fn colors_have_srgb_fallbacks_and_modern_targets_preserve_oklch() {
    for (value, rgb) in [
        ("oklch(60% 0.1 20)", "#b46767"),
        ("lab(50% 0 0)", "#777"),
        ("color(display-p3 1 0 0)", "#ff0f0e"),
        ("color-mix(in srgb,red,blue)", "purple"),
    ] {
        let input = format!(".a{{color:{value}}}");
        let css = chrome(&input);
        assert!(css.contains(&format!("color: {rgb};")), "{css}");
    }
    let input = ".x{color:oklch(0.7 0.1 250)}";
    assert_eq!(
        CssEnv::new(&TargetEnv::default()).transform(input.into()),
        input
    );
    assert!(
        targets(&[("chrome", "130"), ("firefox", "112")])
            .transform(input.into())
            .contains("color: #")
    );
}

#[test]
fn logical_shorthands_keep_writing_direction() {
    let css = chrome(".a{margin-inline:2px 4px;padding-block:3px}");
    for value in [
        "margin-inline-start: 2px",
        "margin-inline-end: 4px",
        "padding-block-start: 3px",
        "padding-block-end: 3px",
    ] {
        assert!(css.contains(value), "{css}");
    }
}

#[test]
fn webkit_prefixes_are_selected_by_feature() {
    let input = ".a{mask-image:url(x);backdrop-filter:blur(2px);appearance:none}";
    let css = chrome(input);
    assert!(
        css.contains("-webkit-mask-image:") && !css.contains("-webkit-backdrop-filter:"),
        "{css}"
    );
    let css = targets(&[("safari", "13")]).transform(input.into());
    assert!(css.contains("-webkit-backdrop-filter:"), "{css}");
}

#[test]
fn selectors_and_gradients() {
    let css = chrome(".e:not(.a,.b){color:red}.f:is(.a,.b){display:block}");
    assert!(
        css.contains(":not(.a):not(.b)") && css.contains(".f:-webkit-any(.a, .b)"),
        "{css}"
    );
    let css = chrome(".a{background:linear-gradient(red 0% 50%,blue 50% 100%)}");
    assert!(css.contains("red 0%, red 50%"), "{css}");
}

#[test]
fn static_math_and_dynamic_fallback() {
    let css = chrome(".a{width:clamp(2px, 8px, 10px)}");
    assert!(css.contains("width: 8px"), "{css}");
    let css = chrome(".a{width:4px;width:clamp(2px, 5vw, 10px)}");
    assert!(
        css.contains("width: 4px") && css.contains("max(2px, min(5vw, 10px))"),
        "{css}"
    );
}

#[test]
fn nesting_works_without_ampersand_and_preserves_unicode() {
    let css = chrome(".父{.child{inset:1px}}");
    assert!(
        css.contains(".父 .child") && css.contains("top: 1px"),
        "{css}"
    );
}

#[test]
fn modern_media_selectors_and_gradients_pass_through() {
    let input = "@media(width >= 20em){.a:is(.x,.y):not(.b,.c){background:linear-gradient(red 0% 50%,blue 50% 100%)}}";
    assert_eq!(targets(&[("chrome", "130")]).transform(input.into()), input);
}

#[test]
fn color_scheme_and_light_dark_can_live_in_separate_files() {
    let scheme = chrome(":root{color-scheme:light dark}");
    let value = chrome(".a{color:light-dark(black,white)}");
    assert!(
        scheme.contains("--lightningcss-light:") && scheme.contains("prefers-color-scheme"),
        "{scheme}"
    );
    assert!(
        value.contains("var(--lightningcss-light") && value.contains("var(--lightningcss-dark"),
        "{value}"
    );
}

#[test]
fn legacy_feature_regressions() {
    let css = chrome("@media (width > 400px){.a:not(.b,.c){width:min(12px,24px)}}");
    assert!(!css.contains("not (max-width"), "{css}");
    assert!(css.contains(":not(.b):not(.c)"), "{css}");
    let css = chrome(".a{width:min(12px,24px)}");
    assert!(css.contains("12px") && !css.contains("min("), "{css}");
}

#[test]
fn static_fallbacks_are_guarded_and_keep_transform_order() {
    let css = chrome(".a{overflow:clip;rotate:30deg;translate:10px;scale:2}");
    assert!(
        css.contains("overflow: hidden") && css.contains("overflow: clip"),
        "{css}"
    );
    assert!(
        css.contains("@supports not") && css.contains("translate(10px) rotate(30deg) scale(2)"),
        "{css}"
    );
    let css = chrome(".a{width:calc(100px / 2px * 1px);height:round(up,33px,10px)}");
    assert!(css.contains("50px") && css.contains("40px"), "{css}");
}

#[test]
fn clip_and_gutters_have_native_guards() {
    let input = ".a{overflow:clip}.b{overflow-x:clip}.c{overflow:auto;scrollbar-gutter:stable}.d{content-visibility:hidden}.e{content-visibility:auto}";
    let lowered = chrome(input);
    for token in [
        "overflow: hidden",
        "::-webkit-scrollbar-track:disabled",
        "overflow-x: hidden",
        "overflow-y: scroll",
        "visibility: hidden",
        "contain: content",
    ] {
        assert!(lowered.contains(token), "{token}: {lowered}");
    }
    assert!(!lowered.contains("contain: paint"));
    assert!(!chrome(".a{overflow:clip;contain:size}").contains("contain: paint"));
    assert!(
        !chrome(".a{overflow:auto;scrollbar-gutter:stable;overflow-y:hidden}")
            .contains("overflow-y: scroll")
    );
    assert_eq!(targets(&[("chrome", "130")]).transform(input.into()), input);
}

#[test]
fn local_layer_fallback_keeps_native_order_and_reverses_important_rules() {
    let input = "@layer base, theme;@layer theme{.card{color:blue!important;opacity:.4}}@layer base{.card{color:red!important;opacity:.6}}";
    let css = chrome(input);
    let mut parts = css.split("@supports not");
    parts.next();
    let normal = parts.next().unwrap().split("@layer").next().unwrap();
    let important = parts.next().unwrap();
    assert!(
        normal.find(".6").unwrap() < normal.find(".4").unwrap(),
        "{css}"
    );
    assert!(!normal.contains("important"), "{css}");
    // The backend eliminates the losing color when both rules have the same selector.
    assert!(important.contains("color: red !important"), "{css}");
    assert!(
        !important.contains("#00f") && !important.contains("blue"),
        "{css}"
    );
    assert!(css.contains("@layer base") && css.contains("@layer theme"));
    assert_eq!(targets(&[("chrome", "130")]).transform(input.into()), input);
    let nested = chrome("@layer base{@layer theme{.x{opacity:.4}}}");
    assert!(!nested.contains("revert-layer"), "{nested}");
}

#[test]
fn custom_scrollbars_keep_their_track_and_thumb_in_either_order() {
    let custom = ".list::-webkit-scrollbar{width:12px}.list::-webkit-scrollbar-thumb{background:blue}.list::-webkit-scrollbar-track{background:green}";
    let base = ".list{overflow:auto;scrollbar-gutter:stable}";
    for css in [format!("{custom}{base}"), format!("{base}{custom}")] {
        let out = chrome(&css);
        assert!(out.contains("scrollbar-track:disabled"), "{out}");
        assert!(!out.contains("#888") && !out.contains("#f1f1f1"), "{out}");
        assert!(out.contains("width: 12px"));
    }
    let other = chrome(&format!(
        "{custom}.other{{overflow:auto;scrollbar-gutter:stable}}"
    ));
    assert!(other.contains(".other::-webkit-scrollbar-track:disabled"));
    assert!(!other.contains(".other::-webkit-scrollbar-thumb"));
    assert!(!other.contains("scrollbar-track:enabled"));
    assert!(
        !chrome(".list{overflow:auto;scrollbar-gutter:stable;content:'::-webkit-scrollbar-thumb'}")
            .contains("scrollbar-thumb:disabled")
    );
}

#[test]
fn webkit_stable_gutters_do_not_depend_on_the_theme_file() {
    let css = ".list{overflow:auto;scrollbar-gutter:stable}";
    for plan in [targets(&[("safari", "18.2")]), targets(&[("chrome", "69")])] {
        let result = plan.transform(css.into());
        assert!(result.contains("-webkit-nbsp-mode"), "{result}");
        assert!(result.contains("overflow-y: scroll"), "{result}");
        assert!(
            !plan
                .transform(".list{overflow:hidden;scrollbar-gutter:stable}".into())
                .contains("overflow-y: scroll")
        );
    }
    assert!(
        !targets(&[("chrome", "156")])
            .transform(css.into())
            .contains("-webkit-nbsp-mode")
    );
}
