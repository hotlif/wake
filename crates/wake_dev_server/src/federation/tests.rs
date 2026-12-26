use std::sync::Mutex;

use wake_bundler::{ChunkKind, OutputAsset};
use wake_common::MemoryFileSystem;
use wake_federation_contract::{PackageKey, SharedOffer, SharedPolicy, SharedRequirement};

use super::*;

fn test_generation_file_system() -> Arc<dyn FileSystem> {
    Arc::new(MemoryFileSystem::new())
}

fn source_map(source: &str) -> String {
    serde_json::json!({
        "version": 3,
        "file": "ignored.js",
        "sources": [source],
        "sourcesContent": ["export const value = 1;"],
        "names": [],
        "mappings": "AAAA",
    })
    .to_string()
}

fn output(expose_code: &str, map_source: &str) -> BuildOutput {
    let entry = "globalThis.__wake_container_loaders__ = true;".to_owned();
    BuildOutput {
        bundle: entry.clone(),
        module_count: 3,
        updated_module_count: 3,
        cached_module_count: 0,
        hot: None,
        component_plan: None,
        browser_startup: None,
        diagnostics: Vec::new(),
        chunks: vec![
            OutputChunk {
                name: "container".to_owned(),
                file_name: "container.111.js".to_owned(),
                code: entry,
                kind: ChunkKind::Initial,
                is_entry: true,
                chunk_id: 0,
                module_ids: vec![0],
                imports: Vec::new(),
                dynamic_imports: vec!["button.333.js".to_owned()],
                styles: Vec::new(),
                source_map: Some(source_map(map_source)),
            },
            OutputChunk {
                name: "shared".to_owned(),
                file_name: "shared.222.js".to_owned(),
                code: "globalThis.__shared = true;".to_owned(),
                kind: ChunkKind::Shared,
                is_entry: false,
                chunk_id: 1,
                module_ids: vec![1],
                imports: Vec::new(),
                dynamic_imports: Vec::new(),
                styles: vec!["shared.222.css".to_owned()],
                source_map: Some(source_map(map_source)),
            },
            OutputChunk {
                name: "expose-0000-Button".to_owned(),
                file_name: "button.333.js".to_owned(),
                code: expose_code.to_owned(),
                kind: ChunkKind::Async,
                is_entry: false,
                chunk_id: 2,
                module_ids: vec![2],
                imports: vec!["shared.222.js".to_owned()],
                dynamic_imports: Vec::new(),
                styles: vec!["button.333.css".to_owned()],
                source_map: Some(source_map(map_source)),
            },
        ],
        entry_chunk: 0,
        assets: vec![
            OutputAsset {
                file_name: "shared.222.css".to_owned(),
                bytes: b".shared{color:blue}".to_vec(),
                is_css: true,
                owner_module_ids: vec![1],
                unscoped_css_owner_module_ids: vec![1],
            },
            OutputAsset {
                file_name: "button.333.css".to_owned(),
                bytes: b".button{color:red}".to_vec(),
                is_css: true,
                owner_module_ids: vec![2],
                unscoped_css_owner_module_ids: vec![2],
            },
        ],
    }
}

fn two_expose_output() -> BuildOutput {
    let chunk = |name: &str,
                 file_name: &str,
                 chunk_id: u32,
                 kind: ChunkKind,
                 imports: Vec<&str>,
                 dynamic_imports: Vec<&str>,
                 styles: Vec<&str>| OutputChunk {
        name: name.to_owned(),
        file_name: file_name.to_owned(),
        code: format!("globalThis[{name:?}] = true;"),
        kind,
        is_entry: chunk_id == 0,
        chunk_id,
        module_ids: vec![chunk_id],
        imports: imports.into_iter().map(str::to_owned).collect(),
        dynamic_imports: dynamic_imports.into_iter().map(str::to_owned).collect(),
        styles: styles.into_iter().map(str::to_owned).collect(),
        source_map: Some(source_map(&format!("src/{name}.ts"))),
    };
    let entry = chunk(
        "container",
        "container.js",
        0,
        ChunkKind::Initial,
        vec![],
        vec!["alpha.js", "beta.js"],
        vec![],
    );
    BuildOutput {
        bundle: entry.code.clone(),
        module_count: 6,
        updated_module_count: 6,
        cached_module_count: 0,
        hot: None,
        component_plan: None,
        browser_startup: None,
        diagnostics: Vec::new(),
        chunks: vec![
            entry,
            chunk(
                "common",
                "common.js",
                1,
                ChunkKind::Shared,
                vec![],
                vec![],
                vec!["common.css"],
            ),
            chunk(
                "expose-0000-Alpha",
                "alpha.js",
                2,
                ChunkKind::Async,
                vec!["common.js"],
                vec!["alpha-lazy.js"],
                vec![],
            ),
            chunk(
                "expose-0001-Beta",
                "beta.js",
                3,
                ChunkKind::Async,
                vec!["common.js"],
                vec!["beta-lazy.js"],
                vec![],
            ),
            chunk(
                "alpha-lazy",
                "alpha-lazy.js",
                4,
                ChunkKind::Async,
                vec![],
                vec![],
                vec!["alpha-lazy.css"],
            ),
            chunk(
                "beta-lazy",
                "beta-lazy.js",
                5,
                ChunkKind::Async,
                vec![],
                vec![],
                vec!["beta-lazy.css"],
            ),
        ],
        entry_chunk: 0,
        assets: [
            ("common.css", b".common{}".as_slice(), true, vec![1]),
            ("alpha-lazy.css", b".alpha{}".as_slice(), true, vec![4]),
            ("beta-lazy.css", b".beta{}".as_slice(), true, vec![5]),
            ("shared.woff2", b"shared-font".as_slice(), false, vec![1]),
            ("alpha.png", b"alpha-image".as_slice(), false, vec![2]),
            ("beta.png", b"beta-image".as_slice(), false, vec![3]),
            (
                "alpha-lazy.png",
                b"alpha-lazy-image".as_slice(),
                false,
                vec![4],
            ),
            (
                "beta-lazy.woff2",
                b"beta-lazy-font".as_slice(),
                false,
                vec![5],
            ),
        ]
        .into_iter()
        .map(|(file_name, bytes, is_css, owner_module_ids)| OutputAsset {
            file_name: file_name.to_owned(),
            bytes: bytes.to_vec(),
            is_css,
            unscoped_css_owner_module_ids: if is_css {
                owner_module_ids.clone()
            } else {
                Vec::new()
            },
            owner_module_ids,
        })
        .collect(),
    }
}

