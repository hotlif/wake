use super::*;

#[test]
fn host_rendered_accepts_only_complete_aot_dom_group() {
    let mut config = host_rendered_config();
    config.shared.clear();
    for entry in [
        "@crab-dev/aot-dom",
        "@crab-dev/aot-dom/jsx-runtime",
        "@crab-dev/aot-dom/jsx-dev-runtime",
    ] {
        config.shared.insert(
            entry.to_owned(),
            SharedConfig {
                scope: config.exposes[&ExposeKey::from("./Button")].scope.clone(),
                singleton: true,
                coherence_group: Some("dom".into()),
                owner: Some("shell".into()),
                ..SharedConfig::default()
            },
        );
    }
    config.validate().unwrap();
    for key in config.shared.keys() {
        let mut missing = config.clone();
        missing.shared.remove(key);
        let error = missing.validate().unwrap_err();
        assert!(error.violations.iter().any(|v| v.message.contains(key)));
    }
}

fn host_rendered_config() -> FederationConfig {
    let mut config = FederationConfig {
        enabled: true,
        name: "shell".into(),
        ..FederationConfig::default()
    };
    config.exposes.insert(
        "./Button".into(),
        ExposeConfig {
            entry: "src/button.tsx".to_owned(),
            mode: ExposeMode::HostRendered,
            scope: "dom-current".to_owned(),
            shadow: ShadowMode::None,
            allow_global_css: false,
        },
    );
    for share_key in AOT_DOM_COHERENCE_MEMBERS {
        config.shared.insert(
            share_key.to_owned(),
            SharedConfig {
                scope: "dom-current".to_owned(),
                singleton: true,
                coherence_group: Some("dom-current".to_owned()),
                owner: Some("shell".into()),
                ..SharedConfig::default()
            },
        );
    }
    config
}

#[test]
fn config_accepts_toml_aliases_and_serializes_camel_case() {
    let remote: RemoteConfig = serde_json::from_value(serde_json::json!({
        "manifest_url": "https://example.test/wake-federation.json",
        "allowed_origins": ["https://example.test"],
        "dev_follow": false
    }))
    .unwrap();
    assert!(!remote.dev_follow);
    let value = serde_json::to_value(remote).unwrap();
    assert!(value.get("manifestUrl").is_some());
    assert!(value.get("manifest_url").is_none());

    let expose: ExposeConfig = serde_json::from_value(serde_json::json!({
        "entry": "src/button.tsx",
        "mode": "host-rendered",
        "scope": "dom-current",
        "allow_global_css": true
    }))
    .unwrap();
    assert!(expose.allow_global_css);
    let value = serde_json::to_value(expose).unwrap();
    assert_eq!(value["allowGlobalCss"], true);
    assert!(value.get("allow_global_css").is_none());
}

#[test]
fn global_css_opt_in_is_only_valid_for_host_rendered_exposes() {
    for mode in [ExposeMode::Generic, ExposeMode::Isolated] {
        let mut config = FederationConfig {
            enabled: true,
            name: "shell".into(),
            ..FederationConfig::default()
        };
        config.exposes.insert(
            "./Styles".into(),
            ExposeConfig {
                entry: "src/styles.ts".to_owned(),
                mode,
                scope: if mode == ExposeMode::Isolated {
                    "isolated".to_owned()
                } else {
                    "default".to_owned()
                },
                shadow: if mode == ExposeMode::Isolated {
                    ShadowMode::Open
                } else {
                    ShadowMode::None
                },
                allow_global_css: true,
            },
        );
        let error = config.validate().unwrap_err();
        assert!(error.violations.iter().any(|violation| {
            violation.path == "exposes[./Styles].allowGlobalCss"
                && violation.code == ErrorCode::ConfigInvalid
        }));
    }
}

#[test]
fn dom_render_boundaries_fail_closed() {
    let mut config = FederationConfig {
        enabled: true,
        name: "shell".into(),
        ..FederationConfig::default()
    };
    config.exposes.insert(
        "./Legacy".into(),
        ExposeConfig {
            entry: "src/legacy.tsx".to_owned(),
            mode: ExposeMode::Isolated,
            shadow: ShadowMode::None,
            ..ExposeConfig::default()
        },
    );
    let error = config.validate().unwrap_err();
    assert!(error.violations.iter().any(|violation| {
        violation.code == ErrorCode::ConfigInvalid && violation.path == "exposes[./Legacy].shadow"
    }));
}

#[test]
fn normalization_canonicalizes_exposes_and_origins() {
    let mut config = FederationConfig {
        enabled: true,
        name: "shell".into(),
        ..FederationConfig::default()
    };
    config.remotes.insert(
        "catalog".into(),
        RemoteConfig {
            manifest_url: "https://catalog.test/wake-federation.json".to_owned(),
            allowed_origins: vec![
                "https://catalog.test/".to_owned(),
                "https://catalog.test".to_owned(),
            ],
            dev_follow: true,
        },
    );
    config.exposes.insert(
        "Button".into(),
        ExposeConfig {
            entry: "src/button.tsx".to_owned(),
            ..ExposeConfig::default()
        },
    );
    let config = config.validate_and_normalize().unwrap();
    assert!(config.exposes.contains_key(&ExposeKey::from("./Button")));
    assert_eq!(
        config.remotes[&ContainerName::from("catalog")].allowed_origins,
        ["https://catalog.test".to_owned()]
    );
}

