use super::*;
use std::cell::Cell;
use wake_federation_contract::{
    Asset, AssetKind, ExposeKey, ExposeMode, ExposedModule, ShadowMode, TypeArtifact,
    TypeArtifactFormat,
};

struct Fixture {
    root: tempfile::TempDir,
    config: FederationConfig,
    responses: BTreeMap<String, ResourceResponse>,
}

impl Fixture {
    fn new(remotes: &[&str]) -> Self {
        let root = tempfile::tempdir().unwrap();
        let mut config = FederationConfig {
            enabled: true,
            name: ContainerName::from("shell"),
            ..FederationConfig::default()
        };
        let mut responses = BTreeMap::new();
        for remote_name in remotes {
            let manifest_url = format!("https://{remote_name}.test/releases/manifest.json");
            let types_url = format!("https://{remote_name}.test/releases/types.json");
            let (manifest, bundle) = manifest_and_bundle(remote_name, "build-a");
            responses.insert(types_url, json_response(bundle));
            responses.insert(
                manifest_url.clone(),
                json_response(serde_json::to_vec(&manifest).unwrap()),
            );
            config.remotes.insert(
                ContainerName::from(*remote_name),
                RemoteConfig {
                    manifest_url,
                    allowed_origins: Vec::new(),
                    dev_follow: true,
                },
            );
        }
        Self {
            root,
            config,
            responses,
        }
    }

    fn fetcher<'a>(&'a self, fetches: &'a Cell<usize>) -> impl ResourceFetcher + 'a {
        move |url: String, _maximum_bytes: usize| {
            fetches.set(fetches.get() + 1);
            self.responses.get(&url).cloned().ok_or_else(|| {
                federation_error(ErrorCode::Network, format!("missing fixture URL `{url}`"))
            })
        }
    }
}

impl<F> ResourceFetcher for F
where
    F: Fn(String, usize) -> Result<ResourceResponse, WakeError>,
{
    fn fetch(&self, url: String, maximum_bytes: usize) -> Result<ResourceResponse, WakeError> {
        self(url, maximum_bytes)
    }
}

fn manifest_and_bundle(name: &str, build_id: &str) -> (Manifest, Vec<u8>) {
    let mut modules = BTreeMap::new();
    modules.insert(
            format!("{name}/Button"),
            "export interface ButtonProps { label: string; }\nexport const Button: (props: ButtonProps) => unknown;\n"
                .to_owned(),
        );
    let bundle = DeclarationBundle {
        schema_version: FEDERATION_TYPE_BUNDLE_SCHEMA_VERSION.to_owned(),
        name: name.to_owned(),
        build_id: build_id.to_owned(),
        exposes: BTreeMap::from([("./Button".to_owned(), format!("{name}/Button"))]),
        modules,
    };
    let mut bundle = serde_json::to_vec_pretty(&bundle).unwrap();
    bundle.push(b'\n');
    let (content_hash, integrity) = sha384_digests(&bundle);
    let mut manifest = Manifest::new(
        ContainerName::from(name),
        BuildId::from(build_id),
        "chrome120",
        Asset::new(
            AssetKind::JavaScript,
            "./remoteEntry.mjs",
            "remote-hash",
            format!("sha384-{}", "A".repeat(64)),
            "text/javascript",
            10,
        ),
    );
    manifest.exposes.insert(
        ExposeKey::from("./Button"),
        ExposedModule {
            mode: ExposeMode::Generic,
            scope: "default".to_owned(),
            shadow: ShadowMode::None,
            entry: Asset::new(
                AssetKind::JavaScript,
                "./button.mjs",
                "button-hash",
                format!("sha384-{}", "B".repeat(64)),
                "text/javascript",
                10,
            ),
            ..ExposedModule::default()
        },
    );
    manifest.types = Some(TypeArtifact {
        build_id: BuildId::from(build_id),
        url: "./types.json".to_owned(),
        content_hash,
        integrity,
        size: bundle.len() as u64,
        format: TypeArtifactFormat::DeclarationBundle,
    });
    (manifest, bundle)
}

