use super::*;

#[test]
fn automatic_mode_never_opens_a_dashboard() {
    let cli = Cli::try_parse_from(["wake", "dev"]).unwrap();
    assert_eq!(cli.ui, UiMode::Auto);
    assert!(!use_tui(cli.ui).unwrap());
    assert!(!use_tui(UiMode::Plain).unwrap());
}

#[test]
fn worker_cache_flag_is_available_for_application_dev() {
    for (args, expected) in [
        (vec!["wake", "dev", "."], false),
        (vec!["wake", "dev", ".", "--worker-cache"], true),
    ] {
        let Command::Dev { worker_cache, .. } = Cli::try_parse_from(args).unwrap().command else {
            panic!("expected dev command")
        };
        assert_eq!(worker_cache, expected);
    }
    assert!(Cli::try_parse_from(["wake", "docs", "dev", ".", "--worker-cache"]).is_err());
}

#[test]
fn bundle_cli_accepts_esm_and_verbatim_affixes() {
    let parsed = Cli::try_parse_from([
        "wake",
        "bundle",
        "entry.ts",
        "--outfile",
        "plugin.mjs",
        "--format",
        "esm",
        "--banner",
        "// before\n",
        "--footer",
        "// after",
    ])
    .unwrap();
    let Command::Bundle {
        format,
        banner,
        footer,
        ..
    } = parsed.command
    else {
        panic!("bundle command")
    };
    assert!(matches!(format, Some(BundleFormatArg::Esm)));
    assert_eq!(banner, "// before\n");
    assert_eq!(footer, "// after");
}

fn watch_plan(
    revision: u64,
    root: &Path,
    interests: Vec<wake_app::WatchInterest>,
) -> wake_app::WatchPlanSnapshot {
    wake_app::WatchPlanSnapshot {
        revision: wake_app::WatchPlanRevision(revision),
        root: root.to_path_buf(),
        interests,
    }
}

#[test]
fn build_watch_capability_requires_complete_coverage_and_is_cleared_on_backend_loss() {
    let root = Path::new("project");
    let backend_generation = 11;
    let required = watch_plan(
        3,
        root,
        vec![wake_app::WatchInterest::tree(root.join("src"))],
    );
    let mut capability = BuildWatchCoverageCapability::default();
    let failed_generation = AtomicU64::new(0);
    assert_eq!(
        capability.revision_for(&required, backend_generation, &failed_generation),
        None
    );

    capability.confirm(watch_plan(3, root, Vec::new()), backend_generation);
    assert_eq!(
        capability.revision_for(&required, backend_generation, &failed_generation),
        None
    );

    capability.confirm(required.clone(), backend_generation);
    assert_eq!(
        capability.revision_for(&required, backend_generation, &failed_generation),
        Some(wake_app::WatchPlanRevision(3))
    );
    assert_eq!(
        capability.revision_for(&required, backend_generation + 1, &failed_generation,),
        None,
        "coverage from a failed backend generation is not transferable"
    );
    let wrong_revision = watch_plan(4, root, required.interests.clone());
    assert_eq!(
        capability.revision_for(&wrong_revision, backend_generation, &failed_generation),
        None,
        "an installed snapshot cannot attest a superseding revision"
    );
    let wrong_root = watch_plan(3, Path::new("other-project"), required.interests.clone());
    assert_eq!(
        capability.revision_for(&wrong_root, backend_generation, &failed_generation),
        None,
        "coverage is scoped to the plan root"
    );
    let failed_backend_cancellation = wake_app::CancellationToken::default();
    let successor_cancellation = wake_app::CancellationToken::default();
    revoke_build_watch_backend(
        &failed_generation,
        backend_generation,
        &failed_backend_cancellation,
    );
    assert!(failed_backend_cancellation.is_cancelled());
    assert!(
        !successor_cancellation.is_cancelled(),
        "a stale generation cannot cancel its successor"
    );
    let watermark = Arc::new(AtomicU64::new(0));
    let worker_watermark = Arc::clone(&watermark);
    let (cancel_entered_tx, cancel_entered_rx) = std::sync::mpsc::channel();
    let (cancel_release_tx, cancel_release_rx) = std::sync::mpsc::channel();
    let revoke = std::thread::spawn(move || {
        revoke_build_watch_backend_with(&worker_watermark, backend_generation, || {
            cancel_entered_tx.send(()).unwrap();
            cancel_release_rx.recv().unwrap();
        });
    });
    cancel_entered_rx.recv().unwrap();
    assert_eq!(
        watermark.load(Ordering::Acquire),
        backend_generation,
        "the backend watermark must be visible before cancellation waits on a commit"
    );
    cancel_release_tx.send(()).unwrap();
    revoke.join().unwrap();
    assert_eq!(
        capability.revision_for(&required, backend_generation, &failed_generation),
        None,
        "the callback's atomic backend revocation wins over queued rebuild work"
    );
    capability.clear();
    assert_eq!(
        capability.revision_for(&required, backend_generation, &failed_generation),
        None
    );
    assert!(is_current_build_watch_backend_error(
        Some(backend_generation),
        backend_generation
    ));
    assert!(
        !is_current_build_watch_backend_error(Some(backend_generation + 1), backend_generation),
        "a delayed error from a retired backend must not poison recovered state"
    );
}

