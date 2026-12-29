use super::*;

fn conformance_browser_options() -> BrowserLaunchOptions {
    BrowserLaunchOptions {
        executable: std::env::var_os("WAKE_SYSTEM_BROWSER_PATH")
            .filter(|path| !path.is_empty())
            .map(Into::into),
        ..BrowserLaunchOptions::default()
    }
}
use std::io::{BufRead, BufReader};

fn fetch_resource(address: std::net::SocketAddr, path: &str) -> (String, Vec<u8>) {
    let mut stream = TcpStream::connect(address).unwrap();
    stream
        .set_read_timeout(Some(Duration::from_secs(1)))
        .unwrap();
    write!(
        stream,
        "GET {path} HTTP/1.1\r\nHost: wake\r\nConnection: close\r\n\r\n"
    )
    .unwrap();

    read_resource_response(stream)
}

fn fetch_resource_in_two_chunks(
    address: std::net::SocketAddr,
    first: &[u8],
    second: &[u8],
) -> (String, Vec<u8>) {
    let mut stream = TcpStream::connect(address).unwrap();
    stream
        .set_read_timeout(Some(Duration::from_secs(1)))
        .unwrap();
    stream.write_all(first).unwrap();
    stream.flush().unwrap();
    std::thread::sleep(Duration::from_millis(20));
    stream.write_all(second).unwrap();

    read_resource_response(stream)
}

fn read_resource_response(stream: TcpStream) -> (String, Vec<u8>) {
    let mut reader = BufReader::new(stream);
    let mut status = String::new();
    reader.read_line(&mut status).unwrap();
    let mut content_length = None;
    loop {
        let mut header = String::new();
        assert_ne!(reader.read_line(&mut header).unwrap(), 0);
        if header == "\r\n" {
            break;
        }
        if let Some(value) = header
            .strip_prefix("Content-Length:")
            .and_then(|value| value.trim().parse::<usize>().ok())
        {
            content_length = Some(value);
        }
    }
    let mut body = vec![0; content_length.expect("response must have Content-Length")];
    reader.read_exact(&mut body).unwrap();
    (status.trim_end().to_string(), body)
}

fn start_cdp_server<R, F>(handler: F) -> (String, JoinHandle<R>)
where
    R: Send + 'static,
    F: FnOnce(&mut WebSocket<TcpStream>) -> R + Send + 'static,
{
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap();
    let worker = std::thread::spawn(move || {
        let (stream, _) = listener.accept().unwrap();
        let mut socket = tungstenite::accept(stream).unwrap();
        handler(&mut socket)
    });
    (format!("ws://{address}"), worker)
}

fn read_cdp_request(socket: &mut WebSocket<TcpStream>) -> Value {
    loop {
        if let Message::Text(text) = socket.read().unwrap() {
            return serde_json::from_str(text.as_str()).unwrap();
        }
    }
}

fn answer_cdp_request(socket: &mut WebSocket<TcpStream>, request: &Value) {
    socket
        .send(Message::Text(
            json!({
                "id": request["id"],
                "result": {},
            })
            .to_string()
            .into(),
        ))
        .unwrap();
}

enum WriteFault {
    Partial(usize),
    Error(std::io::ErrorKind),
}

struct FaultyCdpStream {
    stream: TcpStream,
    faults: VecDeque<WriteFault>,
    blocked: Arc<AtomicBool>,
}

impl Read for FaultyCdpStream {
    fn read(&mut self, buffer: &mut [u8]) -> std::io::Result<usize> {
        self.stream.read(buffer)
    }
}

impl Write for FaultyCdpStream {
    fn write(&mut self, buffer: &[u8]) -> std::io::Result<usize> {
        if self.blocked.load(Ordering::Relaxed) {
            return Err(std::io::ErrorKind::WouldBlock.into());
        }
        match self.faults.pop_front() {
            Some(WriteFault::Partial(limit)) => {
                self.stream.write(&buffer[..buffer.len().min(limit)])
            }
            Some(WriteFault::Error(kind)) => Err(kind.into()),
            None => self.stream.write(buffer),
        }
    }

    fn flush(&mut self) -> std::io::Result<()> {
        self.stream.flush()
    }
}