fn options(mode: ExposeMode) -> FederationBuildOptions {
    FederationBuildOptions {
        enabled: true,
        container_name: "catalog".to_owned(),
        browser_target: "chromium>=120".to_owned(),
        exposes: vec![FederationExposeBuild {
            key: ExposeKey::new("./Button"),
            mode,
            scope: "view18".to_owned(),
            shadow: if mode == ExposeMode::Isolated {
                ShadowMode::Open
            } else {
                ShadowMode::None
            },
            allow_global_css: false,
            chunk_name: "expose-0000-Button".to_owned(),
            loader_export: "e0".to_owned(),
        }],
        remote_entry_template: Some(format!(
            "const BUILD_ID={};export default BUILD_ID;",
            serde_json::to_string(FEDERATION_BUILD_ID_PLACEHOLDER).unwrap()
        )),
        ..FederationBuildOptions::default()
    }
}

fn retained_route(state: &FederationSnapshotState, path: &str) -> FederationRoute {
    match state.route(path) {
        FederationRouteLookup::Found(route) => route,
        other => panic!("expected retained Federation route, got {other:?}"),
    }
}

fn lifecycle_snapshot(generation: u64) -> FederationSnapshot {
    let build_id = BuildId::from(format!("build-{generation:04}"));
    let lazy_path = format!("@wake/federation/builds/{build_id}/lazy.js");
    let manifest = Manifest {
        name: "catalog".into(),
        build_id,
        development: Some(DevelopmentMetadata {
            updates_url: "ws://localhost/__wake_federation_updates?remote=catalog".to_owned(),
            generation,
        }),
        ..Manifest::default()
    };
    FederationSnapshot {
        manifest,
        routes: BTreeMap::from([(
            lazy_path,
            FederationRoute {
                bytes: generation.to_string().into_bytes(),
                mime: "text/javascript".to_owned(),
                source_map_url: None,
            },
        )]),
        runtime_identity: generation.to_string(),
        control_identity: generation.to_string(),
        types_identity: None,
        expose_identities: BTreeMap::new(),
        shared_identity: String::new(),
    }
}

#[test]
fn idle_snapshot_history_is_bounded_across_hundreds_of_generations() {
    let mut state = FederationSnapshotState::default();
    for generation in 1..=300 {
        state.install(lifecycle_snapshot(generation));
        assert!(
            state.history.len() <= FEDERATION_SNAPSHOT_GRACE_GENERATIONS as usize,
            "generation {generation} retained {} idle snapshots",
            state.history.len()
        );
    }
    assert_eq!(state.history.len(), 2);
    assert!(state.lease_counts.is_empty());
}

#[test]
fn leased_old_build_survives_many_generations_and_disconnect_reclaims_it() {
    let mut state = FederationSnapshotState::default();
    state.install(lifecycle_snapshot(1));
    let leased = BTreeSet::from([BuildId::from("build-0001")]);
    state.replace_leases(&BTreeSet::new(), &leased).unwrap();
    for generation in 2..=300 {
        state.install(lifecycle_snapshot(generation));
    }
    assert!(matches!(
        state.route("@wake/federation/builds/build-0001/lazy.js"),
        FederationRouteLookup::Found(_)
    ));

    state.release_leases(&leased);
    assert!(matches!(
        state.route("@wake/federation/builds/build-0001/lazy.js"),
        FederationRouteLookup::Gone { .. }
    ));
    assert!(!state.history.contains_key(&BuildId::from("build-0001")));
}

