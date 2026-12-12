use super::*;
use std::cell::Cell;
use wake_federation_contract::{
    AssetKind, BuildId, ContainerName, ExposeKey, ExposeMode, ExposedModule, PackageKey,
    ShadowMode, SharedOffer, SharedPolicy, SharedRequirement, TypeArtifact, TypeArtifactFormat,
};

fn sri(character: char) -> String {
    format!("sha384-{}", character.to_string().repeat(64))
}

fn asset(kind: AssetKind, url: &str, character: char) -> Asset {
    Asset::new(
        kind,
        url,
        format!("hash-{character}"),
        sri(character),
        match kind {
            AssetKind::JavaScript => "text/javascript",
            AssetKind::Css => "text/css",
            AssetKind::SourceMap => "application/json",
            AssetKind::Other => "application/octet-stream",
        },
        17,
    )
}

fn complete_manifest(name: &str) -> Manifest {
    let mut manifest = Manifest::new(
        ContainerName::from(name),
        BuildId::from("build-a"),
        "chrome120",
        asset(AssetKind::JavaScript, "./remoteEntry.mjs", 'A'),
    );
    manifest.remote_entry_source_map =
        Some(asset(AssetKind::SourceMap, "./remoteEntry.mjs.map", 'B'));
    manifest.exposes.insert(
        ExposeKey::from("./Button"),
        ExposedModule {
            mode: ExposeMode::Generic,
            scope: "default".to_owned(),
            shadow: ShadowMode::None,
            entry: asset(AssetKind::JavaScript, "chunks/button.js", 'C'),
            css: vec![asset(AssetKind::Css, "/styles/button.css", 'D')],
            source_map: Some(asset(AssetKind::SourceMap, "chunks/button.js.map", 'E')),
            synchronous_assets: vec![asset(AssetKind::Other, "assets/icon.svg", 'F')],
            asynchronous_assets: vec![asset(AssetKind::JavaScript, "chunks/lazy.js", 'G')],
        },
    );
    manifest.shared.offers.push(SharedOffer {
        share_key: "view".to_owned(),
        package: PackageKey {
            name: "view".to_owned(),
            version: "18.2.0".to_owned(),
            package_context: "workspace-a".to_owned(),
            build_variant: "browser-production".to_owned(),
        },
        provider: ContainerName::from(name),
        policy: SharedPolicy::default(),
        asset: Some(asset(AssetKind::JavaScript, "shared/view.js", 'H')),
    });
    manifest.shared.requirements.push(SharedRequirement {
        share_key: "scheduler".to_owned(),
        required_version: "0.23.0".to_owned(),
        package_context: "workspace-a".to_owned(),
        build_variant: "browser-production".to_owned(),
        policy: SharedPolicy::default(),
        fallback: Some(asset(AssetKind::JavaScript, "shared/scheduler.js", 'I')),
    });
    manifest.types = Some(TypeArtifact {
        build_id: BuildId::from("build-a"),
        url: "types/declarations.json".to_owned(),
        content_hash: "types-hash".to_owned(),
        integrity: sri('J'),
        size: 42,
        format: TypeArtifactFormat::DeclarationBundle,
    });
    manifest
}

fn shared_only_manifest(name: &str) -> Manifest {
    let mut manifest = complete_manifest(name);
    manifest.exposes.clear();
    manifest.types = None;
    manifest
}

fn config(url: &str) -> FederationConfig {
    let mut config = FederationConfig {
        enabled: true,
        name: ContainerName::from("shell"),
        ..FederationConfig::default()
    };
    config.remotes.insert(
        ContainerName::from("catalog"),
        RemoteConfig {
            manifest_url: url.to_owned(),
            allowed_origins: Vec::new(),
            dev_follow: false,
        },
    );
    config
}

fn response(manifest: &Manifest) -> ManifestResponse {
    ManifestResponse {
        status: 200,
        content_type: Some("application/json; charset=utf-8".to_owned()),
        content_length: None,
        body: serde_json::to_vec(manifest).unwrap(),
    }
}

#[test]
fn resolves_the_complete_asset_closure_to_exact_https_urls() {
    let root = tempfile::tempdir().unwrap();
    let manifest = complete_manifest("catalog");
    let lock = generate_federation_lock_with(
        root.path(),
        &config("https://catalog.test/releases/wake-federation.json"),
        &|_| Ok(response(&manifest)),
    )
    .unwrap();
    let remote = &lock.remotes[&ContainerName::from("catalog")];
    assert_eq!(remote.build_id, BuildId::from("build-a"));
    assert!(remote.has_exposes);
    let expected_types_integrity = sri('J');
    assert_eq!(
        remote.types_integrity.as_deref(),
        Some(expected_types_integrity.as_str())
    );
    assert_eq!(remote.allowed_assets.len(), 10);
    assert_eq!(
        remote.allowed_assets["https://catalog.test/releases/chunks/button.js"],
        sri('C')
    );
    assert_eq!(
        remote.allowed_assets["https://catalog.test/styles/button.css"],
        sri('D')
    );
    assert_eq!(
        remote.allowed_assets["https://catalog.test/releases/types/declarations.json"],
        sri('J')
    );
    assert!(root.path().join(LOCK_FILE).is_file());
}