fn faulty_cdp_connection(
    faults: Vec<WriteFault>,
    blocked: Arc<AtomicBool>,
    server: impl FnOnce(&mut WebSocket<TcpStream>) + Send + 'static,
) -> (CdpConnection, JoinHandle<()>) {
    use tungstenite::protocol::Role;

    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let stream = TcpStream::connect(listener.local_addr().unwrap()).unwrap();
    let server = std::thread::spawn(move || {
        let (stream, _) = listener.accept().unwrap();
        stream
            .set_read_timeout(Some(Duration::from_secs(2)))
            .unwrap();
        let mut socket = WebSocket::from_raw_socket(stream, Role::Server, None);
        server(&mut socket);
    });
    let mut socket = WebSocket::from_raw_socket(
        FaultyCdpStream {
            stream,
            faults: faults.into(),
            blocked,
        },
        Role::Client,
        None,
    );
    let (outbound, receiver) = mpsc::channel();
    let events = Arc::new(CdpEventQueue::default());
    let worker_events = Arc::clone(&events);
    let worker = std::thread::spawn(move || {
        cdp_worker(&mut socket, receiver, &worker_events, |socket, timeout| {
            let stream = &socket.get_mut().stream;
            stream
                .set_read_timeout(Some(timeout))
                .and_then(|()| stream.set_write_timeout(Some(timeout)))
                .map_err(|error| BrowserError::new(error.to_string()))
        });
    });
    (
        CdpConnection {
            next_id: AtomicU64::new(1),
            outbound,
            events,
            worker: Mutex::new(Some(worker)),
            command_timeout: Duration::from_secs(1),
        },
        server,
    )
}

#[test]
fn cdp_backpressure_flushes_partial_commands_and_pongs_exactly_once() {
    for kind in [std::io::ErrorKind::WouldBlock, std::io::ErrorKind::TimedOut] {
        for ping_first in [false, true] {
            let (connection, server) = faulty_cdp_connection(
                vec![
                    WriteFault::Partial(3),
                    WriteFault::Error(kind),
                    WriteFault::Error(kind),
                ],
                Arc::new(AtomicBool::new(false)),
                move |socket| {
                    if ping_first {
                        socket
                            .send(Message::Ping(b"probe".to_vec().into()))
                            .unwrap();
                        socket
                            .send(Message::Text(json!({"method": "ready"}).to_string().into()))
                            .unwrap();
                        assert_eq!(
                            socket.read().unwrap(),
                            Message::Pong(b"probe".to_vec().into())
                        );
                    }
                    for id in 1..=2 {
                        let Message::Text(text) = socket.read().unwrap() else {
                            panic!("expected exactly one frame for each command");
                        };
                        let request: Value = serde_json::from_str(&text).unwrap();
                        assert_eq!(request["id"], id);
                        assert_eq!(request["method"], "Runtime.evaluate");
                        assert_eq!(request["params"]["expression"], "1 + 1");
                        answer_cdp_request(socket, &request);
                    }
                },
            );
            if ping_first {
                assert!(matches!(
                    connection
                        .wait_for_event(
                            None,
                            "ready",
                            Duration::from_secs(1),
                            &BrowserCancellationToken::new()
                        )
                        .unwrap(),
                    CdpEventWait::Event(_)
                ));
            }
            let first =
                connection.command(None, "Runtime.evaluate", json!({"expression": "1 + 1"}));
            assert!(
                first.is_ok(),
                "{kind:?}, ping_first={ping_first}: {first:?}"
            );
            connection
                .command(None, "Runtime.evaluate", json!({"expression": "1 + 1"}))
                .unwrap();
            drop(connection);
            server.join().unwrap();
        }
    }
}