#[test]
fn build_watch_handoff_retains_bootstrap_coverage_until_context_ownership() {
    let root = Path::new("project");
    let bootstrap_interest = wake_app::WatchInterest::exact_file(root.join("wake.config.toml"));
    let context_interest = wake_app::WatchInterest::tree(root.join("src"));
    let bootstrap = watch_plan(7, root, vec![bootstrap_interest.clone()]);
    let context = watch_plan(2, root, vec![context_interest.clone()]);
    let handoff = build_watch_handoff_plan(&bootstrap, &context);
    assert_eq!(handoff.revision, context.revision);
    assert!(handoff.interests.contains(&bootstrap_interest));
    assert!(handoff.interests.contains(&context_interest));

    let mut capability = BuildWatchCoverageCapability::default();
    let backend_generation = 5;
    let failed_generation = AtomicU64::new(0);
    capability.confirm(handoff, backend_generation);
    assert_eq!(
        capability.revision_for(&context, backend_generation, &failed_generation),
        Some(context.revision)
    );
    assert!(capability.narrow_to(context.clone(), backend_generation, &failed_generation));
    assert!(
        !capability.confirm(context.clone(), backend_generation),
        "a bootstrap-only shrink must not schedule another build"
    );
    assert!(
        !build_watch_reconcile_needs_rescan(false, true, true),
        "registration cleanup after handoff must not schedule a duplicate build"
    );
    assert!(build_watch_reconcile_needs_rescan(false, true, false));

    let mut forward = BuildWatchCoverageCapability::default();
    let installed = watch_plan(
        2,
        root,
        vec![bootstrap_interest.clone(), context_interest.clone()],
    );
    forward.confirm(installed, backend_generation);
    let committed = watch_plan(3, root, vec![context_interest]);
    assert!(
        forward.narrow_to(committed.clone(), backend_generation, &failed_generation),
        "a successful candidate may advance revision while shrinking accepted coverage"
    );
    assert!(!forward.narrow_to(
        watch_plan(2, root, committed.interests.clone()),
        backend_generation,
        &failed_generation
    ));
    assert!(!forward.narrow_to(
        watch_plan(4, Path::new("other-project"), committed.interests),
        backend_generation,
        &failed_generation
    ));
    capability.clear();
    assert_eq!(
        capability.revision_for(&context, backend_generation, &failed_generation),
        None
    );
}

#[test]
fn federation_init_command_parses_default_and_explicit_roots() {
    let default = Cli::try_parse_from(["wake", "federation", "init"]).unwrap();
    let Command::Federation {
        command: FederationCommand::Init { root },
    } = default.command
    else {
        panic!("expected federation init command");
    };
    assert_eq!(root, PathBuf::from("."));

    let explicit = Cli::try_parse_from(["wake", "federation", "init", "packages/catalog"]).unwrap();
    let Command::Federation {
        command: FederationCommand::Init { root },
    } = explicit.command
    else {
        panic!("expected federation init command");
    };
    assert_eq!(root, PathBuf::from("packages/catalog"));
}

#[test]
fn federation_lock_command_parses_default_and_explicit_roots() {
    let default = Cli::try_parse_from(["wake", "federation", "lock"]).unwrap();
    let Command::Federation {
        command: FederationCommand::Lock { root },
    } = default.command
    else {
        panic!("expected federation lock command");
    };
    assert_eq!(root, PathBuf::from("."));

    let explicit = Cli::try_parse_from(["wake", "federation", "lock", "packages/shell"]).unwrap();
    let Command::Federation {
        command: FederationCommand::Lock { root },
    } = explicit.command
    else {
        panic!("expected federation lock command");
    };
    assert_eq!(root, PathBuf::from("packages/shell"));
}

