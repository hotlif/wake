use super::*;

fn activate_bootstrap_after_current_coverage(bootstrap: &mut BuildWatchBootstrap) -> BuildContext {
    for _ in 0..4 {
        let revision = bootstrap.watch_plan().revision;
        match bootstrap.activate_at(revision) {
            Ok(context) => return context,
            Err(error) if error.code == "WAKE_WATCH_COVERAGE_PENDING" => {}
            Err(error) => panic!("bootstrap activation failed: {error}"),
        }
    }
    panic!("bootstrap did not converge after current coverage")
}

fn bootstrap_activation_error(
    bootstrap: &mut BuildWatchBootstrap,
    revision: WatchPlanRevision,
) -> WakeError {
    match bootstrap.activate_at(revision) {
        Err(error) => error,
        Ok(context) => {
            context.close();
            panic!("bootstrap unexpectedly activated")
        }
    }
}

#[test]
fn build_watch_bootstrap_recovers_invalid_toml_without_early_generation() {
    let fixture = Fixture::new("build-watch-bootstrap-invalid-toml");
    fixture.write(wake_config::CONFIG_FILE, "[html\n");
    let options = BuildOptions {
        project: fixture.project(),
        write: false,
        ..BuildOptions::default()
    };
    let mut bootstrap = BuildWatchBootstrap::create(options).unwrap();
    let initial = bootstrap.watch_plan();
    let config = fixture.0.join(wake_config::CONFIG_FILE);
    assert!(matches!(
        bootstrap.state(),
        BuildWatchBootstrapState::Waiting { .. }
    ));
    assert!(
        initial
            .interests
            .iter()
            .any(|interest| interest.matches_exact_file(&config))
    );
    assert!(!fixture.0.join(".wake").exists());
    let error = bootstrap_activation_error(&mut bootstrap, initial.revision);
    assert_eq!(error.code, "WAKE_CONFIG");
    assert_eq!(bootstrap.watch_plan().revision, initial.revision);
    assert!(!fixture.0.join(".wake").exists());

    fixture.write(
        wake_config::CONFIG_FILE,
        "[html]\nentry = \"src/index.js\"\n",
    );
    assert_eq!(
        bootstrap_activation_error(&mut bootstrap, initial.revision).code,
        "WAKE_WATCH_COVERAGE_PENDING"
    );
    assert!(!fixture.0.join(".wake").exists());
    let context = activate_bootstrap_after_current_coverage(&mut bootstrap);
    let plan = context.watch_plan();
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
    context.close();
}

#[test]
fn build_watch_bootstrap_recovers_missing_config_entry_and_root() {
    let fixture = Fixture::new("build-watch-bootstrap-missing-facts");
    let config = fixture.0.join(wake_config::CONFIG_FILE);
    std::fs::remove_file(&config).unwrap();
    let options = BuildOptions {
        project: ProjectOptions {
            cwd: Some(fixture.0.clone()),
            config_path: Some(config.clone()),
        },
        write: false,
        ..BuildOptions::default()
    };
    let mut bootstrap = BuildWatchBootstrap::create(options).unwrap();
    assert!(matches!(
        bootstrap.state(),
        BuildWatchBootstrapState::Waiting { .. }
    ));
    assert!(
        bootstrap
            .watch_plan()
            .interests
            .iter()
            .any(|interest| interest.matches_exact_file(&config))
    );
    assert!(!fixture.0.join(".wake").exists());

    fixture.write(
        wake_config::CONFIG_FILE,
        "root_dir = \"project\"\n[html]\nentry = \"src/index.js\"\n",
    );
    let revision = bootstrap.watch_plan().revision;
    let missing_root = fixture.0.join("project");
    let error = bootstrap_activation_error(&mut bootstrap, revision);
    assert_eq!(error.code, "WAKE_CONFIG");
    assert!(
        bootstrap
            .watch_plan()
            .interests
            .iter()
            .any(|interest| interest.matches_event(&missing_root, true))
    );
    assert!(!fixture.0.join(".wake").exists());

    fixture.write("project/src/index.js", "export const recovered = true;\n");
    let context = activate_bootstrap_after_current_coverage(&mut bootstrap);
    context.close();

    let missing_entry = Fixture::new("build-watch-bootstrap-missing-entry");
    std::fs::remove_file(missing_entry.0.join("src/index.js")).unwrap();
    let mut bootstrap = BuildWatchBootstrap::create(BuildOptions {
        project: missing_entry.project(),
        write: false,
        ..BuildOptions::default()
    })
    .unwrap();
    let entry = missing_entry.0.join("src/index.js");
    assert!(matches!(
        bootstrap.state(),
        BuildWatchBootstrapState::Waiting { .. }
    ));
    assert!(
        bootstrap
            .watch_plan()
            .interests
            .iter()
            .any(|interest| interest.matches_event(&entry, true))
    );
    assert!(!missing_entry.0.join(".wake").exists());
    missing_entry.write("src/index.js", "export const recovered = true;\n");
    activate_bootstrap_after_current_coverage(&mut bootstrap).close();
}

