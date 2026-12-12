use super::*;

#[test]
fn build_context_rescan_recovers_a_sticky_configuration_error() {
    let fixture = Fixture::new("build-context-rescan-recovery");
    let context = BuildContext::create(BuildOptions {
        project: fixture.project(),
        write: false,
        ..BuildOptions::default()
    })
    .unwrap();
    assert!(
        context
            .rebuild_watch(WatchInvalidation::Rescan, CancellationToken::default())
            .unwrap()
            .success
    );

    let config = fixture.0.join(wake_config::CONFIG_FILE);
    fixture.write(wake_config::CONFIG_FILE, "[html\n");
    assert!(
        context
            .rebuild_watch(
                WatchInvalidation::Paths(vec![config.clone()]),
                CancellationToken::default(),
            )
            .is_err()
    );
    fixture.write(
        wake_config::CONFIG_FILE,
        "[html]\nentry = \"src/index.js\"\n",
    );
    assert!(
        context
            .rebuild_watch(
                WatchInvalidation::Paths(vec![fixture.0.join("src/index.js")]),
                CancellationToken::default(),
            )
            .is_err(),
        "ordinary source events must not erase a sticky control failure"
    );
    assert!(
        context
            .rebuild_watch(WatchInvalidation::Rescan, CancellationToken::default())
            .unwrap()
            .success
    );
    context.close();
}

#[test]
fn build_context_watch_revision_widens_before_a_failed_candidate_can_recover() {
    let fixture = Fixture::new("build-context-watch-widening");
    let context = BuildContext::create(BuildOptions {
        project: fixture.project(),
        write: false,
        ..BuildOptions::default()
    })
    .unwrap();
    context
        .rebuild_watch(WatchInvalidation::Rescan, CancellationToken::default())
        .unwrap();
    let initial = context.watch_plan();
    fixture.write(
        wake_config::CONFIG_FILE,
        "[html]\nentry = \"src/index.js\"\n\n[alias]\nmissing = \"packages/missing.js\"\n",
    );
    fixture.write(
        "src/index.js",
        "import { value } from \"missing\"; export { value };\n",
    );

    assert!(
        context
            .rebuild_watch(
                WatchInvalidation::Paths(vec![fixture.0.join(wake_config::CONFIG_FILE)]),
                CancellationToken::default(),
            )
            .is_err()
    );
    let widened = context.watch_plan();
    let missing = fixture.0.join("packages/missing.js");
    assert!(widened.revision > initial.revision);
    assert!(
        widened
            .interests
            .iter()
            .any(|interest| interest.matches_event(&missing, true))
    );

    fixture.write("packages/missing.js", "export const value = 7;\n");
    assert!(
        context
            .rebuild_watch(
                WatchInvalidation::Paths(vec![missing]),
                CancellationToken::default(),
            )
            .unwrap()
            .success
    );
    context.close();
}