fn json_response(body: Vec<u8>) -> ResourceResponse {
    ResourceResponse {
        status: 200,
        content_type: Some("application/json; charset=utf-8".to_owned()),
        content_length: Some(body.len() as u64),
        body,
    }
}

fn replace_manifest(fixture: &mut Fixture, remote: &str, manifest: &Manifest) {
    let url = fixture.config.remotes[&ContainerName::from(remote)]
        .manifest_url
        .clone();
    fixture
        .responses
        .insert(url, json_response(serde_json::to_vec(manifest).unwrap()));
}

fn replace_public_declaration_body(fixture: &mut Fixture, remote: &str, body: &str) {
    let types_url = format!("https://{remote}.test/releases/types.json");
    let mut bundle =
        serde_json::from_slice::<DeclarationBundle>(&fixture.responses[&types_url].body).unwrap();
    bundle
        .modules
        .insert(format!("{remote}/Button"), body.to_owned());
    let mut bytes = serde_json::to_vec_pretty(&bundle).unwrap();
    bytes.push(b'\n');
    let (content_hash, integrity) = sha384_digests(&bytes);
    let manifest_url = fixture.config.remotes[&ContainerName::from(remote)]
        .manifest_url
        .clone();
    let mut manifest =
        serde_json::from_slice::<Manifest>(&fixture.responses[&manifest_url].body).unwrap();
    let types = manifest.types.as_mut().unwrap();
    types.content_hash = content_hash;
    types.integrity = integrity;
    types.size = bytes.len() as u64;
    replace_manifest(fixture, remote, &manifest);
    fixture.responses.insert(types_url, json_response(bytes));
}

fn lock_for_fixture(fixture: &Fixture, remote: &str) -> FederationLock {
    let name = ContainerName::from(remote);
    let manifest_url = fixture.config.remotes[&name].manifest_url.clone();
    let manifest_response = &fixture.responses[&manifest_url];
    let manifest = serde_json::from_slice::<Manifest>(&manifest_response.body).unwrap();
    let types = manifest.types.as_ref().unwrap();
    let mut lock = FederationLock::new();
    lock.remotes.insert(
        name,
        RemoteRef {
            manifest_url,
            build_id: manifest.build_id.clone(),
            manifest_integrity: sha384_digests(&manifest_response.body).1,
            has_exposes: true,
            types_integrity: Some(types.integrity.clone()),
            allowed_assets: BTreeMap::from([(
                format!("https://{remote}.test/releases/remoteEntry.mjs"),
                manifest.remote_entry.integrity.clone(),
            )]),
        },
    );
    lock
}

#[test]
fn synchronizes_build_scoped_declarations_and_a_sorted_stable_index() {
    let fixture = Fixture::new(&["zeta", "catalog"]);
    let fetches = Cell::new(0);
    let fetcher = fixture.fetcher(&fetches);
    let first = sync_federation_types_with(fixture.root.path(), &fixture.config, &fetcher).unwrap();
    assert_eq!(fetches.get(), 4);
    assert_eq!(
        first
            .remotes
            .iter()
            .map(|remote| remote.remote.as_str())
            .collect::<Vec<_>>(),
        ["catalog", "zeta"]
    );
    let index = std::fs::read_to_string(&first.index_file).unwrap();
    assert_eq!(
        index,
        "// Generated by Wake Federation; do not edit.\n\
/// <reference path=\"./catalog/build-a/index.d.ts\" />\n\
/// <reference path=\"./zeta/build-a/index.d.ts\" />\n"
    );
    let catalog = std::fs::read_to_string(&first.remotes[0].declaration_file).unwrap();
    assert!(catalog.contains("declare module \"catalog/Button\""));
    wake_tsdoc::validate_declaration_body(Path::new("catalog.d.ts"), &catalog).unwrap();

    let index_bytes = std::fs::read(&first.index_file).unwrap();
    let second =
        sync_federation_types_with(fixture.root.path(), &fixture.config, &fetcher).unwrap();
    assert_eq!(
        fetches.get(),
        8,
        "idempotent sync still refreshes remote control data"
    );
    assert_eq!(first, second);
    assert_eq!(std::fs::read(&second.index_file).unwrap(), index_bytes);
}

