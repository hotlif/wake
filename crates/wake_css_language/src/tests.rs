use wake_common::Span;
use wake_css_in_js::value::Scope;

use super::{CompletionKind, HostLanguage, LanguageDocument, LanguageSeverity, SemanticKind};

fn analyze(source: &str) -> LanguageDocument {
    LanguageDocument::analyze("src/component.tsx", source, HostLanguage::Tsx)
}

#[test]
fn starting_style_completion_and_compiler_diagnostics_agree() {
    let source =
        "import { css } from '@crab-dev/css'; const box = css`@starting-style { opacity: 0; }`;";
    let document = analyze(source);
    assert!(
        document
            .compiler_diagnostics("src/component.tsx", &Scope::default())
            .is_empty()
    );
    let offset = source.find("@starting-style").unwrap() as u32 + 9;
    assert!(
        document
            .completions(offset)
            .unwrap()
            .iter()
            .any(|c| c.label == "@starting-style")
    );
    assert!(
        document
            .semantic_tokens()
            .iter()
            .any(|t| t.kind == SemanticKind::Property && t.span.slice(source) == "opacity")
    );
}

#[test]
fn position_try_and_page_margins_have_property_intelligence() {
    for body in [
        "@position-try --below { top: au; topp: 0; }",
        "@page { @top-center { top: au; topp: 0; } }",
    ] {
        let source = format!("import {{ globalStyle }} from '@crab-dev/css'; globalStyle`{body}`;");
        let document = analyze(&source);
        let top = source.find("top:").unwrap() as u32;
        assert!(document.hover(top).is_some(), "{source}");
        assert!(
            document
                .semantic_tokens()
                .iter()
                .any(|t| t.span.lo == top && t.kind == SemanticKind::Property)
        );
        let values = document.completions(top + "top: au".len() as u32).unwrap();
        assert_eq!(
            values.iter().map(|c| c.label.as_str()).collect::<Vec<_>>(),
            ["auto"]
        );
        assert!(
            document
                .diagnostics()
                .iter()
                .any(|d| d.code == "CSS_UNKNOWN_PROPERTY" && d.message.contains("topp")),
            "{source}"
        );
    }
}

#[test]
fn font_feature_names_are_custom_descriptors_even_when_named_like_properties() {
    for kind in [
        "styleset",
        "stylistic",
        "character-variant",
        "swash",
        "ornaments",
        "annotation",
    ] {
        let source = format!(
            "import {{ globalStyle }} from '@crab-dev/css'; globalStyle`@font-feature-values Demo {{ @{kind} {{ Nice: 1; color: 2; }} }} .box {{ Nice: 1; }}`;"
        );
        let document = analyze(&source);
        let nice = source.find("Nice:").unwrap() as u32;
        let color = source.find("color:").unwrap() as u32;
        for offset in [nice, color] {
            let hover = document.hover(offset).expect("named descriptor hover");
            assert!(
                hover.markdown.contains(&format!("@{kind}")),
                "{}",
                hover.markdown
            );
            assert!(
                document
                    .semantic_tokens()
                    .iter()
                    .any(|t| t.span.lo == offset && t.kind == SemanticKind::Property)
            );
        }
        assert!(
            document
                .completions(nice + "Nice: ".len() as u32)
                .unwrap()
                .is_empty()
        );
        assert_eq!(
            document
                .diagnostics()
                .iter()
                .filter(|d| d.code == "CSS_UNKNOWN_PROPERTY")
                .count(),
            1,
            "{:?}",
            document.diagnostics()
        );
    }
}

#[test]
fn discovers_aliases_and_ignores_shadowing() {
    let source = "import { css as c } from '@crab-dev/css';\n\
        function ignored(c: unknown) { return c`color: red;`; }\n\
        const box = c`display: grid;`;";
    let document = analyze(source);
    assert_eq!(document.virtual_documents().len(), 1);
    assert!(
        document.virtual_documents()[0]
            .text
            .contains("display: grid;")
    );
    assert!(!document.virtual_documents()[0].text.contains("color: red;"));
}

#[test]
fn ignores_same_named_tags_imported_from_other_packages() {
    let source = "import { css } from '@linaria/core';\n\
        const box = css`display: grid;`;";
    let document = analyze(source);
    assert!(document.virtual_documents().is_empty());
    assert!(document.semantic_tokens().is_empty());
}