#[test]
fn build_watch_bootstrap_tracks_implicit_discovery_markers() {
    let fixture = Fixture::new("build-watch-bootstrap-discovery");
    let child = fixture.0.join("packages/client");
    std::fs::create_dir_all(&child).unwrap();
    std::fs::remove_file(fixture.0.join(wake_config::CONFIG_FILE)).unwrap();
    fixture.write("package.json", "{}\n");
    let bootstrap = BuildWatchBootstrap::create(BuildOptions {
        project: ProjectOptions {
            cwd: Some(child.clone()),
            config_path: None,
        },
        write: false,
        ..BuildOptions::default()
    })
    .unwrap();
    let plan = bootstrap.watch_plan();
    for marker in [
        child.join(wake_config::CONFIG_FILE),
        child.join("package.json"),
        fixture.0.join(wake_config::CONFIG_FILE),
        fixture.0.join("package.json"),
    ] {
        assert!(
            plan.interests
                .iter()
                .any(|interest| interest.matches_exact_file(&marker)),
            "missing discovery marker {}",
            marker.display()
        );
    }
    assert!(matches!(
        bootstrap.state(),
        BuildWatchBootstrapState::Waiting { .. }
    ));
    assert!(!fixture.0.join(".wake").exists());
}

#[test]
fn build_context_retains_discovery_floor_after_bootstrap_handoff() {
    let fixture = Fixture::new("build-watch-context-discovery-floor");
    let child = fixture.0.join("packages/client");
    std::fs::create_dir_all(&child).unwrap();
    let closer_config = child.join(wake_config::CONFIG_FILE);
    let mut bootstrap = BuildWatchBootstrap::create(BuildOptions {
        project: ProjectOptions {
            cwd: Some(child.clone()),
            config_path: None,
        },
        write: false,
        ..BuildOptions::default()
    })
    .unwrap();
    assert!(matches!(
        bootstrap.state(),
        BuildWatchBootstrapState::Activatable { .. }
    ));
    let context = activate_bootstrap_after_current_coverage(&mut bootstrap);
    let initial = context.watch_plan();
    assert!(
        initial
            .interests
            .iter()
            .any(|interest| interest.matches_exact_file(&closer_config)),
        "the retained context must own missing closer discovery markers"
    );
    context
        .rebuild_watch_at(
            WatchInvalidation::Rescan,
            initial.revision,
            CancellationToken::default(),
        )
        .unwrap();
    assert!(
        context
            .watch_plan()
            .interests
            .iter()
            .any(|interest| interest.matches_exact_file(&closer_config)),
        "a successful build must not shrink away the discovery floor"
    );

    fixture.write(
        "packages/client/wake.config.toml",
        "root_dir = \"../..\"\n[html]\nentry = \"src/index.js\"\n",
    );
    let current = context.watch_plan();
    let error = context
        .rebuild_watch_at(
            WatchInvalidation::Paths(vec![closer_config]),
            current.revision,
            CancellationToken::default(),
        )
        .unwrap_err();
    assert_eq!(error.code, "WAKE_DEV_RESTART_REQUIRED");
    context.close();
}