#[test]
fn shared_only_remotes_publish_no_editor_types() {
    let mut fixture = Fixture::new(&["catalog"]);
    let (mut manifest, _) = manifest_and_bundle("catalog", "build-a");
    manifest.exposes.clear();
    manifest.types = None;
    replace_manifest(&mut fixture, "catalog", &manifest);
    let fetches = Cell::new(0);

    let synchronized = sync_federation_types_with(
        fixture.root.path(),
        &fixture.config,
        &fixture.fetcher(&fetches),
    )
    .unwrap();

    assert_eq!(
        fetches.get(),
        1,
        "shared-only remotes fetch only their Manifest"
    );
    assert!(synchronized.remotes.is_empty());
    assert_eq!(
        std::fs::read_to_string(synchronized.index_file).unwrap(),
        "// Generated by Wake Federation; do not edit.\n"
    );
}

#[test]
fn pinned_manifest_expose_presence_must_match_the_lock() {
    let mut fixture = Fixture::new(&["catalog"]);
    fixture
        .config
        .remotes
        .get_mut(&ContainerName::from("catalog"))
        .unwrap()
        .dev_follow = false;
    let mut lock = lock_for_fixture(&fixture, "catalog");
    lock.remotes
        .get_mut(&ContainerName::from("catalog"))
        .unwrap()
        .has_exposes = false;

    let error = sync_federation_types_with_constraints(
        fixture.root.path(),
        &fixture.config,
        Some(&lock),
        &fixture.fetcher(&Cell::new(0)),
    )
    .unwrap_err();
    assert_eq!(error.code, "FED_LOCK_MISMATCH");
}

#[test]
fn revision_probe_fetches_only_followed_manifests_and_never_type_bundles() {
    let mut fixture = Fixture::new(&["catalog", "pinned"]);
    fixture
        .config
        .remotes
        .get_mut(&ContainerName::from("pinned"))
        .unwrap()
        .dev_follow = false;
    let fetches = Cell::new(0);

    let revisions =
        probe_followed_federation_type_revisions_with(&fixture.config, &fixture.fetcher(&fetches))
            .unwrap();

    assert_eq!(fetches.get(), 1, "only the followed manifest is fetched");
    assert_eq!(
        revisions
            .keys()
            .map(ContainerName::as_str)
            .collect::<Vec<_>>(),
        ["catalog"]
    );
    assert_eq!(
        revisions[&ContainerName::from("catalog")].build_id.as_str(),
        "build-a"
    );
    assert_eq!(
        revisions[&ContainerName::from("catalog")].types_hash,
        manifest_and_bundle("catalog", "build-a")
            .0
            .types
            .unwrap()
            .content_hash
    );
}