#[test]
fn cdp_backpressure_keeps_reads_deadlines_and_shutdown_serviceable() {
    let (connection, server) =
        faulty_cdp_connection(Vec::new(), Arc::new(AtomicBool::new(true)), |socket| {
            socket
                .send(Message::Text(json!({"method": "ready"}).to_string().into()))
                .unwrap();
            let _ = socket.read();
        });
    let started = Instant::now();
    let error = connection
        .command_with_timeout(
            None,
            "Runtime.evaluate",
            json!({}),
            Duration::from_millis(80),
        )
        .unwrap_err();
    assert!(
        error.message.contains("Runtime.evaluate timed out"),
        "{error}"
    );
    assert!(started.elapsed() < Duration::from_millis(500));
    assert!(matches!(
        connection
            .wait_for_event(
                None,
                "ready",
                Duration::from_secs(1),
                &BrowserCancellationToken::new()
            )
            .unwrap(),
        CdpEventWait::Event(_)
    ));
    let started = Instant::now();
    drop(connection);
    assert!(started.elapsed() < Duration::from_millis(500));
    server.join().unwrap();
}

#[test]
fn cdp_terminal_write_error_still_closes_the_connection() {
    let (connection, server) = faulty_cdp_connection(
        vec![WriteFault::Error(std::io::ErrorKind::BrokenPipe)],
        Arc::new(AtomicBool::new(false)),
        |socket| {
            let _ = socket.read();
        },
    );
    let first = connection
        .command(None, "Runtime.evaluate", json!({}))
        .unwrap_err();
    assert!(
        first
            .message
            .contains("could not send CDP command Runtime.evaluate")
    );
    let second = connection
        .command(None, "Runtime.evaluate", json!({}))
        .unwrap_err();
    assert_eq!(first, second);
    drop(connection);
    server.join().unwrap();
}

fn test_page(connection: CdpConnection) -> BrowserPage {
    test_page_with_connection(Arc::new(connection))
}

fn test_page_with_connection(connection: Arc<CdpConnection>) -> BrowserPage {
    BrowserPage {
        context_id: "context".into(),
        connection,
        target_id: "target".to_string(),
        session_id: "page".to_string(),
        closed: true,
    }
}

#[test]
fn explicit_missing_browser_is_a_locatable_error() {
    let missing = PathBuf::from("definitely-not-a-wake-browser");
    let error = detect_browser(Some(&missing)).unwrap_err();
    assert_eq!(error.code, "WAKE_TEST_BROWSER");
    assert_eq!(error.path.as_deref(), Some(missing.as_path()));
}

#[test]
fn new_page_emulates_one_fixed_reduced_motion_profile() {
    let (url, worker) = start_cdp_server(|socket| {
        let mut requests = Vec::new();
        for _ in 0..8 {
            let request = read_cdp_request(socket);
            let result = match request["method"].as_str().unwrap() {
                "Target.createTarget" => json!({"targetId": "target"}),
                "Target.attachToTarget" => json!({"sessionId": "page"}),
                _ => json!({}),
            };
            socket
                .send(Message::Text(
                    json!({"id": request["id"], "result": result})
                        .to_string()
                        .into(),
                ))
                .unwrap();
            requests.push(request);
        }
        requests
    });
    let connection = Arc::new(CdpConnection::connect(&url, Duration::from_secs(1)).unwrap());
    let mut context = BrowserContext {
        connection,
        id: "context".to_string(),
        options: BrowserLaunchOptions {
            color_scheme: "dark".to_string(),
            ..BrowserLaunchOptions::default()
        },
        disposed: false,
    };
    let mut page = context.new_page("about:blank").unwrap();
    page.closed = true;
    context.disposed = true;
    drop(page);
    drop(context);
    let requests = worker.join().unwrap();

    let media = requests
        .iter()
        .find(|request| request["method"] == "Emulation.setEmulatedMedia")
        .expect("new pages must configure emulated media");
    assert_eq!(media["sessionId"], "page");
    assert_eq!(
        media["params"]["features"],
        json!([
            {"name": "prefers-color-scheme", "value": "dark"},
            {"name": "prefers-reduced-motion", "value": REDUCED_MOTION},
        ])
    );
    assert_eq!(REDUCED_MOTION, "reduce");
}

