use super::*;
use crate::config::AOT_DOM_COHERENCE_MEMBERS;

const SRI: &str = "sha384-AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA";

fn js(url: &str, hash: &str) -> Asset {
    Asset::new(AssetKind::JavaScript, url, hash, SRI, "text/javascript", 42)
}

fn dom_requirement(share_key: &str) -> SharedRequirement {
    SharedRequirement {
        share_key: share_key.to_owned(),
        required_version: "^0.1.0".to_owned(),
        package_context: "@crab-dev/aot-dom@0.1".to_owned(),
        build_variant: "browser-import".to_owned(),
        policy: SharedPolicy {
            scope: "dom-current".to_owned(),
            singleton: true,
            strict: true,
            fallback: false,
            coherence_group: Some("dom-current".to_owned()),
            owner: Some("shell".into()),
        },
        fallback: None,
    }
}

fn manifest() -> Manifest {
    let mut manifest = Manifest::new(
        "catalog".into(),
        "build-a".into(),
        "chrome>=120",
        js("https://cdn.test/a/remote.js", "remote-hash"),
    );
    manifest.exposes.insert(
        "./Button".into(),
        ExposedModule {
            mode: ExposeMode::HostRendered,
            scope: "dom-current".to_owned(),
            shadow: ShadowMode::None,
            entry: js("https://cdn.test/a/button.js", "button-hash"),
            ..ExposedModule::default()
        },
    );
    manifest.shared.requirements = AOT_DOM_COHERENCE_MEMBERS
        .into_iter()
        .map(dom_requirement)
        .collect();
    manifest.types = Some(TypeArtifact {
        build_id: "build-a".into(),
        url: "https://cdn.test/a/types.tgz".to_owned(),
        content_hash: "types-hash".to_owned(),
        integrity: SRI.to_owned(),
        size: 128,
        format: TypeArtifactFormat::DeclarationBundle,
    });
    manifest
}

#[test]
fn manifest_uses_the_versioned_camel_case_shape() {
    let value = serde_json::to_value(manifest()).unwrap();
    assert_eq!(value["schemaVersion"], FEDERATION_SCHEMA_VERSION);
    assert_eq!(value["runtimeAbi"], FEDERATION_RUNTIME_ABI);
    assert_eq!(value["remoteEntry"]["kind"], "javascript");
    assert_eq!(value["exposes"]["./Button"]["mode"], "host-rendered");
    assert!(value.get("schema_version").is_none());
}

#[test]
fn shared_requirements_carry_the_build_variant_on_the_wire() {
    let requirement = SharedRequirement {
        share_key: "@crab-dev/aot-dom".to_owned(),
        required_version: "^0.1.0".to_owned(),
        package_context: "@crab-dev/aot-dom@0.1".to_owned(),
        build_variant: "browser-import".to_owned(),
        policy: SharedPolicy::default(),
        fallback: None,
    };
    let mut value = serde_json::to_value(&requirement).unwrap();
    assert_eq!(value["buildVariant"], "browser-import");
    value.as_object_mut().unwrap().remove("buildVariant");
    assert!(serde_json::from_value::<SharedRequirement>(value).is_err());
}

#[test]
fn production_manifest_requires_types_and_singleton_owners() {
    manifest().validate_for_production_lock().unwrap();
    let base = || {
        let mut manifest = manifest();
        let expose = manifest
            .exposes
            .get_mut(&ExposeKey::from("./Button"))
            .unwrap();
        expose.mode = ExposeMode::Generic;
        expose.scope = "default".to_owned();
        manifest.shared.requirements.clear();
        manifest
    };

    let mut missing_types = base();
    missing_types.types = None;
    missing_types.validate().unwrap();
    let error = missing_types.validate_for_production_lock().unwrap_err();
    assert!(error.violations.iter().any(|violation| {
        violation.code == ErrorCode::TypeBuildMismatch && violation.path == "types"
    }));

    let mut ownerless_offer = base();
    ownerless_offer.shared.offers.push(SharedOffer {
        share_key: "@crab-dev/aot-dom".to_owned(),
        package: PackageKey {
            name: "@crab-dev/aot-dom".to_owned(),
            version: "0.1.0".to_owned(),
            package_context: "@crab-dev/aot-dom@0.1".to_owned(),
            build_variant: "browser-import".to_owned(),
        },
        provider: "catalog".into(),
        policy: SharedPolicy {
            singleton: true,
            ..SharedPolicy::default()
        },
        asset: None,
    });
    ownerless_offer.validate().unwrap();
    let error = ownerless_offer.validate_for_production_lock().unwrap_err();
    assert!(error.violations.iter().any(|violation| {
        violation.code == ErrorCode::ConfigInvalid
            && violation.path == "shared.offers[0].policy.owner"
    }));

    let mut ownerless_requirement = base();
    ownerless_requirement
        .shared
        .requirements
        .push(SharedRequirement {
            share_key: "@crab-dev/aot-dom".to_owned(),
            required_version: "^0.1.0".to_owned(),
            package_context: "@crab-dev/aot-dom@0.1".to_owned(),
            build_variant: "browser-import".to_owned(),
            policy: SharedPolicy {
                singleton: true,
                ..SharedPolicy::default()
            },
            fallback: None,
        });
    ownerless_requirement.validate().unwrap();
    let error = ownerless_requirement
        .validate_for_production_lock()
        .unwrap_err();
    assert!(error.violations.iter().any(|violation| {
        violation.code == ErrorCode::ConfigInvalid
            && violation.path == "shared.requirements[0].policy.owner"
    }));
}

