use super::*;

#[test]
fn html_template_is_shared_by_build_and_dev() {
    for configured in [false, true] {
        let fixture = Fixture::new("html-template-shared");
        fixture.write(
            "public/index.html",
            "<head></head><body>WRONG_PUBLIC</body>",
        );
        fixture.write(
            "index.html",
            "<head><title>ROOT_TEMPLATE</title></head><body><div id=\"root\"></div></body>",
        );
        let marker = if configured {
            fixture.write("shell/custom.shell", "<head><title>CUSTOM_TEMPLATE</title></head><body data-custom=\"yes\"><div id=\"root\"></div></body>");
            fixture.write(
                wake_config::CONFIG_FILE,
                "[html]\nentry = \"src/index.js\"\ntemplate = \"shell/custom.shell\"\n",
            );
            "CUSTOM_TEMPLATE"
        } else {
            "ROOT_TEMPLATE"
        };
        build(
            BuildOptions {
                project: fixture.project(),
                outdir: Some(fixture.0.join("dist")),
                write: true,
                ..BuildOptions::default()
            },
            &CancellationToken::default(),
        )
        .unwrap();
        let html = std::fs::read_to_string(fixture.0.join("dist/index.html")).unwrap();
        assert!(html.contains(marker), "{html}");
        assert!(!html.contains("WRONG_PUBLIC"));
        assert!(html.contains("<script defer src="));
        let reservation = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let port = reservation.local_addr().unwrap().port();
        drop(reservation);
        let server = start_dev_server(DevServerOptions {
            project: fixture.project(),
            port: Some(port),
            ..DevServerOptions::default()
        })
        .unwrap();
        let html = http_get(port, "/");
        server.close().unwrap();
        assert!(html.contains(marker), "{html}");
        assert!(!html.contains("WRONG_PUBLIC"));
        assert!(html.contains("/__wake/client.js"));
        assert!(html.contains("bundle.js"));
    }
}

#[test]
fn html_template_dev_ignores_public_and_uses_explicit_path() {
    let fixture = Fixture::new("html-template-dev");
    fixture.write(
        "public/index.html",
        "<head></head><body>WRONG_PUBLIC</body>",
    );
    fixture.write("index.html", "<head></head><body>WRONG_ROOT</body>");
    fixture.write(
        "templates/custom.shell",
        "<head><title>EXPLICIT_SHELL</title></head><body><div id=\"root\"></div></body>",
    );
    fixture.write(
        wake_config::CONFIG_FILE,
        "[html]\nentry = \"src/index.js\"\ntemplate = \"templates/custom.shell\"\n",
    );
    let reservation = TcpListener::bind(("127.0.0.1", 0)).unwrap();
    let port = reservation.local_addr().unwrap().port();
    drop(reservation);
    let server = start_dev_server(DevServerOptions {
        project: fixture.project(),
        port: Some(port),
        ..DevServerOptions::default()
    })
    .unwrap();
    let html = http_get(port, "/");
    let index = http_get(port, "/index.html");
    server.close().unwrap();
    assert!(html.contains("EXPLICIT_SHELL"), "{html}");
    assert!(index.contains("EXPLICIT_SHELL"), "{index}");
    assert!(index.contains("/__wake/client.js"));
    assert!(!html.contains("WRONG_PUBLIC"));
    assert!(!html.contains("WRONG_ROOT"));
}