#[test]
fn build_context_revision_capability_fences_materialization() {
    let fixture = Fixture::new("build-context-revision-capability");
    fixture.write("packages/external.js", "export const external = true;\n");
    let context = BuildContext::create(BuildOptions {
        project: fixture.project(),
        write: false,
        ..BuildOptions::default()
    })
    .unwrap();
    let initial = context.watch_plan();
    let initial_generations = generation_seal_count(&fixture.0);
    fixture.write("src/index.js", "export const temporarilyBroken = ;\n");
    for invalidation in [
        WatchInvalidation::Paths(vec![fixture.0.join("src/index.js")]),
        WatchInvalidation::Rescan,
    ] {
        assert_eq!(
            context
                .rebuild_watch_at(
                    invalidation,
                    WatchPlanRevision(initial.revision.0 + 1),
                    CancellationToken::default(),
                )
                .unwrap_err()
                .code,
            "WAKE_WATCH_COVERAGE_PENDING"
        );
    }
    assert_eq!(generation_seal_count(&fixture.0), initial_generations);
    fixture.write("src/index.js", "export const value = 42;\n");
    fixture.write(
        wake_config::CONFIG_FILE,
        "[html]\nentry = \"src/index.js\"\n[alias]\nexternal = \"packages/external.js\"\n",
    );

    let error = context
        .rebuild_watch_at(
            WatchInvalidation::Paths(vec![fixture.0.join(wake_config::CONFIG_FILE)]),
            initial.revision,
            CancellationToken::default(),
        )
        .unwrap_err();
    assert_eq!(error.code, "WAKE_WATCH_COVERAGE_PENDING");
    assert_eq!(generation_seal_count(&fixture.0), initial_generations);
    let widened = context.watch_plan();
    assert!(widened.revision > initial.revision);

    for stale in [initial.revision, WatchPlanRevision(widened.revision.0 + 1)] {
        assert_eq!(
            context
                .rebuild_watch_at(
                    WatchInvalidation::Rescan,
                    stale,
                    CancellationToken::default(),
                )
                .unwrap_err()
                .code,
            "WAKE_WATCH_COVERAGE_PENDING"
        );
        assert_eq!(generation_seal_count(&fixture.0), initial_generations);
    }

    assert!(
        context
            .rebuild_watch_at(
                WatchInvalidation::Rescan,
                widened.revision,
                CancellationToken::default(),
            )
            .unwrap()
            .success
    );
    assert!(generation_seal_count(&fixture.0) > initial_generations);
    assert!(!fixture.0.join(".wake").exists());
    context.close();
}

#[test]
fn build_context_rescan_rematerializes_component_scan_inputs() {
    let fixture = Fixture::new("build-context-component-scan-rescan");
    fixture.write("pages/a.ts", "export const page = 'before';\n");
    fixture.write(
        wake_config::CONFIG_FILE,
        r#"[html]
entry = "src/index.js"

[[component_scan]]
namespace = "pages"
cwd = "pages"
generate_source = true
"#,
    );
    let context = BuildContext::create(BuildOptions {
        project: fixture.project(),
        write: false,
        ..BuildOptions::default()
    })
    .unwrap();
    let plan = context.watch_plan();
    let before = generation_seal_count(&fixture.0);
    fixture.write("pages/a.ts", "export const page = 'after';\n");

    assert!(
        context
            .rebuild_watch_at(
                WatchInvalidation::Rescan,
                plan.revision,
                CancellationToken::default(),
            )
            .unwrap()
            .success
    );
    assert!(generation_seal_count(&fixture.0) > before);
    assert!(!fixture.0.join(".wake").exists());
    context.close();
}

#[test]
fn build_context_same_snapshot_rescan_reuses_accepted_generation() {
    let fixture = Fixture::new("build-context-same-snapshot");
    let context = BuildContext::create(BuildOptions {
        project: fixture.project(),
        write: false,
        ..BuildOptions::default()
    })
    .unwrap();
    let plan = context.watch_plan();
    let before = generation_seal_count(&fixture.0);

    assert!(
        context
            .rebuild_watch_at(
                WatchInvalidation::Rescan,
                plan.revision,
                CancellationToken::default(),
            )
            .unwrap()
            .success
    );
    assert_eq!(generation_seal_count(&fixture.0), before);
    context.close();
}

#[test]
fn build_context_control_fingerprint_change_replaces_the_session() {
    let fixture = Fixture::new("build-context-control-fingerprint");
    let context = BuildContext::create(BuildOptions {
        project: fixture.project(),
        write: false,
        ..BuildOptions::default()
    })
    .unwrap();
    let plan = context.watch_plan();
    let before = generation_seal_count(&fixture.0);
    let browsers = fixture.0.join(".browserslistrc");
    fixture.write(".browserslistrc", "chrome 120\n");

    assert!(
        context
            .rebuild_watch_at(
                WatchInvalidation::Paths(vec![browsers]),
                plan.revision,
                CancellationToken::default(),
            )
            .unwrap()
            .success
    );
    assert!(generation_seal_count(&fixture.0) > before);
    assert!(!fixture.0.join(".wake").exists());
    context.close();
}