#[test]
fn shared_only_remote_lock_and_production_build_do_not_require_types() {
    let root = tempfile::tempdir().unwrap();
    let manifest_url = "https://catalog.test/releases/wake-federation.json";
    let manifest = shared_only_manifest("catalog");
    let lock = generate_federation_lock_with(root.path(), &config(manifest_url), &|_| {
        Ok(response(&manifest))
    })
    .unwrap();
    let remote = &lock.remotes[&ContainerName::from("catalog")];
    assert!(!remote.has_exposes);
    assert!(remote.types_integrity.is_none());
    assert!(!remote.allowed_assets.is_empty());

    std::fs::write(
        root.path().join("wake.config.toml"),
        format!(
            r#"[federation]
enabled = true
name = "shell"

[federation.remotes.catalog]
manifest_url = "{manifest_url}"
"#
        ),
    )
    .unwrap();
    std::fs::create_dir_all(root.path().join("src")).unwrap();
    std::fs::write(
        root.path().join("src/main.ts"),
        "globalThis.__sharedOnlyHost = true;\n",
    )
    .unwrap();

    let result = crate::build(
        crate::BuildOptions {
            project: crate::ProjectOptions {
                cwd: Some(root.path().to_path_buf()),
                config_path: None,
            },
            entry: Some(PathBuf::from("src/main.ts")),
            outdir: Some(PathBuf::from("dist")),
            ..crate::BuildOptions::default()
        },
        &crate::CancellationToken::default(),
    )
    .unwrap();
    assert!(result.success);
}

#[test]
fn production_build_rejects_exposed_lock_without_types_or_expose_presence() {
    let root = tempfile::tempdir().unwrap();
    let manifest_url = "https://catalog.test/releases/wake-federation.json";
    let manifest = complete_manifest("catalog");
    let mut lock = generate_federation_lock_with(root.path(), &config(manifest_url), &|_| {
        Ok(response(&manifest))
    })
    .unwrap();
    lock.remotes
        .get_mut(&ContainerName::from("catalog"))
        .unwrap()
        .types_integrity = None;
    std::fs::write(
        root.path().join(LOCK_FILE),
        serde_json::to_vec_pretty(&lock).unwrap(),
    )
    .unwrap();
    std::fs::write(
        root.path().join("wake.config.toml"),
        format!(
            r#"[federation]
enabled = true
name = "shell"

[federation.remotes.catalog]
manifest_url = "{manifest_url}"
"#
        ),
    )
    .unwrap();
    std::fs::create_dir_all(root.path().join("src")).unwrap();
    std::fs::write(root.path().join("src/main.ts"), "export {};\n").unwrap();
    let build = || {
        crate::build(
            crate::BuildOptions {
                project: crate::ProjectOptions {
                    cwd: Some(root.path().to_path_buf()),
                    config_path: None,
                },
                entry: Some(PathBuf::from("src/main.ts")),
                outdir: Some(PathBuf::from("dist")),
                ..crate::BuildOptions::default()
            },
            &crate::CancellationToken::default(),
        )
    };
    let error = build().unwrap_err();
    assert_eq!(error.code, ErrorCode::TypeBuildMismatch.as_str());

    let mut value = serde_json::to_value(&lock).unwrap();
    value["remotes"]["catalog"]
        .as_object_mut()
        .unwrap()
        .remove("hasExposes");
    std::fs::write(
        root.path().join(LOCK_FILE),
        serde_json::to_vec_pretty(&value).unwrap(),
    )
    .unwrap();
    let error = build().unwrap_err();
    assert_eq!(error.code, "FED_LOCK_INVALID");
    assert!(error.message.contains("hasExposes"), "{}", error.message);
}

#[test]
fn production_lock_rejects_ownerless_singleton_offers_and_requirements() {
    let root = tempfile::tempdir().unwrap();
    let configuration = config("https://catalog.test/wake-federation.json");
    for target in ["offer", "requirement"] {
        let mut manifest = complete_manifest("catalog");
        {
            let policy = if target == "offer" {
                &mut manifest.shared.offers[0].policy
            } else {
                &mut manifest.shared.requirements[0].policy
            };
            policy.singleton = true;
            policy.owner = None;
        }
        let error = generate_federation_lock_with(root.path(), &configuration, &|_| {
            Ok(response(&manifest))
        })
        .unwrap_err();
        assert_eq!(error.code, ErrorCode::ConfigInvalid.as_str());
        assert!(error.message.contains(target), "{}", error.message);
        assert!(error.message.contains("policy.owner"), "{}", error.message);

        let policy = if target == "offer" {
            &mut manifest.shared.offers[0].policy
        } else {
            &mut manifest.shared.requirements[0].policy
        };
        policy.owner = Some(ContainerName::from("catalog"));
        generate_federation_lock_with(root.path(), &configuration, &|_| Ok(response(&manifest)))
            .expect("an explicit singleton owner is production-lockable");
    }
}