#[test]
fn lease_refcounts_require_the_last_connection_to_disconnect() {
    let mut state = FederationSnapshotState::default();
    state.install(lifecycle_snapshot(1));
    let leased = BTreeSet::from([BuildId::from("build-0001")]);
    state.replace_leases(&BTreeSet::new(), &leased).unwrap();
    state.replace_leases(&BTreeSet::new(), &leased).unwrap();
    for generation in 2..=8 {
        state.install(lifecycle_snapshot(generation));
    }
    state.release_leases(&leased);
    assert!(state.history.contains_key(&BuildId::from("build-0001")));
    state.release_leases(&leased);
    assert!(!state.history.contains_key(&BuildId::from("build-0001")));
    assert!(state.lease_counts.is_empty());
}

#[test]
fn invalid_and_over_limit_lease_replacements_do_not_grow_state() {
    let mut state = FederationSnapshotState::default();
    for generation in 1..=8 {
        state.install(lifecycle_snapshot(generation));
    }
    let history_before = state.history.len();
    let leases_before = state.lease_counts.clone();
    let unknown = BTreeSet::from([BuildId::from("unknown")]);
    assert_eq!(
        state.replace_leases(&BTreeSet::new(), &unknown),
        Err(FederationLeaseError::UnknownBuild("unknown".into()))
    );
    let too_many = (0..=FEDERATION_DEV_MAX_BUILD_LEASES)
        .map(|index| BuildId::from(format!("build-{index:04}")))
        .collect();
    assert_eq!(
        state.replace_leases(&BTreeSet::new(), &too_many),
        Err(FederationLeaseError::TooManyBuilds)
    );
    assert_eq!(state.history.len(), history_before);
    assert_eq!(state.lease_counts, leases_before);
}

#[test]
fn known_build_unknown_file_is_missing_but_pruned_build_is_gone() {
    let mut state = FederationSnapshotState::default();
    assert!(matches!(
        state.route("@wake/federation/not-published"),
        FederationRouteLookup::Missing
    ));
    assert!(matches!(
        state.route("ordinary-route"),
        FederationRouteLookup::NotFederation
    ));
    state.install(lifecycle_snapshot(1));
    state.install(lifecycle_snapshot(2));
    assert!(matches!(
        state.route("@wake/federation/builds/build-0001/not-exported.js"),
        FederationRouteLookup::Missing
    ));
    assert!(matches!(
        state.route("@wake/federation/not-published"),
        FederationRouteLookup::Missing
    ));
    state.install(lifecycle_snapshot(3));
    state.install(lifecycle_snapshot(4));
    assert!(matches!(
        state.route("@wake/federation/builds/build-0001/lazy.js"),
        FederationRouteLookup::Gone {
            cursor: FederationSnapshotCursor { generation: 4, .. },
            expired_build_id,
        } if expired_build_id == BuildId::from("build-0001")
    ));
}

#[test]
fn host_rendered_css_policy_checks_initial_and_dynamic_module_owners() {
    let development_error = FederationSnapshot::assemble(
        &options(ExposeMode::HostRendered),
        &output("export const Button = {};", "src/button.tsx"),
        test_generation_file_system(),
        "/",
        "ws://localhost:5173/__wake_federation_updates?remote=catalog",
        None,
    )
    .expect_err("development materialization must enforce the CSS policy");
    assert!(
        development_error.starts_with("[FED_CONFIG_INVALID]"),
        "unexpected diagnostic: {development_error}"
    );

    let mut descriptor = options(ExposeMode::HostRendered).exposes.remove(0);
    let mut built = two_expose_output();
    descriptor.chunk_name = "expose-0000-Alpha".to_owned();

    for owner in [1, 4] {
        let reachable = BTreeSet::from([1, 2, 4]);
        let error = validate_host_rendered_css_policy(&descriptor, &built, &reachable)
            .expect_err("unscoped CSS must fail the host-rendered boundary");
        assert!(
            error.starts_with("[FED_CONFIG_INVALID]"),
            "unexpected diagnostic: {error}"
        );
        assert!(
            error.contains(if owner == 1 {
                "common.css"
            } else {
                "alpha-lazy.css"
            }),
            "unexpected diagnostic: {error}"
        );
        built
            .assets
            .iter_mut()
            .find(|asset| asset.unscoped_css_owner_module_ids.contains(&owner))
            .expect("unscoped CSS owner")
            .unscoped_css_owner_module_ids
            .clear();
    }

    validate_host_rendered_css_policy(&descriptor, &built, &BTreeSet::from([1, 2, 4]))
        .expect("CSS Modules and Wake CSS-in-JS metadata are allowed");

    let raw = two_expose_output();
    descriptor.allow_global_css = true;
    validate_host_rendered_css_policy(&descriptor, &raw, &BTreeSet::from([1, 2, 4]))
        .expect("explicit host-rendered global CSS opt-in");
    descriptor.allow_global_css = false;
    descriptor.mode = ExposeMode::Isolated;
    validate_host_rendered_css_policy(&descriptor, &raw, &BTreeSet::from([1, 2, 4]))
        .expect("isolated CSS is scoped by its render boundary");
}