#[test]
fn build_watch_bootstrap_plan_covers_derived_inputs_and_excludes_output() {
    let fixture = Fixture::new("build-watch-bootstrap-derived-plan");
    std::fs::remove_dir_all(fixture.0.join("src")).unwrap();
    fixture.write("index.js", "export const value = true;\n");
    fixture.write("scan/page.ts", "export const page = true;\n");
    fixture.write(
        "packages/Button.tsx",
        "export default function Button() {}\n",
    );
    fixture.write(
        wake_config::CONFIG_FILE,
        r#"[html]
entry = "index.js"

[alias]
external = "linked-package"

[[component_scan]]
namespace = "pages"
cwd = "scan"
generate_source = true

[federation]
enabled = true
name = "shell"

[federation.exposes."./Button"]
entry = "packages/Button.tsx"
"#,
    );
    let linked = fixture.0.join("linked-package");
    let target = fixture.0.join("actual-package");
    std::fs::create_dir_all(&target).unwrap();
    #[cfg(unix)]
    let linked_created = std::os::unix::fs::symlink(&target, &linked).is_ok();
    #[cfg(windows)]
    let linked_created = std::os::windows::fs::symlink_dir(&target, &linked).is_ok();
    if !linked_created {
        std::fs::create_dir_all(&linked).unwrap();
    }

    let bootstrap = BuildWatchBootstrap::create(BuildOptions {
        project: fixture.project(),
        outdir: Some(PathBuf::from("dist")),
        write: true,
        ..BuildOptions::default()
    })
    .unwrap();
    let plan = bootstrap.watch_plan();
    for input in [
        linked.clone(),
        fixture.0.join("scan"),
        fixture.0.join("packages/Button.tsx"),
    ] {
        assert!(
            plan.interests
                .iter()
                .any(|interest| interest.matches_event(&input, true)),
            "missing derived input {}",
            input.display()
        );
    }
    if linked_created {
        assert!(
            plan.interests
                .iter()
                .any(|interest| interest.matches_event(&target.join("change.ts"), true)),
            "resolved symlink identity is not covered"
        );
    }
    assert!(
        !plan
            .interests
            .iter()
            .any(|interest| interest.matches_event(&fixture.0.join("dist/chunk.js"), true))
    );
    assert!(!fixture.0.join(".wake").exists());
}

#[test]
fn build_watch_bootstrap_recovers_a_missing_explicit_entry() {
    let fixture = Fixture::new("build-watch-bootstrap-explicit-entry");
    let entry = fixture.0.join("external/missing.js");
    let mut bootstrap = BuildWatchBootstrap::create(BuildOptions {
        project: fixture.project(),
        entry: Some(entry.clone()),
        write: false,
        ..BuildOptions::default()
    })
    .unwrap();
    assert!(matches!(
        bootstrap.state(),
        BuildWatchBootstrapState::Waiting { .. }
    ));
    assert!(
        bootstrap
            .watch_plan()
            .interests
            .iter()
            .any(|interest| interest.matches_event(&entry, true))
    );
    assert!(!fixture.0.join(".wake").exists());
    fixture.write("external/missing.js", "export const recovered = true;\n");
    activate_bootstrap_after_current_coverage(&mut bootstrap).close();
}

#[test]
fn build_watch_bootstrap_revisions_are_semantic_and_stale_is_side_effect_free() {
    let fixture = Fixture::new("build-watch-bootstrap-revision");
    std::fs::remove_file(fixture.0.join("src/index.js")).unwrap();
    let mut bootstrap = BuildWatchBootstrap::create(BuildOptions {
        project: fixture.project(),
        outdir: Some(PathBuf::from("output")),
        ..BuildOptions::default()
    })
    .unwrap();
    let initial = bootstrap.watch_plan();
    assert_eq!(
        bootstrap_activation_error(&mut bootstrap, WatchPlanRevision(initial.revision.0 + 1),).code,
        "WAKE_WATCH_COVERAGE_PENDING"
    );
    assert_eq!(bootstrap.watch_plan(), initial);
    assert!(!fixture.0.join(".wake").exists());
    assert!(!fixture.0.join("output").exists());

    let error = bootstrap_activation_error(&mut bootstrap, initial.revision);
    assert_eq!(error.code, "WAKE_IO");
    assert_eq!(bootstrap.watch_plan(), initial);
    assert!(!fixture.0.join(".wake").exists());
}

#[test]
fn build_watch_bootstrap_rejects_only_nonrecoverable_constructor_inputs() {
    let fixture = Fixture::new("build-watch-bootstrap-fatal-inputs");
    assert_eq!(
        BuildWatchBootstrap::create(BuildOptions {
            project: ProjectOptions {
                cwd: Some(fixture.0.join("does-not-exist")),
                config_path: None,
            },
            ..BuildOptions::default()
        })
        .err()
        .expect("invalid cwd is fatal")
        .code,
        "WAKE_CONFIG"
    );
    assert_eq!(
        BuildWatchBootstrap::create(BuildOptions {
            project: ProjectOptions {
                cwd: Some(fixture.0.clone()),
                config_path: Some(PathBuf::from("other.toml")),
            },
            ..BuildOptions::default()
        })
        .err()
        .expect("bad config basename is fatal")
        .code,
        "WAKE_CONFIG"
    );
    assert_eq!(
        BuildWatchBootstrap::create(BuildOptions {
            project: fixture.project(),
            federation: Some(FederationOptions {
                enabled: true,
                ..FederationOptions::default()
            }),
            ..BuildOptions::default()
        })
        .err()
        .expect("invalid programmatic federation is fatal")
        .code,
        "FED_CONFIG_INVALID"
    );
    assert!(!fixture.0.join(".wake").exists());
}

