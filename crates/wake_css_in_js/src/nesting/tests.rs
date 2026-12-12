use super::*;

#[test]
fn plain_declarations() {
    let css = flatten(".box", "color: red;\n  padding: 8px;");
    assert_eq!(css, ".box{color: red;padding: 8px;}");
}

#[test]
fn global_statement_at_rules_are_preserved_in_source_order() {
    assert_eq!(
        flatten(
            "",
            "@layer reset, theme; @layer reset { body { margin: 0; } }"
        ),
        "@layer reset, theme;@layer reset{body{margin: 0;}}"
    );
}

#[test]
fn declaration_without_trailing_semicolon() {
    let css = flatten(".box", "color: red");
    assert_eq!(css, ".box{color: red;}");
}

#[test]
fn balanced_blocks_in_custom_property_values_remain_declarations() {
    let css = flatten(".box", "--theme: { color: red }; color: var(--theme);");
    assert_eq!(css, ".box{--theme: { color: red };color: var(--theme);}");
    assert!(!css.contains(".box --theme"), "{css}");
}

#[test]
fn ampersand_pseudo_class() {
    let css = flatten(".box", "color: red; &:hover { color: blue; }");
    assert_eq!(css, ".box{color: red;}.box:hover{color: blue;}");
}

#[test]
fn declarations_and_nested_rules_keep_source_order() {
    let css = flatten(
        ".box",
        "color: red; & { color: blue; } color: rebeccapurple;",
    );
    assert_eq!(
        css,
        ".box{color: red;}.box{color: blue;}.box{color: rebeccapurple;}"
    );
}

#[test]
fn bare_nested_selector_becomes_descendant() {
    let css = flatten(".box", ".icon { width: 1em; }");
    assert_eq!(css, ".box .icon{width: 1em;}");
}

#[test]
fn child_combinator() {
    let css = flatten(".box", "& > .item { gap: 4px; }");
    assert_eq!(css, ".box > .item{gap: 4px;}");
}

#[test]
fn comma_group_expands_each() {
    let css = flatten(".box", "&:hover, &:focus { outline: none; }");
    assert_eq!(css, ".box:hover,.box:focus{outline: none;}");
}

#[test]
fn commas_inside_functional_pseudos_do_not_split_the_selector_list() {
    assert_eq!(
        flatten(".box", "&:is(:hover, :focus) { color: red; }"),
        ".box:is(:hover, :focus){color: red;}"
    );
    assert_eq!(
        flatten(".box", "&[data-label='a,b'], &:not(.x, .y) { color: red; }"),
        ".box[data-label='a,b'],.box:not(.x, .y){color: red;}"
    );
}

#[test]
fn nested_selector_lists_keep_native_specificity() {
    assert_eq!(
        flatten(
            ".box",
            "& .a, & .b { &:hover { color: red; } .child { color: blue; } }"
        ),
        ":is(.box .a,.box .b):hover{color: red;}\
:is(.box .a,.box .b) .child{color: blue;}"
    );

    // Functional-pseudo commas remain inside one selector; each child uses the whole parent set.
    assert_eq!(
        flatten(
            ".box",
            "& .a, & .b { &:is(:hover, :focus), &[aria-current] { color: red; } }"
        ),
        ":is(.box .a,.box .b):is(:hover, :focus),\
:is(.box .a,.box .b)[aria-current]{color: red;}"
    );
}

#[test]
fn starting_style_keeps_parent_and_nested_conditions() {
    assert_eq!(
        flatten(
            ".box",
            "@StArTiNg-StYlE { opacity: 0; @media screen { &:hover { opacity: .5; } } }"
        ),
        "@StArTiNg-StYlE{.box{opacity: 0;}@media screen{.box:hover{opacity: .5;}}}"
    );
    assert_eq!(
        flatten("", "@starting-style { .box { opacity: 0; } }"),
        "@starting-style{.box{opacity: 0;}}"
    );
}

#[test]
fn scope_preserves_native_root_limit_and_nested_context() {
    let scope = "@scope (& > .scope) to (& .limit) { & .content { color: red; } }";
    assert_eq!(flatten(".parent", scope), format!(".parent{{{scope}}}"));
    let top = "@scope (.root) { & .child { color: red; } @scope { :scope { color: blue; } } }";
    assert_eq!(flatten("", top), top);
    assert_eq!(
        flatten(
            ".parent",
            "color: red; @scope { color: blue; } color: green;"
        ),
        ".parent{color: red;}.parent{@scope { color: blue; }}.parent{color: green;}"
    );
    assert_eq!(
        flatten(".parent", "@media screen { @scope { color: blue; } }"),
        "@media screen{.parent{@scope { color: blue; }}}"
    );
}

#[test]
fn scope_keeps_local_animation_names_consistent() {
    let css = flatten(
        ".box",
        "animation: spin 1s; @scope (&) { & { animation: spin 2s; } @keyframes spin { to { opacity: 0; } } }",
    );
    assert!(css.contains("animation: spin-box 1s;"), "{css}");
    assert!(css.contains("animation: spin-box 2s;"), "{css}");
    assert!(css.contains("@keyframes spin-box"), "{css}");
    assert!(css.contains(".box{@scope (&)"), "{css}");
}