fn type_emitter(kind: Arc<Mutex<String>>) -> FederationTypeEmitter {
    FederationTypeEmitter::new(move |_| {
        let kind = kind.lock().unwrap().clone();
        let public = format!("export interface Button {{ value: {kind}; }}");
        let identity = public.as_bytes().to_vec();
        Ok(FederationTypeGeneration::new(identity, move |build_id| {
            Ok(FederationTypeOutput {
                bundle_json: serde_json::to_vec(&serde_json::json!({
                    "schemaVersion": "wake.federation.types.v1",
                    "name": "catalog",
                    "buildId": build_id.as_str(),
                    "exposes": {"./Button": "catalog/Button"},
                    "modules": {"catalog/Button": public},
                }))
                .unwrap(),
                ambient_declaration: "declare module \"catalog/Button\" {}\n".to_owned(),
            })
        }))
    })
}

#[test]
fn combined_remote_entry_map_accounts_for_the_appended_separator_line() {
    for (bundle, expected_line) in [("one\ntwo", 2), ("one\ntwo\n", 3)] {
        let mut output = output("globalThis.Button = 1;", "button.ts");
        output.bundle = bundle.to_owned();
        let map = combined_remote_entry_map(
            &output,
            "export default 1;",
            "catalog",
            &BuildId::new("build-map"),
            "remoteEntry.mjs",
        )
        .unwrap();
        let map: serde_json::Value = serde_json::from_str(&map).unwrap();
        assert_eq!(map["sections"][1]["offset"]["line"], expected_line);
    }
}

#[test]
fn development_bootstrap_marks_only_the_local_bundle_asset_context() {
    let output = output("globalThis.Button = 1;", "button.ts");
    let mut options = options(ExposeMode::Generic);
    options.bootstrap = Some("globalThis.__wakeBootstrapReady=true;".to_owned());
    let (snapshot, _) = FederationSnapshot::assemble(
        &options,
        &output,
        test_generation_file_system(),
        "/",
        "ws://localhost:5173/__wake_federation_updates?remote=catalog",
        None,
    )
    .unwrap();

    let bootstrap = snapshot
        .route("@wake/federation/bootstrap.mjs")
        .expect("local federation bootstrap route");
    let bootstrap = std::str::from_utf8(&bootstrap.bytes).unwrap();
    assert!(
        bootstrap.contains("\"developmentLocal\":true"),
        "{bootstrap}"
    );
    assert!(bootstrap.contains("Object.freeze"), "{bootstrap}");

    let remote_entry = snapshot
        .route(&format!(
            "@wake/federation/builds/{}/remoteEntry.mjs",
            snapshot.manifest.build_id
        ))
        .expect("remote entry route");
    let remote_entry = std::str::from_utf8(&remote_entry.bytes).unwrap();
    assert!(
        !remote_entry.contains("\"developmentLocal\":true"),
        "remote execution must continue to use the broker's integrity-bound context: {remote_entry}"
    );
}

#[test]
fn snapshot_serves_the_complete_closure_with_ordered_css_and_maps() {
    let output = output("globalThis.Button = 1;", "C:/one/src/button.ts");
    let (snapshot, update) = FederationSnapshot::assemble(
        &options(ExposeMode::Isolated),
        &output,
        test_generation_file_system(),
        "/remote/",
        "ws://localhost:5173/__wake_federation_updates?remote=catalog",
        None,
    )
    .unwrap();

    assert!(update.is_none());
    assert_eq!(snapshot.generation(), 1);
    assert_eq!(
        snapshot.manifest.development.as_ref().unwrap().updates_url,
        "ws://localhost:5173/__wake_federation_updates?remote=catalog"
    );
    let expose = &snapshot.manifest.exposes[&ExposeKey::new("./Button")];
    let prefix = format!("./@wake/federation/builds/{}", snapshot.manifest.build_id);
    assert_eq!(
        expose
            .css
            .iter()
            .map(|asset| asset.url.as_str())
            .collect::<Vec<_>>(),
        vec![
            format!("{prefix}/shared.222.css"),
            format!("{prefix}/button.333.css")
        ]
    );
    assert_eq!(
        expose.synchronous_assets[0].url,
        format!("{prefix}/shared.222.js")
    );
    assert_eq!(expose.synchronous_assets.len(), 1);
    assert!(
        expose
            .synchronous_assets
            .iter()
            .all(|asset| !asset.url.ends_with("/container.mjs")),
        "remoteEntry already embeds the container entry and it must execute exactly once"
    );
    assert!(snapshot.route("wake-federation.json").is_some());
    let route_prefix = prefix.trim_start_matches("./");
    assert!(
        snapshot
            .route(&format!("{route_prefix}/remoteEntry.mjs"))
            .is_some()
    );
    assert!(
        snapshot
            .route(&format!("{route_prefix}/remoteEntry.mjs.map"))
            .is_some()
    );
    assert!(
        snapshot
            .route(&format!("{route_prefix}/button.333.js.map"))
            .is_some()
    );
    assert_eq!(
        snapshot
            .route(&format!("{route_prefix}/button.333.js"))
            .unwrap()
            .bytes,
        output.chunks[2].code.as_bytes()
    );
}

