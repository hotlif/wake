use super::*;
use wake_test_contract::protocol::{HostResponseBody, read_frame};
use wake_test_contract::{
    TestEnvironmentInfo, TestEnvironmentKind, TestSuiteResult, TestSuiteStatus,
    TestTerminationReason,
};

const TOKEN: &str = "0123456789abcdef0123456789abcdef";

fn request(request_id: u64, token: &str, command: HostCommand) -> HostRequest {
    HostRequest {
        protocol_version: PROTOCOL_VERSION,
        build_id: HOST_BUILD_ID.to_string(),
        token: token.to_string(),
        request_id,
        command,
    }
}

fn connect_session(runner: TestRunner) -> (TcpStream, JoinHandle<SessionAction>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap();
    let server = std::thread::spawn(move || {
        let (stream, _) = listener.accept().unwrap();
        configure_stream(&stream).unwrap();
        stream
            .set_read_timeout(Some(Duration::from_secs(5)))
            .unwrap();
        stream
            .set_write_timeout(Some(Duration::from_secs(5)))
            .unwrap();
        handle_session_with_runner(stream, TOKEN, runner).unwrap()
    });
    let client = TcpStream::connect(address).unwrap();
    configure_stream(&client).unwrap();
    client
        .set_read_timeout(Some(Duration::from_secs(5)))
        .unwrap();
    client
        .set_write_timeout(Some(Duration::from_secs(5)))
        .unwrap();
    (client, server)
}

fn connect_session_result(
    runner: TestRunner,
) -> (TcpStream, JoinHandle<Result<SessionAction, String>>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap();
    let server = std::thread::spawn(move || {
        let (stream, _) = listener.accept().unwrap();
        configure_stream(&stream).unwrap();
        handle_session_with_runner(stream, TOKEN, runner)
    });
    let client = TcpStream::connect(address).unwrap();
    configure_stream(&client).unwrap();
    (client, server)
}

fn unused_runner() -> TestRunner {
    Arc::new(|_, _, _| panic!("watch-only session must not start a worker"))
}

fn watch_options(root: &std::path::Path) -> TestOptions {
    TestOptions {
        root: Some(root.to_path_buf()),
        ..TestOptions::default()
    }
}

fn test_suite(path: &str, project: Option<&str>, status: TestSuiteStatus) -> TestSuiteResult {
    TestSuiteResult {
        id: format!("{path}-{}", project.unwrap_or("root")),
        path: path.to_string(),
        name: None,
        project: project.map(str::to_string),
        environment: None,
        status,
        duration_ms: 0,
        tests: Vec::new(),
        failures: Vec::new(),
        snapshot: None,
    }
}

fn read_response(stream: &mut TcpStream) -> HostResponse {
    read_frame(stream).unwrap()
}

fn assert_error(response: HostResponse, code: &str) {
    let HostResponseBody::Error { error, .. } = response.body else {
        panic!("expected an error response");
    };
    assert_eq!(error.code, code);
}