#[test]
fn virtual_document_maps_unicode_crlf_and_interpolation_without_exposing_holes() {
    let source = "// 𝒳 中文\r\nimport { css } from '@crab-dev/css';\r\n\
        const box = css`color: red; width: ${token.size}px;`;";
    let document = analyze(source);
    let virtual_css = &document.virtual_documents()[0];
    let color = source.find("color").unwrap() as u32;
    let virtual_color = virtual_css.host_to_virtual_offset(color).unwrap();
    assert_eq!(
        virtual_css.virtual_to_host_offset(virtual_color),
        Some(color)
    );
    let interpolation = source.find("token.size").unwrap() as u32;
    assert_eq!(virtual_css.host_to_virtual_offset(interpolation), None);
    assert!(virtual_css.text.contains("width:              px;"));
    let (line, column) = document.source().location0_utf16(color);
    assert_eq!(line, 2);
    assert!(column > 0);
}

#[test]
fn incomplete_templates_are_tolerated() {
    let source = "import { css } from '@crab-dev/css'; const box = css`display: ${token.";
    let document = analyze(source);
    assert_eq!(document.virtual_documents().len(), 1);
    assert!(
        document
            .diagnostics()
            .iter()
            .any(|diagnostic| diagnostic.severity == LanguageSeverity::Error)
    );
}

#[test]
fn completes_properties_values_at_rules_and_pseudos() {
    let properties = "import { css } from '@crab-dev/css'; const box = css`disp`;";
    let document = analyze(properties);
    let items = document
        .completions(properties.find("disp").unwrap() as u32 + 4)
        .expect("completion position is inside a Crab CSS template");
    assert!(
        items
            .iter()
            .any(|item| { item.label == "display" && item.kind == CompletionKind::Property })
    );

    let values = "import { css } from '@crab-dev/css'; const box = css`display: `;";
    let document = analyze(values);
    let items = document
        .completions(values.find("display: ").unwrap() as u32 + 9)
        .expect("completion position is inside a Crab CSS template");
    assert!(items.iter().any(|item| item.label == "grid"));
    assert!(items.iter().all(|item| item.kind == CompletionKind::Value));

    let filtered_values = "import { css } from '@crab-dev/css'; const box = css`display: inl`;";
    let document = analyze(filtered_values);
    let items = document
        .completions(filtered_values.find("display: inl").unwrap() as u32 + 12)
        .expect("completion position is inside a Crab CSS template");
    assert!(!items.is_empty());
    assert!(
        items
            .iter()
            .all(|item| { item.kind == CompletionKind::Value && item.label.starts_with("inl") })
    );

    let global = "import { globalStyle } from '@crab-dev/css'; globalStyle`@med`;";
    let document = analyze(global);
    let items = document
        .completions(global.find("@med").unwrap() as u32 + 4)
        .expect("completion position is inside a Crab CSS template");
    assert!(items.iter().any(|item| item.label == "@media"));

    let pseudo = "import { css } from '@crab-dev/css'; const box = css`&:hov`;";
    let document = analyze(pseudo);
    let items = document
        .completions(pseudo.find(":hov").unwrap() as u32 + 4)
        .expect("completion position is inside a Crab CSS template");
    assert!(items.iter().any(|item| item.label == ":hover"));

    assert!(
        document
            .completions(pseudo.find("import").unwrap() as u32)
            .is_none()
    );
}

#[test]
fn reports_unknown_properties_and_exposes_hover_and_tokens() {
    let source = "import { css } from '@crab-dev/css'; const box = css`\n  colour: red;\n  display: grid;\n`;";
    let document = analyze(source);
    assert!(
        document
            .diagnostics()
            .iter()
            .any(|diagnostic| diagnostic.code == "CSS_UNKNOWN_PROPERTY")
    );
    let display = source.find("display").unwrap() as u32;
    let hover = document.hover(display + 2).unwrap();
    assert!(hover.markdown.starts_with("**display**\n\n"));
    assert!(hover.markdown.len() > "**display**\n\n".len());
    assert!(document.semantic_tokens().iter().any(|token| {
        token.kind == SemanticKind::Property && token.span.slice(source) == "display"
    }));
    assert!(
        document.semantic_tokens().iter().any(|token| {
            token.kind == SemanticKind::Value && token.span.slice(source) == "grid"
        })
    );
}

