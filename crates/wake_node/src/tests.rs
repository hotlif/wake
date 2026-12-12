use super::*;

#[test]
fn output_file_kinds_have_explicit_node_wire_mappings() {
    let cases = [
        (wake_app::OutputFileKind::Asset, "asset"),
        (wake_app::OutputFileKind::Chunk, "chunk"),
        (wake_app::OutputFileKind::Css, "css"),
        (wake_app::OutputFileKind::Declaration, "declaration"),
        (wake_app::OutputFileKind::Entry, "entry"),
        (
            wake_app::OutputFileKind::FederationBootstrap,
            "federation-bootstrap",
        ),
        (
            wake_app::OutputFileKind::FederationChunk,
            "federation-chunk",
        ),
        (
            wake_app::OutputFileKind::FederationEntry,
            "federation-entry",
        ),
        (
            wake_app::OutputFileKind::FederationManifest,
            "federation-manifest",
        ),
        (
            wake_app::OutputFileKind::FederationShared,
            "federation-shared",
        ),
        (wake_app::OutputFileKind::FederationTypes, "types"),
        (wake_app::OutputFileKind::Html, "html"),
        (wake_app::OutputFileKind::Manifest, "manifest"),
        (wake_app::OutputFileKind::SourceMap, "map"),
    ];

    for (kind, expected) in cases {
        assert_eq!(node_output_file_kind(kind), expected);
        assert_eq!(kind.as_str(), expected);
    }
}

#[test]
fn bundle_esm_and_affixes_cross_the_node_contract() {
    let options = RawBundleOptions::parse(Some(
            r#"{"format":"esm","banner":"globalThis.before = true;","footer":"globalThis.after = true;"}"#.to_string(),
        )).unwrap().into_app().unwrap();
    assert_eq!(format!("{:?}", options.format), "Some(Esm)");
    assert_eq!(options.banner, "globalThis.before = true;");
    assert_eq!(options.footer, "globalThis.after = true;");
}

