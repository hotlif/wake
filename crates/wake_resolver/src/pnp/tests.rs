use super::*;
use wake_common::MemoryFileSystem;

#[test]
fn data_only_does_not_activate_pnp() {
    let fs = MemoryFileSystem::new();
    fs.insert(
        "project/.pnp.data.json",
        r#"{
                "packageRegistryData": [[null, [[null, {
                    "packageLocation": "./",
                    "packageDependencies": [],
                    "linkType": "SOFT"
                }]]]]
            }"#,
    );
    assert_eq!(
        PnpManifest::discover_root(&fs, Path::new("project/src")),
        None
    );
    assert!(
        PnpManifest::discover(&fs, Path::new("project/src"))
            .unwrap()
            .is_none()
    );
}

#[test]
fn decodes_js_string_with_continuations() {
    // 模拟 .pnp.cjs：反斜杠续行（\ + 换行 → 无）。
    let body = "{\\\n  \"a\": \"b\"\\\n}'; more";
    let decoded = decode_js_single_quoted(body);
    assert_eq!(decoded, "{  \"a\": \"b\"}");
    let v: serde_json::Value = serde_json::from_str(&decoded).unwrap();
    assert_eq!(v["a"], "b");
}

#[test]
fn decodes_escaped_backslashes() {
    // .pnp.cjs 里 JSON 值含反斜杠：源码 4 个反斜杠 → JS 解码 2 个 → JSON 解码 1 个。
    // 这里用原始字符串给出 JS 字符串体 `{"a":"x\\\\y"}`（4 反斜杠）。
    let body = r#"{"a":"x\\\\y"}'"#;
    let decoded = decode_js_single_quoted(body);
    assert_eq!(decoded, r#"{"a":"x\\y"}"#);
    let v: serde_json::Value = serde_json::from_str(&decoded).unwrap();
    assert_eq!(v["a"], r"x\y");
}

#[test]
fn extract_finds_raw_runtime_state() {
    let src = "const RAW_RUNTIME_STATE =\n'{\\\n  \"enableTopLevelFallback\": true\\\n}';\n";
    let json = extract_pnp_data(src).unwrap();
    let v: serde_json::Value = serde_json::from_str(&json).unwrap();
    assert_eq!(v["enableTopLevelFallback"], true);
}

#[test]
fn resolve_virtual_strips_virtual_segment() {
    // <root>/.yarn/__virtual__/<hash>/7/AppData/x/pkg.zip/node_modules/pkg/index.js
    // depth 7，父目录 = .yarn（1 段），净上溯 6 级。
    let p = Path::new(
        ".yarn/__virtual__/view-dom-virtual-1cb40a477a/7/AppData/Local/Yarn/Berry/cache/view-dom.zip/node_modules/view-dom/index.js",
    );
    let real = resolve_virtual(p);
    assert_eq!(
        real,
        PathBuf::from(
            "../../../../../../AppData/Local/Yarn/Berry/cache/view-dom.zip/node_modules/view-dom/index.js"
        )
    );
}

#[test]
fn resolve_virtual_passthrough_non_virtual() {
    let p = Path::new("../../AppData/cache/view-core.zip/node_modules/view-core/index.js");
    assert_eq!(resolve_virtual(p), normalize(p));
}

/// 用一段合成的 PnP 数据端到端验证解析算法（含虚拟依赖 + 子路径 + fallback）。
fn sample_manifest() -> PnpManifest {
    let json = r#"{
            "enableTopLevelFallback": true,
            "fallbackExclusionList": [],
            "fallbackPool": [],
            "packageRegistryData": [
                [null, [[null, {
                    "packageLocation": "./",
                    "packageDependencies": [
                        ["view-core", "npm:19.0.0"],
                        ["view-dom", "virtual:abc#npm:19.0.0"]
                    ],
                    "linkType": "SOFT"
                }]]],
                ["view-core", [["npm:19.0.0", {
                    "packageLocation": "../../cache/view-core.zip/node_modules/view-core/",
                    "packageDependencies": [["view-core", "npm:19.0.0"]],
                    "linkType": "HARD"
                }]]],
                ["view-dom", [
                    ["npm:19.0.0", {
                        "packageLocation": "../../cache/view-dom.zip/node_modules/view-dom/",
                        "packageDependencies": [["view-dom", "npm:19.0.0"]],
                        "linkType": "SOFT"
                    }],
                    ["virtual:abc#npm:19.0.0", {
                        "packageLocation": "./.yarn/__virtual__/view-dom-virtual-x/5/cache/view-dom.zip/node_modules/view-dom/",
                        "packageDependencies": [
                            ["view-dom", "virtual:abc#npm:19.0.0"],
                            ["view-core", "npm:19.0.0"],
                            ["task-queue", "npm:0.25.0"]
                        ],
                        "linkType": "HARD"
                    }]
                ]],
                ["task-queue", [["npm:0.25.0", {
                    "packageLocation": "../../cache/task-queue.zip/node_modules/task-queue/",
                    "packageDependencies": [["task-queue", "npm:0.25.0"]],
                    "linkType": "HARD"
                }]]]
            ]
        }"#;
    let v: serde_json::Value = serde_json::from_str(json).unwrap();
    PnpManifest::from_value(&v, Path::new("")).unwrap()
}