#[test]
fn state_machine_reports_busy_and_unknown_identifiers() {
    let root = tempfile::tempdir().unwrap();
    let (watch_sender, _watch_receiver) = mpsc::channel();
    let mut state = SessionState::default();
    assert_eq!(
        state.stop_watch("missing").unwrap_err().code,
        "WAKE_TEST_UNKNOWN_WATCH"
    );
    assert_eq!(
        state
            .watch_control("missing", WatchControl::Rerun)
            .unwrap_err()
            .code,
        "WAKE_TEST_UNKNOWN_WATCH"
    );
    state
        .start_watch(
            "watch-1",
            1,
            watch_options(root.path()),
            watch_sender.clone(),
        )
        .unwrap();
    let generation = state.watch.as_ref().unwrap().generation;
    let WatchNotificationAction::Fatal(fatal) =
        state.enqueue_watch_notification(WatchNotification::Fatal {
            watch_id: "watch-1".to_string(),
            generation,
            message: "synthetic native watcher failure".to_string(),
            paths: Vec::new(),
        })
    else {
        panic!("watcher failures must be fatal host notifications");
    };
    assert_eq!(fatal.request_id, 1);
    assert_eq!(fatal.error.code, "WAKE_TEST_HOST");
    assert!(
        fatal
            .error
            .message
            .contains("synthetic native watcher failure")
    );
    assert_eq!(
        state
            .start_watch("watch-2", 2, watch_options(root.path()), watch_sender)
            .unwrap_err()
            .code,
        "WAKE_TEST_BUSY"
    );
    assert_eq!(
        state.stop_watch("watch-2").unwrap_err().code,
        "WAKE_TEST_UNKNOWN_WATCH"
    );
    let cancellation = state.begin_run("run-1".to_string(), 1).unwrap();
    assert_eq!(
        state.stop_watch("watch-1").unwrap_err().code,
        "WAKE_TEST_BUSY"
    );
    state.active_run.as_mut().unwrap().watch_id = Some("watch-1".to_string());
    assert!(!cancellation.is_cancelled());
    state.enqueue_watch_notification(WatchNotification::Paths {
        watch_id: "watch-1".to_string(),
        generation,
        paths: vec![root.path().join("view.tsx")],
        rediscover: false,
    });
    assert!(cancellation.is_cancelled());
    assert!(state.active_run.as_ref().unwrap().watch_restart);
    assert_eq!(
        state.begin_run("run-2".to_string(), 2).unwrap_err().code,
        "WAKE_TEST_BUSY"
    );
    assert_eq!(
        state.cancel_run("run-2").unwrap_err().code,
        "WAKE_TEST_UNKNOWN_RUN"
    );
    state.cancel_run("run-1").unwrap();
    assert_eq!(
        state.cancel_run("run-1").unwrap_err().code,
        "WAKE_TEST_BUSY"
    );
    state.finish_run("run-1").unwrap();
    state.stop_watch("watch-1").unwrap();
    state.can_shutdown().unwrap();
}

#[test]
fn watcher_filters_only_reserved_root_artifacts_not_same_named_source_directories() {
    let fixture = tempfile::tempdir().unwrap();
    let root = fixture.path();
    let report = root.join("artifacts/results.json");
    let outputs = BTreeSet::from([report.clone()]);
    assert!(!should_watch_path(
        root,
        &outputs,
        &root.join("coverage/index.html")
    ));
    assert!(!should_watch_path(
        root,
        &outputs,
        &root.join("target/debug/wake")
    ));
    assert!(!should_watch_path(root, &outputs, &root.join(".git/index")));
    assert!(!should_watch_path(root, &outputs, &report));
    assert!(should_watch_path(
        root,
        &outputs,
        &root.join("src/coverage/math.ts")
    ));
    assert!(should_watch_path(
        root,
        &outputs,
        &root.join("packages/target/view.tsx")
    ));
    assert!(should_watch_path(
        root,
        &outputs,
        &root.join("__snapshots__/view.test.tsx.snap")
    ));
    let screenshot_directory = root.join("__screenshots__");
    assert!(should_watch_path(
        root,
        &outputs,
        &screenshot_directory.join("__diffs__/view.diff.html")
    ));
    assert!(is_owned_test_artifact(
        &[TestWatchPath {
            path: screenshot_directory,
            recursive: true,
            roles: TestWatchPathRoles::PROJECT_TREE.union(TestWatchPathRoles::BASELINE_INPUT),
        }],
        &root.join("__screenshots__/__diffs__/view.diff.html")
    ));
    assert!(should_watch_path(
        root,
        &outputs,
        &root.join("src/__diffs__/view.tsx")
    ));
}