#[test]
fn enforces_manifest_and_asset_origin_allowlists() {
    let root = tempfile::tempdir().unwrap();
    let mut manifest = complete_manifest("catalog");
    manifest.remote_entry.url = "https://cdn.test/remoteEntry.mjs".to_owned();
    let mut allowed = config("https://catalog.test/wake-federation.json");
    allowed
        .remotes
        .get_mut(&ContainerName::from("catalog"))
        .unwrap()
        .allowed_origins = vec![
        "https://catalog.test".to_owned(),
        "https://cdn.test".to_owned(),
    ];
    generate_federation_lock_with(root.path(), &allowed, &|_| Ok(response(&manifest))).unwrap();

    allowed
        .remotes
        .get_mut(&ContainerName::from("catalog"))
        .unwrap()
        .allowed_origins
        .pop();
    let error = generate_federation_lock_with(root.path(), &allowed, &|_| Ok(response(&manifest)))
        .unwrap_err();
    assert_eq!(error.code, ErrorCode::OriginDenied.as_str());

    allowed
        .remotes
        .get_mut(&ContainerName::from("catalog"))
        .unwrap()
        .allowed_origins = vec!["https://cdn.test".to_owned()];
    let fetched = Cell::new(false);
    let error = generate_federation_lock_with(root.path(), &allowed, &|_| {
        fetched.set(true);
        Ok(response(&manifest))
    })
    .unwrap_err();
    assert_eq!(error.code, ErrorCode::OriginDenied.as_str());
    assert!(
        !fetched.get(),
        "a denied manifest origin must not be fetched"
    );
}

#[test]
fn rejects_http_ambiguous_urls_and_conflicting_duplicates() {
    let root = tempfile::tempdir().unwrap();
    let manifest = complete_manifest("catalog");
    let error = generate_federation_lock_with(
        root.path(),
        &config("http://catalog.test/wake-federation.json"),
        &|_| Ok(response(&manifest)),
    )
    .unwrap_err();
    assert_eq!(error.code, ErrorCode::OriginDenied.as_str());

    let mut ambiguous = complete_manifest("catalog");
    ambiguous.remote_entry.url = "./%2e%2e/remoteEntry.mjs".to_owned();
    let error = generate_federation_lock_with(
        root.path(),
        &config("https://catalog.test/wake-federation.json"),
        &|_| Ok(response(&ambiguous)),
    )
    .unwrap_err();
    assert_eq!(error.code, ErrorCode::OriginDenied.as_str());

    let mut duplicate = complete_manifest("catalog");
    duplicate
        .exposes
        .get_mut(&ExposeKey::from("./Button"))
        .unwrap()
        .entry
        .url = "./remoteEntry.mjs".to_owned();
    let error = generate_federation_lock_with(
        root.path(),
        &config("https://catalog.test/wake-federation.json"),
        &|_| Ok(response(&duplicate)),
    )
    .unwrap_err();
    assert_eq!(error.code, ErrorCode::AssetIntegrity.as_str());

    let mut aliased_duplicate = complete_manifest("catalog");
    let entry = &mut aliased_duplicate
        .exposes
        .get_mut(&ExposeKey::from("./Button"))
        .unwrap()
        .entry;
    *entry = aliased_duplicate.remote_entry.clone();
    entry.url = "remoteEntry.mjs".to_owned();
    entry.content_hash = "conflicting-hash".to_owned();
    let error = generate_federation_lock_with(
        root.path(),
        &config("https://catalog.test/wake-federation.json"),
        &|_| Ok(response(&aliased_duplicate)),
    )
    .unwrap_err();
    assert_eq!(error.code, ErrorCode::AssetIntegrity.as_str());
}

#[test]
fn strict_url_join_preserves_browser_visible_slashes_and_rejects_schemes() {
    let base = HttpsUrl::parse(
        "https://CATALOG.test:443/releases//wake-federation.json",
        "manifestUrl",
    )
    .unwrap();
    assert_eq!(base.origin, "https://catalog.test");
    assert_eq!(
        base.join("./chunks//button.js").unwrap().serialized,
        "https://catalog.test/releases//chunks//button.js"
    );
    assert_eq!(
        base.join("../chunks/button.js").unwrap().serialized,
        "https://catalog.test/releases/chunks/button.js"
    );
    assert!(base.join("data:text/javascript,alert(1)").is_err());
    assert!(base.join("https://bad_host.test/chunk.js").is_err());
}

