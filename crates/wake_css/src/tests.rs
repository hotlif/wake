use super::*;

#[test]
fn minify_basic_whitespace_and_semicolons() {
    let css = ".a {\n  color: red;\n  margin: 0;\n}\n";
    assert_eq!(minify(css), ".a{color: red;margin: 0}");
}

#[test]
fn minify_preserves_descendant_combinator() {
    // 后代组合器空白必须保留（`.a .b` ≠ `.a.b`）；多空格折叠为单空格。
    assert_eq!(minify(".a    .b { x: 1 }"), ".a .b{x: 1}");
    assert_eq!(minify(".a.b { x: 1 }"), ".a.b{x: 1}");
}

#[test]
fn minify_preserves_calc_spaces() {
    // calc 内 +/- 周围空白是必需的，不能删。
    assert_eq!(
        minify(".x { width: calc(100% - 20px); }"),
        ".x{width: calc(100% - 20px)}"
    );
}

#[test]
fn minify_drops_comments_keeps_strings() {
    assert_eq!(minify(".a{/* c */color:red}"), ".a{color:red}");
    // 字符串内容原样（含空白）。
    assert_eq!(
        minify(".a { content: \"  hi  \" ; }"),
        ".a{content: \"  hi  \"}"
    );
}

#[test]
fn minify_preserves_token_boundaries_when_dropping_comments() {
    assert_eq!(
        minify(".a { font-family: red/**/blue; width: 10/**/px; }"),
        ".a{font-family: red/**/blue;width: 10/**/px}"
    );
    assert_eq!(minify("p/**/.class { color: red; }"), "p.class{color: red}");
}

#[test]
fn minify_utf8_safe() {
    assert_eq!(minify(".a { content: \"中文\"; }"), ".a{content: \"中文\"}");
}

#[test]
fn extracts_import_string_form() {
    let m = analyze("@import \"reset.css\";\n.a { color: red; }");
    assert_eq!(m.imports.len(), 1);
    assert_eq!(m.imports[0].specifier, "reset.css");
    assert_eq!(m.imports[0].media, None);
    // @import 语句连同其换行被移除。
    assert_eq!(m.code, ".a { color: red; }");
}

#[test]
fn extracts_import_url_form() {
    let m = analyze("@import url('base.css');\nbody{}");
    assert_eq!(m.imports.len(), 1);
    assert_eq!(m.imports[0].specifier, "base.css");
    assert_eq!(m.code, "body{}");
}

#[test]
fn import_with_media_query() {
    let m = analyze("@import \"print.css\" print and (min-width: 40em);\n");
    assert_eq!(m.imports[0].specifier, "print.css");
    assert_eq!(
        m.imports[0].media.as_deref(),
        Some("print and (min-width: 40em)")
    );
}

#[test]
fn multiple_imports_ordered() {
    let m = analyze("@import \"a.css\";\n@import \"b.css\";\n.x{}");
    assert_eq!(
        m.imports
            .iter()
            .map(|i| i.specifier.as_str())
            .collect::<Vec<_>>(),
        vec!["a.css", "b.css"]
    );
    assert_eq!(m.code, ".x{}");
}

#[test]
fn ignores_import_word_inside_rule() {
    // @import 只在顶层有效；块内的 @import 字样（此处放选择器注释里）不应被当依赖。
    let src = ".a { /* @import \"fake.css\"; */ color: red; }";
    let m = analyze(src);
    assert!(m.imports.is_empty());
    assert_eq!(m.code, src);
}

#[test]
fn ignores_import_like_string_content() {
    let src = ".a::before { content: \"@import x\"; }";
    let m = analyze(src);
    assert!(m.imports.is_empty());
    assert_eq!(m.code, src);
}

#[test]
fn does_not_match_importx() {
    let src = "@importx { color: red; }";
    let m = analyze(src);
    assert!(m.imports.is_empty());
    assert_eq!(m.code, src);
}

#[test]
fn parser_decodes_escaped_import_keyword() {
    let m = analyze(
        r#"@\69mport "reset.css";
.a {}"#,
    );
    assert_eq!(m.imports[0].specifier, "reset.css");
    assert_eq!(m.code, ".a {}");
}

#[test]
fn detects_url_quoted() {
    let m = analyze(".a { background: url(\"logo.png\"); }");
    assert_eq!(m.urls.len(), 1);
    assert_eq!(m.urls[0].specifier, "logo.png");
    assert!(m.urls[0].quoted);
    // 记录的区间恰好圈住 code 中的引用文本。
    let u = &m.urls[0];
    assert_eq!(&m.code[u.start..u.end], "logo.png");
}

#[test]
fn detects_url_unquoted() {
    let m = analyze(".a { background: url(logo.png); }");
    assert_eq!(m.urls.len(), 1);
    assert_eq!(m.urls[0].specifier, "logo.png");
    assert!(!m.urls[0].quoted);
    let u = &m.urls[0];
    assert_eq!(&m.code[u.start..u.end], "logo.png");
}