#[test]
fn normalized_watch_registrations_union_all_roles_for_one_physical_path() {
    let fixture = tempfile::tempdir().unwrap();
    let root = fixture.path().canonicalize().unwrap();
    let registrations = normalize_watch_registrations(
        &root,
        vec![
            TestWatchPath {
                path: root.clone(),
                recursive: true,
                roles: TestWatchPathRoles::PROJECT_TREE,
            },
            TestWatchPath {
                path: root.clone(),
                recursive: false,
                roles: TestWatchPathRoles::COMPILER_INPUT,
            },
            TestWatchPath {
                path: root.clone(),
                recursive: false,
                roles: TestWatchPathRoles::BASELINE_INPUT,
            },
        ],
    );
    assert_eq!(registrations.len(), 1);
    let registration = &registrations[0];
    assert!(registration.recursive);
    assert!(
        registration
            .roles
            .contains(TestWatchPathRoles::PROJECT_TREE)
    );
    assert!(
        registration
            .roles
            .contains(TestWatchPathRoles::COMPILER_INPUT)
    );
    assert!(
        registration
            .roles
            .contains(TestWatchPathRoles::BASELINE_INPUT)
    );
    assert!(is_baseline_watch_input(
        &registrations,
        &root.join("__snapshots__/view.test.tsx.snap")
    ));
    assert!(is_owned_test_artifact(
        &registrations,
        &root.join("__snapshots__/.wake-snapshot-stage")
    ));
}

#[test]
fn external_registration_matches_parent_children_and_rejects_old_generations() {
    let fixture = tempfile::tempdir().unwrap();
    let root = fixture.path().join("app");
    let external = fixture.path().join("shared");
    std::fs::create_dir_all(&root).unwrap();
    std::fs::create_dir_all(&external).unwrap();
    let missing = external.join("generated/dependency.ts");
    let registrations = normalize_watch_registrations(
        &root,
        vec![TestWatchPath {
            path: missing,
            recursive: false,
            roles: TestWatchPathRoles::COMPILER_INPUT,
        }],
    );
    let anchors = watch_anchors(&root, &registrations).unwrap();
    let external = external.canonicalize().unwrap();
    assert_eq!(anchors.get(&external), Some(&false));
    assert!(watch_event_matches(
        &root,
        &registrations,
        &anchors,
        &external.join("generated")
    ));
    assert!(!watch_event_matches(
        &root,
        &registrations,
        &anchors,
        &fixture.path().join("unrelated/file.ts")
    ));

    let (sender, _receiver) = mpsc::channel();
    let mut state = SessionState::default();
    state
        .start_watch("generation", 1, watch_options(&root), sender)
        .unwrap();
    let generation = state.watch.as_ref().unwrap().generation;
    assert!(matches!(
        state.enqueue_watch_notification(WatchNotification::Paths {
            watch_id: "generation".to_string(),
            generation: generation.saturating_sub(1),
            paths: vec![root.join("stale.ts")],
            rediscover: false,
        }),
        WatchNotificationAction::Continue
    ));
    assert!(state.watch.as_ref().unwrap().pending_paths.is_empty());
    state.enqueue_watch_notification(WatchNotification::Rescan {
        watch_id: "generation".to_string(),
        generation,
    });
    assert!(state.watch.as_ref().unwrap().rescan_required);
}