#[test]
fn build_context_federation_lock_blocks_only_real_content_drift_and_recovers() {
    let fixture = Fixture::new("build-context-federation-lock-content");
    fixture.write("wake-federation.lock", "accepted");
    let context = BuildContext::create(BuildOptions {
        project: fixture.project(),
        write: false,
        ..BuildOptions::default()
    })
    .unwrap();
    let lock = fixture.0.join("wake-federation.lock");

    fixture.write("wake-federation.lock", "accepted");
    assert!(
        context
            .rebuild_watch(
                WatchInvalidation::Paths(vec![lock.clone()]),
                CancellationToken::default(),
            )
            .unwrap()
            .success
    );

    fixture.write("wake-federation.lock", "changed");
    assert_eq!(
        context
            .rebuild_watch(
                WatchInvalidation::Paths(vec![lock.clone()]),
                CancellationToken::default(),
            )
            .unwrap_err()
            .code,
        "WAKE_DEV_RESTART_REQUIRED"
    );

    fixture.write("wake-federation.lock", "accepted");
    assert!(
        context
            .rebuild_watch(
                WatchInvalidation::Paths(vec![lock]),
                CancellationToken::default(),
            )
            .unwrap()
            .success
    );
    context.close();
}

#[test]
fn build_context_failed_candidate_reuses_its_materialized_generation() {
    let fixture = Fixture::new("build-context-candidate-retry");
    fixture.write("packages/external.js", "export const external = true;\n");
    let context = BuildContext::create(BuildOptions {
        project: fixture.project(),
        write: false,
        ..BuildOptions::default()
    })
    .unwrap();
    let initial_seals = generation_seal_count(&fixture.0);
    let initial = context.watch_plan();
    fixture.write(
        wake_config::CONFIG_FILE,
        "[html]\nentry = \"src/index.js\"\n[alias]\nexternal = \"packages/external.js\"\n",
    );
    fixture.write("src/index.js", "export const broken = ;\n");
    assert_eq!(
        context
            .rebuild_watch_at(
                WatchInvalidation::Paths(vec![fixture.0.join(wake_config::CONFIG_FILE)]),
                initial.revision,
                CancellationToken::default(),
            )
            .unwrap_err()
            .code,
        "WAKE_WATCH_COVERAGE_PENDING"
    );
    let widened = context.watch_plan();
    assert!(
        context
            .rebuild_watch_at(
                WatchInvalidation::Rescan,
                widened.revision,
                CancellationToken::default(),
            )
            .is_err()
    );
    let failed_generation = generation_seal_count(&fixture.0);
    assert_eq!(failed_generation, initial_seals + 1);

    let source = fixture.0.join("src/index.js");
    fixture.write("src/index.js", "export const fixed = true;\n");
    assert!(
        context
            .rebuild_watch_at(
                WatchInvalidation::Paths(vec![source]),
                widened.revision,
                CancellationToken::default(),
            )
            .unwrap()
            .success
    );
    assert_eq!(generation_seal_count(&fixture.0), failed_generation);
    assert!(!fixture.0.join(".wake").exists());
    context.close();
}

#[test]
fn write_build_watch_plan_excludes_owned_output_from_root_fallback() {
    let fixture = Fixture::new("build-context-output-exclusion");
    std::fs::remove_dir_all(fixture.0.join("src")).unwrap();
    fixture.write("index.js", "export const value = 42;\n");
    fixture.write(wake_config::CONFIG_FILE, "[html]\nentry = \"index.js\"\n");
    let options = BuildOptions {
        project: fixture.project(),
        outdir: Some(PathBuf::from("dist")),
        write: true,
        ..BuildOptions::default()
    };
    let prepared = prepare_build(&options).unwrap();
    let interests = build_context_watch_interests(&prepared, &options);

    assert!(
        !interests
            .iter()
            .any(|interest| { interest.matches_event(&fixture.0.join("dist/chunk.js"), true) })
    );
    assert!(
        interests
            .iter()
            .any(|interest| { interest.matches(&fixture.0.join("index.js")) })
    );
}