#[test]
fn url_detection_uses_function_nodes_and_ignores_text_lookalikes() {
    let source =
        r#".a { content: "url(fake.png)"; /* url(comment.png) */ background: u\72l("logo.png"); }"#;
    let module = analyze(source);
    assert_eq!(module.urls.len(), 1);
    assert_eq!(module.urls[0].specifier, "logo.png");
    let url = &module.urls[0];
    assert_eq!(&module.code[url.start..url.end], "logo.png");
}

#[test]
fn rewrite_urls_replaces_by_span() {
    let m = analyze(".a { background: url(logo.png); } .b { background: url('bg.jpg'); }");
    let out = m.rewrite_urls(|u| Some(format!("/assets/{}", u.specifier)));
    assert!(out.contains("url(/assets/logo.png)"));
    assert!(out.contains("url('/assets/bg.jpg')"));
}

#[test]
fn rewrite_urls_can_skip() {
    let m = analyze(".a { background: url(data:image/png;base64,AAAA); }");
    // data: 引用保留（返回 None）。
    let out = m.rewrite_urls(|u| {
        if u.specifier.starts_with("data:") {
            None
        } else {
            Some("X".into())
        }
    });
    assert!(out.contains("data:image/png;base64,AAAA"));
}

#[test]
fn import_and_url_together() {
    let src = "@import url(\"reset.css\");\n.a { background: url(bg.png); }";
    let m = analyze(src);
    assert_eq!(m.imports.len(), 1);
    assert_eq!(m.imports[0].specifier, "reset.css");
    // reset.css 是 @import 的 url，不应重复记进 urls。
    assert_eq!(m.urls.len(), 1);
    assert_eq!(m.urls[0].specifier, "bg.png");
}

#[test]
fn utf8_passthrough_safe() {
    let src = ".a::after { content: \"héllo 世界 🌍\"; }";
    let m = analyze(src);
    assert_eq!(m.code, src);
}

#[test]
fn empty_and_whitespace() {
    assert_eq!(analyze("").code, "");
    assert_eq!(analyze("   \n\t").code, "   \n\t");
}

// —— CSS Modules ——

#[test]
fn modules_rewrite_scope_boundaries_with_the_same_class_mapping() {
    let module = transform_modules(
        r#"@scope (:local(.r\6f ot)) to (:global(.outside) .limit) { .child { color: red; } } .root {} .limit {}"#,
        "s",
    );
    let map: std::collections::HashMap<_, _> = module.exports.iter().cloned().collect();
    assert_eq!(map.len(), 3, "{:?}", map);
    assert!(
        module.code.contains(&format!(
            "@scope (.{}) to (.outside .{})",
            map["root"], map["limit"]
        )),
        "{}",
        module.code
    );
    assert!(
        module
            .code
            .contains(&format!(".{} {{ color: red; }}", map["child"]))
    );
    assert!(!module.code.contains(":local("));
    assert!(!module.code.contains(":global("));
    let nested = transform_modules(
        ".host { @scope (& > .root) to (.limit) { .child {} } }",
        "s",
    );
    for name in ["host", "root", "limit", "child"] {
        assert!(
            nested.exports.iter().any(|(local, _)| local == name),
            "{}",
            nested.code
        );
    }
}

#[test]
fn starting_style_survives_plain_css_minification_and_modules() {
    let source =
        ".box { @starting-style { opacity: 0; } } @starting-style { .box { opacity: .5; } }";
    assert_eq!(analyze(source).code, source);
    assert!(minify(source).contains("@starting-style{opacity: 0}"));
    let module = transform_modules(source, "s");
    assert_eq!(module.exports.len(), 1);
    assert_eq!(
        module.code,
        source.replace(".box", &format!(".{}", module.exports[0].1))
    );
}

#[test]
fn modules_scopes_class_selectors() {
    let m = transform_modules(
        ".title { color: red; }\n.box .item { margin: 0; }",
        "a.module.css",
    );
    // 三个类：title / box / item，各被作用域化。
    let map: std::collections::HashMap<_, _> = m.exports.iter().cloned().collect();
    assert!(map.contains_key("title"));
    assert!(map.contains_key("box"));
    assert!(map.contains_key("item"));
    // 改写后 CSS 含作用域名、不含裸 `.title`。
    assert!(m.code.contains(&format!(".{}", map["title"])), "{}", m.code);
    assert!(!m.code.contains(".title "), "{}", m.code);
}

#[test]
fn modules_deterministic_and_distinct_per_seed() {
    let a = transform_modules(".x {}", "foo.module.css");
    let b = transform_modules(".x {}", "foo.module.css");
    let c = transform_modules(".x {}", "bar.module.css");
    assert_eq!(a.exports, b.exports, "同 seed 同名应稳定");
    assert_ne!(a.exports[0].1, c.exports[0].1, "不同文件应不同作用域名");
}