#[test]
fn failed_watch_cache_is_project_aware_and_partial_runs_merge() {
    let root = tempfile::tempdir().unwrap();
    let (sender, _receiver) = mpsc::channel();
    let mut state = SessionState::default();
    state
        .start_watch("failed-cache", 1, watch_options(root.path()), sender)
        .unwrap();
    let environment = TestEnvironmentInfo {
        kind: TestEnvironmentKind::Dom,
        v8: "test-v8".to_string(),
        browser: None,
    };
    let mut initial = TestRunResult::empty(
        "initial-run".to_string(),
        "seed".to_string(),
        environment.clone(),
    );
    initial.suites = vec![
        test_suite("same.test.ts", Some("alpha"), TestSuiteStatus::Failed),
        test_suite("same.test.ts", Some("beta"), TestSuiteStatus::Passed),
        test_suite("other.test.ts", None, TestSuiteStatus::Failed),
    ];
    update_failed_suites(
        state.watch.as_mut().unwrap(),
        &initial,
        FailedCacheScope::Full,
    );
    assert_eq!(state.watch.as_ref().unwrap().last_failed.len(), 2);

    let mut partial =
        TestRunResult::empty("partial-run".to_string(), "seed".to_string(), environment);
    partial.suites = vec![test_suite(
        "same.test.ts",
        Some("beta"),
        TestSuiteStatus::Passed,
    )];
    update_failed_suites(
        state.watch.as_mut().unwrap(),
        &partial,
        FailedCacheScope::Partial,
    );
    let failed = state
        .watch
        .as_ref()
        .unwrap()
        .last_failed
        .values()
        .collect::<Vec<_>>();
    assert_eq!(failed.len(), 2);
    assert!(
        failed
            .iter()
            .any(|suite| suite.project.as_deref() == Some("alpha"))
    );
    assert!(
        failed
            .iter()
            .any(|suite| suite.path.ends_with("other.test.ts"))
    );
}

#[test]
fn failed_watch_cache_evicts_deleted_and_renamed_suite_paths() {
    let root = tempfile::tempdir().unwrap();
    let deleted = root.path().join("deleted.test.ts");
    let renamed = root.path().join("renamed.test.ts");
    let replacement = root.path().join("replacement.test.ts");
    std::fs::write(&deleted, "").unwrap();
    std::fs::write(&renamed, "").unwrap();

    let (sender, _receiver) = mpsc::channel();
    let mut state = SessionState::default();
    state
        .start_watch(
            "failed-cache-eviction",
            1,
            watch_options(root.path()),
            sender,
        )
        .unwrap();
    let environment = TestEnvironmentInfo {
        kind: TestEnvironmentKind::Dom,
        v8: "test-v8".to_string(),
        browser: None,
    };
    let mut initial = TestRunResult::empty(
        "initial-run".to_string(),
        "seed".to_string(),
        environment.clone(),
    );
    initial.suites = vec![
        test_suite("deleted.test.ts", None, TestSuiteStatus::Failed),
        test_suite("renamed.test.ts", Some("client"), TestSuiteStatus::Failed),
    ];
    let watch = state.watch.as_mut().unwrap();
    update_failed_suites(watch, &initial, FailedCacheScope::Full);
    assert_eq!(watch.last_failed.len(), 2);

    std::fs::remove_file(deleted).unwrap();
    std::fs::rename(renamed, &replacement).unwrap();
    let replacement_identity = replacement.canonicalize().unwrap();
    prune_missing_failed_suites(watch);
    assert!(watch.last_failed.is_empty());

    let mut rerun = TestRunResult::empty("rerun".to_string(), "seed".to_string(), environment);
    rerun.suites = vec![test_suite(
        "replacement.test.ts",
        Some("client"),
        TestSuiteStatus::Failed,
    )];
    update_failed_suites(watch, &rerun, FailedCacheScope::Partial);
    assert_eq!(watch.last_failed.len(), 1);
    assert!(
        watch
            .last_failed
            .values()
            .any(|suite| suite.path == replacement_identity)
    );
}