#[test]
fn loopback_origin_serves_only_registered_resources() {
    let origin = ResourceOrigin::start(BTreeMap::from([(
        "suite.js".to_string(),
        b"export const answer = 42;".to_vec(),
    )]))
    .unwrap();
    let address = origin.address;

    drop(TcpStream::connect(address).unwrap());

    let (status, body) = fetch_resource_in_two_chunks(
        address,
        b"GET /sui",
        b"te.js HTTP/1.1\r\nHost: wake\r\nConnection: close\r\n\r\n",
    );
    assert_eq!(status, "HTTP/1.1 200 OK");
    assert_eq!(body, b"export const answer = 42;");

    let (status, body) = fetch_resource(address, "/missing.js");
    assert_eq!(status, "HTTP/1.1 404 Not Found");
    assert_eq!(body, b"not found");
}

#[test]
fn loopback_origin_classifies_client_termination() {
    for kind in [
        std::io::ErrorKind::ConnectionReset,
        std::io::ErrorKind::ConnectionAborted,
        std::io::ErrorKind::UnexpectedEof,
        std::io::ErrorKind::NotConnected,
    ] {
        assert!(is_client_termination(&std::io::Error::from(kind)));
    }
    assert!(!is_client_termination(&std::io::Error::from(
        std::io::ErrorKind::TimedOut
    )));
}

#[test]
fn cdp_command_deadline_cannot_be_starved_by_unrelated_events() {
    let (url, worker) = start_cdp_server(|socket| {
        let _request = read_cdp_request(socket);
        for sequence in 0..30 {
            let event = json!({
                "method": "Runtime.consoleAPICalled",
                "params": {"sequence": sequence},
            });
            if socket
                .send(Message::Text(event.to_string().into()))
                .is_err()
            {
                break;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
    });
    let connection = CdpConnection::connect(&url, Duration::from_secs(1)).unwrap();
    let started = Instant::now();
    let error = connection
        .command_with_timeout(
            None,
            "Runtime.evaluate",
            json!({}),
            Duration::from_millis(40),
        )
        .unwrap_err();
    let elapsed = started.elapsed();
    drop(connection);
    worker.join().unwrap();
    assert!(error.message.contains("Runtime.evaluate timed out"));
    assert!(
        elapsed < Duration::from_millis(300),
        "absolute command deadline was starved for {elapsed:?}"
    );
}

#[test]
fn paused_fetch_can_be_resumed_while_evaluation_command_is_pending() {
    let (url, worker) = start_cdp_server(|socket| {
        let evaluation = read_cdp_request(socket);
        assert_eq!(evaluation["method"], "Runtime.evaluate");
        socket
            .send(Message::Text(
                json!({
                    "method": "Fetch.requestPaused",
                    "sessionId": "page",
                    "params": {
                        "requestId": "blocked-fetch",
                        "request": {
                            "url": "https://wake.test/data",
                            "method": "GET",
                            "headers": {},
                        },
                        "frameId": "frame-1",
                        "resourceType": "Fetch",
                    },
                })
                .to_string()
                .into(),
            ))
            .unwrap();

        // The evaluation response is deliberately withheld until a second caller resumes the
        // intercepted request on the same CDP socket.
        let continued = read_cdp_request(socket);
        assert_eq!(continued["method"], "Fetch.continueRequest");
        answer_cdp_request(socket, &continued);
        socket
            .send(Message::Text(
                json!({
                    "id": evaluation["id"],
                    "result": {"result": {"value": "evaluation-finished"}},
                })
                .to_string()
                .into(),
            ))
            .unwrap();
        continued
    });
    let connection =
        Arc::new(CdpConnection::connect(&url, Duration::from_secs(1)).expect("connect test CDP"));
    let page = Arc::new(test_page_with_connection(Arc::clone(&connection)));
    let evaluation_page = Arc::clone(&page);
    let evaluator = std::thread::spawn(move || {
        evaluation_page.evaluate_with_timeout("fetch('/data')", Some(750))
    });
    let paused = page
        .wait_for_fetch_request(Duration::from_secs(1), &BrowserCancellationToken::new())
        .unwrap();
    let CdpEventWait::Event(paused) = paused else {
        panic!("expected a paused Fetch request");
    };
    page.continue_fetch_request(&paused.request_id).unwrap();
    assert_eq!(
        evaluator.join().unwrap().unwrap(),
        Value::String("evaluation-finished".to_string())
    );
    drop(page);
    drop(connection);
    let continued = worker.join().unwrap();
    assert_eq!(continued["sessionId"], "page");
    assert_eq!(continued["params"]["requestId"], "blocked-fetch");
}

#[test]
fn cdp_event_wait_is_promptly_cancellable_without_incoming_messages() {
    let (url, worker) = start_cdp_server(|socket| {
        std::thread::sleep(Duration::from_millis(80));
        let request = read_cdp_request(socket);
        answer_cdp_request(socket, &request);
        request
    });
    let connection = CdpConnection::connect(&url, Duration::from_secs(1)).unwrap();
    let cancellation = BrowserCancellationToken::new();
    let canceller = cancellation.clone();
    let worker_cancel = std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(35));
        canceller.cancel();
    });
    let started = Instant::now();
    let outcome = connection
        .wait_for_event(
            None,
            "Fetch.requestPaused",
            Duration::from_secs(2),
            &cancellation,
        )
        .unwrap();
    let elapsed = started.elapsed();
    worker_cancel.join().unwrap();
    connection
        .command(None, "Browser.getVersion", json!({}))
        .unwrap();
    drop(connection);
    let request = worker.join().unwrap();
    assert_eq!(outcome, CdpEventWait::Cancelled);
    assert_eq!(request["method"], "Browser.getVersion");
    assert!(
        elapsed < Duration::from_millis(250),
        "event cancellation took {elapsed:?}"
    );
}

