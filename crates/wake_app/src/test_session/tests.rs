use super::*;
use std::net::TcpListener;
use wake_test_contract::{TestCaseResult, TestStatus, TestTerminationReason};

#[test]
fn test_session_event_fields_use_the_public_camel_case_contract() {
    let event = TestSessionEvent::TestCaseResult {
        run_id: "run-public-contract".to_string(),
        suite_id: "suite-public-contract".to_string(),
        result: Box::new(TestCaseResult {
            id: "case-public-contract".to_string(),
            name: "case".to_string(),
            full_name: "suite case".to_string(),
            status: TestStatus::Passed,
            duration_ms: 1,
            assertions: 1,
            attempts: 1,
            location: None,
            failures: Vec::new(),
        }),
    };
    let serialized = serde_json::to_value(event).unwrap();

    assert_eq!(serialized["type"], "testCaseResult");
    assert_eq!(serialized["runId"], "run-public-contract");
    assert_eq!(serialized["suiteId"], "suite-public-contract");
    assert!(serialized.get("run_id").is_none());
    assert!(serialized.get("suite_id").is_none());
}

fn test_protocol_pair() -> (TestProtocolSession, TcpStream) {
    let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
    let address = listener.local_addr().unwrap();
    let client = TcpStream::connect(address).unwrap();
    let (server, _) = listener.accept().unwrap();
    server
        .set_read_timeout(Some(Duration::from_secs(5)))
        .unwrap();
    (
        TestProtocolSession::new(client, "test-token".to_string()).unwrap(),
        server,
    )
}

fn test_host_response(request_id: u64, sequence: u64, body: HostResponseBody) -> HostResponse {
    HostResponse {
        protocol_version: PROTOCOL_VERSION,
        build_id: HOST_BUILD_ID.to_string(),
        request_id,
        sequence,
        body,
    }
}

fn empty_test_result(run_id: String) -> TestRunResult {
    TestRunResult::empty(
        run_id,
        "test-seed".to_string(),
        wake_test_contract::TestEnvironmentInfo {
            kind: wake_test_contract::TestEnvironmentKind::Dom,
            v8: "test-v8".to_string(),
            browser: None,
        },
    )
}

#[test]
fn test_protocol_reuses_one_connection_for_run_events_and_shutdown() {
    let (mut protocol, mut server) = test_protocol_pair();
    let host = thread::spawn(move || {
        let run: HostRequest = wake_test_contract::protocol::read_frame(&mut server).unwrap();
        let HostCommand::Run { run_id, .. } = run.command else {
            panic!("expected run command");
        };
        write_frame(
            &mut server,
            &test_host_response(
                run.request_id,
                1,
                HostResponseBody::Ack {
                    command: HostAck::Run {
                        run_id: run_id.clone(),
                    },
                },
            ),
        )
        .unwrap();
        write_frame(
            &mut server,
            &test_host_response(
                run.request_id,
                2,
                HostResponseBody::Event {
                    event: Box::new(HostEvent::RunStart {
                        run_id: run_id.clone(),
                        watching: false,
                    }),
                },
            ),
        )
        .unwrap();
        write_frame(
            &mut server,
            &test_host_response(
                run.request_id,
                3,
                HostResponseBody::Result {
                    run_id: run_id.clone(),
                    result: Box::new(empty_test_result(run_id)),
                },
            ),
        )
        .unwrap();

        let shutdown: HostRequest = wake_test_contract::protocol::read_frame(&mut server).unwrap();
        assert!(matches!(shutdown.command, HostCommand::Shutdown));
        write_frame(
            &mut server,
            &test_host_response(
                shutdown.request_id,
                4,
                HostResponseBody::Ack {
                    command: HostAck::Shutdown,
                },
            ),
        )
        .unwrap();
    });

    let result = protocol
        .run(TestOptions::default(), &CancellationToken::default())
        .unwrap();
    assert!(result.success);
    let events = protocol.drain_events();
    assert!(matches!(
        &events[..],
        [
            TestSessionEvent::RunStart { run_id, watching: false },
            TestSessionEvent::RunComplete { result }
        ] if run_id == &result.run_id
    ));
    protocol.shutdown().unwrap();
    protocol.close_transport();
    host.join().unwrap();
}