#[test]
fn html_template_dev_watches_edits_and_failed_path_candidates() {
    let fixture = Fixture::new("html-template-watch");
    fixture.write(
        "templates/first.shell",
        "<head></head><body>FIRST_SHELL</body>",
    );
    fixture.write(
        wake_config::CONFIG_FILE,
        "[html]\nentry = \"src/index.js\"\ntemplate = \"templates/first.shell\"\n",
    );
    let reservation = TcpListener::bind(("127.0.0.1", 0)).unwrap();
    let port = reservation.local_addr().unwrap().port();
    drop(reservation);
    let server = start_dev_server(DevServerOptions {
        project: fixture.project(),
        port: Some(port),
        ..DevServerOptions::default()
    })
    .unwrap();
    let wait_for = |marker: &str| {
        let deadline = Instant::now() + Duration::from_secs(15);
        loop {
            let html = http_get(port, "/");
            if html.contains(marker) {
                break;
            }
            if Instant::now() >= deadline {
                server.close().unwrap();
                panic!("template did not update to {marker}: {html}");
            }
            thread::sleep(Duration::from_millis(25));
        }
    };
    wait_for("FIRST_SHELL");
    fixture.write(
        "templates/first.shell",
        "<head></head><body>EDITED_SHELL</body>",
    );
    wait_for("EDITED_SHELL");
    server.drain_events();
    fixture.write(
        wake_config::CONFIG_FILE,
        "[html]\nentry = \"src/index.js\"\ntemplate = \"new-directory/second.shell\"\n",
    );
    let wait_for_error = || {
        let deadline = Instant::now() + Duration::from_secs(15);
        loop {
            if server.drain_events().iter().any(|event| matches!(event,
                DevServerEvent::Diagnostic { diagnostic } if diagnostic.message.contains("second.shell")
            )) { break; }
            if Instant::now() >= deadline {
                server.close().unwrap();
                panic!("missing template did not report a diagnostic");
            }
            thread::sleep(Duration::from_millis(25));
        }
    };
    wait_for_error();
    assert!(http_get(port, "/").contains("EDITED_SHELL"));
    fixture.write(
        "new-directory/second.shell",
        "<head></head><body>RECOVERED_SHELL</body>",
    );
    wait_for("RECOVERED_SHELL");
    server.drain_events();
    std::fs::remove_file(fixture.0.join("new-directory/second.shell")).unwrap();
    wait_for_error();
    assert!(http_get(port, "/").contains("RECOVERED_SHELL"));
    fixture.write(
        "new-directory/second.shell",
        "<head></head><body>RESTORED_SHELL</body>",
    );
    wait_for("RESTORED_SHELL");
    server.close().unwrap();
}

#[test]
fn html_template_missing_explicit_preserves_production_output() {
    let fixture = Fixture::new("html-template-missing");
    let options = BuildOptions {
        project: fixture.project(),
        outdir: Some(fixture.0.join("dist")),
        write: true,
        ..BuildOptions::default()
    };
    build(options.clone(), &CancellationToken::default()).unwrap();
    let previous = std::fs::read(fixture.0.join("dist/index.html")).unwrap();
    fixture.write(
        wake_config::CONFIG_FILE,
        "[html]\nentry = \"src/index.js\"\ntemplate = \"missing.shell\"\n",
    );
    let error = build(options, &CancellationToken::default()).unwrap_err();
    assert!(error.to_string().contains("missing.shell"), "{error}");
    assert_eq!(
        std::fs::read(fixture.0.join("dist/index.html")).unwrap(),
        previous
    );
}

#[test]
fn dev_server_close_is_idempotent_and_releases_its_port() {
    let fixture = Fixture::new("dev");
    let reservation = TcpListener::bind(("127.0.0.1", 0)).unwrap();
    let port = reservation.local_addr().unwrap().port();
    drop(reservation);

    let server = start_dev_server(DevServerOptions {
        project: fixture.project(),
        port: Some(port),
        ..DevServerOptions::default()
    })
    .unwrap();
    assert_eq!(server.url(), format!("http://127.0.0.1:{port}/"));
    let initial_events = server.drain_events();
    assert!(initial_events.iter().any(|event| matches!(
        event,
        DevServerEvent::Rebuilt {
            initial: true,
            modules,
            updated_modules: _,
            chunks,
            duration_ms,
            ..
        } if *modules > 0 && *chunks > 0 && *duration_ms >= 0.0
    )));
    let closing = server.clone();
    let waiting = server.clone();
    let closing = thread::spawn(move || closing.close());
    let waiting = thread::spawn(move || waiting.wait_until_closed());
    closing.join().unwrap().unwrap();
    waiting.join().unwrap().unwrap();
    server.close().unwrap();
    assert!(
        server
            .drain_events()
            .iter()
            .any(|event| matches!(event, DevServerEvent::Closed))
    );
    let rebound = TcpListener::bind(("127.0.0.1", port)).unwrap();
    drop(rebound);
}