#[test]
fn node_bundle_request_reaches_the_output_collision_error() {
    struct Fixture(PathBuf);

    impl Drop for Fixture {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    let unique = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let fixture = Fixture(std::env::temp_dir().join(format!(
        "wake-node-output-collision-{}-{unique}",
        std::process::id()
    )));
    std::fs::create_dir_all(fixture.0.join("src")).unwrap();
    std::fs::write(
        fixture.0.join("wake.config.toml"),
        "[html]\nentry = \"src/index.js\"\n",
    )
    .unwrap();
    let entry = fixture.0.join("src/index.js");
    let original = b"export const value = 42;\n";
    std::fs::write(&entry, original).unwrap();
    let options = RawBundleOptions::parse(Some(
        json!({
            "cwd": fixture.0.as_path(),
            "entry": "src/index.js",
            "outfile": "src/index.js",
        })
        .to_string(),
    ))
    .unwrap()
    .into_app()
    .unwrap();

    let error = wake_app::bundle(options, &CancellationToken::default()).unwrap_err();

    assert_eq!(error.code, "WAKE_OUTPUT_COLLISION");
    assert_eq!(std::fs::read(entry).unwrap(), original);
}

#[test]
fn programmatic_federation_options_reach_the_application_boundary() {
    let build = RawBuildOptions::parse(Some(
            r#"{"federation":{"enabled":true,"name":"shell","remotes":{"catalog":{"manifestUrl":"https://catalog.test/wake-federation.json"}}}}"#.to_owned(),
        ))
        .unwrap()
        .into_app(true);
    let federation = build.federation.expect("build federation override");
    assert_eq!(federation.name.as_str(), "shell");
    assert!(federation.remotes.contains_key(&"catalog".into()));

    let dev = RawApplicationDevServerOptions::parse(Some(
        r#"{"federation":{"enabled":true,"name":"shell"}}"#.to_owned(),
    ))
    .unwrap()
    .into_app();
    assert_eq!(
        dev.federation
            .expect("dev federation override")
            .name
            .as_str(),
        "shell"
    );
}

#[test]
fn node_numeric_options_enforce_rust_integer_ranges_at_deserialization() {
    let application =
        RawApplicationDevServerOptions::parse(Some(r#"{"port":65535}"#.to_owned())).unwrap();
    assert_eq!(application.port, Some(u16::MAX));
    let docs = RawDocsDevServerOptions::parse(Some(r#"{"port":65535}"#.to_owned())).unwrap();
    assert_eq!(docs.port, Some(u16::MAX));
    let tests = parse_test_options(Some(r#"{"bail":4294967295}"#.to_owned())).unwrap();
    assert_eq!(tests.bail, Some(u32::MAX));

    for rejected in [r#"{"port":65536}"#, r#"{"port":-1}"#, r#"{"port":1.5}"#] {
        let error = RawApplicationDevServerOptions::parse(Some(rejected.to_owned())).unwrap_err();
        assert_eq!(error.code, "WAKE_CONFIG", "{rejected}");
        let error = RawDocsDevServerOptions::parse(Some(rejected.to_owned())).unwrap_err();
        assert_eq!(error.code, "WAKE_CONFIG", "{rejected}");
    }
    for rejected in [
        r#"{"bail":4294967296}"#,
        r#"{"bail":-1}"#,
        r#"{"bail":1.5}"#,
    ] {
        let error = parse_test_options(Some(rejected.to_owned())).unwrap_err();
        assert_eq!(error.code, "WAKE_TEST_CONFIG", "{rejected}");
    }
}

#[test]
fn node_federation_input_is_an_exact_camel_case_closed_union() {
    let federation = serde_json::from_str::<RawNodeFederationOptions>(
        r#"{
                "enabled": true,
                "name": "shell",
                "remotes": {
                    "catalog": {
                        "manifestUrl": "https://catalog.test/wake-federation.json",
                        "allowedOrigins": ["https://catalog.test"],
                        "devFollow": false
                    }
                },
                "exposes": {
                    "./Button": {
                        "entry": "src/button.tsx",
                        "mode": "host-rendered",
                        "scope": "dom",
                        "shadow": "none",
                        "allowGlobalCss": true
                    }
                },
                "shared": {
                    "@crab-dev/aot-dom": {
                        "scope": "dom",
                        "requiredVersion": "^0.1.0",
                        "singleton": true,
                        "strict": true,
                        "fallback": false,
                        "coherenceGroup": "dom",
                        "owner": "shell"
                    },
                    "@crab-dev/aot-dom/jsx-runtime": {
                        "scope": "dom", "singleton": true, "coherenceGroup": "dom", "owner": "shell"
                    },
                    "@crab-dev/aot-dom/jsx-dev-runtime": {
                        "scope": "dom", "singleton": true, "coherenceGroup": "dom", "owner": "shell"
                    }
                }
            }"#,
    )
    .unwrap()
    .into_contract();
    federation.validate().unwrap();
    assert!(federation.enabled);
    assert_eq!(federation.name.as_str(), "shell");
    assert!(!federation.remotes[&"catalog".into()].dev_follow);
    assert!(federation.exposes[&"./Button".into()].allow_global_css);
    assert_eq!(
        federation.shared["@crab-dev/aot-dom"]
            .required_version
            .as_deref(),
        Some("^0.1.0")
    );

    for disabled in [r#"{}"#, r#"{"enabled":false}"#] {
        let federation = serde_json::from_str::<RawNodeFederationOptions>(disabled)
            .unwrap()
            .into_contract();
        assert_eq!(federation, wake_app::FederationOptions::default());
    }

    for rejected in [
        r#"{"enabled":true}"#,
        r#"{"enabled":null}"#,
        r#"{"enabled":false,"name":"shell"}"#,
        r#"{"name":"shell"}"#,
        r#"{"enabled":true,"name":"shell","typo":true}"#,
        r#"{"enabled":true,"name":"shell","remotes":{"catalog":{"manifest_url":"https://catalog.test/wake-federation.json"}}}"#,
        r#"{"enabled":true,"name":"shell","remotes":{"catalog":{"manifestUrl":"https://catalog.test/wake-federation.json","allowed_origins":[]}}}"#,
        r#"{"enabled":true,"name":"shell","remotes":{"catalog":{"manifestUrl":"https://catalog.test/wake-federation.json","dev_follow":true}}}"#,
        r#"{"enabled":true,"name":"shell","remotes":{"catalog":{"manifestUrl":"https://catalog.test/wake-federation.json","typo":true}}}"#,
        r#"{"enabled":true,"name":"shell","exposes":{"Button":{"entry":"src/button.tsx","allow_global_css":true}}}"#,
        r#"{"enabled":true,"name":"shell","exposes":{"Button":{"entry":"src/button.tsx","typo":true}}}"#,
        r#"{"enabled":true,"name":"shell","shared":{"@crab-dev/aot-dom":{"required_version":"^0.1"}}}"#,
        r#"{"enabled":true,"name":"shell","shared":{"@crab-dev/aot-dom":{"coherence_group":"dom"}}}"#,
        r#"{"enabled":true,"name":"shell","shared":{"@crab-dev/aot-dom":{"typo":true}}}"#,
    ] {
        assert!(
            serde_json::from_str::<RawNodeFederationOptions>(rejected).is_err(),
            "Node federation unexpectedly accepted {rejected}"
        );
    }
}

#[test]
fn node_request_boundary_rejects_explicit_null_and_preserves_missing() {
    fn assert_rejected<T>(result: Result<T, WakeError>, expected_code: &str) {
        let error = match result {
            Ok(_) => panic!("Node request unexpectedly accepted explicit null"),
            Err(error) => error,
        };
        assert_eq!(error.code, expected_code);
        assert!(error.message.contains("explicit null"), "{error}");
    }

    assert!(RawBuildOptions::parse(None).unwrap().federation.is_none());
    assert!(
        RawBuildOptions::parse(Some("{}".to_owned()))
            .unwrap()
            .federation
            .is_none()
    );
    let tests = parse_test_options(None).unwrap();
    assert!(tests.environment.is_none());
    assert!(tests.update_snapshots.is_none());
    assert!(tests.workers.is_none());

    let pointer_error =
        deserialize_node_request::<Value>(r#"{"nested/key":{"~items":[0,null]}}"#).unwrap_err();
    assert!(
        pointer_error.contains("/nested~1key/~0items/1"),
        "{pointer_error}"
    );

    for rejected in [
        r#"null"#,
        r#"{"cwd":null}"#,
        r#"{"federation":null}"#,
        r#"{"federation":{"enabled":true,"name":"shell","remotes":{"catalog":{"manifestUrl":null}}}}"#,
        r#"{"federation":{"enabled":true,"name":"shell","remotes":{"catalog":{"manifestUrl":"https://catalog.test/wake-federation.json","allowedOrigins":[null]}}}}"#,
        r#"{"federation":{"enabled":true,"name":"shell","exposes":{"Button":{"entry":"src/button.tsx","scope":null}}}}"#,
        r#"{"federation":{"enabled":true,"name":"shell","exposes":{"Button":{"entry":"src/button.tsx","shadow":null}}}}"#,
        r#"{"federation":{"enabled":true,"name":"shell","shared":{"@crab-dev/aot-dom":{"requiredVersion":null}}}}"#,
        r#"{"federation":{"enabled":true,"name":"shell","shared":{"@crab-dev/aot-dom":{"coherenceGroup":null}}}}"#,
        r#"{"federation":{"enabled":true,"name":"shell","shared":{"@crab-dev/aot-dom":{"owner":null}}}}"#,
    ] {
        assert_rejected(
            RawBuildOptions::parse(Some(rejected.to_owned())),
            "WAKE_CONFIG",
        );
    }

    for rejected in [
        r#"{"environment":null}"#,
        r#"{"updateSnapshots":null}"#,
        r#"{"workers":null}"#,
        r#"{"related":[null]}"#,
    ] {
        assert_rejected(
            parse_test_options(Some(rejected.to_owned())),
            "WAKE_TEST_CONFIG",
        );
    }

    assert_rejected(
        RawFederationProjectOptions::parse(Some(r#"{"cwd":null}"#.to_owned())),
        "WAKE_CONFIG",
    );
    assert_rejected(
        RawBundleOptions::parse(Some(r#"{"cwd":null}"#.to_owned())),
        "WAKE_CONFIG",
    );
    assert_rejected(
        RawGenerateCssTokenOptions::parse(Some(r#"{"cwd":null}"#.to_owned())),
        "WAKE_CONFIG",
    );
    assert_rejected(
        RawGenerateDocgenOptions::parse(Some(r#"{"cwd":null}"#.to_owned())),
        "WAKE_CONFIG",
    );
    assert_rejected(
        RawLibraryBuildOptions::parse(Some(r#"{"cwd":null}"#.to_owned())),
        "WAKE_CONFIG",
    );
    assert_rejected(
        RawApplicationDevServerOptions::parse(Some(r#"{"cwd":null}"#.to_owned())),
        "WAKE_CONFIG",
    );
    assert_rejected(
        RawDocsDevServerOptions::parse(Some(r#"{"cwd":null}"#.to_owned())),
        "WAKE_CONFIG",
    );
    assert_rejected(
        RawDocsOptions::parse(Some(r#"{"cwd":null}"#.to_owned())),
        "WAKE_CONFIG",
    );
    assert!(
        deserialize_node_request::<RawNodeWatchControl>(r#"{"type":"all","pattern":null}"#,)
            .is_err()
    );
}

#[test]
fn federation_control_options_are_a_closed_project_boundary() {
    assert_eq!(
        RawFederationProjectOptions::parse(None).unwrap().start(),
        PathBuf::from(".")
    );
    assert_eq!(
        RawFederationProjectOptions::parse(Some(r#"{"cwd":"packages/shell"}"#.to_owned()))
            .unwrap()
            .start(),
        PathBuf::from("packages/shell")
    );
    let error = RawFederationProjectOptions::parse(Some(
        r#"{"cwd":".","configPath":"wake.config.toml"}"#.to_owned(),
    ))
    .unwrap_err();
    assert_eq!(error.code, "WAKE_CONFIG");
}

#[test]
fn dev_server_rejects_fake_hmr_options() {
    for options in [
        r#"{"hmr":true}"#,
        r#"{"hot":true}"#,
        r#"{"liveReload":false}"#,
    ] {
        let error = RawApplicationDevServerOptions::parse(Some(options.to_owned())).unwrap_err();
        assert_eq!(error.code, "WAKE_CONFIG");
        assert!(
            error.message.contains("unknown field"),
            "{options}: {error}"
        );
    }
}

#[test]
fn test_options_reject_unknown_fields_at_the_native_boundary() {
    let error = parse_test_options(Some(r#"{"runInBand":true}"#.to_string())).unwrap_err();
    assert_eq!(error.code, "WAKE_TEST_CONFIG");
}

#[test]
fn node_watch_controls_are_closed_tagged_dtos() {
    for control in [
        r#"{"type":"all"}"#,
        r#"{"type":"failed"}"#,
        r#"{"type":"path","pattern":"src/button"}"#,
        r#"{"type":"name","pattern":"renders"}"#,
        r#"{"type":"updateSnapshots"}"#,
        r#"{"type":"rerun"}"#,
    ] {
        serde_json::from_str::<RawNodeWatchControl>(control).unwrap();
    }
    for rejected in [
        r#"{"type":"all","pattern":"unexpected"}"#,
        r#"{"type":"all","pattern":null}"#,
        r#"{"type":"path"}"#,
        r#"{"type":"path","pattern":"src/button","typo":true}"#,
        r#"{"type":"rerun","typo":true}"#,
        r#"{"type":"watchAll"}"#,
    ] {
        assert!(
            serde_json::from_str::<RawNodeWatchControl>(rejected).is_err(),
            "Node watch control unexpectedly accepted {rejected}"
        );
    }
}

fn sorted_object_keys(value: &Value) -> Vec<String> {
    let mut keys = value
        .as_object()
        .expect("serialized DTO must be an object")
        .keys()
        .cloned()
        .collect::<Vec<_>>();
    keys.sort();
    keys
}

#[test]
fn docs_result_uses_the_exact_node_owned_camel_case_shape() {
    let value = serde_json::to_value(NodeDocsBuildResult {
        success: true,
        module_count: 1,
        updated_module_count: 1,
        cached_module_count: 0,
        duration_ms: 1.25,
        output_dir: Some("dist"),
        code: Some("export {}"),
        files: vec![NodeOutputFile {
            path: "index.html",
            kind: "html",
            bytes: 42,
        }],
        diagnostics: &[],
        routes: vec![NodeDocsRoute {
            id: "guide",
            file: "guide.mdx",
            title: "Guide",
            description: "Description",
            kind: "guide",
            group: "Learn",
            group_id: "learn",
            section: "Start",
            section_id: "start",
            slug: "/guide/",
            status: "stable",
            draft: false,
            hidden: false,
            headings: vec![NodeDocsHeading {
                depth: 2,
                title: "Install",
                id: "install",
            }],
        }],
        mode: "site",
        demos: vec![NodeDocsDemo {
            id: "button",
            title: "Button",
            group: "Inputs",
            component: "Button",
            order: 1,
            control_count: 2,
            warnings: &[],
        }],
        workspaces: vec![NodeDocsWorkspaceBuildInfo {
            name: "components",
            root: "packages/components",
            base_path: "/components/",
            mode: "components",
            presentation: "embedded",
            demos: 1,
        }],
    })
    .unwrap();

    assert_eq!(
        sorted_object_keys(&value),
        [
            "cachedModuleCount",
            "code",
            "demos",
            "diagnostics",
            "durationMs",
            "files",
            "mode",
            "moduleCount",
            "outputDir",
            "routes",
            "success",
            "updatedModuleCount",
            "workspaces",
        ]
    );
    let route = &value["routes"][0];
    assert_eq!(
        sorted_object_keys(route),
        [
            "description",
            "draft",
            "file",
            "group",
            "groupId",
            "headings",
            "hidden",
            "id",
            "kind",
            "section",
            "sectionId",
            "slug",
            "status",
            "title",
        ]
    );
    assert_eq!(
        sorted_object_keys(&route["headings"][0]),
        ["depth", "id", "title"]
    );
    assert_eq!(
        sorted_object_keys(&value["demos"][0]),
        [
            "component",
            "controlCount",
            "group",
            "id",
            "order",
            "title",
            "warnings",
        ]
    );
    assert_eq!(
        sorted_object_keys(&value["workspaces"][0]),
        ["basePath", "demos", "mode", "name", "presentation", "root"]
    );
    assert!(route.get("group_id").is_none());
    assert!(route.get("section_id").is_none());
    assert!(value["demos"][0].get("control_count").is_none());
}

fn assert_closed_options<T>(valid: &str, invalid: &[&str])
where
    T: serde::de::DeserializeOwned,
{
    serde_json::from_str::<T>(valid).expect("the complete legal option set must deserialize");
    for value in invalid {
        assert!(
            serde_json::from_str::<T>(value).is_err(),
            "closed options unexpectedly accepted {value}"
        );
    }
}

#[test]
fn one_shot_option_dtos_are_closed_and_type_checked() {
    assert_closed_options::<RawLintOptions>(
        r#"{"root":".","paths":[],"stdin":{"filename":"input.tsx","text":"<div />"},"maxWarnings":0,"fix":"dry-run","printConfig":"virtual.ts","rules":{"js/no-debugger":"off"}}"#,
        &[
            r#"{"printConfig":true}"#,
            r#"{"rules":[]}"#,
            r#"{"fix":true}"#,
            r#"{"fix":"dry_run"}"#,
            r#"{"entry":"input.tsx"}"#,
            r#"{"maxWarnings":-1}"#,
            r#"{"maxWarnings":"0"}"#,
            r#"{"stdin":{"filename":"input.ts"}}"#,
            r#"{"stdin":{"filename":"input.ts","text":"","extra":true}}"#,
        ],
    );
    assert_closed_options::<RawBuildOptions>(
        r#"{"cwd":".","configPath":"wake.config.toml","entry":"src/index.ts","outdir":"dist","cache":true,"sourceMap":true,"federation":{"enabled":false}}"#,
        &[
            r#"{"sourceMaps":true}"#,
            r#"{"source_map":true}"#,
            r#"{"cache":"yes"}"#,
        ],
    );
    assert_closed_options::<RawBundleOptions>(
        r#"{"cwd":".","configPath":"wake.config.toml","entry":"src/index.ts","outfile":"dist/index.js","platform":"node","format":"cjs","target":"node22","external":["node:fs"],"minify":true,"sourceMap":true,"cache":true}"#,
        &[
            r#"{"outFile":"dist/index.js"}"#,
            r#"{"source_map":true}"#,
            r#"{"external":"node:fs"}"#,
        ],
    );
    assert_closed_options::<RawGenerateCssTokenOptions>(
        r#"{"cwd":".","configPath":"token.toml"}"#,
        &[
            r#"{"config":"token.toml"}"#,
            r#"{"config_path":"token.toml"}"#,
            r#"{"cwd":42}"#,
        ],
    );
    assert_closed_options::<RawGenerateDocgenOptions>(
        r#"{"cwd":".","entry":"src/button.tsx"}"#,
        &[
            r#"{"input":"src/button.tsx"}"#,
            r#"{"entry_path":"src/button.tsx"}"#,
            r#"{"entry":false}"#,
        ],
    );
    assert_closed_options::<RawLibraryBuildOptions>(
        r#"{"cwd":".","entry":"src/index.ts"}"#,
        &[
            r#"{"input":"src/index.ts"}"#,
            r#"{"entry_path":"src/index.ts"}"#,
            r#"{"cwd":[]}"#,
        ],
    );
    assert_closed_options::<RawDocsOptions>(
        r#"{"cwd":".","configPath":"wake.config.toml","outdir":"dist","basePath":"/docs/","mode":"components"}"#,
        &[
            r#"{"base":"/docs/"}"#,
            r#"{"base_path":"/docs/"}"#,
            r#"{"mode":true}"#,
        ],
    );
}

#[test]
fn application_and_docs_dev_server_options_are_disjoint_closed_dtos() {
    assert_closed_options::<RawApplicationDevServerOptions>(
        r#"{"cwd":".","configPath":"wake.config.toml","entry":"src/index.ts","host":"127.0.0.1","port":5173,"open":false,"federation":{"enabled":false}}"#,
        &[
            r#"{"mode":"site"}"#,
            r#"{"config_path":"wake.config.toml"}"#,
            r#"{"port":"5173"}"#,
        ],
    );
    assert_closed_options::<RawDocsDevServerOptions>(
        r#"{"cwd":".","configPath":"wake.config.toml","host":"127.0.0.1","port":5173,"open":false,"mode":"components"}"#,
        &[
            r#"{"entry":"src/index.ts"}"#,
            r#"{"federation":{"enabled":false}}"#,
            r#"{"config_path":"wake.config.toml"}"#,
            r#"{"open":"yes"}"#,
        ],
    );

    assert_eq!(
        RawApplicationDevServerOptions::parse(Some(r#"{"mode":"site"}"#.to_owned()))
            .unwrap_err()
            .code,
        "WAKE_CONFIG"
    );
    for value in [
        r#"{"entry":"src/index.ts"}"#,
        r#"{"federation":{"enabled":false}}"#,
    ] {
        assert_eq!(
            RawDocsDevServerOptions::parse(Some(value.to_owned()))
                .unwrap_err()
                .code,
            "WAKE_CONFIG"
        );
    }
}

#[test]
fn node_test_request_maps_only_implemented_fields() {
    let baseline = parse_test_options(Some(r#"{"changedSince":"main"}"#.into())).unwrap();
    assert_eq!(baseline.changed_since.as_deref(), Some("main"));
    let options = parse_test_options(Some(
            r#"{"root":".","patterns":["src/**/*.test.ts"],"namePattern":"button","projects":["ui"],"environment":"dom","changed":true,"related":["src/button.ts"],"coverage":true,"updateSnapshots":"all","serial":true,"workers":2,"bail":1,"shard":"1/2","seed":"seed","shuffle":true,"allowNoTests":true,"browserPath":"browser","headful":true}"#.to_owned(),
        ))
        .unwrap();
    assert_eq!(options.root.as_deref(), Some(std::path::Path::new(".")));
    assert_eq!(options.patterns, ["src/**/*.test.ts"]);
    assert_eq!(options.name_pattern.as_deref(), Some("button"));
    assert_eq!(options.projects, ["ui"]);
    assert_eq!(options.environment.as_deref(), Some("dom"));
    assert!(options.changed);
    assert_eq!(options.related, [PathBuf::from("src/button.ts")]);
    assert!(options.coverage);
    assert_eq!(options.update_snapshots.as_deref(), Some("all"));
    assert!(options.serial);
    assert!(matches!(
        options.workers,
        Some(wake_app::WorkerOverride::Count(2))
    ));
    assert_eq!(options.bail, Some(1));
    assert_eq!(options.shard.as_deref(), Some("1/2"));
    assert_eq!(options.seed.as_deref(), Some("seed"));
    assert!(options.shuffle);
    assert!(options.allow_no_tests);
    assert_eq!(
        options.browser_path.as_deref(),
        Some(std::path::Path::new("browser"))
    );
    assert!(options.headful);
    assert!(!options.watch);
    assert!(options.reporter.is_none());
    assert!(options.output.is_none());

    for rejected in [
        r#"{"watch":true}"#,
        r#"{"reporter":"json"}"#,
        r#"{"output":"artifacts/tests"}"#,
        r#"{"name_pattern":"button"}"#,
        r#"{"coverage":"yes"}"#,
    ] {
        let error = parse_test_options(Some(rejected.to_owned())).unwrap_err();
        assert_eq!(error.code, "WAKE_TEST_CONFIG", "{rejected}");
    }
}

#[test]
fn node_test_request_enums_and_worker_ranges_are_closed() {
    for environment in ["auto", "dom", "browser"] {
        let options =
            parse_test_options(Some(json!({"environment": environment}).to_string())).unwrap();
        assert_eq!(options.environment.as_deref(), Some(environment));
    }
    for mode in ["none", "new", "all"] {
        let options =
            parse_test_options(Some(json!({"updateSnapshots": mode}).to_string())).unwrap();
        assert_eq!(options.update_snapshots.as_deref(), Some(mode));
    }
    for workers in [
        json!(1),
        json!(64),
        json!("auto"),
        json!("1%"),
        json!("100%"),
    ] {
        parse_test_options(Some(json!({"workers": workers}).to_string())).unwrap();
    }

    for rejected in [
        json!({"environment": "jsdom"}),
        json!({"environment": "DOM"}),
        json!({"updateSnapshots": "overwrite"}),
        json!({"updateSnapshots": true}),
        json!({"workers": 0}),
        json!({"workers": -1}),
        json!({"workers": 1.5}),
        json!({"workers": false}),
        json!({"workers": "0%"}),
        json!({"workers": "101%"}),
        json!({"workers": "01%"}),
        json!({"workers": "1.5%"}),
        json!({"workers": "AUTO"}),
        json!({"workers": "2"}),
    ] {
        let rejected = rejected.to_string();
        let error = parse_test_options(Some(rejected.clone())).unwrap_err();
        assert_eq!(error.code, "WAKE_TEST_CONFIG", "{rejected}");
    }
}

#[test]
fn closed_test_context_uses_the_public_context_error_code() {
    let resource = TestContextResource {
        options: wake_app::TestOptions::default(),
        host_path: None,
        session: Mutex::new(None),
        events: Mutex::new(Vec::new()),
        event_error: Mutex::new(None),
        active_cancellation: Mutex::new(None),
        running: AtomicBool::new(false),
        watching: AtomicBool::new(false),
        closed: AtomicBool::new(true),
    };
    let error = resource
        .with_session(&CancellationToken::default(), |_| Ok(()))
        .unwrap_err();
    assert_eq!(error.code, "WAKE_TEST_CONTEXT");
}

#[test]
fn concurrent_test_context_run_uses_the_public_busy_error_code() {
    let resource = TestContextResource {
        options: wake_app::TestOptions::default(),
        host_path: None,
        session: Mutex::new(None),
        events: Mutex::new(Vec::new()),
        event_error: Mutex::new(None),
        active_cancellation: Mutex::new(None),
        running: AtomicBool::new(true),
        watching: AtomicBool::new(false),
        closed: AtomicBool::new(false),
    };
    let error = resource.run(&CancellationToken::default()).unwrap_err();
    assert_eq!(error.code, "WAKE_TEST_BUSY");
    assert_eq!(resource.start_watch().unwrap_err().code, "WAKE_TEST_BUSY");
    assert_eq!(resource.stop_watch().unwrap_err().code, "WAKE_TEST_BUSY");
}