#[test]
fn shared_only_snapshot_binds_its_self_contained_fallback_asset() {
    let mut output = output("globalThis.Button = 1;", "shared.ts");
    output.chunks[1].styles.clear();
    output
        .assets
        .retain(|asset| !asset.owner_module_ids.contains(&1));
    let mut options = options(ExposeMode::Isolated);
    options.exposes.clear();
    options.shared_fallback = Some(FederationSharedBuild {
        chunk_name: "shared".to_owned(),
        loader_export: "__wakeShared".to_owned(),
    });
    let policy = SharedPolicy {
        fallback: true,
        ..SharedPolicy::default()
    };
    options.shared_manifest = SharedManifest {
        offers: vec![SharedOffer {
            share_key: "view".to_owned(),
            package: PackageKey {
                name: "view".to_owned(),
                version: "18.2.0".to_owned(),
                package_context: "npm:view@18.2.0".to_owned(),
                build_variant: "browser-development".to_owned(),
            },
            provider: ContainerName::new("catalog"),
            policy: policy.clone(),
            asset: None,
        }],
        requirements: vec![SharedRequirement {
            share_key: "view".to_owned(),
            required_version: "18.2.0".to_owned(),
            package_context: "npm:view@18.2.0".to_owned(),
            build_variant: "browser-development".to_owned(),
            policy,
            fallback: None,
        }],
    };

    let (snapshot, _) = FederationSnapshot::assemble(
        &options,
        &output,
        test_generation_file_system(),
        "/",
        "ws://localhost:5173/__wake_federation_updates?remote=catalog",
        None,
    )
    .unwrap();
    let offer = snapshot.manifest.shared.offers[0].asset.as_ref().unwrap();
    let requirement = snapshot.manifest.shared.requirements[0]
        .fallback
        .as_ref()
        .unwrap();
    assert_eq!(offer, requirement);
    assert_eq!(offer.kind, AssetKind::JavaScript);
    assert!(
        offer
            .url
            .contains(&format!("/builds/{}/", snapshot.manifest.build_id)),
        "{}",
        offer.url
    );
    let route = snapshot
        .route(offer.url.trim_start_matches("./"))
        .expect("build-scoped shared fallback route");
    assert_eq!(route.bytes, output.chunks[1].code.as_bytes());
    assert_eq!(route.mime, "text/javascript");
    assert!(route.source_map_url.is_some());
    assert!(snapshot.manifest.exposes.is_empty());
}

#[test]
fn shared_fallback_rejects_css_and_binary_assets_owned_by_its_modules() {
    for (file_name, is_css) in [("shared.css", true), ("shared.wasm", false)] {
        let mut output = output("globalThis.Button = 1;", "shared.ts");
        output.chunks[1].styles.clear();
        output.assets = vec![OutputAsset {
            file_name: file_name.to_owned(),
            bytes: b"external fallback payload".to_vec(),
            is_css,
            owner_module_ids: vec![1],
            unscoped_css_owner_module_ids: is_css.then_some(1).into_iter().collect(),
        }];
        let mut options = options(ExposeMode::Isolated);
        options.exposes.clear();
        options.shared_fallback = Some(FederationSharedBuild {
            chunk_name: "shared".to_owned(),
            loader_export: "__wakeShared".to_owned(),
        });

        let error = FederationSnapshot::assemble(
            &options,
            &output,
            test_generation_file_system(),
            "/",
            "ws://localhost:5173/__wake_federation_updates?remote=catalog",
            None,
        )
        .expect_err("a shared fallback with an external asset must fail closed");
        assert!(error.contains(file_name), "{error}");
        assert!(error.contains("self-contained JavaScript asset"), "{error}");
    }
}