#[test]
fn one_connection_handles_watch_lifecycle_and_shutdown_in_order() {
    let root = tempfile::tempdir().unwrap();
    let (mut client, server) = connect_session(unused_runner());
    write_frame(
        &mut client,
        &request(
            1,
            TOKEN,
            HostCommand::StartWatch {
                watch_id: "watch-1".to_string(),
                options: Box::new(watch_options(root.path())),
            },
        ),
    )
    .unwrap();
    let start = read_response(&mut client);
    assert_eq!(start.sequence, 1);
    assert!(matches!(
        start.body,
        HostResponseBody::Ack {
            command: HostAck::StartWatch { watch_id }
        } if watch_id == "watch-1"
    ));
    let ready = read_response(&mut client);
    assert_eq!(ready.sequence, 2);
    assert!(matches!(
        ready.body,
        HostResponseBody::Event {
            event
        } if matches!(&*event, HostEvent::WatchReady { watch_id, .. } if watch_id == "watch-1")
    ));

    write_frame(
        &mut client,
        &request(
            2,
            TOKEN,
            HostCommand::StopWatch {
                watch_id: "watch-1".to_string(),
            },
        ),
    )
    .unwrap();
    let stop = read_response(&mut client);
    assert_eq!(stop.sequence, 3);
    assert!(matches!(
        stop.body,
        HostResponseBody::Ack {
            command: HostAck::StopWatch { watch_id }
        } if watch_id == "watch-1"
    ));

    write_frame(&mut client, &request(3, TOKEN, HostCommand::Shutdown)).unwrap();
    let shutdown = read_response(&mut client);
    assert_eq!(shutdown.sequence, 4);
    assert!(matches!(
        shutdown.body,
        HostResponseBody::Ack {
            command: HostAck::Shutdown
        }
    ));
    drop(client);
    assert_eq!(server.join().unwrap(), SessionAction::Shutdown);
}

#[test]
fn filesystem_watch_emits_an_ordered_fresh_run() {
    let root = tempfile::tempdir().unwrap();
    let runner: TestRunner = Arc::new(|_, watch_paths, _| {
        assert!(watch_paths.is_some(), "filesystem runs carry changed paths");
        WorkerExecution::from_result(TestRunResult::empty(
            "watch-run".to_string(),
            "watch-seed".to_string(),
            TestEnvironmentInfo {
                kind: TestEnvironmentKind::Dom,
                v8: "test-v8".to_string(),
                browser: None,
            },
        ))
    });
    let (mut client, server) = connect_session(runner);
    write_frame(
        &mut client,
        &request(
            1,
            TOKEN,
            HostCommand::StartWatch {
                watch_id: "watch-files".to_string(),
                options: Box::new(watch_options(root.path())),
            },
        ),
    )
    .unwrap();
    assert!(matches!(
        read_response(&mut client).body,
        HostResponseBody::Ack { .. }
    ));
    assert!(matches!(
        read_response(&mut client).body,
        HostResponseBody::Event { event }
            if matches!(*event, HostEvent::WatchReady { .. })
    ));

    std::fs::write(root.path().join("value.ts"), "export const value = 1").unwrap();
    let started = read_response(&mut client);
    let run_id = match started.body {
        HostResponseBody::Event { event } => match *event {
            HostEvent::RunStart { run_id, watching } => {
                assert!(watching);
                run_id
            }
            other => panic!("expected watch runStart, got {other:?}"),
        },
        other => panic!("expected watch event, got {other:?}"),
    };
    let completed = read_response(&mut client);
    assert!(matches!(
        completed.body,
        HostResponseBody::Event { event }
            if matches!(&*event, HostEvent::RunComplete { run_id: completed, .. } if completed == &run_id)
    ));

    write_frame(
        &mut client,
        &request(
            2,
            TOKEN,
            HostCommand::StopWatch {
                watch_id: "watch-files".to_string(),
            },
        ),
    )
    .unwrap();
    assert!(matches!(
        read_response(&mut client).body,
        HostResponseBody::Ack { .. }
    ));
    write_frame(&mut client, &request(3, TOKEN, HostCommand::Shutdown)).unwrap();
    assert!(matches!(
        read_response(&mut client).body,
        HostResponseBody::Ack {
            command: HostAck::Shutdown
        }
    ));
    drop(client);
    assert_eq!(server.join().unwrap(), SessionAction::Shutdown);
}