#[test]
fn development_pinned_types_require_and_match_the_reviewed_lock() {
    let mut fixture = Fixture::new(&["catalog"]);
    fixture
        .config
        .remotes
        .get_mut(&ContainerName::from("catalog"))
        .unwrap()
        .dev_follow = false;
    let fetches = Cell::new(0);
    let error = sync_federation_types_with_constraints(
        fixture.root.path(),
        &fixture.config,
        None,
        &fixture.fetcher(&fetches),
    )
    .unwrap_err();
    assert_eq!(error.code, "FED_LOCK_REQUIRED");
    assert_eq!(fetches.get(), 0, "a missing lock fails before network I/O");

    let lock = lock_for_fixture(&fixture, "catalog");
    let synchronized = sync_federation_types_with_constraints(
        fixture.root.path(),
        &fixture.config,
        Some(&lock),
        &fixture.fetcher(&fetches),
    )
    .unwrap();
    let old_index = std::fs::read(&synchronized.index_file).unwrap();

    let manifest_url = fixture.config.remotes[&ContainerName::from("catalog")]
        .manifest_url
        .clone();
    let mut tampered = fixture.responses[&manifest_url].body.clone();
    tampered.push(b' ');
    fixture
        .responses
        .insert(manifest_url, json_response(tampered));
    let error = sync_federation_types_with_constraints(
        fixture.root.path(),
        &fixture.config,
        Some(&lock),
        &fixture.fetcher(&fetches),
    )
    .unwrap_err();
    assert_eq!(error.code, ErrorCode::ManifestIntegrity.as_str());
    assert_eq!(std::fs::read(&synchronized.index_file).unwrap(), old_index);
}

#[test]
fn development_pinned_manifest_build_and_type_integrity_match_lock() {
    let mut fixture = Fixture::new(&["catalog"]);
    fixture
        .config
        .remotes
        .get_mut(&ContainerName::from("catalog"))
        .unwrap()
        .dev_follow = false;
    let mut lock = lock_for_fixture(&fixture, "catalog");
    let (manifest, _) = manifest_and_bundle("catalog", "build-b");
    replace_manifest(&mut fixture, "catalog", &manifest);
    let manifest_url = fixture.config.remotes[&ContainerName::from("catalog")]
        .manifest_url
        .clone();
    lock.remotes
        .get_mut(&ContainerName::from("catalog"))
        .unwrap()
        .manifest_integrity = sha384_digests(&fixture.responses[&manifest_url].body).1;

    let error = sync_federation_types_with_constraints(
        fixture.root.path(),
        &fixture.config,
        Some(&lock),
        &fixture.fetcher(&Cell::new(0)),
    )
    .unwrap_err();
    assert_eq!(error.code, "FED_LOCK_MISMATCH");

    let (manifest, _) = manifest_and_bundle("catalog", "build-a");
    replace_manifest(&mut fixture, "catalog", &manifest);
    let locked = lock
        .remotes
        .get_mut(&ContainerName::from("catalog"))
        .unwrap();
    locked.manifest_integrity = sha384_digests(&fixture.responses[&manifest_url].body).1;
    locked.types_integrity = Some(format!("sha384-{}", "Z".repeat(64)));
    let error = sync_federation_types_with_constraints(
        fixture.root.path(),
        &fixture.config,
        Some(&lock),
        &fixture.fetcher(&Cell::new(0)),
    )
    .unwrap_err();
    assert_eq!(error.code, ErrorCode::TypeBuildMismatch.as_str());
}