#[test]
fn exposes_do_not_authorize_each_others_private_lazy_closures() {
    let mut options = options(ExposeMode::Generic);
    options.exposes = vec![
        FederationExposeBuild {
            key: ExposeKey::new("./Alpha"),
            mode: ExposeMode::Generic,
            scope: "default".to_owned(),
            shadow: ShadowMode::None,
            allow_global_css: false,
            chunk_name: "expose-0000-Alpha".to_owned(),
            loader_export: "e0".to_owned(),
        },
        FederationExposeBuild {
            key: ExposeKey::new("./Beta"),
            mode: ExposeMode::Generic,
            scope: "default".to_owned(),
            shadow: ShadowMode::None,
            allow_global_css: false,
            chunk_name: "expose-0001-Beta".to_owned(),
            loader_export: "e1".to_owned(),
        },
    ];
    let (snapshot, _) = FederationSnapshot::assemble(
        &options,
        &two_expose_output(),
        test_generation_file_system(),
        "/",
        "ws://localhost:5173/__wake_federation_updates?remote=catalog",
        None,
    )
    .unwrap();
    let alpha = &snapshot.manifest.exposes[&ExposeKey::new("./Alpha")];
    let beta = &snapshot.manifest.exposes[&ExposeKey::new("./Beta")];
    let names = |assets: &[Asset]| {
        assets
            .iter()
            .map(|asset| asset.url.rsplit('/').next().unwrap().to_owned())
            .collect::<BTreeSet<_>>()
    };
    let alpha_async = names(&alpha.asynchronous_assets);
    let beta_async = names(&beta.asynchronous_assets);
    assert!(alpha_async.contains("alpha-lazy.js"));
    assert!(alpha_async.contains("alpha-lazy.css"));
    assert!(!alpha_async.contains("beta-lazy.js"));
    assert!(!alpha_async.contains("beta-lazy.css"));
    assert!(beta_async.contains("beta-lazy.js"));
    assert!(beta_async.contains("beta-lazy.css"));
    assert!(!beta_async.contains("alpha-lazy.js"));
    assert!(!beta_async.contains("alpha-lazy.css"));
    assert!(alpha_async.contains("alpha-lazy.png"));
    assert!(!alpha_async.contains("beta-lazy.woff2"));
    assert!(beta_async.contains("beta-lazy.woff2"));
    assert!(!beta_async.contains("alpha-lazy.png"));
    assert!(
        alpha
            .synchronous_assets
            .iter()
            .any(|asset| asset.url.ends_with("/alpha.png"))
    );
    assert!(
        !alpha
            .synchronous_assets
            .iter()
            .any(|asset| asset.url.ends_with("/beta.png"))
    );
    assert!(
        beta.synchronous_assets
            .iter()
            .any(|asset| asset.url.ends_with("/beta.png"))
    );
    assert!(
        !beta
            .synchronous_assets
            .iter()
            .any(|asset| asset.url.ends_with("/alpha.png"))
    );
    for expose in [alpha, beta] {
        assert!(
            expose
                .synchronous_assets
                .iter()
                .any(|asset| asset.url.ends_with("/shared.woff2")),
            "shared binary must be authorized by every reachable expose"
        );
    }
    assert!(
        alpha
            .synchronous_assets
            .iter()
            .any(|asset| asset.url.ends_with("/common.js"))
    );
    assert!(
        beta.synchronous_assets
            .iter()
            .any(|asset| asset.url.ends_with("/common.js"))
    );
}

#[test]
fn isolated_lazy_javascript_and_css_changes_are_scoped_remounts() {
    let mut options = options(ExposeMode::Isolated);
    options.exposes = vec![
        FederationExposeBuild {
            key: ExposeKey::new("./Alpha"),
            mode: ExposeMode::Isolated,
            scope: "alpha-view18".to_owned(),
            shadow: ShadowMode::Open,
            allow_global_css: false,
            chunk_name: "expose-0000-Alpha".to_owned(),
            loader_export: "e0".to_owned(),
        },
        FederationExposeBuild {
            key: ExposeKey::new("./Beta"),
            mode: ExposeMode::Isolated,
            scope: "beta-view18".to_owned(),
            shadow: ShadowMode::Open,
            allow_global_css: false,
            chunk_name: "expose-0001-Beta".to_owned(),
            loader_export: "e1".to_owned(),
        },
    ];
    let first_output = two_expose_output();
    let (first, _) = FederationSnapshot::assemble(
        &options,
        &first_output,
        test_generation_file_system(),
        "/",
        "ws://localhost:5173/__wake_federation_updates?remote=catalog",
        None,
    )
    .unwrap();

    let mut javascript_output = two_expose_output();
    javascript_output.chunks[4].code.push_str("\n// changed");
    let (_, javascript_update) = FederationSnapshot::assemble(
        &options,
        &javascript_output,
        test_generation_file_system(),
        "/",
        "ws://localhost:5173/__wake_federation_updates?remote=catalog",
        Some(&first),
    )
    .unwrap();
    let javascript_update = javascript_update.unwrap();
    assert_eq!(javascript_update.action, DevUpdateAction::IsolatedRemount);
    assert_eq!(
        javascript_update.changed_exposes,
        vec![ExposeKey::new("./Alpha")]
    );

    let mut css_output = two_expose_output();
    css_output.assets[2].bytes = b".beta{color:red}".to_vec();
    let (_, css_update) = FederationSnapshot::assemble(
        &options,
        &css_output,
        test_generation_file_system(),
        "/",
        "ws://localhost:5173/__wake_federation_updates?remote=catalog",
        Some(&first),
    )
    .unwrap();
    let css_update = css_update.unwrap();
    assert_eq!(css_update.action, DevUpdateAction::IsolatedRemount);
    assert_eq!(css_update.changed_exposes, vec![ExposeKey::new("./Beta")]);
}