#[test]
fn token_is_verified_on_every_frame() {
    let root = tempfile::tempdir().unwrap();
    let (mut client, server) = connect_session(unused_runner());
    write_frame(
        &mut client,
        &request(
            1,
            TOKEN,
            HostCommand::StartWatch {
                watch_id: "watch-1".to_string(),
                options: Box::new(watch_options(root.path())),
            },
        ),
    )
    .unwrap();
    assert_eq!(read_response(&mut client).sequence, 1);
    assert_eq!(read_response(&mut client).sequence, 2);

    write_frame(
        &mut client,
        &request(
            2,
            "wrong-token",
            HostCommand::StopWatch {
                watch_id: "watch-1".to_string(),
            },
        ),
    )
    .unwrap();
    let rejected = read_response(&mut client);
    assert_eq!(rejected.sequence, 3);
    assert_error(rejected, "WAKE_TEST_HOST");
    drop(client);
    assert_eq!(server.join().unwrap(), SessionAction::Continue);
}

#[test]
fn build_id_is_verified_on_every_frame() {
    let (mut client, server) = connect_session(unused_runner());
    let mut incompatible = request(1, TOKEN, HostCommand::Shutdown);
    incompatible.build_id = "wake-test-host/incompatible".to_string();
    write_frame(&mut client, &incompatible).unwrap();
    let rejected = read_response(&mut client);
    assert_eq!(rejected.sequence, 1);
    assert_error(rejected, "WAKE_TEST_HOST");
    drop(client);
    assert_eq!(server.join().unwrap(), SessionAction::Continue);
}

#[test]
fn worker_error_is_a_terminal_frame_and_closes_the_protocol_session() {
    let runner: TestRunner = Arc::new(|_, _, _| {
        WorkerExecution::from_error(WorkerError::Host("synthetic worker failure".to_string()))
    });
    let (mut client, server) = connect_session_result(runner);
    write_frame(
        &mut client,
        &request(
            1,
            TOKEN,
            HostCommand::Run {
                run_id: "run-error".to_string(),
                options: Box::new(TestOptions::default()),
            },
        ),
    )
    .unwrap();
    assert_eq!(read_response(&mut client).sequence, 1);
    assert_eq!(read_response(&mut client).sequence, 2);
    let terminal = read_response(&mut client);
    assert_eq!(terminal.sequence, 3);
    let HostResponseBody::Error { run_id, error } = terminal.body else {
        panic!("expected a terminal worker error");
    };
    assert_eq!(run_id.as_deref(), Some("run-error"));
    assert_eq!(error.code, "WAKE_TEST_HOST");

    drop(client);
    assert!(server.join().unwrap().is_err());
}

#[test]
fn started_watch_error_is_terminal_and_closes_the_protocol_session() {
    let root = tempfile::tempdir().unwrap();
    let runner: TestRunner = Arc::new(|_, _, _| {
        WorkerExecution::from_error(WorkerError::Host("synthetic automatic failure".to_string()))
    });
    let (mut client, server) = connect_session_result(runner);
    write_frame(
        &mut client,
        &request(
            1,
            TOKEN,
            HostCommand::StartWatch {
                watch_id: "fatal-watch".to_string(),
                options: Box::new(watch_options(root.path())),
            },
        ),
    )
    .unwrap();
    assert!(matches!(
        read_response(&mut client).body,
        HostResponseBody::Ack { .. }
    ));
    assert!(matches!(
        read_response(&mut client).body,
        HostResponseBody::Event { .. }
    ));
    write_frame(
        &mut client,
        &request(
            2,
            TOKEN,
            HostCommand::WatchControl {
                watch_id: "fatal-watch".to_string(),
                control: WatchControl::Rerun,
            },
        ),
    )
    .unwrap();
    assert!(matches!(
        read_response(&mut client).body,
        HostResponseBody::Ack { .. }
    ));
    assert!(matches!(
        read_response(&mut client).body,
        HostResponseBody::Event { event }
            if matches!(&*event, HostEvent::RunStart { watching: true, .. })
    ));
    let HostResponseBody::WatchRunError {
        watch_id,
        run_id,
        started,
        error,
    } = read_response(&mut client).body
    else {
        panic!("expected a terminal watch error");
    };
    assert_eq!(watch_id, "fatal-watch");
    assert!(run_id.is_some());
    assert!(started);
    assert_eq!(error.code, "WAKE_TEST_HOST");
    drop(client);
    assert!(server.join().unwrap().is_err());
}