#[test]
fn dev_server_events_keep_structured_source_diagnostics() {
    let fixture = Fixture::new("dev-diagnostic");
    fixture.write(
        "src/index.js",
        "const first = 1;\nconst second = 2;\nconst broken = ;\n",
    );
    let reservation = TcpListener::bind(("127.0.0.1", 0)).unwrap();
    let port = reservation.local_addr().unwrap().port();
    drop(reservation);
    let server = start_dev_server(DevServerOptions {
        project: fixture.project(),
        port: Some(port),
        ..DevServerOptions::default()
    })
    .unwrap();
    let events = server.drain_events();
    let json = serde_json::to_value(&events).unwrap();
    assert!(json.as_array().unwrap().iter().any(|event| {
        event["type"] == "diagnostic"
            && event["diagnostic"]["location"]["line"] == 3
            && event["diagnostic"]["location"]["lineText"] == "const broken = ;"
    }));
    let diagnostic = events
        .iter()
        .find_map(|event| match event {
            DevServerEvent::Diagnostic { diagnostic } => Some(diagnostic),
            _ => None,
        })
        .expect("structured diagnostic event");
    assert_eq!(diagnostic.severity, "error");
    assert_eq!(
        diagnostic.location.as_ref().map(|location| location.line),
        Some(3)
    );
    assert_eq!(
        diagnostic
            .location
            .as_ref()
            .map(|location| location.line_text.as_str()),
        Some("const broken = ;")
    );
    server.close().unwrap();
}

#[test]
fn dev_server_bind_failure_returns_without_leaving_a_watcher() {
    let fixture = Fixture::new("bind-failure");
    let reservation = TcpListener::bind(("127.0.0.1", 0)).unwrap();
    let port = reservation.local_addr().unwrap().port();
    let error = match start_dev_server(DevServerOptions {
        project: fixture.project(),
        port: Some(port),
        ..DevServerOptions::default()
    }) {
        Ok(server) => {
            let _ = server.close();
            panic!("occupied port unexpectedly accepted")
        }
        Err(error) => error,
    };
    assert_eq!(error.code, "WAKE_IO");
    drop(reservation);
}

#[test]
fn auto_import_style_is_shared_by_build_and_dev() {
    let fixture = Fixture::new("component-style");
    fixture.write(
        wake_config::CONFIG_FILE,
        r#"[html]
entry = "src/index.js"
[[transform.auto_import_style]]
package = "@example/ui-*"
style = "dist/theme.css"
"#,
    );
    fixture.write("src/index.js", "import '../button/esm/index.mjs';");
    fixture.write("button/package.json", r#"{"name":"@example/ui-button"}"#);
    fixture.write("button/esm/index.mjs", "globalThis.button = true;");
    fixture.write("button/dist/theme.css", ".custom-button { color: red; }");
    let dist = fixture.0.join("dist");
    build(
        BuildOptions {
            project: fixture.project(),
            outdir: Some(dist.clone()),
            write: true,
            ..BuildOptions::default()
        },
        &CancellationToken::default(),
    )
    .unwrap();
    assert!(std::fs::read_dir(dist).unwrap().flatten().any(|entry| {
        let path = entry.path();
        path.extension().is_some_and(|ext| ext == "css")
            && std::fs::read_to_string(path)
                .unwrap()
                .contains(".custom-button")
    }));

    let reservation = TcpListener::bind(("127.0.0.1", 0)).unwrap();
    let port = reservation.local_addr().unwrap().port();
    drop(reservation);
    let server = start_dev_server(DevServerOptions {
        project: fixture.project(),
        port: Some(port),
        ..DevServerOptions::default()
    })
    .unwrap();
    let html = http_get(port, "/");
    let js = http_get(port, "/bundle.js");
    // The bootstrap may defer the application entry. Follow its emitted URLs.
    let assets: Vec<_> = js
        .split('"')
        .filter(|url| url.ends_with(".js") || url.ends_with(".css"))
        .chain(html.split('"').filter(|url| url.ends_with(".css")))
        .map(|url| http_get(port, &format!("/{}", url.trim_start_matches('/'))))
        .collect();
    server.close().unwrap();
    assert!(
        js.contains(".custom-button")
            || assets.iter().any(|asset| asset.contains(".custom-button"))
    );
}