#[test]
fn build_watch_bootstrap_refined_widening_requires_new_coverage() {
    let fixture = Fixture::new("build-watch-bootstrap-refined-fence");
    let mut bootstrap = BuildWatchBootstrap::create(BuildOptions {
        project: fixture.project(),
        write: false,
        ..BuildOptions::default()
    })
    .unwrap();
    let initial = bootstrap.watch_plan();
    let refined = fixture.0.join("resolved-after-materialization");
    bootstrap.refined_interest_for_test = Some(WatchInterest::tree(&refined));

    assert_eq!(
        bootstrap_activation_error(&mut bootstrap, initial.revision).code,
        "WAKE_WATCH_COVERAGE_PENDING"
    );
    let widened = bootstrap.watch_plan();
    assert!(widened.revision > initial.revision);
    assert!(
        widened
            .interests
            .iter()
            .any(|interest| interest.matches_event(&refined, true))
    );
    let materialized = generation_seal_count(&fixture.0);
    assert_eq!(materialized, 1);
    assert_eq!(
        bootstrap_activation_error(&mut bootstrap, initial.revision).code,
        "WAKE_WATCH_COVERAGE_PENDING"
    );
    assert_eq!(generation_seal_count(&fixture.0), materialized);
    let context = bootstrap.activate_at(widened.revision).unwrap();
    assert_eq!(
        generation_seal_count(&fixture.0),
        materialized + 1,
        "covered activation must render a fresh immutable generation"
    );
    assert_eq!(
        bootstrap_activation_error(&mut bootstrap, widened.revision).code,
        "WAKE_INTERNAL"
    );
    assert_eq!(generation_seal_count(&fixture.0), materialized + 1);
    assert!(!fixture.0.join(".wake").exists());
    context.close();
}

#[test]
fn build_watch_bootstrap_generated_failure_uses_an_exact_recovery_witness() {
    let fixture = Fixture::new("build-watch-bootstrap-generated-recovery");
    let fault = fixture.0.join(".wake/dev-candidates/fault");
    let error = WakeError::new("WAKE_IO", "candidate generation failed").at(&fault);
    let interests = build_watch_bootstrap_recovery_interests(
        &BuildOptions {
            project: fixture.project(),
            ..BuildOptions::default()
        },
        &fixture.0,
        &fixture.0,
        &error,
    );
    assert!(
        interests
            .iter()
            .any(|interest| interest.matches_event(&fault, true))
    );
    assert!(
        !interests
            .iter()
            .any(|interest| interest.matches_event(&fault.join("generated.js"), true))
    );
}

#[test]
fn build_watch_bootstrap_preserves_outdir_until_the_first_success() {
    let fixture = Fixture::new("build-watch-bootstrap-output-sentinel");
    let output = fixture.0.join("dist");
    std::fs::create_dir_all(&output).unwrap();
    fixture.write("dist/sentinel.txt", "previous output\n");
    write_output_ownership_marker(&output, OutputProduct::Application).unwrap();
    let mut bootstrap = BuildWatchBootstrap::create(BuildOptions {
        project: fixture.project(),
        outdir: Some(output.clone()),
        write: true,
        ..BuildOptions::default()
    })
    .unwrap();
    assert_eq!(
        std::fs::read_to_string(output.join("sentinel.txt")).unwrap(),
        "previous output\n"
    );
    let context = activate_bootstrap_after_current_coverage(&mut bootstrap);
    assert_eq!(
        std::fs::read_to_string(output.join("sentinel.txt")).unwrap(),
        "previous output\n"
    );
    let plan = context.watch_plan();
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
    assert!(!output.join("sentinel.txt").exists());
    assert!(output.join("index.html").is_file());
    context.close();
}

#[test]
fn manual_build_context_creation_remains_eager() {
    let fixture = Fixture::new("manual-build-context-eager");
    assert!(!fixture.0.join(".wake").exists());
    let context = BuildContext::create(BuildOptions {
        project: fixture.project(),
        write: false,
        ..BuildOptions::default()
    })
    .unwrap();
    assert!(
        !fixture.0.join(".wake").exists(),
        "eager preparation must retain generated inputs in memory"
    );
    context.close();
}