#[test]
fn resource_watch_plan_covers_scripts_and_excludes_custom_output() {
    let fixture = Fixture::new("resource-watch-plan");
    let options = BuildOptions {
        project: fixture.project(),
        outdir: Some(PathBuf::from("artifacts")),
        write: true,
        ..BuildOptions::default()
    };
    let prepared = prepare_build(&options).unwrap();
    let interests = build_context_watch_interests(&prepared, &options);
    for path in ["scripts/monaco-workers/editor.js", "assets/new-file.data"] {
        assert!(
            interests
                .iter()
                .any(|interest| interest.matches(&fixture.0.join(path))),
            "{path}"
        );
    }
    for path in [
        "artifacts/worker.js",
        ".wake/generated.js",
        ".tmp/cache.data",
    ] {
        assert!(
            !interests
                .iter()
                .any(|interest| interest.matches(&fixture.0.join(path))),
            "{path}"
        );
    }
}

#[test]
fn resource_watch_plan_covers_external_pnp_packages_before_build() {
    let fixture = Fixture::new("pnp-resource-watch-plan");
    fixture.write("src/index.js", "import 'dep';");
    fixture.write(".pnp.cjs", "module.exports = require('./.pnp.data.json');");
    fixture.write(".pnp.data.json", serde_json::json!({"packageRegistryData":[
            [null,[[null,{"packageLocation":"./","packageDependencies":[["dep","npm:1"]]}]]],
            ["dep",[["npm:1",{"packageLocation":"../cache/dep.zip/node_modules/dep/","packageDependencies":[]}]]],
            ["unplugged",[["npm:1",{"packageLocation":"../cache/unplugged/","packageDependencies":[]}]]]
        ]}).to_string());
    let options = BuildOptions {
        project: fixture.project(),
        ..BuildOptions::default()
    };
    let prepared = prepare_build(&options).unwrap();
    let interests = build_context_watch_interests(&prepared, &options);
    let cache = fixture.0.parent().unwrap().join("cache");
    for path in [
        cache.join("dep.zip"),
        cache.join("unplugged/new-resource.data"),
    ] {
        assert!(
            interests.iter().any(|interest| interest.matches(&path)),
            "{}",
            path.display()
        );
    }
    assert!(
        !interests
            .iter()
            .any(|interest| interest.matches(&cache.join("unrelated.zip")))
    );
}

#[test]
fn pending_docs_candidate_observes_current_pnp_resources_before_materialization() {
    let fixture = Fixture::new("pending-docs-pnp");
    fixture.write(".pnp.cjs", "module.exports = require('./.pnp.data.json');");
    let manifest = serde_json::json!({"packageRegistryData": [
            [null, [[null, {"packageLocation":"./","packageDependencies":[["dep","npm:1"]]}]]],
            ["dep", [["npm:1", {"packageLocation":"../cache/old.zip/node_modules/dep/","packageDependencies":[]}]]]
        ]}).to_string();
    fixture.write(".pnp.data.json", &manifest);
    let options = DocsBuildOptions {
        project: fixture.project(),
        ..Default::default()
    };
    let probe = probe_docs_candidate(&options, DocsMode::Components).unwrap();
    let idle = pending_docs_watch_interests(&probe);
    let cache = fixture.0.parent().unwrap().join("cache");
    let covers = |interests: &[WatchInterest], path: &Path| {
        interests.iter().any(|interest| interest.matches(path))
    };
    assert!(covers(&idle, &fixture.0.join(".pnp.data.json")));
    assert!(!covers(&idle, &cache.join("old.zip")));

    let refresh = deferred_docs_refresh(
        options,
        DevServerOptions::default(),
        probe,
        DocsMode::Components,
        mpsc::channel().0,
        Some("component".into()),
    );
    let wake_dev_server::DevMountRefresh::Candidate(candidate) =
        refresh(&wake_dev_server::WatchInvalidation::Rescan).unwrap()
    else {
        panic!("expected a pending workspace candidate")
    };
    fixture.write(".pnp.data.json", manifest.replace("old.zip", "new.zip"));
    assert!(covers(candidate.watch_interests(), &cache.join("new.zip")));
    assert!(!covers(candidate.watch_interests(), &cache.join("old.zip")));
    assert_eq!(generation_seal_count(&fixture.0), 0);
}

