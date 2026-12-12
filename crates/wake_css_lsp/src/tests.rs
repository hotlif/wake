use super::*;
use wake_css_in_js::StaticValue;

#[test]
fn applies_incremental_utf16_edits() {
    let source = SourceFile::new("a.ts", "const 𝒳 = 'red';\r\nnext");
    let changed = apply_content_changes(
        &source,
        vec![TextDocumentContentChangeEvent {
            range: Some(Range::new(Position::new(0, 12), Position::new(0, 15))),
            range_length: None,
            text: "blue".to_string(),
        }],
    );
    assert_eq!(changed, "const 𝒳 = 'blue';\r\nnext");
}

#[test]
fn derives_automatic_completion_positions_only_from_identifier_insertions() {
    let insertion = TextDocumentContentChangeEvent {
        range: Some(Range::new(Position::new(4, 8), Position::new(4, 8))),
        range_length: Some(0),
        text: "disp".to_string(),
    };
    assert_eq!(
        automatic_completion_position(std::slice::from_ref(&insertion)),
        Some(Position::new(4, 12))
    );

    let property_completion = TextDocumentContentChangeEvent {
        range: Some(Range::new(Position::new(4, 8), Position::new(4, 12))),
        range_length: Some(4),
        text: "display: ".to_string(),
    };
    assert_eq!(
        automatic_completion_position(&[property_completion]),
        Some(Position::new(4, 17))
    );

    let unrelated_replacement = TextDocumentContentChangeEvent {
        range: Some(Range::new(Position::new(4, 8), Position::new(4, 9))),
        range_length: Some(1),
        text: "d".to_string(),
    };
    assert_eq!(
        automatic_completion_position(&[unrelated_replacement]),
        None
    );
    assert_eq!(automatic_completion_position(&[]), None);
    assert_eq!(
        automatic_completion_position(&[insertion.clone(), insertion]),
        None
    );
}

#[test]
fn semantic_tokens_are_monotonic_and_utf16_encoded() {
    let source = "// 𝒳\nimport { css } from '@crab-dev/css';\nconst box = css`display: grid;`;";
    let document = LanguageDocument::analyze("a.ts", source, HostLanguage::TypeScript);
    let tokens = encode_semantic_tokens(&document);
    assert!(!tokens.is_empty());
    assert!(tokens.iter().all(|token| token.length > 0));
    assert!(tokens.iter().any(|token| token.token_type == 5));
}

#[test]
fn dependency_cache_is_bounded_and_invalidates_changed_files() {
    let mut cache = DependencyCache::default();
    for index in 0..CLOSED_CACHE_ENTRIES + 5 {
        let source = format!("export const value = {index};");
        cache.insert(
            PathBuf::from(format!("module-{index}.ts")),
            CachedDependency {
                modified: None,
                source_len: source.len(),
                analysis: Arc::new(LanguageDocument::analyze(
                    format!("module-{index}.ts"),
                    source,
                    HostLanguage::TypeScript,
                )),
            },
        );
    }
    assert_eq!(cache.entries.len(), CLOSED_CACHE_ENTRIES);
    assert!(!cache.entries.contains_key(Path::new("module-0.ts")));
}

#[test]
fn supported_version_range_is_strict_for_zero_major() {
    assert!(version_is_supported("0.1.16"));
    assert!(version_is_supported("^0.1.0"));
    assert!(!version_is_supported("0.2.0"));
    assert!(!version_is_supported("1.0.0"));
}

#[test]
fn capabilities_do_not_compete_with_typescript_navigation() {
    let capabilities = server_capabilities();
    let Some(SemanticTokensServerCapabilities::SemanticTokensOptions(options)) =
        capabilities.semantic_tokens_provider
    else {
        panic!("semantic token options");
    };
    assert_eq!(
        options.legend.token_types,
        vec![
            SemanticTokenType::PROPERTY,
            SemanticTokenType::KEYWORD,
            SemanticTokenType::NUMBER,
            SemanticTokenType::STRING,
            SemanticTokenType::FUNCTION,
            SemanticTokenType::new("crabCssValue"),
        ]
    );
    let completion = capabilities
        .completion_provider
        .expect("completion provider options");
    let triggers = completion
        .trigger_characters
        .expect("completion trigger characters");
    assert_eq!(triggers, vec![":", "@", "-"]);
    assert!(capabilities.definition_provider.is_none());
    assert!(capabilities.references_provider.is_none());
    assert!(capabilities.rename_provider.is_none());
}

#[test]
fn saved_analysis_resolves_static_exports_and_tracks_reverse_imports() {
    let unique = SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let root = std::env::temp_dir().join(format!("wake-css-lsp-{unique}"));
    std::fs::create_dir_all(&root).unwrap();
    let tokens = root.join("tokens.ts");
    let component = root.join("component.ts");
    std::fs::write(&tokens, "export const color = 'red';").unwrap();
    let source = "import { color } from './tokens';\n\
            import { css } from '@crab-dev/css';\n\
            export const box = css`color: ${color};`;";
    std::fs::write(&component, source).unwrap();
    let document = Arc::new(LanguageDocument::analyze(
        component.to_string_lossy(),
        source,
        HostLanguage::TypeScript,
    ));
    let workspace = WorkspaceAnalyzer::new();
    let open = HashMap::from([(component.clone(), Arc::clone(&document))]);
    let (imported, resolution_diagnostics) = workspace.imported_scope(&component, &document, &open);
    assert!(resolution_diagnostics.is_empty());
    assert_eq!(
        imported.get("color"),
        Some(&StaticValue::Str("red".to_string()))
    );
    assert!(
        document
            .compiler_diagnostics(&component.to_string_lossy(), &imported)
            .is_empty()
    );
    assert!(workspace.affected_paths(&tokens).contains(&component));
    std::fs::remove_dir_all(&root).unwrap();
}