#[test]
fn host_rendered_manifest_requires_all_three_dom_members() {
    let mut manifest = manifest();
    manifest
        .shared
        .requirements
        .retain(|requirement| requirement.share_key != "@crab-dev/aot-dom/jsx-dev-runtime");

    let error = manifest.validate().unwrap_err();
    assert!(error.violations.iter().any(|violation| {
        violation.code == ErrorCode::CoherenceConflict
            && violation.path == "exposes[./Button].scope"
            && violation
                .message
                .contains("@crab-dev/aot-dom/jsx-dev-runtime")
    }));
}

#[test]
fn host_rendered_manifest_requires_one_singleton_group_and_owner() {
    let mut manifest = manifest();
    manifest.shared.requirements[0].policy.singleton = false;
    manifest.shared.requirements[1].policy.coherence_group = Some("other-dom".to_owned());
    manifest.shared.requirements[2].policy.owner = Some("catalog".into());
    let mut ungrouped = manifest.clone();
    ungrouped.shared.requirements[0].policy.coherence_group = None;
    assert!(
        ungrouped
            .validate()
            .unwrap_err()
            .violations
            .iter()
            .any(|v| v.path == "shared.requirements[0].policy.coherenceGroup")
    );

    let error = manifest.validate().unwrap_err();
    for expected_path in [
        "shared.requirements[0].policy.singleton",
        "shared.requirements[1].policy.coherenceGroup",
        "shared.requirements[2].policy.owner",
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
fn generic_and_isolated_manifest_exposes_do_not_require_dom_group() {
    for (mode, scope, shadow) in [
        (ExposeMode::Generic, "default", ShadowMode::None),
        (ExposeMode::Isolated, "dom-legacy", ShadowMode::Open),
    ] {
        let mut manifest = manifest();
        let expose = manifest
            .exposes
            .get_mut(&ExposeKey::from("./Button"))
            .unwrap();
        expose.mode = mode;
        expose.scope = scope.to_owned();
        expose.shadow = shadow;
        manifest.shared.requirements.clear();

        manifest.validate().unwrap();
    }
}

#[test]
fn type_artifacts_fail_when_build_ids_drift() {
    let mut manifest = manifest();
    manifest.types.as_mut().unwrap().build_id = "build-b".into();
    let error = manifest.validate().unwrap_err();
    assert!(error.violations.iter().any(|violation| {
        violation.code == ErrorCode::TypeBuildMismatch && violation.path == "types.buildId"
    }));
}

#[test]
fn build_identity_is_set_order_and_deployment_independent() {
    let mut left = manifest();
    let mut right = manifest();
    left.exposes
        .get_mut(&ExposeKey::from("./Button"))
        .unwrap()
        .css = vec![
        Asset::new(AssetKind::Css, "/a.css", "z", SRI, "text/css", 2),
        Asset::new(AssetKind::Css, "/z.css", "a", SRI, "text/css", 1),
    ];
    right
        .exposes
        .get_mut(&ExposeKey::from("./Button"))
        .unwrap()
        .css = vec![
        Asset::new(
            AssetKind::Css,
            "https://other.test/z.css",
            "z",
            SRI,
            "text/css",
            2,
        ),
        Asset::new(
            AssetKind::Css,
            "https://other.test/a.css",
            "a",
            SRI,
            "text/css",
            1,
        ),
    ];
    right.build_id = "different-output-id".into();
    right.remote_entry.url = "https://other.test/remote.js".to_owned();
    right.types.as_mut().unwrap().build_id = right.build_id.clone();
    right.types.as_mut().unwrap().url = "https://other.test/types.tgz".to_owned();
    assert_eq!(
        left.canonical_build_identity_bytes().unwrap(),
        right.canonical_build_identity_bytes().unwrap()
    );
}

#[test]
fn integrity_and_mime_fail_closed() {
    let mut manifest = manifest();
    manifest.remote_entry.integrity = "sha256-weak".to_owned();
    manifest.remote_entry.mime = "text/html".to_owned();
    let error = manifest.validate().unwrap_err();
    assert!(
        error
            .violations
            .iter()
            .any(|violation| violation.code == ErrorCode::AssetIntegrity)
    );
    assert!(
        error
            .violations
            .iter()
            .any(|violation| violation.code == ErrorCode::AssetMime)
    );
}

#[test]
fn one_asset_url_cannot_claim_conflicting_metadata() {
    let mut manifest = manifest();
    let expose = manifest
        .exposes
        .get_mut(&ExposeKey::from("./Button"))
        .unwrap();
    let mut conflicting = expose.entry.clone();
    conflicting.kind = AssetKind::Css;
    conflicting.mime = "text/css".to_owned();
    expose.css.push(conflicting);

    let error = manifest.validate().unwrap_err();
    assert!(error.violations.iter().any(|violation| {
        violation.code == ErrorCode::AssetIntegrity
            && violation.path == "exposes[./Button].css[0].url"
    }));

    let expose = manifest
        .exposes
        .get_mut(&ExposeKey::from("./Button"))
        .unwrap();
    expose.css.clear();
    expose.synchronous_assets.push(expose.entry.clone());
    manifest.validate().unwrap();
}

#[test]
fn production_lock_requires_https_and_exact_sri() {
    let mut lock = FederationLock::new();
    lock.remotes.insert(
        "catalog".into(),
        RemoteRef {
            manifest_url: "http://catalog.test/manifest.json".to_owned(),
            build_id: "build-a".into(),
            manifest_integrity: SRI.to_owned(),
            ..RemoteRef::default()
        },
    );
    let error = lock.validate().unwrap_err();
    assert_eq!(error.violations[0].code, ErrorCode::OriginDenied);
}

#[test]
fn production_lock_requires_explicit_expose_presence_and_types_for_exposed_remotes() {
    let missing_presence = serde_json::json!({
        "schemaVersion": FEDERATION_LOCK_SCHEMA_VERSION,
        "remotes": {
            "catalog": {
                "manifestUrl": "https://catalog.test/manifest.json",
                "buildId": "build-a",
                "manifestIntegrity": SRI,
                "typesIntegrity": SRI,
                "allowedAssets": {}
            }
        }
    });
    assert!(
        serde_json::from_value::<FederationLock>(missing_presence).is_err(),
        "hasExposes is required so a tampered exposed lock cannot masquerade as shared-only"
    );

    let mut lock = FederationLock::new();
    lock.remotes.insert(
        "catalog".into(),
        RemoteRef {
            manifest_url: "https://catalog.test/manifest.json".to_owned(),
            build_id: "build-a".into(),
            manifest_integrity: SRI.to_owned(),
            has_exposes: true,
            types_integrity: None,
            allowed_assets: BTreeMap::new(),
        },
    );
    let error = lock.validate().unwrap_err();
    assert!(error.violations.iter().any(|violation| {
        violation.code == ErrorCode::TypeBuildMismatch
            && violation.path == "remotes[catalog].typesIntegrity"
    }));

    lock.remotes.get_mut(&"catalog".into()).unwrap().has_exposes = false;
    lock.validate().unwrap();
    let serialized = serde_json::to_value(&lock).unwrap();
    assert_eq!(
        serialized,
        serde_json::json!({
            "schemaVersion": FEDERATION_LOCK_SCHEMA_VERSION,
            "remotes": {
                "catalog": {
                    "manifestUrl": "https://catalog.test/manifest.json",
                    "buildId": "build-a",
                    "manifestIntegrity": SRI,
                    "hasExposes": false,
                    "allowedAssets": {}
                }
            }
        }),
        "the runtime fixture for a shared-only remote must omit typesIntegrity"
    );

    let legacy_null = serde_json::json!({
        "schemaVersion": FEDERATION_LOCK_SCHEMA_VERSION,
        "remotes": {
            "catalog": {
                "manifestUrl": "https://catalog.test/manifest.json",
                "buildId": "build-a",
                "manifestIntegrity": SRI,
                "hasExposes": false,
                "typesIntegrity": null,
                "allowedAssets": {}
            }
        }
    });
    let legacy_lock = serde_json::from_value::<FederationLock>(legacy_null).unwrap();
    assert_eq!(
        legacy_lock.remotes[&"catalog".into()].types_integrity,
        None,
        "v1 locks written before None omission remain readable"
    );
    legacy_lock.validate().unwrap();
}