#[test]
fn fetch_event_wait_filters_sessions_preserves_events_and_continues_request() {
    let (url, worker) = start_cdp_server(|socket| {
        let enabled = read_cdp_request(socket);
        answer_cdp_request(socket, &enabled);
        socket
            .send(Message::Text(
                json!({
                    "method": "Runtime.consoleAPICalled",
                    "sessionId": "page",
                    "params": {"type": "log"},
                })
                .to_string()
                .into(),
            ))
            .unwrap();
        socket
            .send(Message::Text(
                json!({
                    "method": "Fetch.requestPaused",
                    "sessionId": "other-page",
                    "params": {
                        "requestId": "wrong-session",
                        "request": {"url": "https://wrong.test", "method": "GET", "headers": {}},
                        "frameId": "other-frame",
                        "resourceType": "Document",
                    },
                })
                .to_string()
                .into(),
            ))
            .unwrap();
        socket
            .send(Message::Text(
                json!({
                    "method": "Fetch.requestPaused",
                    "sessionId": "page",
                    "params": {
                        "requestId": "request-7",
                        "request": {
                            "url": "https://wake.test/api",
                            "method": "POST",
                            "headers": {"accept": "application/json"},
                            "postData": "{}",
                        },
                        "frameId": "frame-1",
                        "resourceType": "Fetch",
                        "networkId": "network-7",
                    },
                })
                .to_string()
                .into(),
            ))
            .unwrap();
        let continued = read_cdp_request(socket);
        answer_cdp_request(socket, &continued);
        let fulfilled = read_cdp_request(socket);
        answer_cdp_request(socket, &fulfilled);
        (enabled, continued, fulfilled)
    });
    let connection = CdpConnection::connect(&url, Duration::from_secs(1)).unwrap();
    let page = test_page(connection);
    page.enable_fetch_interception(
        &[FetchRequestPattern {
            url_pattern: "https://wake.test/*".to_string(),
            resource_type: Some("Fetch".to_string()),
            request_stage: FetchRequestStage::Request,
        }],
        false,
    )
    .unwrap();
    let outcome = page
        .wait_for_fetch_request(Duration::from_secs(1), &BrowserCancellationToken::new())
        .unwrap();
    let CdpEventWait::Event(paused) = outcome else {
        panic!("expected a paused request");
    };
    assert_eq!(paused.request_id, "request-7");
    assert_eq!(paused.request.url, "https://wake.test/api");
    assert_eq!(paused.request.method, "POST");
    assert_eq!(
        paused.request.headers.get("accept").map(String::as_str),
        Some("application/json")
    );
    assert_eq!(paused.request.post_data.as_deref(), Some("{}"));
    assert_eq!(paused.network_id.as_deref(), Some("network-7"));
    assert!(paused.raw_params().get("sessionId").is_none());
    assert!(page.take_event("Runtime.consoleAPICalled").is_some());
    page.continue_fetch_request(&paused.request_id).unwrap();
    let mut response = FetchFulfillResponse::new(201, b"created".to_vec());
    response.headers.push(FetchHeader {
        name: "content-type".to_string(),
        value: "text/plain".to_string(),
    });
    page.fulfill_fetch_request("request-8", &response).unwrap();
    drop(page);
    let (enabled, continued, fulfilled) = worker.join().unwrap();
    assert_eq!(enabled["method"], "Fetch.enable");
    assert_eq!(
        enabled["params"]["patterns"][0],
        json!({
            "urlPattern": "https://wake.test/*",
            "resourceType": "Fetch",
            "requestStage": "Request",
        })
    );
    assert_eq!(continued["method"], "Fetch.continueRequest");
    assert_eq!(continued["sessionId"], "page");
    assert_eq!(continued["params"]["requestId"], "request-7");
    assert_eq!(fulfilled["method"], "Fetch.fulfillRequest");
    assert_eq!(fulfilled["params"]["requestId"], "request-8");
    assert_eq!(fulfilled["params"]["responseCode"], 201);
    assert_eq!(fulfilled["params"]["body"], "Y3JlYXRlZA==");
}