#[test]
fn rejects_bad_status_mime_size_schema_and_remote_name() {
    let root = tempfile::tempdir().unwrap();
    let manifest = complete_manifest("catalog");
    let configuration = config("https://catalog.test/wake-federation.json");

    for (mut bad, code) in [
        (
            ManifestResponse {
                status: 503,
                ..response(&manifest)
            },
            ErrorCode::ManifestFetch,
        ),
        (
            ManifestResponse {
                content_type: Some("text/plain".to_owned()),
                ..response(&manifest)
            },
            ErrorCode::AssetMime,
        ),
        (
            ManifestResponse {
                content_length: Some(MAX_MANIFEST_BYTES as u64 + 1),
                ..response(&manifest)
            },
            ErrorCode::AssetSize,
        ),
    ] {
        // Keep the actual body small: both the declared and observed limits
        // are independently enforced.
        bad.body.shrink_to_fit();
        let error = generate_federation_lock_with(root.path(), &configuration, &|_| {
            Ok(ManifestResponse {
                status: bad.status,
                content_type: bad.content_type.clone(),
                content_length: bad.content_length,
                body: bad.body.clone(),
            })
        })
        .unwrap_err();
        assert_eq!(error.code, code.as_str());
    }

    let error = generate_federation_lock_with(root.path(), &configuration, &|_| {
        Ok(ManifestResponse {
            body: b"{not-json".to_vec(),
            ..response(&manifest)
        })
    })
    .unwrap_err();
    assert_eq!(error.code, ErrorCode::ManifestSchema.as_str());

    let wrong_name = complete_manifest("checkout");
    let error =
        generate_federation_lock_with(root.path(), &configuration, &|_| Ok(response(&wrong_name)))
            .unwrap_err();
    assert_eq!(error.code, ErrorCode::ManifestSchema.as_str());

    let mut missing_types = complete_manifest("catalog");
    missing_types.types = None;
    let error = generate_federation_lock_with(root.path(), &configuration, &|_| {
        Ok(response(&missing_types))
    })
    .unwrap_err();
    assert_eq!(error.code, ErrorCode::TypeBuildMismatch.as_str());
}

#[test]
fn raw_manifest_tampering_changes_the_locked_sha384() {
    let root_a = tempfile::tempdir().unwrap();
    let root_b = tempfile::tempdir().unwrap();
    let manifest = complete_manifest("catalog");
    let compact = serde_json::to_vec(&manifest).unwrap();
    let pretty = serde_json::to_vec_pretty(&manifest).unwrap();
    let configuration = config("https://catalog.test/wake-federation.json");
    let lock_a = generate_federation_lock_with(root_a.path(), &configuration, &|_| {
        Ok(ManifestResponse {
            body: compact.clone(),
            ..response(&manifest)
        })
    })
    .unwrap();
    let lock_b = generate_federation_lock_with(root_b.path(), &configuration, &|_| {
        Ok(ManifestResponse {
            body: pretty.clone(),
            ..response(&manifest)
        })
    })
    .unwrap();
    assert_ne!(
        lock_a.remotes[&ContainerName::from("catalog")].manifest_integrity,
        lock_b.remotes[&ContainerName::from("catalog")].manifest_integrity
    );
}

#[test]
fn output_is_deterministic_idempotent_and_never_uses_an_old_lock() {
    let root = tempfile::tempdir().unwrap();
    let manifest = complete_manifest("catalog");
    let configuration = config("https://catalog.test/wake-federation.json");
    let fetches = Cell::new(0_u8);
    let fetch = |_| {
        fetches.set(fetches.get() + 1);
        Ok(response(&manifest))
    };
    let first = generate_federation_lock_with(root.path(), &configuration, &fetch).unwrap();
    let path = root.path().join(LOCK_FILE);
    let first_bytes = std::fs::read(&path).unwrap();
    let second = generate_federation_lock_with(root.path(), &configuration, &fetch).unwrap();
    assert_eq!(first, second);
    assert_eq!(first_bytes, std::fs::read(&path).unwrap());
    assert_eq!(
        fetches.get(),
        2,
        "idempotence must still re-fetch manifests"
    );

    let error = generate_federation_lock_with(root.path(), &configuration, &|_| {
        Err(federation_error(
            ErrorCode::ManifestFetch,
            "network unavailable",
        ))
    })
    .unwrap_err();
    assert_eq!(error.code, ErrorCode::ManifestFetch.as_str());
    assert_eq!(first_bytes, std::fs::read(&path).unwrap());
}