#[test]
fn rejects_integrity_mime_size_and_denied_origin_without_updating_the_index() {
    let mut fixture = Fixture::new(&["catalog"]);
    let index = fixture.root.path().join(TYPES_ROOT).join("index.d.ts");
    atomic_write(&index, b"previous-index\n").unwrap();

    let types_url = "https://catalog.test/releases/types.json";
    fixture
        .responses
        .get_mut(types_url)
        .unwrap()
        .body
        .push(b' ');
    let error = sync_federation_types_with(
        fixture.root.path(),
        &fixture.config,
        &fixture.fetcher(&Cell::new(0)),
    )
    .unwrap_err();
    assert_eq!(error.code, ErrorCode::AssetSize.as_str());
    assert_eq!(std::fs::read(&index).unwrap(), b"previous-index\n");

    let (_, valid_bundle) = manifest_and_bundle("catalog", "build-a");
    let mut tampered_bundle = valid_bundle.clone();
    *tampered_bundle.last_mut().unwrap() = b' ';
    fixture
        .responses
        .insert(types_url.to_owned(), json_response(tampered_bundle));
    let error = sync_federation_types_with(
        fixture.root.path(),
        &fixture.config,
        &fixture.fetcher(&Cell::new(0)),
    )
    .unwrap_err();
    assert_eq!(error.code, ErrorCode::AssetIntegrity.as_str());

    fixture
        .responses
        .insert(types_url.to_owned(), json_response(valid_bundle.clone()));
    fixture.responses.get_mut(types_url).unwrap().content_type = Some("text/plain".to_owned());
    let error = sync_federation_types_with(
        fixture.root.path(),
        &fixture.config,
        &fixture.fetcher(&Cell::new(0)),
    )
    .unwrap_err();
    assert_eq!(error.code, ErrorCode::AssetMime.as_str());

    let (mut manifest, valid_bundle) = manifest_and_bundle("catalog", "build-a");
    manifest.types.as_mut().unwrap().url = "https://cdn.test/types.json".to_owned();
    replace_manifest(&mut fixture, "catalog", &manifest);
    fixture.responses.insert(
        "https://cdn.test/types.json".to_owned(),
        json_response(valid_bundle),
    );
    let error = sync_federation_types_with(
        fixture.root.path(),
        &fixture.config,
        &fixture.fetcher(&Cell::new(0)),
    )
    .unwrap_err();
    assert_eq!(error.code, ErrorCode::OriginDenied.as_str());
    assert_eq!(std::fs::read(&index).unwrap(), b"previous-index\n");
}

#[test]
fn a_later_remote_failure_does_not_publish_earlier_remote_types() {
    let mut fixture = Fixture::new(&["catalog", "zeta"]);
    fixture
        .responses
        .get_mut("https://zeta.test/releases/types.json")
        .unwrap()
        .content_type = Some("text/plain".to_owned());

    let error = sync_federation_types_with(
        fixture.root.path(),
        &fixture.config,
        &fixture.fetcher(&Cell::new(0)),
    )
    .unwrap_err();
    assert_eq!(error.code, ErrorCode::AssetMime.as_str());
    assert!(
        !fixture
            .root
            .path()
            .join(TYPES_ROOT)
            .join("catalog/build-a/index.d.ts")
            .exists()
    );
    assert!(
        !fixture
            .root
            .path()
            .join(TYPES_ROOT)
            .join("index.d.ts")
            .exists()
    );
}

#[test]
fn rejects_wrong_identity_missing_exposes_and_public_any() {
    for mutation in ["identity", "exposes", "any"] {
        let mut fixture = Fixture::new(&["catalog"]);
        let types_url = "https://catalog.test/releases/types.json";
        let mut bundle =
            serde_json::from_slice::<DeclarationBundle>(&fixture.responses[types_url].body)
                .unwrap();
        match mutation {
            "identity" => bundle.build_id = "build-b".to_owned(),
            "exposes" => bundle.exposes.clear(),
            "any" => {
                bundle.modules.insert(
                    "catalog/Button".to_owned(),
                    "export const Button: any;\n".to_owned(),
                );
            }
            _ => unreachable!(),
        }
        let mut body = serde_json::to_vec_pretty(&bundle).unwrap();
        body.push(b'\n');
        let (content_hash, integrity) = sha384_digests(&body);
        let (mut manifest, _) = manifest_and_bundle("catalog", "build-a");
        let types = manifest.types.as_mut().unwrap();
        types.content_hash = content_hash;
        types.integrity = integrity;
        types.size = body.len() as u64;
        replace_manifest(&mut fixture, "catalog", &manifest);
        fixture
            .responses
            .insert(types_url.to_owned(), json_response(body));

        let result = sync_federation_types_with(
            fixture.root.path(),
            &fixture.config,
            &fixture.fetcher(&Cell::new(0)),
        );
        assert!(result.is_err(), "{mutation} declaration was accepted");
        let error = result.unwrap_err();
        assert_eq!(
            error.code,
            ErrorCode::TypeBuildMismatch.as_str(),
            "{mutation}"
        );
        assert!(
            !fixture
                .root
                .path()
                .join(TYPES_ROOT)
                .join("index.d.ts")
                .exists()
        );
    }
}