#[test]
fn semantic_tokens_keep_css_values_distinct_from_host_keywords() {
    let source = "import { css } from '@crab-dev/css'; const box = css`\n\
        display: inline-flex;\n\
        transition: var(--duration, ease-in-out);\n\
        color: ${token.color};\n\
        &:hover { cursor: pointer; }\n\
    `;";
    let document = analyze(source);
    for value in ["inline-flex", "ease-in-out", "pointer"] {
        assert!(document.semantic_tokens().iter().any(|token| {
            token.kind == SemanticKind::Value && token.span.slice(source) == value
        }));
    }
    let interpolation = Span::new(
        source.find("token.color").unwrap() as u32,
        (source.find("token.color").unwrap() + "token.color".len()) as u32,
    );
    assert!(
        document
            .semantic_tokens()
            .iter()
            .all(|token| token.span.hi <= interpolation.lo || interpolation.hi <= token.span.lo)
    );
}

#[test]
fn global_style_selectors_are_not_classified_as_declarations() {
    let source = "import { globalStyle } from '@crab-dev/css';\n\
        globalStyle`a:hover { color: red; } @font-face { font-family: demo; src: url(font.woff2); }`;";
    let document = analyze(source);
    assert!(!document.diagnostics().iter().any(|diagnostic| {
        diagnostic.code == "CSS_UNKNOWN_PROPERTY" && diagnostic.message.contains("`a`")
    }));
    assert!(
        document.semantic_tokens().iter().any(|token| {
            token.kind == SemanticKind::Selector && token.span.slice(source) == "a"
        })
    );
    assert!(document.semantic_tokens().iter().any(|token| {
        token.kind == SemanticKind::Property && token.span.slice(source) == "font-family"
    }));
}

#[test]
fn css_syntax_tree_ignores_comments_and_decodes_escaped_properties() {
    let source = "import { css } from '@crab-dev/css'; const box = css`\n\
        /* display: grid; color: #ff0000; */\n\
        d\\69 splay: grid;\n`;";
    let document = analyze(source);
    assert!(!document.diagnostics().iter().any(|diagnostic| {
        diagnostic.code == "CSS_UNKNOWN_PROPERTY" || diagnostic.code == "CSS_PROPERTY_CASE"
    }));
    assert!(document.colors().is_empty());
    let comment_display = source.find("display").unwrap() as u32;
    assert!(
        document
            .semantic_tokens()
            .iter()
            .all(|token| token.kind == SemanticKind::Comment
                || !token.span.contains_offset(comment_display))
    );
    let escaped = source.find("d\\69 splay").unwrap() as u32;
    let hover = document.hover(escaped + 2).expect("escaped property hover");
    assert!(hover.markdown.starts_with("**display**"));
    assert!(document.semantic_tokens().iter().any(|token| {
        token.kind == SemanticKind::Property && token.span.slice(source) == "d\\69 splay"
    }));
}

#[test]
fn css_syntax_tree_owns_numbers_blocks_and_formatting_context() {
    let source = "import { css } from '@crab-dev/css'; const box = css`\n\
        content: '{ not a block }';\n\
        opacity: .5;\n\
        width: 1e2px;\n\
        &:hover {\n\
        color: red;\n\
        }\n`;";
    let document = analyze(source);
    let number_tokens = document
        .semantic_tokens()
        .into_iter()
        .filter(|token| token.kind == SemanticKind::Number)
        .map(|token| token.span.slice(source).to_string())
        .collect::<Vec<_>>();
    assert!(number_tokens.iter().any(|value| value == ".5"));
    assert!(number_tokens.iter().any(|value| value == "1e2px"));
    assert_eq!(document.folding_ranges().len(), 1);
    let edits = document.format(None);
    assert!(
        edits
            .iter()
            .any(|edit| edit.replacement.contains("  color: red;"))
    );
}