#[test]
fn build_context_pnp_resource_archive_updates_and_recovers() {
    mod pnp_resource_fixture {
        include!("../../../wake_bundler/tests/fixtures/pnp-resource/fixture.rs");
    }
    let fixture = Fixture::new("pnp-resource-archive-watch");
    fixture.write("app/wake.config.toml", "[html]\nentry = \"src/index.js\"\n");
    fixture.write("app/src/index.js", "import 'dep';");
    fixture.write(
        "app/.pnp.cjs",
        "module.exports = require('./.pnp.data.json');",
    );
    fixture.write("app/.pnp.data.json", serde_json::json!({"packageRegistryData":[
            [null,[[null,{"packageLocation":"./","packageDependencies":[["dep","npm:1"]]}]]],
            ["dep",[["npm:1",{"packageLocation":"../cache/dep.zip/node_modules/dep/","packageDependencies":[]}]]]
        ]}).to_string());
    fixture.write("cache/dep.zip", pnp_resource_fixture::archive(1));
    let context = BuildContext::create(BuildOptions {
        project: ProjectOptions {
            cwd: Some(fixture.0.join("app")),
            config_path: None,
        },
        write: true,
        ..BuildOptions::default()
    })
    .unwrap();
    let plan = context.watch_plan();
    let archive = fixture.0.join("cache/dep.zip");
    assert!(
        plan.interests
            .iter()
            .any(|interest| interest.matches(&archive))
    );
    let first = context
        .rebuild_watch_at(
            WatchInvalidation::Rescan,
            plan.revision,
            CancellationToken::default(),
        )
        .unwrap();
    let first_asset = first
        .files
        .iter()
        .find(|file| file.path.ends_with(".data"))
        .unwrap();
    let dist = fixture.0.join("app/dist");
    assert_eq!(
        std::fs::read(dist.join(&first_asset.path)).unwrap(),
        b"payload-v1"
    );
    fixture.write("cache/dep.zip", pnp_resource_fixture::archive(2));
    let rebuild = || {
        context.rebuild_watch_at(
            WatchInvalidation::Paths(vec![archive.clone()]),
            plan.revision,
            CancellationToken::default(),
        )
    };
    let second = rebuild().unwrap();
    let second_asset = second
        .files
        .iter()
        .find(|file| file.path.ends_with(".data"))
        .unwrap();
    assert_ne!(first_asset.path, second_asset.path);
    assert_eq!(
        std::fs::read(dist.join(&second_asset.path)).unwrap(),
        b"payload-v2"
    );
    std::fs::remove_file(&archive).unwrap();
    assert!(rebuild().is_err());
    assert_eq!(
        std::fs::read(dist.join(&second_asset.path)).unwrap(),
        b"payload-v2"
    );
    fixture.write("cache/dep.zip", pnp_resource_fixture::archive(1));
    assert!(rebuild().unwrap().success);
    assert_eq!(
        std::fs::read(dist.join(&first_asset.path)).unwrap(),
        b"payload-v1"
    );
    context.close();
}

#[test]
fn watch_plan_revision_changes_only_when_the_snapshot_value_changes() {
    let root = PathBuf::from("project");
    let initial = WatchInterest::tree(root.join("src"));
    let plan = RwLock::new(WatchPlanSnapshot {
        revision: WatchPlanRevision(0),
        root: root.clone(),
        interests: vec![initial.clone()],
    });
    replace_build_watch_plan(&plan, root.clone(), vec![initial.clone()]);
    assert_eq!(plan.read().unwrap().revision, WatchPlanRevision(0));

    replace_build_watch_plan(
        &plan,
        root.clone(),
        vec![initial.clone(), WatchInterest::tree(root.join("packages"))],
    );
    assert_eq!(plan.read().unwrap().revision, WatchPlanRevision(1));
    replace_build_watch_plan(
        &plan,
        root,
        vec![WatchInterest::tree("project/packages"), initial],
    );
    assert_eq!(plan.read().unwrap().revision, WatchPlanRevision(1));
}
