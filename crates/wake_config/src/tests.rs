use super::*;

#[test]
fn unknown_top_level_sections_are_ignored_when_loading() {
    let dir = std::env::temp_dir().join(format!("wake-unknown-section-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join(CONFIG_FILE);
    std::fs::write(
        &path,
        "[future_tool]\nenabled = false\n[alias]\nview = './view'",
    )
    .unwrap();
    let config = load(&dir);
    std::fs::remove_file(path).unwrap();
    std::fs::remove_dir(dir).unwrap();
    let config = config.unwrap();
    assert_eq!(config.typescript.jsx_import_source, "@crab-dev/aot-dom");
    assert_eq!(config.alias["view"], "./view");
}

#[test]
fn aot_dom_has_no_fallback_renderer() {
    let error = toml::from_str::<Config>("[aot_dom]\nenabled = false").unwrap_err();
    assert!(error.to_string().contains("aot_dom.enabled"), "{error}");
}

#[test]
fn empty_config_is_default() {
    let c: Config = toml::from_str("").unwrap();
    assert!(c.alias.is_empty());
    assert_eq!(c.public_path(), "/");
    assert!(c.component_scan.is_empty());
    assert!(!c.federation.enabled);
    assert!(c.federation.name.as_str().is_empty());
    assert!(c.federation.remotes.is_empty());
    assert!(c.federation.exposes.is_empty());
    assert!(c.federation.shared.is_empty());
}

#[test]
fn live_reload_contract_rejects_fake_hmr_configuration() {
    for source in [
        "[dev_server]\nhmr = true\n",
        "[dev_server]\nhot = true\n",
        "[dev_server]\nlive_reload = false\n",
        "[define]\n\"import.meta.hot\" = \"true\"\n",
    ] {
        let error = toml::from_str::<Config>(source).unwrap_err().to_string();
        assert!(
            error.contains("unknown field") || error.contains("reserved and always false"),
            "{source}\n{error}"
        );
    }
}

#[test]
fn federation_config_parses_and_normalizes_browser_contract() {
    let config: Config = toml::from_str(
        r#"
[federation]
enabled = true
name = "shell"

[federation.remotes.catalog]
manifest_url = "https://catalog.example.test/assets/wake-federation.json"
allowed_origins = ["https://catalog.example.test/", "https://catalog.example.test"]
dev_follow = false

[federation.exposes."./Button"]
entry = "src/button.tsx"
mode = "host-rendered"
scope = "dom-current"
shadow = "none"
allow_global_css = true

[federation.exposes.LegacyCard]
entry = "src/legacy-card.tsx"
mode = "isolated"
scope = "dom-legacy"

[federation.shared."@crab-dev/aot-dom"]
scope = "dom-current"
required_version = "^0.1.0"
singleton = true
strict = true
fallback = false
coherence_group = "dom-current"
owner = "shell"

[federation.shared."@crab-dev/aot-dom/jsx-runtime"]
scope = "dom-current"
required_version = "^0.1.0"
singleton = true
strict = true
coherence_group = "dom-current"
owner = "shell"

[federation.shared."@crab-dev/aot-dom/jsx-dev-runtime"]
scope = "dom-current"
required_version = "^0.1.0"
singleton = true
strict = true
coherence_group = "dom-current"
owner = "shell"

"#,
    )
    .unwrap();

    let federation = config.federation;
    assert!(federation.enabled);
    assert_eq!(federation.name.as_str(), "shell");
    let remote = &federation.remotes[&ContainerName::from("catalog")];
    assert!(!remote.dev_follow);
    assert_eq!(
        remote.allowed_origins,
        ["https://catalog.example.test".to_string()]
    );
    assert!(!federation.exposes.contains_key(&ExposeKey::from("Button")));
    assert!(
        federation
            .exposes
            .contains_key(&ExposeKey::from("./Button"))
    );
    assert_eq!(
        federation.exposes[&ExposeKey::from("./Button")].shadow,
        ShadowMode::None
    );
    assert!(federation.exposes[&ExposeKey::from("./Button")].allow_global_css);
    assert_eq!(
        federation.exposes[&ExposeKey::from("./LegacyCard")].shadow,
        ShadowMode::Open
    );
    assert_eq!(federation.shared["@crab-dev/aot-dom"].scope, "dom-current");
    assert!(!federation.shared["@crab-dev/aot-dom"].fallback);
}

#[test]
fn federation_config_rejects_disabled_populated_or_unnamed_contract() {
    let disabled = r#"
[federation]
name = "shell"
"#;
    assert!(
        toml::from_str::<Config>(disabled)
            .unwrap_err()
            .to_string()
            .contains("requires enabled=true")
    );

    let unnamed = r#"
[federation]
enabled = true
"#;
    assert!(
        toml::from_str::<Config>(unnamed)
            .unwrap_err()
            .to_string()
            .contains("container names must")
    );
}

#[test]
fn federation_config_rejects_invalid_names_specifiers_and_urls() {
    let invalid = [
        (
            "container name",
            r#"
[federation]
enabled = true
name = "bad/name"
"#,
        ),
        (
            "remote name",
            r#"
[federation]
enabled = true
name = "shell"
[federation.remotes."bad/name"]
manifest_url = "https://catalog.example.test/wake-federation.json"
"#,
        ),
        (
            "manifest URL scheme",
            r#"
[federation]
enabled = true
name = "shell"
[federation.remotes.catalog]
manifest_url = "file:///tmp/wake-federation.json"
"#,
        ),
        (
            "manifest URL credentials",
            r#"
[federation]
enabled = true
name = "shell"
[federation.remotes.catalog]
manifest_url = "https://user@catalog.example.test/wake-federation.json"
"#,
        ),
        (
            "origin path",
            r#"
[federation]
enabled = true
name = "shell"
[federation.remotes.catalog]
manifest_url = "https://catalog.example.test/wake-federation.json"
allowed_origins = ["https://catalog.example.test/assets"]
"#,
        ),
        (
            "expose traversal",
            r#"
[federation]
enabled = true
name = "shell"
[federation.exposes."../Button"]
entry = "src/button.tsx"
"#,
        ),
        (
            "shared relative specifier",
            r#"
[federation]
enabled = true
name = "shell"
[federation.shared."./dom"]
"#,
        ),
    ];

    for (case, source) in invalid {
        assert!(
            toml::from_str::<Config>(source).is_err(),
            "{case} should be rejected"
        );
    }
}

#[test]
fn federation_config_enforces_dom_expose_boundaries() {
    let invalid = [
        r#"
[federation]
enabled = true
name = "shell"
[federation.exposes.Button]
entry = "src/button.tsx"
mode = "host-rendered"
"#,
        r#"
[federation]
enabled = true
name = "shell"
[federation.exposes.Button]
entry = "src/button.tsx"
mode = "host-rendered"
scope = "dom-current"
shadow = "open"
"#,
        r#"
[federation]
enabled = true
name = "shell"
[federation.exposes.Button]
entry = "src/button.tsx"
mode = "isolated"
scope = "default"
"#,
        r#"
[federation]
enabled = true
name = "shell"
[federation.exposes.Button]
entry = "src/button.tsx"
mode = "dom-component"
"#,
    ];

    for source in invalid {
        assert!(toml::from_str::<Config>(source).is_err());
    }
}

#[test]
fn federation_config_enforces_host_rendered_dom_coherence_only() {
    let incomplete = r#"
[federation]
enabled = true
name = "shell"

[federation.exposes.Button]
entry = "src/button.tsx"
mode = "host-rendered"
scope = "dom-current"

[federation.shared."@crab-dev/aot-dom"]
scope = "dom-current"
singleton = true
coherence_group = "dom-current"
owner = "shell"
"#;
    let error = toml::from_str::<Config>(incomplete)
        .unwrap_err()
        .to_string();
    assert!(
        error.contains("@crab-dev/aot-dom/jsx-dev-runtime"),
        "{error}"
    );

    let isolated = r#"
[federation]
enabled = true
name = "legacy"

[federation.exposes.Widget]
entry = "src/widget.tsx"
mode = "isolated"
scope = "dom-legacy"

[federation.shared."@crab-dev/aot-dom"]
scope = "dom-legacy"
"#;
    toml::from_str::<Config>(isolated).unwrap();
}

#[test]
fn federation_global_css_opt_in_is_rejected_outside_host_rendered_mode() {
    for mode in ["generic", "isolated"] {
        let scope = if mode == "isolated" {
            "scope = \"dom-legacy\""
        } else {
            ""
        };
        let source = format!(
            r#"
[federation]
enabled = true
name = "shell"

[federation.exposes.Styles]
entry = "src/styles.ts"
mode = "{mode}"
{scope}
allow_global_css = true
"#
        );
        let error = toml::from_str::<Config>(&source).unwrap_err().to_string();
        assert!(error.contains("allowGlobalCss"), "{error}");
    }
}

#[test]
fn federation_config_rejects_ambiguous_shared_and_unknown_fields() {
    let invalid = [
        r#"
[federation]
enabled = true
name = "shell"
[federation.shared."@crab-dev/aot-dom"]
strict = true
"#,
        r#"
[federation]
enabled = true
name = "shell"
[federation.shared."@crab-dev/aot-dom"]
required_version = "^18"
singleton = false
coherence_group = "dom-current"
"#,
        r#"
[federation]
enabled = true
name = "shell"
strategy = "version-first"
"#,
    ];

    for source in invalid {
        assert!(toml::from_str::<Config>(source).is_err());
    }
}

#[test]
fn test_dom_policy_rejects_obsolete_options() {
    assert!(
        toml::from_str::<Config>("[test.dom]\ncleanup = false\ntest_id_attribute = 'data-id'")
            .is_ok()
    );
    for field in ["strict_mode = true", "act_warnings = 'warn'"] {
        assert!(toml::from_str::<Config>(&format!("[test.dom]\n{field}")).is_err());
    }
}

#[test]
fn test_config_defaults_are_wake_owned_and_dom_focused() {
    let test = Config::default().test;
    assert_eq!(test.environment, TestEnvironment::Auto);
    assert_eq!(
        test.include,
        ["**/*.{test,spec}.{js,mjs,cjs,jsx,ts,mts,cts,tsx}"]
    );
    assert_eq!(
        test.browser_include,
        ["**/*.browser.{test,spec}.{js,mjs,cjs,jsx,ts,mts,cts,tsx}"]
    );
    assert_eq!(test.exclude, ["**/node_modules/**", "**/dist/**"]);
    assert!(test.setup.is_empty());
    assert_eq!(test.timeout_ms, 5_000);
    assert_eq!(test.workers, WorkerCount::Auto);
    assert!(!test.forbid_only);
    assert_eq!(test.leaks, TestLeakPolicy::Warn);
    assert!(test.dom.cleanup);
    assert_eq!(test.dom.test_id_attribute, "data-testid");
    assert!(test.browser.headless);
    assert!(test.browser.sandbox);
    assert_eq!(test.browser.viewport.width, 1_280);
    assert_eq!(test.browser.viewport.height, 720);
    assert_eq!(test.browser.viewport.device_scale_factor, 1.0);
    assert_eq!(test.browser.locale, "en-US");
    assert_eq!(test.browser.timezone, "UTC");
    assert_eq!(test.browser.color_scheme, TestColorScheme::Light);
    assert_eq!(test.network.mode, TestNetworkMode::Deny);
    assert!(test.network.allow_hosts.is_empty());
    assert_eq!(test.snapshot.directory, "__snapshots__");
    assert_eq!(test.snapshot.screenshot_directory, "__screenshots__");
    assert!(!test.coverage.enabled);
    assert_eq!(test.coverage.reporters, [TestCoverageReporter::Text]);
    assert_eq!(test.coverage.threshold, TestCoverageThreshold::default());
    assert!(test.coverage.per_file.is_empty());
    assert!(test.projects.is_empty());
}

#[test]
fn parses_the_complete_wake_test_contract() {
    let config: Config = toml::from_str(
        r#"
                [test]
                environment = "dom"
                include = ["src/**/*.test.tsx"]
                browser_include = ["src/**/*.browser.test.tsx"]
                exclude = ["**/generated/**"]
                setup = ["test/setup.ts"]
                timeout_ms = 8000
                workers = "75%"
                forbid_only = true
                leaks = "error"

                [test.dom]
                cleanup = false
                test_id_attribute = "data-wake-id"

                [test.browser]
                headless = false
                sandbox = false
                viewport = { width = 1440, height = 900, device_scale_factor = 2.0 }
                locale = "zh-CN"
                timezone = "Asia/Singapore"
                color_scheme = "dark"

                [test.network]
                mode = "allow"
                allow_hosts = ["api.example.test"]

                [test.snapshot]
                directory = "snapshots"
                screenshot_directory = "screenshots"

                [test.coverage]
                enabled = true
                reporters = ["text", "json", "lcov", "html"]

                [test.coverage.threshold]
                lines = 85
                functions = 80.5
                blocks = 75

                [[test.coverage.per_file]]
                pattern = "src/components/**"
                lines = 95
                functions = 90
                blocks = 85.5

                [[test.projects]]
                name = "client"
                root = "packages/client"
                environment = "browser"
            "#,
    )
    .unwrap();

    let test = config.test;
    assert_eq!(test.environment, TestEnvironment::Dom);
    assert_eq!(test.workers, WorkerCount::Percent(75));
    assert!(test.forbid_only);
    assert_eq!(test.leaks, TestLeakPolicy::Error);
    assert!(!test.dom.cleanup);
    assert_eq!(test.dom.test_id_attribute, "data-wake-id");
    assert_eq!(test.browser.viewport.device_scale_factor, 2.0);
    assert_eq!(test.browser.color_scheme, TestColorScheme::Dark);
    assert_eq!(test.network.mode, TestNetworkMode::Allow);
    assert_eq!(
        test.coverage.reporters,
        [
            TestCoverageReporter::Text,
            TestCoverageReporter::Json,
            TestCoverageReporter::Lcov,
            TestCoverageReporter::Html,
        ]
    );
    assert_eq!(test.coverage.threshold.lines, Some(85.0));
    assert_eq!(test.coverage.threshold.functions, Some(80.5));
    assert_eq!(test.coverage.threshold.blocks, Some(75.0));
    assert_eq!(test.coverage.per_file.len(), 1);
    assert_eq!(test.coverage.per_file[0].pattern, "src/components/**");
    assert_eq!(test.coverage.per_file[0].lines, Some(95.0));
    assert_eq!(test.coverage.per_file[0].functions, Some(90.0));
    assert_eq!(test.coverage.per_file[0].blocks, Some(85.5));
    assert_eq!(test.projects.len(), 1);
    assert_eq!(test.projects[0].name, "client");
    assert_eq!(test.projects[0].root, "packages/client");
    assert_eq!(test.projects[0].environment, Some(TestEnvironment::Browser));
}

#[test]
fn test_config_rejects_jest_and_unknown_fields_at_every_level() {
    for source in [
        "[test]\ntestMatch = []\n",
        "[test]\ntest_match = []\n",
        "[test.dom]\ncleanup = true\nunknown = true\n",
        "[test.browser.viewport]\nwidth = 1\nheight = 1\ndevice_scale_factor = 1.0\ndpr = 1.0\n",
        "[test.coverage]\nenabled = false\nprovider = \"v8\"\n",
        "[test.coverage.threshold]\nlines = 100.01\n",
        "[test.coverage.threshold]\nfunctions = -0.1\n",
        "[[test.coverage.per_file]]\npattern = \"  \"\nlines = 80\n",
        "[test.coverage.threshold]\nstatements = 80\n",
        "[[test.projects]]\nname = \"client\"\nroot = \".\"\nenvironment = \"auto\"\nrunner = \"custom\"\n",
    ] {
        assert!(
            toml::from_str::<Config>(source).is_err(),
            "unexpectedly accepted {source:?}"
        );
    }
}

#[test]
fn test_project_names_must_be_non_empty_and_unique() {
    for source in [
        "[[test.projects]]\nname = \"\"\n",
        "[[test.projects]]\nname = \"   \"\n",
        concat!(
            "[[test.projects]]\nname = \"client\"\nroot = \"packages/client\"\n",
            "[[test.projects]]\nname = \"client\"\nroot = \"packages/other\"\n",
        ),
    ] {
        let error = toml::from_str::<Config>(source).unwrap_err().to_string();
        assert!(error.contains("test project name"), "{error}");
    }
}

#[test]
fn test_workers_reject_invalid_or_zero_values() {
    for value in ["0", "\"0%\"", "\"101%\"", "\"half\""] {
        let source = format!("[test]\nworkers = {value}\n");
        assert!(toml::from_str::<Config>(&source).is_err());
    }
    let count: Config = toml::from_str("[test]\nworkers = 3\n").unwrap();
    assert_eq!(count.test.workers, WorkerCount::Count(3));
}

#[test]
fn parses_full_shape() {
    let src = r#"
            root_dir = "."
            public_path = "/app/"
            browserslist = ["chrome 80", "firefox 74"]

            [browserslist_options]
            mobile_to_desktop = true

            [aot_dom]
            enabled = true


            [transforms]
            include = ["transform-optional-chaining"]
            exclude = ["transform-logical-assignment-operators"]

            [alias]
            "@" = "app"
            "~" = "lib"

            [[component_scan]]
            namespace = "pages"
            cwd = "src/pages"
            generate_source = true
            include = "\\.page\\.tsx$"

            [dev_server]
            server = "https"
            port = 3000
            open = true

            [[dev_server.proxy]]
            context = ["/api"]
            target = "http://localhost:8080"
            ws = true

            [html]
            entry = "src/main.tsx"

            [hooks]
            bootstrap_path = "src/bootstrap.tsx"

            [define]
            "process.env.API" = "\"/api\""
        "#;
    let c: Config = toml::from_str(src).unwrap();
    assert_eq!(c.public_path(), "/app/");
    assert_eq!(c.browserslist, ["chrome 80", "firefox 74"]);
    assert!(c.browserslist_options.mobile_to_desktop);
    assert!(!c.typescript.script.no_check);
    assert_eq!(
        c.transforms.include,
        ["transform-optional-chaining".to_string()]
    );
    assert_eq!(
        c.transforms.exclude,
        ["transform-logical-assignment-operators".to_string()]
    );
    assert_eq!(c.alias.get("@").map(String::as_str), Some("app"));
    assert_eq!(c.component_scan.len(), 1);
    assert_eq!(c.component_scan[0].namespace, "pages");
    assert!(c.component_scan[0].generate_source);
    assert_eq!(c.dev_server.server.as_deref(), Some("https"));
    assert_eq!(c.dev_server.port, Some(3000));
    assert!(c.dev_server.open);
    assert_eq!(c.dev_server.proxy.len(), 1);
    assert!(c.dev_server.proxy[0].ws);
    assert_eq!(c.dev_server.proxy[0].connect_timeout_ms, None);
    assert_eq!(c.dev_server.proxy[0].request_timeout_ms, None);
    assert_eq!(c.html.entry.as_deref(), Some("src/main.tsx"));
    assert_eq!(c.hooks.bootstrap_path.as_deref(), Some("src/bootstrap.tsx"));
    assert_eq!(
        c.define.get("process.env.API").map(String::as_str),
        Some("\"/api\"")
    );
}

#[test]
fn explicit_browserslist_resolves_and_sorts() {
    let c: Config =
        toml::from_str(r#"browserslist = ["firefox 74", "chrome 80", "chrome 80"]"#).unwrap();
    let targets = c.resolve_browser_targets(Path::new("/unused")).unwrap();
    assert_eq!(
        targets,
        vec![
            BrowserTarget {
                name: "chrome".into(),
                version: "80".into(),
            },
            BrowserTarget {
                name: "firefox".into(),
                version: "74".into(),
            },
        ]
    );
}

#[test]
fn zero_config_resolves_the_fixed_modern_browser_baseline() {
    assert_eq!(
        DEFAULT_BROWSER_TARGETS,
        [
            ("chrome", "120"),
            ("edge", "120"),
            ("firefox", "121"),
            ("safari", "17.2"),
            ("ios_saf", "17.2"),
        ]
    );

    let root = std::env::temp_dir().join(format!(
        "wake_config_missing_default_baseline_{}",
        std::process::id()
    ));
    let targets = Config::default().resolve_browser_targets(&root).unwrap();
    assert_eq!(
        targets,
        DEFAULT_BROWSER_TARGETS
            .into_iter()
            .map(|(name, version)| BrowserTarget {
                name: name.to_string(),
                version: version.to_string(),
            })
            .collect::<Vec<_>>(),
        "zero config must not inherit or expand dynamic Browserslist defaults"
    );
}

#[test]
fn browserslist_discovery_precedence_remains_explicit_rc_package_then_baseline() {
    let root = std::env::temp_dir().join(format!(
        "wake_config_browserslist_precedence_{}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(&root).unwrap();
    std::fs::write(
        root.join("package.json"),
        r#"{"browserslist":["chrome 81"]}"#,
    )
    .unwrap();
    std::fs::write(root.join(".browserslistrc"), "firefox 82\n").unwrap();

    let explicit: Config = toml::from_str(r#"browserslist = ["chrome 80"]"#).unwrap();
    assert_eq!(
        explicit.resolve_browser_targets(&root).unwrap(),
        [BrowserTarget {
            name: "chrome".into(),
            version: "80".into(),
        }]
    );

    let discovered = Config::default();
    assert_eq!(
        discovered.resolve_browser_targets(&root).unwrap(),
        [BrowserTarget {
            name: "firefox".into(),
            version: "82".into(),
        }]
    );

    std::fs::remove_file(root.join(".browserslistrc")).unwrap();
    assert_eq!(
        discovered.resolve_browser_targets(&root).unwrap(),
        [BrowserTarget {
            name: "chrome".into(),
            version: "81".into(),
        }]
    );
    std::fs::remove_dir_all(&root).unwrap();
}

#[test]
fn docs_config_has_stable_defaults_and_parses_overrides() {
    let default = Config::default().docs;
    assert_eq!(default.source_dir, "docs");
    assert_eq!(default.base_path, "/");
    assert_eq!(default.default_theme, "system");
    assert_eq!(default.locale, "zh-CN");
    assert_eq!(default.accent_color, None);

    let config: Config = toml::from_str(
        r##"
            [docs]
            source_dir = "website"
            title = "Crab UI"
            locale = "en-US"
            base_path = "/crab/"
            preview = "docs/preview.tsx"
            ui = "site/ui.tsx"
            theme_css = "docs/theme.css"
            default_theme = "dark"
            accent_color = "#7c3aed"
        "##,
    )
    .unwrap();
    assert_eq!(config.docs.source_dir, "website");
    assert_eq!(config.docs.title, "Crab UI");
    assert_eq!(config.docs.locale, "en-US");
    assert_eq!(config.docs.preview.as_deref(), Some("docs/preview.tsx"));
    assert_eq!(config.docs.ui.as_deref(), Some("site/ui.tsx"));
    assert_eq!(config.docs.default_theme, "dark");
    assert_eq!(config.docs.accent_color.as_deref(), Some("#7c3aed"));
}

#[test]
fn docs_workspace_configuration_is_strict_and_defaults_to_lazy_embedded_components() {
    let config: Config = toml::from_str(
        r#"
            [[docs.workspace]]
            root = "../components"
            include = ["rc-*"]
            base_path = "/components/{name}/workbench/"
        "#,
    )
    .unwrap();
    let workspace = &config.docs.workspace[0];
    assert_eq!(workspace.root, "../components");
    assert_eq!(workspace.include, ["rc-*"]);
    assert_eq!(workspace.mode, DocsWorkspaceMode::Components);
    assert_eq!(workspace.presentation, DocsWorkspacePresentation::Embedded);
    assert_eq!(workspace.dev_loading, DocsWorkspaceDevLoading::Lazy);

    let eager: Config = toml::from_str(
        r#"
            [[docs.workspace]]
            root = "../components"
            include = ["rc-*"]
            base_path = "/components/{name}/workbench/"
            presentation = "standalone"
            dev_loading = "eager"
        "#,
    )
    .unwrap();
    assert_eq!(
        eager.docs.workspace[0].presentation,
        DocsWorkspacePresentation::Standalone
    );
    assert_eq!(
        eager.docs.workspace[0].dev_loading,
        DocsWorkspaceDevLoading::Eager
    );

    assert!(
        toml::from_str::<Config>(
            r#"
                [[docs.workspace]]
                root = "../components"
                include = ["*"]
                base_path = "/components/{name}/"
                typo = true
            "#
        )
        .is_err()
    );
}

#[test]
fn resolver_aliases_defaults_and_override() {
    let src = r#"
            [alias]
            "@" = "app"
            "~" = "lib"
        "#;
    let c: Config = toml::from_str(src).unwrap();
    let root = Path::new("/proj");
    let aliases = c.resolver_aliases(root);
    // @ 被配置覆盖为 root/app；@@ 默认 root；~ 新增 root/lib。
    let get = |k: &str| {
        aliases
            .iter()
            .find(|(kk, _)| kk == k)
            .map(|(_, p)| p.clone())
    };
    assert_eq!(get("@"), Some(PathBuf::from("/proj/app")));
    assert_eq!(get("@@"), Some(PathBuf::from("/proj")));
    assert_eq!(get("~"), Some(PathBuf::from("/proj/lib")));
}

#[test]
fn default_alias_when_no_config() {
    let c = Config::default();
    let aliases = c.resolver_aliases(Path::new("/x"));
    assert_eq!(aliases.len(), 2);
    assert_eq!(aliases[0], ("@".to_string(), PathBuf::from("/x/src")));
    assert_eq!(aliases[1], ("@@".to_string(), PathBuf::from("/x")));
}

#[test]
fn language_options_are_loaded_only_from_tsconfig() {
    let root = std::env::temp_dir().join(format!("wake-ts-config-{}", std::process::id()));
    std::fs::create_dir_all(&root).unwrap();
    std::fs::write(
        root.join("tsconfig.json"),
        r#"{"compilerOptions":{"noCheck":true,"jsx":"react","jsxFactory":"h","erasableSyntaxOnly":true}} "#,
    )
    .unwrap();
    let options = load(&root).unwrap().typescript.script;
    assert!(options.no_check);
    assert!(options.erasable_syntax_only);
    assert_eq!(options.jsx, wake_common::JsxMode::Classic);
    assert_eq!(options.factory.as_deref(), Some("h"));
    for invalid in [
        "[typescript]\nnoCheck=true",
        "[aot_dom]\njsx_import_source='pkg'",
    ] {
        std::fs::write(root.join(CONFIG_FILE), invalid).unwrap();
        assert!(load(&root).is_err());
    }
    std::fs::remove_file(root.join(CONFIG_FILE)).unwrap();
    std::fs::remove_file(root.join("tsconfig.json")).unwrap();
    std::fs::remove_dir(root).unwrap();
}

#[test]
fn esm_inherits_language_options_and_source_paths() {
    let root = std::env::temp_dir().join(format!("wake-esm-config-{}", std::process::id()));
    let app = root.join("web");
    std::fs::create_dir_all(&app).unwrap();
    std::fs::write(
        root.join("base.json"),
        r#"{
        // Paths belong to the declaring config.
        "compilerOptions":{"jsx":"react-jsx","jsxImportSource":"@crab-dev/aot-dom",
        "strict":true,"noCheck":true,"paths":{"@ui/*":["./packages/ui/*"]},}
    }"#,
    )
    .unwrap();
    std::fs::write(
        app.join("tsconfig.json"),
        r#"{"extends":"../base","compilerOptions":{
        "module":"ESNext","moduleResolution":"Bundler","noCheck":false
    }}"#,
    )
    .unwrap();
    let config = load(&app).unwrap();
    assert!(config.typescript.script.strict_null_checks);
    assert!(!config.typescript.script.no_check);
    assert_eq!(config.typescript.script.development, Some(false));
    assert_eq!(config.typescript.jsx_import_source, "@crab-dev/aot-dom");
    assert!(
        config
            .resolver_aliases(&app)
            .contains(&("@ui".into(), root.join("packages/ui")))
    );
    std::fs::write(
        root.join("base.json"),
        r#"{"extends":"./web/tsconfig.json"}"#,
    )
    .unwrap();
    assert!(load(&app).is_err());
    std::fs::remove_file(root.join("base.json")).unwrap();
    assert!(load(&app).is_err());
    std::fs::remove_file(app.join("tsconfig.json")).unwrap();
    std::fs::remove_dir(app).unwrap();
    std::fs::remove_dir(root).unwrap();
}

#[test]
fn usage_is_the_only_enabled_polyfill_mode() {
    assert!(!Config::default().env.polyfill);
    assert!(
        !toml::from_str::<Config>("[env]\npolyfill=false")
            .unwrap()
            .env
            .polyfill
    );
    assert!(
        toml::from_str::<Config>("[env]\npolyfill='usage'")
            .unwrap()
            .env
            .polyfill
    );
    for value in ["true", "'entry'", "'all'"] {
        assert!(toml::from_str::<Config>(&format!("[env]\npolyfill={value}")).is_err());
    }
}

#[test]
fn auto_import_style_is_independent_of_aot_dom() {
    let default = Config::default();
    let disabled: Config = toml::from_str("[transform]\nauto_import_style = []").unwrap();
    assert!(default.aot_dom.enabled && disabled.aot_dom.enabled);
    assert_eq!(disabled.typescript.jsx_import_source, "@crab-dev/aot-dom");
    assert_ne!(
        default.transform.auto_import_style,
        disabled.transform.auto_import_style
    );
    let custom: Config = toml::from_str(
        r#"
        [[transform.auto_import_style]]
        package = "@example/ui-*"
        style = "dist/theme.css"
    "#,
    )
    .unwrap();
    assert_ne!(
        custom.transform.auto_import_style,
        default.transform.auto_import_style
    );
    assert!(
        toml::from_str::<Config>(
            r#"
        [[transform.auto_import_style]]
        package = "example"
        style = "../outside.css"
    "#
        )
        .is_err()
    );
}

#[test]
fn browser_cache_budget_is_exact_and_safe_for_javascript() {
    let parse = |s: &str| toml::from_str::<Config>(s).map(|c| c.browser_cache.max_size);
    assert_eq!(parse("").unwrap(), 314_572_800);
    assert_eq!(parse("[browser_cache]").unwrap(), 314_572_800);
    assert_eq!(parse("browserCache.maxSize = '2GiB'").unwrap(), 2 << 30);
    assert_eq!(parse("[browser_cache]\nmax_size = '64KiB'").unwrap(), 65536);
    assert_eq!(parse("browserCache.maxSize = 0").unwrap(), 0);
    for size in [
        "-1",
        "1.5",
        "'-1MiB'",
        "'5MB'",
        "'MiB'",
        "'999999999999GiB'",
        "9007199254740992",
    ] {
        assert!(
            parse(&format!("browserCache.maxSize = {size}")).is_err(),
            "{size}"
        );
    }
    assert!(parse("browserCache.maxSze = 42").is_err());
}