#[test]
fn test_error_category_only_applies_to_the_actual_test_subcommand() {
    let args = |values: &[&str]| values.iter().map(OsString::from).collect::<Vec<_>>();

    for invocation in [
        vec!["test", "--removed"],
        vec!["--no-color", "--ui=plain", "test", "--removed"],
        vec!["docs", "--ui", "plain", "test", "--removed"],
    ] {
        assert_eq!(usage_category(&args(&invocation)), "WAKE_TEST_CONFIG");
    }
    for invocation in [
        vec!["build", "test", "--removed"],
        vec!["--removed", "test"],
    ] {
        assert_eq!(usage_category(&args(&invocation)), "WAKE_CONFIG");
    }
}

#[test]
fn test_watch_host_disconnect_preserves_a_user_interrupt() {
    let cancellation = wake_app::CancellationToken::default();
    let disconnected = wake_app::WakeError::new("WAKE_TEST_HOST", "connection reset");
    let ui = Ui::new(false);
    assert_eq!(test_command_error_exit(ui, &disconnected, &cancellation), 2);
    cancellation.cancel();
    assert_eq!(
        test_command_error_exit(ui, &disconnected, &cancellation),
        130
    );
}

#[test]
fn test_watch_does_not_claim_input_in_plain_mode_or_when_piped() {
    let mut ui = Ui::new(false);
    assert!(!test_watch_interactive(ui, true));
    ui.light = true;
    assert!(!test_watch_interactive(ui, false));
    assert!(test_watch_interactive(ui, true));
}

#[test]
fn test_watch_ignores_key_releases_and_repeats_before_shortcuts_and_prompt_echo() {
    use crossterm::event::{Event, KeyCode, KeyEvent, KeyEventKind, KeyModifiers};

    for character in ['p', 't', 'q', 'a', '1'] {
        for kind in [KeyEventKind::Release, KeyEventKind::Repeat] {
            let key = KeyEvent::new_with_kind(KeyCode::Char(character), KeyModifiers::NONE, kind);
            assert_eq!(test_watch_key_action(Event::Key(key)), None);
        }
    }
}

#[test]
fn test_watch_keys_map_to_pure_actions() {
    use crossterm::event::{Event, KeyCode, KeyEvent, KeyModifiers};

    for (code, modifiers, expected) in [
        (
            KeyCode::Char('a'),
            KeyModifiers::NONE,
            TestWatchKeyAction::All,
        ),
        (
            KeyCode::Char('f'),
            KeyModifiers::NONE,
            TestWatchKeyAction::Failed,
        ),
        (
            KeyCode::Char('p'),
            KeyModifiers::NONE,
            TestWatchKeyAction::PromptPath,
        ),
        (
            KeyCode::Char('t'),
            KeyModifiers::NONE,
            TestWatchKeyAction::PromptName,
        ),
        (
            KeyCode::Char('u'),
            KeyModifiers::NONE,
            TestWatchKeyAction::UpdateSnapshots,
        ),
        (
            KeyCode::Char('r'),
            KeyModifiers::NONE,
            TestWatchKeyAction::Rerun,
        ),
        (
            KeyCode::Char('q'),
            KeyModifiers::NONE,
            TestWatchKeyAction::Quit,
        ),
        (
            KeyCode::Char('c'),
            KeyModifiers::CONTROL,
            TestWatchKeyAction::Interrupt,
        ),
        (
            KeyCode::Char('c'),
            KeyModifiers::NONE,
            TestWatchKeyAction::Ignore,
        ),
        (
            KeyCode::Enter,
            KeyModifiers::NONE,
            TestWatchKeyAction::Ignore,
        ),
    ] {
        let key = KeyEvent::new(code, modifiers);
        assert_eq!(
            test_watch_key_action(Event::Key(key)),
            Some((key, expected))
        );
    }
}