#[test]
fn resolves_bare_from_top_level() {
    let m = sample_manifest();
    // 顶层 import "view-core" → view-core 包位置。
    let u = m.resolve_bare("view-core", Path::new("src")).unwrap();
    assert_eq!(
        u,
        PathBuf::from("../../cache/view-core.zip/node_modules/view-core")
    );
    // import "view-dom/client" → 虚拟位置 + 子路径 client。
    let u = m.resolve_bare("view-dom/client", Path::new("src")).unwrap();
    assert_eq!(
        u,
        PathBuf::from(
            ".yarn/__virtual__/view-dom-virtual-x/5/cache/view-dom.zip/node_modules/view-dom/client"
        )
    );
}

#[test]
fn resolves_transitive_task_queue_via_virtual_issuer() {
    let m = sample_manifest();
    // issuer 是 view-dom 虚拟包内的文件 → 应看到虚拟包的依赖（含 task-queue）。
    let issuer = Path::new(
        ".yarn/__virtual__/view-dom-virtual-x/5/cache/view-dom.zip/node_modules/view-dom",
    );
    let u = m.resolve_bare("task-queue", issuer).unwrap();
    assert_eq!(
        u,
        PathBuf::from("../../cache/task-queue.zip/node_modules/task-queue")
    );
    // 而非虚拟 view-dom（npm:19.0.0）不依赖 task-queue → 从它那里解析应失败。
    let issuer_nonvirtual = Path::new("../../cache/view-dom.zip/node_modules/view-dom");
    assert_eq!(
        m.resolve_bare("task-queue", issuer_nonvirtual),
        Err(PnpError::Undeclared)
    );
}

#[test]
fn shared_unplugged_location_uses_the_only_locator_that_resolves_dependency() {
    let json = r#"{
            "enableTopLevelFallback": false,
            "fallbackExclusionList": [],
            "fallbackPool": [],
            "packageRegistryData": [
                [null, [[null, {
                    "packageLocation": "./",
                    "packageDependencies": [
                        ["wake", "virtual:peer-hash#file:../wake"]
                    ],
                    "linkType": "SOFT"
                }]]],
                ["wake", [
                    ["file:../wake", {
                        "packageLocation": "./.yarn/unplugged/wake/node_modules/wake/",
                        "packageDependencies": [
                            ["wake", "file:../wake"]
                        ],
                        "linkType": "SOFT"
                    }],
                    ["virtual:peer-hash#file:../wake", {
                        "packageLocation": "./.yarn/unplugged/wake/node_modules/wake/",
                        "packageDependencies": [
                            ["wake", "virtual:peer-hash#file:../wake"],
                            ["ui", "npm:1.0.0"]
                        ],
                        "linkType": "SOFT"
                    }]
                ]],
                ["ui", [["npm:1.0.0", {
                    "packageLocation": "../../cache/ui.zip/node_modules/ui/",
                    "packageDependencies": [["ui", "npm:1.0.0"]],
                    "linkType": "HARD"
                }]]]
            ]
        }"#;
    let value: serde_json::Value = serde_json::from_str(json).unwrap();
    let manifest = PnpManifest::from_value(&value, Path::new("")).unwrap();
    let issuer = Path::new(".yarn/unplugged/wake/node_modules/wake/internal");

    assert_eq!(
        manifest.resolve_bare("ui", issuer).unwrap(),
        PathBuf::from("../../cache/ui.zip/node_modules/ui")
    );
}

fn shared_location_manifest(instances: serde_json::Value) -> PnpManifest {
    shared_location_manifest_with_top_level(instances, None)
}