#[test]
fn nesting_uses_parent_set_for_every_ampersand() {
    assert_eq!(
        flatten("", ".foo, #bar { & .child { color: red; } }"),
        ":is(.foo,#bar) .child{color: red;}"
    );
    assert_eq!(
        flatten("", ".a, .b { & + & { color: red; } }"),
        ":is(.a,.b) + :is(.a,.b){color: red;}"
    );
    assert_eq!(
        flatten("", ".a .b { & + & { color: red; } }"),
        ":is(.a .b) + :is(.a .b){color: red;}"
    );
    assert_eq!(
        flatten("", "article { div& { color: red; } }"),
        "div:is(article){color: red;}"
    );
    assert_eq!(
        flatten("", ".box::before { & { color: red; } }"),
        ":is(.box::before){color: red;}"
    );
    assert_eq!(
        flatten("", "& .child { color: red; }"),
        "& .child{color: red;}"
    );
}

#[test]
fn nesting_selector_excludes_legacy_pseudo_elements() {
    assert_eq!(
        flatten("", ".box:before { & { color: red; } }"),
        ":is(.box:before){color: red;}"
    );
}

#[test]
fn media_wraps_and_recurses() {
    let css = flatten(".box", "@media (min-width: 600px) { padding: 8px; }");
    assert_eq!(css, "@media (min-width: 600px){.box{padding: 8px;}}");
}

#[test]
fn media_with_nested_selector() {
    let css = flatten(".box", "@media screen { &:hover { color: red; } }");
    assert_eq!(css, "@media screen{.box:hover{color: red;}}");
}

#[test]
fn keyframes_are_scoped_and_animation_reference_rewritten() {
    let css = flatten(
        ".box_a1",
        "animation: spin 1s;@keyframes spin { from { transform: rotate(0) } to { transform: rotate(360deg) } }",
    );
    // 关键帧名加后缀（后缀 = 父选择器去掉非字母数字 → `box_a1`）
    assert!(css.contains("@keyframes spin-box_a1{"), "{css}");
    // 引用处同步改写
    assert!(css.contains("animation: spin-box_a1 1s;"), "{css}");
    // keyframes 内部不得被当作选择器展开（不能出现 `.box_a1 from`）
    assert!(!css.contains("from{"), "内部不应被展开为选择器: {css}");
}

#[test]
fn global_keyframes_are_not_scoped() {
    let css = flatten(
        ".box_a1",
        "animation: spin 1s;@keyframes :global(spin) { from { opacity: 0 } }",
    );
    assert!(
        css.contains("@keyframes spin{"),
        "全局关键帧不应加后缀: {css}"
    );
    // 未在本块「作用域化定义」的名字，引用处也不改写
    assert!(css.contains("animation: spin 1s;"), "{css}");
}

#[test]
fn animation_name_property_is_rewritten() {
    let css = flatten(
        ".b",
        "animation-name: pulse;@keyframes pulse{from{opacity:0}}",
    );
    assert!(css.contains("animation-name: pulse-b;"), "{css}");
    assert!(css.contains("@keyframes pulse-b{"), "{css}");
}

#[test]
fn undefined_animation_names_are_left_alone() {
    // 本块没定义 `spin` → 可能来自全局，不得改写
    let css = flatten(".b", "animation: spin 1s linear infinite;");
    assert!(css.contains("animation: spin 1s linear infinite;"), "{css}");
}

#[test]
fn keyframe_markers_inside_strings_and_comments_are_ignored() {
    let css = flatten(
        ".b",
        r#"content: "@keyframes fake"; /* @keyframes also-fake */ animation: fake 1s;"#,
    );
    assert!(css.contains("animation: fake 1s;"), "{css}");
    assert!(!css.contains("fake-b"), "{css}");
}

#[test]
fn global_in_animation_value_is_unwrapped() {
    let css = flatten(
        ".b",
        "animation: :global(spin) 1s;@keyframes spin{from{opacity:0}}",
    );
    // `:global(spin)` 还原为 spin 且不加后缀，即使本块定义了同名关键帧
    assert!(css.contains("animation: spin 1s;"), "{css}");
    assert!(css.contains("@keyframes spin-b{"), "{css}");
}

#[test]
fn bare_global_block_escapes_class_scope() {
    // 真实用法：`:global() { html, body { … } }`
    let css = flatten(
        ".box_a1",
        ":global() { html, body, #root { margin: 0; height: 100%; } }",
    );
    assert_eq!(css, "html,body,#root{margin: 0;height: 100%;}");
    assert!(!css.contains(".box_a1"), "不应带类前缀: {css}");
}

#[test]
fn global_selector_form_drops_parent_prefix() {
    let css = flatten(".box", ":global(.ant-btn) { color: red; }");
    assert_eq!(css, ".ant-btn{color: red;}");
}

#[test]
fn global_block_coexists_with_scoped_rules() {
    let css = flatten(
        ".box",
        "color: red; :global() { body { margin: 0; } } &:hover { color: blue; }",
    );
    assert!(css.contains(".box{color: red;}"), "{css}");
    assert!(css.contains("body{margin: 0;}"), "{css}");
    assert!(css.contains(".box:hover{color: blue;}"), "{css}");
}

#[test]
fn deep_nesting() {
    let css = flatten(".box", "& .a { & .b { color: red; } }");
    assert_eq!(css, ":is(.box .a) .b{color: red;}");
}

#[test]
fn semicolons_inside_strings_are_not_split() {
    let css = flatten(".box", r#"content: "a;b";"#);
    assert_eq!(css, r#".box{content: "a;b";}"#);
}

#[test]
fn comments_are_skipped() {
    let css = flatten(".box", "/* c; { } */ color: red;");
    assert!(css.contains("color: red"), "{css}");
}

#[test]
fn empty_body_emits_nothing() {
    assert_eq!(flatten(".box", "   \n  "), "");
}

#[test]
fn empty_media_emits_nothing() {
    assert_eq!(flatten(".box", "@media print { }"), "");
}