#[test]
fn a_remote_cannot_reuse_the_local_container_name() {
    let mut config = FederationConfig {
        enabled: true,
        name: "shell".into(),
        ..FederationConfig::default()
    };
    config.remotes.insert(
        "shell".into(),
        RemoteConfig {
            manifest_url: "https://shell.test/wake-federation.json".to_owned(),
            ..RemoteConfig::default()
        },
    );

    let error = config.validate().unwrap_err();
    assert!(error.violations.iter().any(|violation| {
        violation.code == ErrorCode::ConfigInvalid && violation.path == "remotes[shell]"
    }));
}

#[test]
fn strict_config_grammar_rejects_ambiguous_inputs() {
    let invalid_remotes = [
        "https://user@catalog.test/manifest.json",
        "https:///manifest.json",
        "https://catalog.test/manifest.json#fragment",
        " https://catalog.test/manifest.json",
    ];
    for manifest_url in invalid_remotes {
        let mut config = FederationConfig {
            enabled: true,
            name: "shell".into(),
            ..FederationConfig::default()
        };
        config.remotes.insert(
            "catalog".into(),
            RemoteConfig {
                manifest_url: manifest_url.to_owned(),
                ..RemoteConfig::default()
            },
        );
        assert!(config.validate().is_err(), "accepted {manifest_url}");
    }

    let mut config = FederationConfig {
        enabled: true,
        name: "shell".into(),
        ..FederationConfig::default()
    };
    config.exposes.insert(
        "./Button".into(),
        ExposeConfig {
            entry: "../button.tsx".to_owned(),
            shadow: ShadowMode::Open,
            ..ExposeConfig::default()
        },
    );
    config
        .shared
        .insert("./invalid".to_owned(), SharedConfig::default());
    let error = config.validate().unwrap_err();
    assert!(error.violations.iter().any(|violation| {
        violation.path.ends_with(".entry") && violation.code == ErrorCode::ConfigInvalid
    }));
    assert!(error.violations.iter().any(|violation| {
        violation.path.ends_with(".shadow") && violation.message.contains("generic")
    }));
    assert!(
        error
            .violations
            .iter()
            .any(|violation| violation.path == "shared[./invalid]")
    );
}

#[test]
fn strict_and_coherence_require_complete_shared_policy() {
    let mut config = FederationConfig {
        enabled: true,
        name: "shell".into(),
        ..FederationConfig::default()
    };
    config.shared.insert(
        "@crab-dev/aot-dom".to_owned(),
        SharedConfig {
            strict: true,
            coherence_group: Some("dom-current".to_owned()),
            ..SharedConfig::default()
        },
    );
    let error = config.validate().unwrap_err();
    assert!(
        error
            .violations
            .iter()
            .any(|violation| violation.path.ends_with("requiredVersion"))
    );
    assert!(
        error
            .violations
            .iter()
            .any(|violation| violation.path.ends_with("singleton"))
    );
}

#[test]
fn host_rendered_dom_scope_requires_one_singleton_group_and_owner() {
    let mut config = host_rendered_config();
    config
        .shared
        .get_mut("@crab-dev/aot-dom")
        .unwrap()
        .singleton = false;
    config
        .shared
        .get_mut("@crab-dev/aot-dom/jsx-runtime")
        .unwrap()
        .coherence_group = Some("other-dom".to_owned());
    config
        .shared
        .get_mut("@crab-dev/aot-dom/jsx-dev-runtime")
        .unwrap()
        .owner = Some("catalog".into());
    let mut ungrouped = host_rendered_config();
    ungrouped
        .shared
        .get_mut("@crab-dev/aot-dom")
        .unwrap()
        .coherence_group = None;
    assert!(
        ungrouped
            .validate()
            .unwrap_err()
            .violations
            .iter()
            .any(|v| v.path == "shared[@crab-dev/aot-dom].coherenceGroup")
    );

    let error = config.validate().unwrap_err();
    for expected_path in [
        "shared[@crab-dev/aot-dom].singleton",
        "shared[@crab-dev/aot-dom/jsx-runtime].coherenceGroup",
        "shared[@crab-dev/aot-dom/jsx-dev-runtime].owner",
    ] {
        assert!(
            error
                .violations
                .iter()
                .any(|violation| violation.path == expected_path),
            "missing diagnostic at {expected_path}: {error}"
        );
    }
}

#[test]
fn generic_and_isolated_exposes_do_not_require_a_dom_coherence_group() {
    let mut config = FederationConfig {
        enabled: true,
        name: "shell".into(),
        ..FederationConfig::default()
    };
    config.exposes.insert(
        "./Data".into(),
        ExposeConfig {
            entry: "src/data.ts".to_owned(),
            ..ExposeConfig::default()
        },
    );
    config.exposes.insert(
        "./Legacy".into(),
        ExposeConfig {
            entry: "src/legacy.tsx".to_owned(),
            mode: ExposeMode::Isolated,
            scope: "dom-legacy".to_owned(),
            shadow: ShadowMode::Open,
            allow_global_css: false,
        },
    );
    config.shared.insert(
        "@crab-dev/aot-dom".to_owned(),
        SharedConfig {
            scope: "dom-legacy".to_owned(),
            ..SharedConfig::default()
        },
    );

    config.validate().unwrap();
}