#[test]
fn typed_pointer_keyboard_and_text_input_emit_protocol_values() {
    let (url, worker) = start_cdp_server(|socket| {
        let mut requests = Vec::new();
        for _ in 0..7 {
            let request = read_cdp_request(socket);
            answer_cdp_request(socket, &request);
            requests.push(request);
        }
        requests
    });
    let connection = CdpConnection::connect(&url, Duration::from_secs(1)).unwrap();
    let page = test_page(connection);
    page.pointer_move(12.5, 24.0).unwrap();
    let modifiers = InputModifiers::CONTROL.union(InputModifiers::SHIFT);
    page.pointer_click(12.5, 24.0, PointerButton::Left, modifiers)
        .unwrap();
    page.pointer_wheel(12.5, 24.0, -3.0, 9.0, InputModifiers::NONE)
        .unwrap();
    page.press_key(&KeyboardInput::new("a", "KeyA").with_text("a"))
        .unwrap();
    page.insert_text("🦀").unwrap();
    drop(page);
    let requests = worker.join().unwrap();

    assert_eq!(requests[0]["method"], "Input.dispatchMouseEvent");
    assert_eq!(requests[0]["params"]["type"], "mouseMoved");
    assert_eq!(requests[1]["params"]["type"], "mousePressed");
    assert_eq!(requests[1]["params"]["button"], "left");
    assert_eq!(requests[1]["params"]["buttons"], 1);
    assert_eq!(requests[1]["params"]["modifiers"], 10);
    assert_eq!(requests[2]["params"]["type"], "mouseReleased");
    assert_eq!(requests[2]["params"]["buttons"], 0);
    assert_eq!(requests[3]["params"]["type"], "mouseWheel");
    assert_eq!(requests[3]["params"]["deltaX"], -3.0);
    assert_eq!(requests[3]["params"]["deltaY"], 9.0);
    assert_eq!(requests[4]["method"], "Input.dispatchKeyEvent");
    assert_eq!(requests[4]["params"]["type"], "keyDown");
    assert_eq!(requests[4]["params"]["key"], "a");
    assert_eq!(requests[4]["params"]["code"], "KeyA");
    assert_eq!(requests[4]["params"]["text"], "a");
    assert_eq!(requests[5]["params"]["type"], "keyUp");
    assert!(requests[5]["params"].get("text").is_none());
    assert_eq!(requests[6]["method"], "Input.insertText");
    assert_eq!(requests[6]["params"]["text"], "🦀");
    assert!(
        requests
            .iter()
            .all(|request| request["sessionId"] == "page")
    );
}