#[test]
fn parser_owned_remote_validation_rejects_executable_or_invalid_bodies() {
    for (name, body) in [
        ("initializer", "export const value: string = run();\n"),
        ("function-body", "export function load(): void { run(); }\n"),
        ("invalid-syntax", "export interface Broken {\n"),
        (
            "balanced-interface-initializer",
            "export interface Broken { value: string = run(); }\n",
        ),
        (
            "balanced-type-method-body",
            "export type Broken = { load(): void { run(); } };\n",
        ),
        (
            "missing-generic-parameter",
            "export type Broken<,> = string;\n",
        ),
        (
            "const-type-alias-parameter",
            "export type Broken<const T> = T;\n",
        ),
        (
            "optional-index-signature",
            "export type Broken = { [key: string]?: boolean };\n",
        ),
        (
            "function-parameter-property",
            "export type Broken = (public value: string) => void;\n",
        ),
        (
            "invalid-readonly-mapped-modifier",
            "export type Broken = { -readonly value: string };\n",
        ),
        ("redundant-declare", "export declare const value: string;\n"),
    ] {
        let mut fixture = Fixture::new(&["catalog"]);
        let index = fixture.root.path().join(TYPES_ROOT).join("index.d.ts");
        atomic_write(&index, b"last-good-index\n").unwrap();
        replace_public_declaration_body(&mut fixture, "catalog", body);

        let result = sync_federation_types_with(
            fixture.root.path(),
            &fixture.config,
            &fixture.fetcher(&Cell::new(0)),
        );
        assert!(result.is_err(), "{name} declaration was accepted");
        let error = result.unwrap_err();

        assert_eq!(error.code, ErrorCode::ManifestSchema.as_str(), "{name}");
        assert_eq!(std::fs::read(&index).unwrap(), b"last-good-index\n");
    }
}

#[test]
fn contextual_any_policy_uses_parser_type_facts() {
    let mut allowed = Fixture::new(&["catalog"]);
    replace_public_declaration_body(
        &mut allowed,
        "catalog",
        "export interface Named { any?: string; marker: 'any'; }\n",
    );
    sync_federation_types_with(
        allowed.root.path(),
        &allowed.config,
        &allowed.fetcher(&Cell::new(0)),
    )
    .unwrap();

    let mut rejected = Fixture::new(&["catalog"]);
    replace_public_declaration_body(&mut rejected, "catalog", "export type Unsafe = `${any}`;\n");
    let error = sync_federation_types_with(
        rejected.root.path(),
        &rejected.config,
        &rejected.fetcher(&Cell::new(0)),
    )
    .unwrap_err();
    assert_eq!(error.code, ErrorCode::TypeBuildMismatch.as_str());

    let mut implicit = Fixture::new(&["catalog"]);
    replace_public_declaration_body(
        &mut implicit,
        "catalog",
        "export interface Unsafe { value; method(input); (input); new (input); } export function load(input);\n",
    );
    let error = sync_federation_types_with(
        implicit.root.path(),
        &implicit.config,
        &implicit.fetcher(&Cell::new(0)),
    )
    .unwrap_err();
    assert_eq!(error.code, ErrorCode::TypeBuildMismatch.as_str());
    assert!(error.message.contains("forbidden public `any`"));
}