#[test]
fn modules_ignore_dots_in_declarations() {
    // 声明块内的 `.5em`（数值）不应被当类选择器。
    let m = transform_modules(".a { margin: .5em; width: 1.5px; }", "s");
    assert_eq!(m.exports.len(), 1, "只有 .a 一个类");
    assert_eq!(m.exports[0].0, "a");
    assert!(m.code.contains(".5em"), "数值应原样保留:\n{}", m.code);
    assert!(m.code.contains("1.5px"), "{}", m.code);
}

#[test]
fn modules_scope_class_inside_media() {
    // @media 体内的类仍应作用域化（选择器上下文）。
    let m = transform_modules(
        "@media (min-width: 40em) {\n  .responsive { display: flex; }\n}",
        "s",
    );
    assert_eq!(m.exports.len(), 1);
    assert_eq!(m.exports[0].0, "responsive");
    assert!(
        m.code.contains(&format!(".{}", m.exports[0].1)),
        "{}",
        m.code
    );
}

#[test]
fn modules_extracts_imports_too() {
    let m = transform_modules("@import \"./base.css\";\n.card { padding: 4px; }", "s");
    assert_eq!(m.imports.len(), 1);
    assert_eq!(m.imports[0].specifier, "./base.css");
    assert_eq!(m.exports.len(), 1);
    assert!(!m.code.contains("@import"), "{}", m.code);
}

#[test]
fn modules_multiple_classes_one_selector() {
    let m = transform_modules(".a.b { color: red; }", "s");
    // .a 与 .b 都被改写。
    assert_eq!(m.exports.len(), 2);
    let sa = &m.exports.iter().find(|(l, _)| l == "a").unwrap().1;
    let sb = &m.exports.iter().find(|(l, _)| l == "b").unwrap().1;
    assert!(m.code.contains(&format!(".{sa}.{sb}")), "{}", m.code);
}

#[test]
fn modules_scope_decoded_escaped_class_identifiers() {
    let module = transform_modules(r#".t\69 tle { color: red; }"#, "s");
    assert_eq!(module.exports[0].0, "title");
    assert!(
        module.code.contains(&format!(".{}", module.exports[0].1)),
        "{}",
        module.code
    );
    assert!(!module.code.contains(r#".t\69 tle"#));
}

#[test]
fn modules_use_ast_scope_for_global_and_local_selectors() {
    let module = transform_modules(
        ":global(.reset) .card, :local(.explicit) { color: red; }",
        "s",
    );
    let map: std::collections::HashMap<_, _> = module.exports.iter().cloned().collect();
    assert!(!map.contains_key("reset"));
    assert!(map.contains_key("card"));
    assert!(map.contains_key("explicit"));
    assert!(!module.code.contains(":global"), "{}", module.code);
    assert!(!module.code.contains(":local"), "{}", module.code);
    assert!(module.code.contains(".reset"), "{}", module.code);
    assert!(
        module.code.contains(&format!(".{}", map["card"])),
        "{}",
        module.code
    );
}

#[test]
fn modules_do_not_treat_custom_property_blocks_as_nested_rules() {
    let module = transform_modules(".root { --theme: { .value }; .child { color: red; } }", "s");
    let names = module
        .exports
        .iter()
        .map(|(name, _)| name.as_str())
        .collect::<Vec<_>>();
    assert!(names.contains(&"root"), "{:?}", module.exports);
    assert!(names.contains(&"child"), "{:?}", module.exports);
    assert!(!names.contains(&"value"), "{:?}", module.exports);
}

#[test]
fn modules_map_url_spans_through_ast_edits_without_reparsing() {
    let module = transform_modules(
        "@import 'base.css';\n:local(.hero) { background: url(\"./hero.png\"); }",
        "s",
    );
    assert_eq!(module.urls.len(), 1);
    let url = &module.urls[0];
    assert_eq!(url.specifier, "./hero.png");
    assert_eq!(&module.code[url.start..url.end], "./hero.png");
}

#[test]
fn dependency_scan_keeps_case_insensitive_and_escaped_urls() {
    for function in ["URL", "UrL", r"u\72 l"] {
        let source = format!(".a{{background:{function}('a.png')}}");
        let module = analyze(&source);
        assert_eq!(module.urls.len(), 1, "{source}");
        assert_eq!(module.urls[0].specifier, "a.png");
    }
    let source = ".a{display:flex; &:hover{color:oklch(60% 0.1 20)}}";
    assert_eq!(analyze(source).code, source);
}

#[test]
fn custom_property_whitespace_is_a_value() {
    assert_eq!(
        minify(".x { --dark: ; color: red; --light:  }"),
        ".x{--dark: ;color: red;--light: }"
    );
}