#[test]
fn css_syntax_tree_reports_unclosed_blocks_from_parser_structure() {
    let source = "import { css } from '@crab-dev/css'; const box = css`&:hover { color: red;`;";
    assert!(
        analyze(source)
            .diagnostics()
            .iter()
            .any(|diagnostic| diagnostic.code == "CSS_UNCLOSED_BLOCK")
    );
}

#[test]
fn finds_hex_colors() {
    let source = "import { css } from '@crab-dev/css'; const box = css`\n\
        color: #336699cc; background: rgb(255 0 0 / 50%); border-color: hsl(120 100% 25%);`;";
    let colors = analyze(source).colors();
    assert_eq!(colors.len(), 3);
    assert!((colors[0].red - 0.2).abs() < 0.001);
    assert!((colors[0].alpha - 0.8).abs() < 0.001);
    assert!((colors[1].red - 1.0).abs() < 0.001);
    assert!((colors[1].alpha - 0.5).abs() < 0.001);
    assert!((colors[2].green - 0.5).abs() < 0.001);
}

#[test]
fn reports_non_canonical_property_case() {
    let source = "import { css } from '@crab-dev/css'; const box = css`Display: grid;`;";
    assert!(
        analyze(source)
            .diagnostics()
            .iter()
            .any(|diagnostic| diagnostic.code == "CSS_PROPERTY_CASE")
    );
}

#[test]
fn formatting_preserves_interpolations_and_emits_literal_only_edits() {
    let source = "import { css } from '@crab-dev/css'; const box = css`\n color: ${token.color};  \n &:hover {\n opacity: 1;\n }\n`;";
    let document = analyze(source);
    let edits = document.format(None);
    assert!(!edits.is_empty());
    let interpolation = Span::new(
        source.find("token.color").unwrap() as u32,
        (source.find("token.color").unwrap() + "token.color".len()) as u32,
    );
    assert!(
        edits
            .iter()
            .all(|edit| edit.span.hi <= interpolation.lo || interpolation.hi <= edit.span.lo)
    );
}

#[test]
fn compiler_diagnostics_share_the_build_time_source_of_truth() {
    let source = "import { css } from '@crab-dev/css'; function value() { return 1; }\n\
        const box = css`width: ${value()}px;`;";
    let diagnostics = analyze(source).compiler_diagnostics("src/component.tsx", &Scope::default());
    assert!(diagnostics.is_empty(), "{diagnostics:?}");

    let dynamic = source.replace("return 1", "return Math.random()");
    let diagnostics =
        analyze(&dynamic).compiler_diagnostics("src/component.tsx", &Scope::default());
    assert!(
        diagnostics
            .iter()
            .any(|diagnostic| diagnostic.code == "CRAB_CSS_STATIC_VALUE")
    );
}

#[test]
fn symbols_folds_and_selection_use_host_ranges() {
    let source =
        "import { css } from '@crab-dev/css'; const box = css`\n&:hover {\n color: red;\n}\n`;";
    let document = analyze(source);
    assert_eq!(document.symbols().len(), 1);
    assert_eq!(document.folding_ranges().len(), 1);
    let color = source.find("color").unwrap() as u32;
    assert!(
        document
            .selection_span(color)
            .unwrap()
            .contains_offset(color)
    );
}

#[test]
fn only_literal_colors_in_declarations_and_create_var_have_swatches() {
    let source = r#"import { createVar as variable, css, globalStyle } from '@crab-dev/css';
        const theme = { color: variable('#1234'), surface: variable('rgb(12 34 56)') };
        const ordinary = '#fff';
        function render(variable) { return variable('#aaa'); }
        globalStyle`#abc { color: #456; }`;
        const box = css`color: var(--fg, #acf); background: ${theme.surface}; content: '#ddd';`;"#;
    let colors = analyze(source).colors();
    assert_eq!(
        colors
            .iter()
            .map(|color| color.span.slice(source))
            .collect::<Vec<_>>(),
        ["#1234", "rgb(12 34 56)", "#456", "#acf"]
    );
}