#[test]
fn typed_file_input_resolves_selector_and_sends_owned_paths() {
    let (url, worker) = start_cdp_server(|socket| {
        let document = read_cdp_request(socket);
        socket
            .send(Message::Text(
                json!({
                    "id": document["id"],
                    "result": {"root": {"nodeId": 7}},
                })
                .to_string()
                .into(),
            ))
            .unwrap();
        let query = read_cdp_request(socket);
        socket
            .send(Message::Text(
                json!({
                    "id": query["id"],
                    "result": {"nodeId": 9},
                })
                .to_string()
                .into(),
            ))
            .unwrap();
        let assign = read_cdp_request(socket);
        answer_cdp_request(socket, &assign);
        (document, query, assign)
    });
    let fixture = tempfile::tempdir().unwrap();
    let upload = fixture.path().join("wake.txt");
    fs::write(&upload, b"Wake").unwrap();
    let connection = CdpConnection::connect(&url, Duration::from_secs(1)).unwrap();
    let page = test_page(connection);
    page.set_file_input_files("[data-wake-input=\"7\"]", std::slice::from_ref(&upload))
        .unwrap();
    drop(page);
    let (document, query, assign) = worker.join().unwrap();

    assert_eq!(document["method"], "DOM.getDocument");
    assert_eq!(query["method"], "DOM.querySelector");
    assert_eq!(query["params"]["nodeId"], 7);
    assert_eq!(query["params"]["selector"], "[data-wake-input=\"7\"]");
    assert_eq!(assign["method"], "DOM.setFileInputFiles");
    assert_eq!(assign["params"]["nodeId"], 9);
    assert_eq!(assign["params"]["files"], json!([upload]));
    assert!(
        [&document, &query, &assign]
            .iter()
            .all(|request| request["sessionId"] == "page")
    );
}

#[test]
fn typed_screenshot_clip_emits_exact_protocol_values_and_owned_png() {
    let (url, worker) = start_cdp_server(|socket| {
        let request = read_cdp_request(socket);
        socket
            .send(Message::Text(
                json!({
                    "id": request["id"],
                    "result": {"data": "AQIDBA=="},
                })
                .to_string()
                .into(),
            ))
            .unwrap();
        request
    });
    let connection = CdpConnection::connect(&url, Duration::from_secs(1)).unwrap();
    let page = test_page(connection);
    let png = page
        .screenshot_png_with_clip(Some(&ScreenshotClip {
            x: 10.5,
            y: 20.25,
            width: 320.0,
            height: 180.0,
            scale: 1.0,
        }))
        .unwrap();
    drop(page);
    let request = worker.join().unwrap();

    assert_eq!(png, [1, 2, 3, 4]);
    assert_eq!(request["method"], "Page.captureScreenshot");
    assert_eq!(request["sessionId"], "page");
    assert_eq!(request["params"]["format"], "png");
    assert_eq!(request["params"]["fromSurface"], true);
    assert_eq!(request["params"]["captureBeyondViewport"], false);
    assert_eq!(
        request["params"]["clip"],
        json!({
            "x": 10.5,
            "y": 20.25,
            "width": 320.0,
            "height": 180.0,
            "scale": 1.0,
        })
    );
}

#[test]
fn typed_termination_emits_exact_runtime_command() {
    let (url, worker) = start_cdp_server(|socket| {
        let request = read_cdp_request(socket);
        answer_cdp_request(socket, &request);
        request
    });
    let connection = CdpConnection::connect(&url, Duration::from_secs(1)).unwrap();
    let page = test_page(connection);
    page.terminate_execution().unwrap();
    drop(page);
    let request = worker.join().unwrap();

    assert_eq!(request["method"], "Runtime.terminateExecution");
    assert_eq!(request["sessionId"], "page");
    assert_eq!(request["params"], json!({}));
}

#[test]
fn transport_bounded_evaluation_does_not_assign_execution_timeout_policy() {
    let (url, worker) = start_cdp_server(|socket| {
        let request = read_cdp_request(socket);
        socket
            .send(Message::Text(
                json!({
                    "id": request["id"],
                    "result": {"result": {"value": "step-ack"}},
                })
                .to_string()
                .into(),
            ))
            .unwrap();
        request
    });
    let connection = CdpConnection::connect(&url, Duration::from_secs(1)).unwrap();
    let page = test_page(connection);
    let value = page
        .evaluate_with_transport_timeout("globalThis.__wakeSchedulerRunStep('step-1')", 250)
        .unwrap();
    drop(page);
    let request = worker.join().unwrap();

    assert_eq!(value, "step-ack");
    assert_eq!(request["method"], "Runtime.evaluate");
    assert_eq!(request["sessionId"], "page");
    assert_eq!(
        request["params"],
        json!({
            "expression": "globalThis.__wakeSchedulerRunStep('step-1')",
            "awaitPromise": true,
            "returnByValue": true,
            "userGesture": true,
        })
    );
}