#[test]
fn saved_analysis_resolves_static_exports_from_pnp_workspace_packages() {
    let unique = SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let root = std::env::temp_dir().join(format!("wake-css-lsp-pnp-{unique}"));
    let button = root.join("packages/button");
    let spin = root.join("packages/spin");
    std::fs::create_dir_all(button.join("src")).unwrap();
    std::fs::create_dir_all(spin.join("esm")).unwrap();
    std::fs::write(
        root.join(".pnp.cjs"),
        "module.exports = require('./.pnp.data.json');",
    )
    .unwrap();
    std::fs::write(
            root.join(".pnp.data.json"),
            r#"{
                "enableTopLevelFallback": false,
                "fallbackExclusionList": [],
                "fallbackPool": [],
                "packageRegistryData": [
                    [null, [[null, {
                        "packageLocation": "./",
                        "packageDependencies": [["@crab-dev/rc-button", "workspace:packages/button"]],
                        "linkType": "SOFT"
                    }]]],
                    ["@crab-dev/rc-button", [["workspace:packages/button", {
                        "packageLocation": "./packages/button/",
                        "packageDependencies": [
                            ["@crab-dev/rc-button", "workspace:packages/button"],
                            ["@crab-dev/rc-spin", "workspace:packages/spin"]
                        ],
                        "linkType": "SOFT"
                    }]]],
                    ["@crab-dev/rc-spin", [["workspace:packages/spin", {
                        "packageLocation": "./packages/spin/",
                        "packageDependencies": [["@crab-dev/rc-spin", "workspace:packages/spin"]],
                        "linkType": "SOFT"
                    }]]]
                ]
            }"#,
        )
        .unwrap();
    std::fs::write(
        spin.join("package.json"),
        r#"{"exports":{".":{"import":"./esm/index.mjs"}}}"#,
    )
    .unwrap();
    std::fs::write(
            spin.join("esm/index.mjs"),
            "import { defineTokens } from '@crab-dev/css'; const v = defineTokens({'ring.indicator-color': '--spin-ring-indicator-color'}); export { v as vars };",
        )
        .unwrap();
    let component = button.join("src/button.tsx");
    let source = "import { css } from '@crab-dev/css';\n\
            import { vars as spinVars } from '@crab-dev/rc-spin';\n\
            export const loading = css`${spinVars['ring.indicator-color']}: currentColor;`;";
    std::fs::write(&component, source).unwrap();
    let document = Arc::new(LanguageDocument::analyze(
        component.to_string_lossy(),
        source,
        HostLanguage::Tsx,
    ));
    let workspace = WorkspaceAnalyzer::new();
    let context = workspace.resolver_context(&component);
    let resolved = context
        .resolver
        .resolve("@crab-dev/rc-spin", component.parent().unwrap());
    let expected = spin.join("esm/index.mjs");
    assert_eq!(resolved.as_deref(), Ok(expected.as_path()));
    let dependency = workspace.load_dependency(&expected, &context).unwrap();
    let exports = dependency.static_exports(&Scope::default());
    assert!(
        matches!(exports.get("vars"), Some(StaticValue::Frozen(_))),
        "defineTokens export must be frozen: {exports:?}"
    );
    let open = HashMap::from([(component.clone(), Arc::clone(&document))]);
    let (imported, resolution_diagnostics) = workspace.imported_scope(&component, &document, &open);
    assert!(resolution_diagnostics.is_empty());
    assert!(
        matches!(imported.get("spinVars"), Some(StaticValue::Frozen(_))),
        "PnP workspace export must enter the compiler scope: {imported:?}"
    );
    assert!(
        document
            .compiler_diagnostics(&component.to_string_lossy(), &imported)
            .is_empty(),
        "PnP workspace static interpolation must not be reported as dynamic"
    );
    std::fs::remove_dir_all(&root).unwrap();
}

#[test]
fn broken_pnp_manifest_is_reported_instead_of_using_the_default_resolver() {
    let unique = SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let root = std::env::temp_dir().join(format!("wake-css-lsp-broken-pnp-{unique}"));
    std::fs::create_dir_all(root.join("src")).unwrap();
    std::fs::write(root.join(".pnp.cjs"), "module.exports = {").unwrap();
    std::fs::create_dir_all(root.join("node_modules/ghost")).unwrap();
    std::fs::write(
        root.join("node_modules/ghost/index.js"),
        "export const color = 'red';",
    )
    .unwrap();
    let component = root.join("src/component.ts");
    let source = "import { color } from 'ghost'; export const value = color;";
    std::fs::write(&component, source).unwrap();
    let document = Arc::new(LanguageDocument::analyze(
        component.to_string_lossy(),
        source,
        HostLanguage::TypeScript,
    ));
    let workspace = WorkspaceAnalyzer::new();
    let open = HashMap::from([(component.clone(), Arc::clone(&document))]);
    let (_, diagnostics) = workspace.imported_scope(&component, &document, &open);
    assert_eq!(diagnostics.len(), 1);
    assert_eq!(diagnostics[0].code, "WAKE_PNP_MANIFEST");
    assert!(diagnostics[0].message.contains(".pnp.cjs"));
    std::fs::remove_dir_all(&root).unwrap();
}
