use super::*;
use std::sync::Mutex;

#[derive(Default)]
struct CountingDeclarationFileSystem {
    reads: Mutex<BTreeMap<PathBuf, usize>>,
}

impl wake_tsdoc::DeclarationFileSystem for CountingDeclarationFileSystem {
    fn canonicalize(&self, path: &Path) -> Result<PathBuf, String> {
        std::fs::canonicalize(path).map_err(|error| error.to_string())
    }

    fn is_file(&self, path: &Path) -> bool {
        path.is_file()
    }

    fn read_to_string(&self, path: &Path) -> Result<String, String> {
        *self
            .reads
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .entry(path.to_path_buf())
            .or_default() += 1;
        std::fs::read_to_string(path).map_err(|error| error.to_string())
    }
}

fn fixture(files: &[(&str, &str)]) -> tempfile::TempDir {
    let directory = tempfile::tempdir().unwrap();
    for (path, contents) in files {
        let path = directory.path().join(path);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, contents).unwrap();
    }
    directory
}

fn exposed(entries: &[(&str, &str)]) -> Vec<(ExposeKey, PathBuf)> {
    entries
        .iter()
        .map(|(key, entry)| (ExposeKey::new(*key), PathBuf::from(entry)))
        .collect()
}

#[test]
fn multiple_exposes_deduplicate_dependencies_and_use_stable_specifiers() {
    let project = fixture(&[
        (
            "src/shared.ts",
            "export interface SharedProps { label: string; }",
        ),
        (
            "src/button.ts",
            "export type { SharedProps } from './shared.js';\nexport interface ButtonProps { disabled: boolean; }",
        ),
        (
            "src/card.ts",
            "export type { SharedProps } from './shared.js';\nexport interface CardProps { raised: boolean; }",
        ),
    ]);
    let prepared = prepare_federation_types(
        project.path(),
        &ContainerName::new("catalog"),
        &exposed(&[("./Button", "src/button.ts"), ("./Card", "src/card.ts")]),
    )
    .unwrap();
    let result = prepared.bind(&BuildId::new("build-a")).unwrap();

    assert!(
        result
            .ambient_declaration
            .contains("declare module \"catalog/Button\"")
    );
    assert!(
        result
            .ambient_declaration
            .contains("from 'wake-federation:catalog@build-a/source/src/shared.ts'")
    );
    assert_eq!(
        result
            .ambient_declaration
            .matches("declare module \"wake-federation:catalog@build-a/source/src/shared.ts\"")
            .count(),
        1
    );
    assert!(!result.ambient_declaration.contains("from './"));

    let json: serde_json::Value = serde_json::from_slice(&result.bundle_json).unwrap();
    assert_eq!(json["modules"].as_object().unwrap().len(), 3);
    assert_eq!(json["schemaVersion"], FEDERATION_TYPE_BUNDLE_SCHEMA_VERSION);
    assert_eq!(json["exposes"]["./Button"], "catalog/Button");
    assert_eq!(json["exposes"]["./Card"], "catalog/Card");
}

#[test]
fn output_is_deterministic_when_expose_order_changes() {
    let project = fixture(&[
        ("src/a.ts", "export interface A { value: string; }"),
        ("src/b.ts", "export interface B { value: number; }"),
    ]);
    let forward = prepare_federation_types(
        project.path(),
        &ContainerName::new("catalog"),
        &exposed(&[("./A", "src/a.ts"), ("./B", "src/b.ts")]),
    )
    .unwrap();
    let reverse = prepare_federation_types(
        project.path(),
        &ContainerName::new("catalog"),
        &exposed(&[("./B", "src/b.ts"), ("./A", "src/a.ts")]),
    )
    .unwrap();
    let build_id = BuildId::new("build-a");
    let forward_output = forward.bind(&build_id).unwrap();
    let reverse_output = reverse.bind(&build_id).unwrap();

    assert_eq!(forward.identity_bytes(), reverse.identity_bytes());
    assert_eq!(forward_output, reverse_output);
}

#[test]
fn multi_expose_generation_reads_shared_sources_once_and_binding_is_pure() {
    let project = fixture(&[
        (
            "src/shared.ts",
            "export interface Shared { value: string; }",
        ),
        (
            "src/a.ts",
            "export type { Shared } from './shared.js'; export interface A { ok: true; }",
        ),
        (
            "src/b.ts",
            "export type { Shared } from './shared.js'; export interface B { ok: true; }",
        ),
    ]);
    let file_system = CountingDeclarationFileSystem::default();
    let prepared = prepare_federation_types_with_file_system(
        project.path(),
        &ContainerName::new("catalog"),
        &exposed(&[("./A", "src/a.ts"), ("./B", "src/b.ts")]),
        &file_system,
    )
    .unwrap();
    let reads_after_prepare = file_system
        .reads
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .clone();

    assert_eq!(reads_after_prepare.len(), 3);
    assert!(reads_after_prepare.values().all(|reads| *reads == 1));
    prepared.bind(&BuildId::new("build-one")).unwrap();
    prepared.bind(&BuildId::new("build-two")).unwrap();
    assert_eq!(
        *file_system
            .reads
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner()),
        reads_after_prepare
    );
}