#[test]
#[ignore = "requires an installed system Chromium browser"]
fn termination_allows_reuse_but_preserves_queued_jobs() {
    let driver = BrowserDriver::launch(conformance_browser_options()).unwrap();
    let context = driver.create_context().unwrap();
    let page = Arc::new(context.new_page("about:blank").unwrap());
    page.evaluate("globalThis.__wakeTerminatedJobLeaked = false")
        .unwrap();

    let evaluation_page = Arc::clone(&page);
    let evaluator = std::thread::spawn(move || {
        evaluation_page.evaluate(
                "console.log('wake-termination-started'); Promise.resolve().then(() => { globalThis.__wakeTerminatedJobLeaked = true }); for (;;) {}",
            )
    });
    let started = page
        .wait_for_event(
            "Runtime.consoleAPICalled",
            Duration::from_secs(2),
            &BrowserCancellationToken::new(),
        )
        .unwrap();
    assert!(matches!(started, CdpEventWait::Event(_)));

    page.terminate_execution().unwrap();
    let error = evaluator.join().unwrap().unwrap_err();
    assert_eq!(error.code, "WAKE_TEST_BROWSER");
    assert!(
        error.message.contains("terminated")
            || error.message.contains("Execution was terminated")
            || error.message.contains("Internal error"),
        "unexpected termination error: {error:?}"
    );

    let recovered = page
        .evaluate("({ answer: 6 * 7, leaked: globalThis.__wakeTerminatedJobLeaked })")
        .unwrap();
    assert_eq!(recovered["answer"], 42);
    // Chromium keeps Promise jobs queued before Runtime.terminateExecution. A caller may use
    // the page for diagnostics, but a test runner must destroy its BrowserContext instead of
    // executing another case in this realm.
    assert_eq!(recovered["leaked"], true);
}

#[test]
#[ignore = "requires an installed system Chromium browser"]
fn system_browser_cdp_vertical_spike() {
    let driver = BrowserDriver::launch(conformance_browser_options()).unwrap();
    let context = driver.create_context().unwrap();
    let page = context.new_page("about:blank").unwrap();
    let identity = page
            .evaluate(
                "({ answer: 6 * 7, chromium: navigator.userAgent.includes('Chrome'), reducedMotion: matchMedia('(prefers-reduced-motion: reduce)').matches })",
            )
            .unwrap();
    assert_eq!(identity["answer"], 42);
    assert_eq!(identity["chromium"], true);
    assert_eq!(identity["reducedMotion"], true);

    page.evaluate(
            "document.body.innerHTML = '<input id=field style=\"position:fixed;left:0;top:0;width:200px;height:40px\">'; globalThis.inputEvents = []; const field = document.querySelector('#field'); for (const name of ['pointerdown', 'click', 'keydown', 'input']) field.addEventListener(name, event => inputEvents.push(event.type));",
        )
        .unwrap();
    page.pointer_click(10.0, 10.0, PointerButton::Left, InputModifiers::NONE)
        .unwrap();
    page.press_key(&KeyboardInput::new("a", "KeyA").with_text("a"))
        .unwrap();
    page.insert_text("🦀").unwrap();
    let input = page
        .evaluate("({value: document.querySelector('#field').value, events: inputEvents})")
        .unwrap();
    assert_eq!(input["value"], "a🦀");
    assert!(
        input["events"]
            .as_array()
            .unwrap()
            .iter()
            .any(|event| event == "pointerdown")
    );
    assert!(
        input["events"]
            .as_array()
            .unwrap()
            .iter()
            .any(|event| event == "keydown")
    );
    assert!(
        input["events"]
            .as_array()
            .unwrap()
            .iter()
            .any(|event| event == "input")
    );
}