#[test]
fn run_remains_responsive_to_busy_cancel_and_final_result() {
    let runner: TestRunner = Arc::new(|_, _, cancellation| {
        while !cancellation.is_cancelled() {
            std::thread::yield_now();
        }
        WorkerExecution::from_result(TestRunResult::empty(
            "cancelled-run".to_string(),
            "seed".to_string(),
            TestEnvironmentInfo {
                kind: TestEnvironmentKind::Dom,
                v8: "test-v8".to_string(),
                browser: None,
            },
        ))
    });
    let (mut client, server) = connect_session(runner);

    write_frame(
        &mut client,
        &request(
            1,
            TOKEN,
            HostCommand::Run {
                run_id: "run-1".to_string(),
                options: Box::new(TestOptions::default()),
            },
        ),
    )
    .unwrap();
    let accepted = read_response(&mut client);
    let started = read_response(&mut client);
    assert_eq!((accepted.sequence, started.sequence), (1, 2));
    assert!(matches!(
        accepted.body,
        HostResponseBody::Ack {
            command: HostAck::Run { run_id }
        } if run_id == "run-1"
    ));
    assert!(matches!(
        started.body,
        HostResponseBody::Event {
            event
        } if matches!(*event, HostEvent::RunStart { ref run_id, watching: false } if run_id == "run-1")
    ));

    write_frame(
        &mut client,
        &request(
            2,
            TOKEN,
            HostCommand::Run {
                run_id: "run-2".to_string(),
                options: Box::new(TestOptions::default()),
            },
        ),
    )
    .unwrap();
    assert_error(read_response(&mut client), "WAKE_TEST_BUSY");

    write_frame(
        &mut client,
        &request(
            3,
            TOKEN,
            HostCommand::Cancel {
                run_id: "run-1".to_string(),
            },
        ),
    )
    .unwrap();
    let cancel = read_response(&mut client);
    assert_eq!(cancel.sequence, 4);
    assert!(matches!(
        cancel.body,
        HostResponseBody::Ack {
            command: HostAck::Cancel { run_id }
        } if run_id == "run-1"
    ));

    let completed = read_response(&mut client);
    assert_eq!(completed.sequence, 5);
    let HostResponseBody::Result { run_id, result } = completed.body else {
        panic!("expected a terminal run result");
    };
    assert_eq!(run_id, "run-1");
    assert_eq!(result.run_id, "run-1");
    assert!(!result.success);
    assert_eq!(result.termination_reason, TestTerminationReason::Cancelled);

    write_frame(
        &mut client,
        &request(
            4,
            TOKEN,
            HostCommand::Cancel {
                run_id: "run-1".to_string(),
            },
        ),
    )
    .unwrap();
    assert_error(read_response(&mut client), "WAKE_TEST_UNKNOWN_RUN");

    write_frame(&mut client, &request(5, TOKEN, HostCommand::Shutdown)).unwrap();
    let shutdown = read_response(&mut client);
    assert_eq!(shutdown.sequence, 7);
    assert!(matches!(
        shutdown.body,
        HostResponseBody::Ack {
            command: HostAck::Shutdown
        }
    ));
    drop(client);
    assert_eq!(server.join().unwrap(), SessionAction::Shutdown);
}