#[test]
fn test_command_accepts_only_the_wake_dashed_contract() {
    let cli = Cli::try_parse_from([
        "wake",
        "test",
        "src/**/*.test.tsx",
        "--root",
        "fixture",
        "--name-pattern",
        "renders",
        "--project",
        "client",
        "--project",
        "browser",
        "--environment",
        "dom",
        "--watch",
        "--related",
        "src/button.tsx",
        "src/dialog.tsx",
        "--coverage",
        "--update-snapshots",
        "--workers",
        "50%",
        "--bail",
        "--shard",
        "2/3",
        "--seed",
        "release-21",
        "--shuffle",
        "--reporter",
        "json",
        "--output",
        "reports/tests.json",
        "--allow-no-tests",
        "--browser-path",
        "chromium",
        "--headful",
    ])
    .unwrap();

    let Command::Test {
        patterns,
        root,
        name_pattern,
        projects,
        environment,
        watch,
        changed,
        changed_since,
        related,
        coverage,
        update_snapshots,
        serial,
        workers,
        bail,
        shard,
        seed,
        shuffle,
        reporter,
        output,
        allow_no_tests,
        browser_path,
        headful,
    } = cli.command
    else {
        panic!("expected test command");
    };
    assert_eq!(patterns, ["src/**/*.test.tsx"]);
    assert_eq!(root, PathBuf::from("fixture"));
    assert_eq!(name_pattern.as_deref(), Some("renders"));
    assert_eq!(projects, ["client", "browser"]);
    assert_eq!(environment, Some(TestEnvironmentArg::Dom));
    assert!(watch);
    assert!(!changed);
    assert!(changed_since.is_none());
    assert_eq!(
        related,
        [
            PathBuf::from("src/button.tsx"),
            PathBuf::from("src/dialog.tsx")
        ]
    );
    assert!(coverage);
    assert!(update_snapshots);
    assert!(!serial);
    assert_eq!(workers.as_deref(), Some("50%"));
    assert_eq!(bail, Some(1));
    assert_eq!(shard.as_deref(), Some("2/3"));
    assert_eq!(seed.as_deref(), Some("release-21"));
    assert!(shuffle);
    assert_eq!(reporter, Some(TestReporterArg::Json));
    assert_eq!(output, Some(PathBuf::from("reports/tests.json")));
    assert!(allow_no_tests);
    assert_eq!(browser_path, Some(PathBuf::from("chromium")));
    assert!(headful);
}

#[test]
fn test_changed_since_uses_one_explicit_git_selection() {
    let cli = Cli::try_parse_from(["wake", "test", "--changed-since", "main"]).unwrap();
    assert!(
        matches!(cli.command, Command::Test { changed_since: Some(value), .. } if value == "main")
    );
    assert!(Cli::try_parse_from(["wake", "test", "--changed-since", "main", "--changed"]).is_err());
    assert!(
        Cli::try_parse_from([
            "wake",
            "test",
            "--changed-since",
            "main",
            "--related",
            "src"
        ])
        .is_err()
    );
}

#[test]
fn test_command_rejects_removed_jest_flags() {
    for flag in [
        "--testNamePattern",
        "--test-name-pattern",
        "--runInBand",
        "--run-in-band",
        "--updateSnapshot",
        "--update-snapshot",
        "--passWithNoTests",
        "--pass-with-no-tests",
        "--watchAll",
        "--watch-all",
        "--config",
        "--init",
        "--json",
        "--randomize",
    ] {
        assert!(
            Cli::try_parse_from(["wake", "test", flag]).is_err(),
            "unexpectedly accepted {flag}"
        );
    }
}

#[test]
fn test_worker_and_shard_values_are_validated_during_cli_parsing() {
    for workers in ["0", "0%", "101%", "half"] {
        assert!(
            Cli::try_parse_from(["wake", "test", "--workers", workers]).is_err(),
            "unexpectedly accepted workers={workers}"
        );
    }
    for shard in ["0/1", "2/1", "1/0", "1", "1/2/3"] {
        assert!(
            Cli::try_parse_from(["wake", "test", "--shard", shard]).is_err(),
            "unexpectedly accepted shard={shard}"
        );
    }
}

#[test]
fn serial_and_changed_modes_reject_conflicting_overrides() {
    assert!(Cli::try_parse_from(["wake", "test", "--serial", "--workers", "2"]).is_err());
    assert!(
        Cli::try_parse_from(["wake", "test", "--changed", "--related", "src/button.tsx"]).is_err()
    );
}

#[test]
fn worker_overrides_preserve_numeric_and_text_protocol_shapes() {
    assert_eq!(
        test_worker_override("3".to_string()),
        wake_app::WorkerOverride::Count(3)
    );
    assert_eq!(
        test_worker_override("auto".to_string()),
        wake_app::WorkerOverride::Text("auto".to_string())
    );
    assert_eq!(
        test_worker_override("50%".to_string()),
        wake_app::WorkerOverride::Text("50%".to_string())
    );
}