#[test]
fn test_protocol_cancel_uses_the_active_connection_and_resolves_cancelled_result() {
    let (mut protocol, mut server) = test_protocol_pair();
    let (started_tx, started_rx) = std::sync::mpsc::channel();
    let host = thread::spawn(move || {
        let run: HostRequest = wake_test_contract::protocol::read_frame(&mut server).unwrap();
        let HostCommand::Run { run_id, .. } = run.command else {
            panic!("expected run command");
        };
        write_frame(
            &mut server,
            &test_host_response(
                run.request_id,
                1,
                HostResponseBody::Ack {
                    command: HostAck::Run {
                        run_id: run_id.clone(),
                    },
                },
            ),
        )
        .unwrap();
        write_frame(
            &mut server,
            &test_host_response(
                run.request_id,
                2,
                HostResponseBody::Event {
                    event: Box::new(HostEvent::RunStart {
                        run_id: run_id.clone(),
                        watching: false,
                    }),
                },
            ),
        )
        .unwrap();
        started_tx.send(()).unwrap();

        let cancel: HostRequest = wake_test_contract::protocol::read_frame(&mut server).unwrap();
        assert!(matches!(
            &cancel.command,
            HostCommand::Cancel { run_id: cancelled } if cancelled == &run_id
        ));
        write_frame(
            &mut server,
            &test_host_response(
                cancel.request_id,
                3,
                HostResponseBody::Ack {
                    command: HostAck::Cancel {
                        run_id: run_id.clone(),
                    },
                },
            ),
        )
        .unwrap();
        let mut result = empty_test_result(run_id.clone());
        result.success = false;
        result.termination_reason = TestTerminationReason::Cancelled;
        write_frame(
            &mut server,
            &test_host_response(
                run.request_id,
                4,
                HostResponseBody::Result {
                    run_id,
                    result: Box::new(result),
                },
            ),
        )
        .unwrap();

        let shutdown: HostRequest = wake_test_contract::protocol::read_frame(&mut server).unwrap();
        write_frame(
            &mut server,
            &test_host_response(
                shutdown.request_id,
                5,
                HostResponseBody::Ack {
                    command: HostAck::Shutdown,
                },
            ),
        )
        .unwrap();
    });
    let cancellation = CancellationToken::default();
    let cancelling = cancellation.clone();
    let canceller = thread::spawn(move || {
        started_rx.recv().unwrap();
        cancelling.cancel();
    });

    let result = protocol.run(TestOptions::default(), &cancellation).unwrap();
    assert!(!result.success);
    assert_eq!(result.termination_reason, TestTerminationReason::Cancelled);
    protocol.shutdown().unwrap();
    protocol.close_transport();
    canceller.join().unwrap();
    host.join().unwrap();
}

#[test]
fn test_protocol_validates_build_request_and_sequence_envelopes() {
    for invalid in ["build", "request", "sequence"] {
        let (mut protocol, mut server) = test_protocol_pair();
        let host = thread::spawn(move || {
            let request: HostRequest =
                wake_test_contract::protocol::read_frame(&mut server).unwrap();
            let HostCommand::StartWatch { watch_id, .. } = request.command else {
                panic!("expected start-watch command");
            };
            let mut response = test_host_response(
                request.request_id,
                1,
                HostResponseBody::Ack {
                    command: HostAck::StartWatch { watch_id },
                },
            );
            match invalid {
                "build" => response.build_id = "incompatible-build".to_string(),
                "request" => response.request_id += 1,
                "sequence" => response.sequence += 1,
                _ => unreachable!(),
            }
            write_frame(&mut server, &response).unwrap();
        });

        let error = protocol.start_watch(TestOptions::default()).unwrap_err();
        assert_eq!(error.code, "WAKE_TEST_HOST", "{invalid}");
        protocol.close_transport();
        host.join().unwrap();
    }
}