#[test]
fn rejects_modules_outside_the_remote_build_namespace() {
    let mut fixture = Fixture::new(&["catalog"]);
    let types_url = "https://catalog.test/releases/types.json";
    let mut bundle =
        serde_json::from_slice::<DeclarationBundle>(&fixture.responses[types_url].body).unwrap();
    bundle.modules.insert(
        "foreign/Injected".to_owned(),
        "export interface Injected { value: string; }\n".to_owned(),
    );
    let mut body = serde_json::to_vec_pretty(&bundle).unwrap();
    body.push(b'\n');
    let (content_hash, integrity) = sha384_digests(&body);
    let (mut manifest, _) = manifest_and_bundle("catalog", "build-a");
    let types = manifest.types.as_mut().unwrap();
    types.content_hash = content_hash;
    types.integrity = integrity;
    types.size = body.len() as u64;
    replace_manifest(&mut fixture, "catalog", &manifest);
    fixture
        .responses
        .insert(types_url.to_owned(), json_response(body));

    let error = sync_federation_types_with(
        fixture.root.path(),
        &fixture.config,
        &fixture.fetcher(&Cell::new(0)),
    )
    .unwrap_err();

    assert_eq!(error.code, ErrorCode::ManifestSchema.as_str());
    assert!(error.message.contains("build-owned module namespace"));
}

#[test]
fn rejects_incompatible_manifest_identity_and_missing_type_artifacts() {
    for (mutation, expected_code) in [
        ("abi", ErrorCode::RuntimeAbi),
        ("name", ErrorCode::ManifestSchema),
        ("missing-types", ErrorCode::TypeBuildMismatch),
        ("unsafe-build-id", ErrorCode::ManifestSchema),
    ] {
        let mut fixture = Fixture::new(&["catalog"]);
        let (mut manifest, _) = manifest_and_bundle("catalog", "build-a");
        match mutation {
            "abi" => manifest.runtime_abi = "wake.federation.v2".to_owned(),
            "name" => manifest.name = ContainerName::from("checkout"),
            "missing-types" => manifest.types = None,
            "unsafe-build-id" => {
                manifest.build_id = BuildId::from("../escape");
                manifest.types.as_mut().unwrap().build_id = BuildId::from("../escape");
            }
            _ => unreachable!(),
        }
        replace_manifest(&mut fixture, "catalog", &manifest);

        let error = sync_federation_types_with(
            fixture.root.path(),
            &fixture.config,
            &fixture.fetcher(&Cell::new(0)),
        )
        .unwrap_err();
        assert_eq!(error.code, expected_code.as_str(), "{mutation}");
    }
}

#[test]
fn build_scoped_declarations_are_immutable_and_http_dev_origins_are_supported() {
    let mut fixture = Fixture::new(&["catalog"]);
    let old_manifest_url = fixture.config.remotes[&ContainerName::from("catalog")]
        .manifest_url
        .clone();
    let manifest_response = fixture.responses.remove(&old_manifest_url).unwrap();
    let old_types_url = "https://catalog.test/releases/types.json";
    let types_response = fixture.responses.remove(old_types_url).unwrap();
    let manifest_url = "http://localhost:4173/releases/manifest.json".to_owned();
    let types_url = "http://localhost:4173/releases/types.json".to_owned();
    fixture
        .config
        .remotes
        .get_mut(&ContainerName::from("catalog"))
        .unwrap()
        .manifest_url = manifest_url.clone();
    fixture.responses.insert(manifest_url, manifest_response);
    fixture.responses.insert(types_url, types_response);

    let fetches = Cell::new(0);
    sync_federation_types_with(
        fixture.root.path(),
        &fixture.config,
        &fixture.fetcher(&fetches),
    )
    .unwrap();
    let declaration = fixture
        .root
        .path()
        .join(TYPES_ROOT)
        .join("catalog/build-a/index.d.ts");
    std::fs::write(&declaration, "different bytes").unwrap();
    let error = sync_federation_types_with(
        fixture.root.path(),
        &fixture.config,
        &fixture.fetcher(&fetches),
    )
    .unwrap_err();
    assert_eq!(error.code, ErrorCode::TypeBuildMismatch.as_str());
}