fn shared_location_manifest_with_top_level(
    instances: serde_json::Value,
    top_level_ui: Option<&str>,
) -> PnpManifest {
    let mut top_dependencies = vec![serde_json::json!(["wake", "file:../wake"])];
    if let Some(reference) = top_level_ui {
        top_dependencies.push(serde_json::json!(["ui", reference]));
    }
    let value = serde_json::json!({
        "enableTopLevelFallback": top_level_ui.is_some(),
        "fallbackExclusionList": [],
        "fallbackPool": [],
        "packageRegistryData": [
            [null, [[null, {
                "packageLocation": "./",
                "packageDependencies": top_dependencies,
                "linkType": "SOFT"
            }]]],
            ["wake", instances],
            ["ui", [
                ["npm:1.0.0", {
                    "packageLocation": "../../cache/ui-v1/node_modules/ui/",
                    "packageDependencies": [["ui", "npm:1.0.0"]],
                    "linkType": "HARD"
                }],
                ["npm:2.0.0", {
                    "packageLocation": "../../cache/ui-v2/node_modules/ui/",
                    "packageDependencies": [["ui", "npm:2.0.0"]],
                    "linkType": "HARD"
                }]
            ]]
        ]
    });
    PnpManifest::from_value(&value, Path::new("")).unwrap()
}

fn wake_instance(reference: &str, ui_reference: Option<&str>) -> serde_json::Value {
    let mut dependencies = vec![serde_json::json!(["wake", reference])];
    if let Some(ui_reference) = ui_reference {
        dependencies.push(serde_json::json!(["ui", ui_reference]));
    }
    serde_json::json!([reference, {
        "packageLocation": "./.yarn/unplugged/wake/node_modules/wake/",
        "packageDependencies": dependencies,
        "linkType": "SOFT"
    }])
}

#[test]
fn shared_location_base_locator_resolves_normally() {
    let manifest = shared_location_manifest(serde_json::json!([wake_instance(
        "file:../wake",
        Some("npm:1.0.0")
    )]));

    assert_eq!(
        manifest
            .resolve_bare(
                "ui",
                Path::new(".yarn/unplugged/wake/node_modules/wake/internal")
            )
            .unwrap(),
        PathBuf::from("../../cache/ui-v1/node_modules/ui")
    );
}

#[test]
fn shared_location_virtual_locators_with_same_target_are_not_ambiguous() {
    let manifest = shared_location_manifest(serde_json::json!([
        wake_instance("file:../wake", None),
        wake_instance("virtual:first#file:../wake", Some("npm:1.0.0")),
        wake_instance("virtual:second#file:../wake", Some("npm:1.0.0"))
    ]));

    assert_eq!(
        manifest
            .resolve_bare(
                "ui",
                Path::new(".yarn/unplugged/wake/node_modules/wake/internal")
            )
            .unwrap(),
        PathBuf::from("../../cache/ui-v1/node_modules/ui")
    );
}

#[test]
fn shared_location_uses_yarn_last_locator_wins_semantics() {
    let manifest = shared_location_manifest(serde_json::json!([
        wake_instance("file:../wake", None),
        wake_instance("virtual:first#file:../wake", Some("npm:1.0.0")),
        wake_instance("virtual:second#file:../wake", Some("npm:2.0.0"))
    ]));

    assert_eq!(
        manifest
            .resolve_bare(
                "ui",
                Path::new(".yarn/unplugged/wake/node_modules/wake/internal")
            )
            .unwrap(),
        PathBuf::from("../../cache/ui-v2/node_modules/ui")
    );
}

#[test]
fn shared_location_direct_dependency_wins_before_top_level_fallback() {
    let manifest = shared_location_manifest_with_top_level(
        serde_json::json!([
            wake_instance("file:../wake", None),
            wake_instance("virtual:peer#file:../wake", Some("npm:1.0.0"))
        ]),
        Some("npm:2.0.0"),
    );

    assert_eq!(
        manifest
            .resolve_bare(
                "ui",
                Path::new(".yarn/unplugged/wake/node_modules/wake/internal")
            )
            .unwrap(),
        PathBuf::from("../../cache/ui-v1/node_modules/ui")
    );
}

#[test]
fn missing_direct_locator_is_not_hidden_by_top_level_fallback() {
    let manifest = shared_location_manifest_with_top_level(
        serde_json::json!([wake_instance("file:../wake", Some("npm:missing"))]),
        Some("npm:2.0.0"),
    );

    assert_eq!(
        manifest.resolve_bare(
            "ui",
            Path::new(".yarn/unplugged/wake/node_modules/wake/internal")
        ),
        Err(PnpError::MissingPackage)
    );
}

#[test]
fn undeclared_dependency_errors() {
    let m = sample_manifest();
    assert_eq!(
        m.resolve_bare("left-pad", Path::new("src")),
        Err(PnpError::Undeclared)
    );
}