#[test]
fn test_exit_codes_follow_the_approved_contract() {
    assert_eq!(test_result_exit(&test_result(true, "completed")), Ok(()));
    assert_eq!(test_result_exit(&test_result(false, "completed")), Err(1));
    assert_eq!(test_result_exit(&test_result(false, "cancelled")), Err(130));
    assert_eq!(test_result_exit(&test_result(false, "host-crash")), Err(2));
}

#[test]
fn junit_report_uses_structured_counts_and_failures() {
    let result = serde_json::from_value::<wake_app::TestRunResult>(serde_json::json!({
        "schemaVersion": "wake.test.v1",
        "runId": "run-1",
        "success": false,
        "seed": "seed-1",
        "durationMs": 1250,
        "terminationReason": "completed",
        "environment": test_environment(),
        "suites": [{
            "id": "suite-1",
            "path": "src/button.test.tsx",
            "name": "button.test",
            "project": "client",
            "environment": test_environment(),
            "status": "failed",
            "durationMs": 1000,
            "tests": [{
                "id": "test-1",
                "name": "renders",
                "fullName": "Button renders",
                "status": "failed",
                "durationMs": 20,
                "assertions": 1,
                "attempts": 1,
                "location": null,
                "failures": [{
                    "message": "expected <button>",
                    "code": "WAKE_TEST_ASSERTION",
                    "stack": null,
                    "location": null,
                    "diff": null
                }]
            }],
            "failures": [{
                "message": "setup & cleanup failed",
                "code": "WAKE_TEST_RUNTIME",
                "stack": null,
                "location": null,
                "diff": null
            }],
            "snapshot": null
        }],
        "counts": {
            "suites": {"total": 1, "passed": 0, "failed": 1, "skipped": 0},
            "tests": {"total": 1, "passed": 0, "failed": 1, "skipped": 0, "todo": 0}
        },
        "snapshot": {
            "added": 0,
            "matched": 0,
            "unmatched": 0,
            "updated": 0,
            "obsolete": 0,
            "filesRemoved": 0
        },
        "coverage": null,
        "leaks": [],
        "artifacts": [],
        "diagnostics": []
    }))
    .unwrap();

    let report = junit_test_report(&result);
    assert!(report.contains(
        "<testsuites tests=\"2\" failures=\"1\" errors=\"1\" skipped=\"0\" time=\"1.250\">"
    ));
    assert!(report.contains("WAKE_TEST_ASSERTION: expected &lt;button&gt;"));
    assert!(report.contains("WAKE_TEST_RUNTIME: setup &amp; cleanup failed"));
}

fn test_result(success: bool, termination_reason: &str) -> wake_app::TestRunResult {
    serde_json::from_value(serde_json::json!({
        "schemaVersion": "wake.test.v1",
        "runId": "run-1",
        "success": success,
        "seed": "seed-1",
        "durationMs": 0,
        "terminationReason": termination_reason,
        "environment": test_environment(),
        "suites": [],
        "counts": {
            "suites": {"total": 0, "passed": 0, "failed": 0, "skipped": 0},
            "tests": {"total": 0, "passed": 0, "failed": 0, "skipped": 0, "todo": 0}
        },
        "snapshot": {
            "added": 0,
            "matched": 0,
            "unmatched": 0,
            "updated": 0,
            "obsolete": 0,
            "filesRemoved": 0
        },
        "coverage": null,
        "leaks": [],
        "artifacts": [],
        "diagnostics": []
    }))
    .unwrap()
}

fn test_environment() -> serde_json::Value {
    serde_json::json!({
        "kind": "dom",
        "v8": "15.0",
        "browser": null
    })
}

#[test]
fn interactive_views_only_coalesce_the_startup_rescan() {
    use wake_app::DevServerEvent::{RebuildStart, Rebuilt};
    let scan = || RebuildStart {
        changed_paths: vec![],
        workspace: None,
        base_path: None,
    };
    let built = |initial| Rebuilt {
        initial,
        modules: 3,
        updated_modules: 0,
        cached_modules: 3,
        chunks: 1,
        assets: 0,
        duration_ms: 3.0,
        workspace: None,
        base_path: None,
    };
    let mut light = Ui::new(false);
    light.light = true;
    for output in [None, Some(&light)] {
        let mut state = DashboardState::new("dev", Path::new("."), "LOCAL", "watching");
        apply_server_events([built(true), scan(), built(false)], &mut state, output);
        assert_eq!(state.rebuilds, 0);
        apply_server_events([scan(), built(false)], &mut state, output);
        assert_eq!(state.rebuilds, 1);
    }
}