#[test]
fn binary_ownership_is_part_of_runtime_identity_and_expose_diffing() {
    let mut options = options(ExposeMode::Isolated);
    options.exposes = vec![
        FederationExposeBuild {
            key: ExposeKey::new("./Alpha"),
            mode: ExposeMode::Isolated,
            scope: "alpha-view18".to_owned(),
            shadow: ShadowMode::Open,
            allow_global_css: false,
            chunk_name: "expose-0000-Alpha".to_owned(),
            loader_export: "e0".to_owned(),
        },
        FederationExposeBuild {
            key: ExposeKey::new("./Beta"),
            mode: ExposeMode::Isolated,
            scope: "beta-view18".to_owned(),
            shadow: ShadowMode::Open,
            allow_global_css: false,
            chunk_name: "expose-0001-Beta".to_owned(),
            loader_export: "e1".to_owned(),
        },
    ];
    let (first, _) = FederationSnapshot::assemble(
        &options,
        &two_expose_output(),
        test_generation_file_system(),
        "/",
        "ws://localhost:5173/__wake_federation_updates?remote=catalog",
        None,
    )
    .unwrap();

    let mut moved = two_expose_output();
    moved
        .assets
        .iter_mut()
        .find(|asset| asset.file_name == "alpha.png")
        .unwrap()
        .owner_module_ids = vec![3];
    let (second, update) = FederationSnapshot::assemble(
        &options,
        &moved,
        test_generation_file_system(),
        "/",
        "ws://localhost:5173/__wake_federation_updates?remote=catalog",
        Some(&first),
    )
    .unwrap();

    assert_ne!(first.manifest.build_id, second.manifest.build_id);
    let update = update.expect("asset owner closure change must publish an update");
    assert_eq!(update.action, DevUpdateAction::IsolatedRemount);
    assert_eq!(
        update.changed_exposes,
        vec![ExposeKey::new("./Alpha"), ExposeKey::new("./Beta")]
    );
    let alpha = &second.manifest.exposes[&ExposeKey::new("./Alpha")];
    let beta = &second.manifest.exposes[&ExposeKey::new("./Beta")];
    assert!(
        !alpha
            .synchronous_assets
            .iter()
            .any(|asset| asset.url.ends_with("/alpha.png"))
    );
    assert!(
        beta.synchronous_assets
            .iter()
            .any(|asset| asset.url.ends_with("/alpha.png"))
    );
}

#[test]
fn generation_and_update_action_follow_semantic_output_changes() {
    let isolated_options = options(ExposeMode::Isolated);
    let (first, _) = FederationSnapshot::assemble(
        &isolated_options,
        &output("globalThis.Button = 1;", "C:/one/src/button.ts"),
        test_generation_file_system(),
        "/",
        "ws://localhost:5173/__wake_federation_updates?remote=catalog",
        None,
    )
    .unwrap();
    let (unchanged, update) = FederationSnapshot::assemble(
        &isolated_options,
        &output("globalThis.Button = 1;", "D:/other/src/button.ts"),
        test_generation_file_system(),
        "/",
        "ws://localhost:5173/__wake_federation_updates?remote=catalog",
        Some(&first),
    )
    .unwrap();
    assert_eq!(unchanged.manifest.build_id, first.manifest.build_id);
    assert_eq!(unchanged.generation(), 1);
    assert!(
        update.is_none(),
        "source-map paths are not runtime identity"
    );

    let (second, update) = FederationSnapshot::assemble(
        &isolated_options,
        &output("globalThis.Button = 2;", "D:/other/src/button.ts"),
        test_generation_file_system(),
        "/",
        "ws://localhost:5173/__wake_federation_updates?remote=catalog",
        Some(&first),
    )
    .unwrap();
    let update = update.unwrap();
    assert_eq!(second.generation(), 2);
    assert_eq!(update.action, DevUpdateAction::IsolatedRemount);
    assert_eq!(update.changed_exposes, vec![ExposeKey::new("./Button")]);
    assert_ne!(
        first.manifest.remote_entry.url, second.manifest.remote_entry.url,
        "a new build must never overwrite the old remote-entry URL"
    );
    let old_remote_entry = first.manifest.remote_entry.url.trim_start_matches("./");
    let new_remote_entry = second.manifest.remote_entry.url.trim_start_matches("./");
    let old_bytes = first.route(old_remote_entry).unwrap().bytes.clone();
    let new_bytes = second.route(new_remote_entry).unwrap().bytes.clone();
    let mut retained = FederationSnapshotState::default();
    retained.install(first.clone());
    retained.install(second.clone());
    assert_eq!(retained_route(&retained, old_remote_entry).bytes, old_bytes);
    assert_eq!(retained_route(&retained, new_remote_entry).bytes, new_bytes);

    let host_options = options(ExposeMode::Generic);
    let (host_first, _) = FederationSnapshot::assemble(
        &host_options,
        &output("globalThis.Button = 1;", "a.ts"),
        test_generation_file_system(),
        "/",
        "ws://localhost:5173/__wake_federation_updates?remote=catalog",
        None,
    )
    .unwrap();
    let (_, update) = FederationSnapshot::assemble(
        &host_options,
        &output("globalThis.Button = 2;", "b.ts"),
        test_generation_file_system(),
        "/",
        "ws://localhost:5173/__wake_federation_updates?remote=catalog",
        Some(&host_first),
    )
    .unwrap();
    assert_eq!(update.unwrap().action, DevUpdateAction::FullReload);
}