#[test]
fn test_protocol_pre_start_watch_error_is_diagnostic_and_the_next_run_recovers() {
    let (mut protocol, mut server) = test_protocol_pair();
    let host = thread::spawn(move || {
        let start: HostRequest = wake_test_contract::protocol::read_frame(&mut server).unwrap();
        let HostCommand::StartWatch { watch_id, .. } = start.command else {
            panic!("expected start-watch command");
        };
        write_frame(
            &mut server,
            &test_host_response(
                start.request_id,
                1,
                HostResponseBody::Ack {
                    command: HostAck::StartWatch {
                        watch_id: watch_id.clone(),
                    },
                },
            ),
        )
        .unwrap();
        write_frame(
            &mut server,
            &test_host_response(
                start.request_id,
                2,
                HostResponseBody::Event {
                    event: Box::new(HostEvent::WatchReady {
                        watch_id: watch_id.clone(),
                        root: "/workspace".to_string(),
                    }),
                },
            ),
        )
        .unwrap();
        write_frame(
            &mut server,
            &test_host_response(
                start.request_id,
                3,
                HostResponseBody::WatchRunError {
                    watch_id: watch_id.clone(),
                    run_id: None,
                    started: false,
                    error: HostError {
                        code: "WAKE_TEST_RUNTIME".to_string(),
                        message: "temporary pre-start failure".to_string(),
                        path: Some("view.test.tsx".to_string()),
                    },
                },
            ),
        )
        .unwrap();
        write_frame(
            &mut server,
            &test_host_response(
                start.request_id,
                4,
                HostResponseBody::Event {
                    event: Box::new(HostEvent::RunStart {
                        run_id: "watch-run-recovery".to_string(),
                        watching: true,
                    }),
                },
            ),
        )
        .unwrap();
        write_frame(
            &mut server,
            &test_host_response(
                start.request_id,
                5,
                HostResponseBody::Event {
                    event: Box::new(HostEvent::RunComplete {
                        watch_id: watch_id.clone(),
                        run_id: "watch-run-recovery".to_string(),
                        result: Box::new(empty_test_result("watch-run-recovery".to_string())),
                    }),
                },
            ),
        )
        .unwrap();

        let stop: HostRequest = wake_test_contract::protocol::read_frame(&mut server).unwrap();
        write_frame(
            &mut server,
            &test_host_response(
                stop.request_id,
                6,
                HostResponseBody::Ack {
                    command: HostAck::StopWatch { watch_id },
                },
            ),
        )
        .unwrap();
        let shutdown: HostRequest = wake_test_contract::protocol::read_frame(&mut server).unwrap();
        write_frame(
            &mut server,
            &test_host_response(
                shutdown.request_id,
                7,
                HostResponseBody::Ack {
                    command: HostAck::Shutdown,
                },
            ),
        )
        .unwrap();
    });

    protocol.start_watch(TestOptions::default()).unwrap();
    for _ in 0..100 {
        protocol.poll_watch_events().unwrap();
        if protocol
            .events
            .iter()
            .any(|event| matches!(event, TestSessionEvent::RunComplete { .. }))
        {
            break;
        }
        thread::sleep(Duration::from_millis(1));
    }
    let events = protocol.drain_events();
    assert!(matches!(
        &events[..],
        [
            TestSessionEvent::Diagnostic { run_id: None, diagnostic },
            TestSessionEvent::RunStart { run_id: recovered, .. },
            TestSessionEvent::RunComplete { result },
        ] if diagnostic.code == "WAKE_TEST_RUNTIME"
            && recovered == "watch-run-recovery"
            && result.run_id == *recovered
    ));
    protocol.stop_watch().unwrap();
    protocol.shutdown().unwrap();
    protocol.close_transport();
    host.join().unwrap();
}