#[test]
fn embedded_css_uses_distinct_theme_roles() {
    let source = "import {css} from '@crab-dev/css';const a=css`/* ok */ &:hover {--fg: #abc; color: var(--fg); }`;";
    let tokens = analyze(source).semantic_tokens();
    for (text, role) in [
        ("hover", SemanticKind::Pseudo),
        ("&", SemanticKind::Selector),
        ("/* ok */", SemanticKind::Comment),
        ("--fg", SemanticKind::Variable),
        ("#abc", SemanticKind::Color),
        ("color", SemanticKind::Property),
        ("var", SemanticKind::Function),
    ] {
        assert!(
            tokens
                .iter()
                .any(|t| t.span.slice(source) == text && t.kind == role),
            "{text}: {tokens:?}"
        );
    }
}

fn suggestions(body: &str) -> Vec<super::Completion> {
    let source = format!(
        "import {{css, keyframes, createVar}} from '@crab-dev/css';const theme={{brand:createVar('#345')}};const fade=keyframes`from{{opacity:0}}`;const space=(n:number)=>`${{n * 4}}px`;const a=css`{body}`;"
    );
    let offset = source.find('|').unwrap() as u32;
    analyze(&source.replace('|', ""))
        .completions(offset)
        .unwrap_or_default()
}

#[test]
fn completion_contexts_and_restrictions() {
    for (body, label) in [
        ("disp|:flex;", "display"),
        ("DISP|", "display"),
        ("bgc|", "background-color"),
        ("color: re|", "red"),
        ("width: ca|", "calc()"),
        ("width: 10p|", "10px"),
        ("padding: |", "0"),
        ("background: lin|", "linear-gradient()"),
        ("animation-duration: 2m|", "2ms"),
        ("&:|", ":hover"),
        ("&::be|", "::before"),
        ("@|", "@media"),
        ("@media (min-w|) {}", "min-width"),
        ("&:hover { disp| }", "display"),
        ("--brand: red; color: var(--br|);", "--brand"),
        ("color: |", "${theme.brand}"),
        ("animation: fa|", "${fade}"),
        ("padding: sp|", "${space()}"),
    ] {
        let items = suggestions(body);
        assert!(
            items.iter().any(|i| i.label == label),
            "{body} expected {label}"
        );
        let unique = items
            .iter()
            .map(|i| &i.label)
            .collect::<std::collections::HashSet<_>>();
        assert_eq!(items.len(), unique.len(), "{body}");
    }
}

#[test]
fn completion_does_not_escape_into_other_languages_or_literals() {
    for body in [
        "/* dis| */",
        "content: 'dis|';",
        "background: url(foo|);",
        "color: ${theme.br|};",
        "color: #ff|;",
    ] {
        assert!(suggestions(body).is_empty(), "{body}");
    }
    assert!(!suggestions("display: |").iter().any(|x| x.label == "red"));
    assert!(!suggestions("width: 10|").iter().any(|x| x.label == "10ms"));
}

#[test]
fn completion_ranking_and_signature_follow_cursor() {
    for (body, first) in [
        ("width: 10p|", "10px"),
        ("bgc|", "background-color"),
        ("&:|", ":hover"),
        ("@|", "@media"),
        ("display: |", "block"),
        ("@media (prefers-color-scheme: da|) {}", "dark"),
        ("color: red !imp|", "important"),
    ] {
        assert_eq!(suggestions(body)[0].label, first, "{body}");
    }
    let source = "import {css} from '@crab-dev/css';const a=css`width:clamp(0px, calc(50% - 1rem), 900px);`;";
    let document = analyze(source);
    let (name, _, arg) = document
        .css_signature(source.find("900").unwrap() as u32)
        .unwrap();
    assert_eq!((name, arg), ("clamp", 2));
    let display = suggestions("disp|").remove(0);
    assert!(display.documentation.contains("Browser support"));
    assert!(
        !suggestions("width: |")
            .iter()
            .any(|item| item.label == "${theme.brand}")
    );
}

#[test]
fn property_ranking_uses_open_documents_without_polluting_the_local_index() {
    let other = analyze("import {css} from '@crab-dev/css'; const b=css`box-shadow:none;`;");
    let src = "import {css} from '@crab-dev/css'; const a=css`bo`;";
    let cursor = src.find("bo`").unwrap() as u32 + 2;
    let current = analyze(src);
    let ranked = current
        .complete_with(cursor, &Default::default(), other.property_usage())
        .unwrap();
    assert_eq!(ranked[0].label, "box-shadow");
    assert_eq!(current.completions(cursor).unwrap()[0].label, "border");
}