#[test]
fn generation_overlay_only_declaration_dependency_is_frozen_from_logical_bytes() {
    let project = fixture(&[(
        "src/index.ts",
        "export type { Shared } from '../.wake/generated/shared.js';\n\
             export interface Public { shared: Shared; }",
    )]);
    let root = std::fs::canonicalize(project.path()).unwrap();
    let logical_dependency = root.join(".wake/generated/shared.ts");
    assert!(!logical_dependency.exists());

    let mut generated = wake_common::OwnedFileTreeBuilder::new();
    generated
        .insert(
            wake_common::ProjectedRelativePath::new("generated/shared.ts").unwrap(),
            &b"export interface Shared { overlay: true; }"[..],
        )
        .unwrap();
    let generation: Arc<dyn FileSystem> = Arc::new(
        wake_common::OwnedOverlayFileSystem::try_new(
            Arc::new(wake_common::OsFileSystem),
            root.join(".wake"),
            generated.seal(),
        )
        .unwrap(),
    );
    let file_system = GenerationDeclarationFileSystem::new(generation);

    let prepared = prepare_federation_types_with_file_system(
        &root,
        &ContainerName::new("catalog"),
        &exposed(&[("./Public", "src/index.ts")]),
        &file_system,
    )
    .unwrap();
    let output = prepared.bind(&BuildId::new("build-overlay")).unwrap();
    let bundle = String::from_utf8(output.bundle_json).unwrap();

    assert!(bundle.contains("overlay: true"), "{bundle}");
    assert!(
        bundle.contains("wake-federation:catalog@build-overlay/source/.wake/generated/shared.ts"),
        "{bundle}"
    );
    assert!(!logical_dependency.exists());
}

#[test]
fn prepared_declarations_bind_deterministically_without_a_placeholder() {
    let project = fixture(&[
        (
            "src/shared.ts",
            "export interface Shared { value: string; }",
        ),
        (
            "src/index.ts",
            "export type { Shared } from './shared.js'; export interface Public { ready: boolean; }",
        ),
    ]);
    let container = ContainerName::new("catalog");
    let final_id = BuildId::new("sha384-final-generation");
    let entries = exposed(&[("./Public", "src/index.ts")]);
    let prepared = prepare_federation_types(project.path(), &container, &entries).unwrap();
    let first = prepared.bind(&final_id).unwrap();
    let second = prepared.bind(&final_id).unwrap();

    assert_eq!(first, second);
    assert!(
        !prepared
            .identity_bytes()
            .windows(final_id.as_str().len())
            .any(|window| { window == final_id.as_str().as_bytes() })
    );
}

#[test]
fn binding_changes_only_parser_proven_module_requests() {
    let project = fixture(&[
        (
            "src/shared.ts",
            "export interface Shared { value: string; }",
        ),
        (
            "src/index.ts",
            "export type { Shared } from './shared.js';\n\
                 export interface Public {\n\
                   marker: \"wake-federation:catalog@type-identity-placeholder/source/user-text\";\n\
                 }",
        ),
    ]);
    let container = ContainerName::new("catalog");
    let final_id = BuildId::new("sha384-final-generation");
    let prepared = prepare_federation_types(
        project.path(),
        &container,
        &exposed(&[("./Public", "src/index.ts")]),
    )
    .unwrap();

    let bound = prepared.bind(&final_id).unwrap();
    let bundle = serde_json::from_slice::<DeclarationBundle>(&bound.bundle_json).unwrap();
    let public = &bundle.modules["catalog/Public"];

    assert!(
        public.contains("\"wake-federation:catalog@type-identity-placeholder/source/user-text\"")
    );
    assert!(bundle.modules.values().any(|body| {
        body.contains("from 'wake-federation:catalog@sha384-final-generation/source/src/shared.ts'")
    }));
}

#[test]
fn public_implicit_any_is_rejected_by_the_canonical_emitter() {
    let project = fixture(&[("src/index.ts", "export const unsafe = compute();")]);
    let error = prepare_federation_types(
        project.path(),
        &ContainerName::new("catalog"),
        &exposed(&[("./Unsafe", "src/index.ts")]),
    )
    .unwrap_err();

    assert!(error.to_string().contains("explicit type annotation"));
}

#[test]
fn explicit_public_any_is_also_rejected() {
    let project = fixture(&[("src/index.ts", "export const unsafe: any = undefined;")]);
    let error = prepare_federation_types(
        project.path(),
        &ContainerName::new("catalog"),
        &exposed(&[("./Unsafe", "src/index.ts")]),
    )
    .unwrap_err();

    assert!(error.to_string().contains("cannot contain the `any` type"));
}