#[test]
fn declaration_only_change_emits_types_only_without_changed_exposes() {
    let kind = Arc::new(Mutex::new("string".to_owned()));
    let mut options = options(ExposeMode::Generic);
    options.type_emitter = Some(type_emitter(Arc::clone(&kind)));
    let output = output("globalThis.Button = 1;", "button.ts");
    let (first, _) = FederationSnapshot::assemble(
        &options,
        &output,
        test_generation_file_system(),
        "/",
        "ws://localhost:5173/__wake_federation_updates?remote=catalog",
        None,
    )
    .unwrap();
    *kind.lock().unwrap() = "number".to_owned();
    let (second, update) = FederationSnapshot::assemble(
        &options,
        &output,
        test_generation_file_system(),
        "/",
        "ws://localhost:5173/__wake_federation_updates?remote=catalog",
        Some(&first),
    )
    .unwrap();
    let update = update.unwrap();
    assert_eq!(second.generation(), 2);
    assert_eq!(update.action, DevUpdateAction::TypesOnly);
    assert!(update.changed_exposes.is_empty());
    assert!(update.types_hash.is_some());
    assert!(
        second
            .route(&format!(
                "@wake/federation/builds/{}/types.json",
                second.manifest.build_id
            ))
            .is_some()
    );

    let oldest_lazy_path = format!(
        "@wake/federation/builds/{}/button.333.js",
        first.manifest.build_id
    );
    let oldest_lazy_bytes = first.route(&oldest_lazy_path).unwrap().bytes.clone();
    let mut retained = FederationSnapshotState::default();
    let oldest_lease = BTreeSet::from([first.manifest.build_id.clone()]);
    retained.install(first);
    retained
        .replace_leases(&BTreeSet::new(), &oldest_lease)
        .unwrap();
    retained.install(second.clone());
    *kind.lock().unwrap() = "boolean".to_owned();
    let (third, update) = FederationSnapshot::assemble(
        &options,
        &output,
        test_generation_file_system(),
        "/",
        "ws://localhost:5173/__wake_federation_updates?remote=catalog",
        Some(&second),
    )
    .unwrap();
    assert_eq!(update.unwrap().action, DevUpdateAction::TypesOnly);
    assert_eq!(third.generation(), 3);
    retained.install(third.clone());
    let mut latest = third;
    for generation in 4..=32 {
        *kind.lock().unwrap() = format!("\"type-{generation}\"");
        let (next, update) = FederationSnapshot::assemble(
            &options,
            &output,
            test_generation_file_system(),
            "/",
            "ws://localhost:5173/__wake_federation_updates?remote=catalog",
            Some(&latest),
        )
        .unwrap();
        assert_eq!(update.unwrap().action, DevUpdateAction::TypesOnly);
        assert_eq!(next.generation(), generation);
        retained.install(next.clone());
        latest = next;
    }
    assert_eq!(
        retained_route(&retained, &oldest_lazy_path).bytes,
        oldest_lazy_bytes,
        "a leased old runtime must retain lazy chunks across many types-only generations"
    );
    let current_manifest: Manifest =
        serde_json::from_slice(&retained_route(&retained, MANIFEST_PATH).bytes).unwrap();
    assert_eq!(current_manifest.build_id, latest.manifest.build_id);
    retained.release_leases(&oldest_lease);
    assert!(matches!(
        retained.route(&oldest_lazy_path),
        FederationRouteLookup::Gone { .. }
    ));
}

#[test]
fn type_emitter_prepares_and_binds_once_per_development_generation() {
    let prepare_calls = Arc::new(Mutex::new(0_usize));
    let bind_calls = Arc::new(Mutex::new(0_usize));
    let mut options = options(ExposeMode::Generic);
    options.type_emitter = Some(FederationTypeEmitter::new({
        let prepare_calls = Arc::clone(&prepare_calls);
        let bind_calls = Arc::clone(&bind_calls);
        move |_| {
            *prepare_calls.lock().unwrap() += 1;
            let bind_calls = Arc::clone(&bind_calls);
            Ok(FederationTypeGeneration::new(
                b"catalog/Button:string".to_vec(),
                move |build_id| {
                    *bind_calls.lock().unwrap() += 1;
                    Ok(FederationTypeOutput {
                            bundle_json: serde_json::to_vec(&serde_json::json!({
                                "schemaVersion": "wake.federation.types.v1",
                                "name": "catalog",
                                "buildId": build_id.as_str(),
                                "exposes": {"./Button": "catalog/Button"},
                                "modules": {"catalog/Button": "export interface Button { value: string; }"},
                            }))
                            .unwrap(),
                            ambient_declaration: "declare module \"catalog/Button\" {}\n"
                                .to_owned(),
                        })
                },
            ))
        }
    }));

    FederationSnapshot::assemble(
        &options,
        &output("globalThis.Button = 1;", "button.ts"),
        test_generation_file_system(),
        "/",
        "ws://localhost:5173/__wake_federation_updates?remote=catalog",
        None,
    )
    .unwrap();
    assert_eq!(*prepare_calls.lock().unwrap(), 1);
    assert_eq!(*bind_calls.lock().unwrap(), 1);
}