#[test]
fn test_protocol_started_watch_error_is_diagnostic_then_terminal() {
    let (mut protocol, mut server) = test_protocol_pair();
    let host = thread::spawn(move || {
        let start: HostRequest = wake_test_contract::protocol::read_frame(&mut server).unwrap();
        let HostCommand::StartWatch { watch_id, .. } = start.command else {
            panic!("expected start-watch command");
        };
        for response in [
            HostResponseBody::Ack {
                command: HostAck::StartWatch {
                    watch_id: watch_id.clone(),
                },
            },
            HostResponseBody::Event {
                event: Box::new(HostEvent::WatchReady {
                    watch_id: watch_id.clone(),
                    root: "/workspace".to_string(),
                }),
            },
            HostResponseBody::Event {
                event: Box::new(HostEvent::RunStart {
                    run_id: "fatal-run".to_string(),
                    watching: true,
                }),
            },
            HostResponseBody::WatchRunError {
                watch_id,
                run_id: Some("fatal-run".to_string()),
                started: true,
                error: HostError {
                    code: "WAKE_TEST_HOST".to_string(),
                    message: "fatal host failure".to_string(),
                    path: None,
                },
            },
        ]
        .into_iter()
        .enumerate()
        {
            write_frame(
                &mut server,
                &test_host_response(start.request_id, response.0 as u64 + 1, response.1),
            )
            .unwrap();
        }
    });

    protocol.start_watch(TestOptions::default()).unwrap();
    let deadline = Instant::now() + Duration::from_secs(2);
    let error = loop {
        match protocol.poll_watch_events() {
            Ok(()) if Instant::now() < deadline => thread::sleep(Duration::from_millis(1)),
            Ok(()) => panic!("watch terminal did not arrive before the deadline"),
            Err(error) => break error,
        }
    };
    assert_eq!(error.code, "WAKE_TEST_HOST");
    assert!(!protocol.is_watching());
    assert!(matches!(
        &protocol.drain_events()[..],
        [
            TestSessionEvent::RunStart { run_id, .. },
            TestSessionEvent::Diagnostic {
                run_id: Some(failed),
                diagnostic,
            },
            TestSessionEvent::Closed,
        ] if run_id == "fatal-run"
            && failed == run_id
            && diagnostic.message == "fatal host failure"
    ));
    protocol.close_transport();
    host.join().unwrap();
}

#[test]
fn test_protocol_started_run_error_closes_the_public_event_sequence() {
    let (mut protocol, mut server) = test_protocol_pair();
    let host = thread::spawn(move || {
        let request: HostRequest = wake_test_contract::protocol::read_frame(&mut server).unwrap();
        let HostCommand::Run { run_id, .. } = request.command else {
            panic!("expected run command");
        };
        for (index, body) in [
            HostResponseBody::Ack {
                command: HostAck::Run {
                    run_id: run_id.clone(),
                },
            },
            HostResponseBody::Event {
                event: Box::new(HostEvent::RunStart {
                    run_id: run_id.clone(),
                    watching: false,
                }),
            },
            HostResponseBody::Error {
                run_id: Some(run_id),
                error: HostError {
                    code: "WAKE_TEST_CONFIG".to_string(),
                    message: "invalid test configuration".to_string(),
                    path: None,
                },
            },
        ]
        .into_iter()
        .enumerate()
        {
            write_frame(
                &mut server,
                &test_host_response(request.request_id, index as u64 + 1, body),
            )
            .unwrap();
        }
    });

    let error = protocol
        .run(TestOptions::default(), &CancellationToken::default())
        .unwrap_err();
    assert_eq!(error.code, "WAKE_TEST_CONFIG");
    assert!(matches!(
        &protocol.drain_events()[..],
        [
            TestSessionEvent::RunStart {
                watching: false,
                ..
            },
            TestSessionEvent::Closed,
        ]
    ));
    host.join().unwrap();
}

#[test]
fn test_host_state_errors_preserve_their_public_codes() {
    for code in [
        "WAKE_TEST_BUSY",
        "WAKE_TEST_UNKNOWN_RUN",
        "WAKE_TEST_UNKNOWN_WATCH",
    ] {
        let error = wake_error_from_host(HostError {
            code: code.to_string(),
            message: "state error".to_string(),
            path: None,
        });
        assert_eq!(error.code, code);
    }
}
