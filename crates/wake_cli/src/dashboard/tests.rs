use super::*;
use ratatui::backend::TestBackend;

fn render_text(width: u16, height: u16, state: &DashboardState) -> String {
    let backend = TestBackend::new(width, height);
    let mut terminal = Terminal::new(backend).unwrap();
    terminal
        .draw(|frame| render(frame, state, Palette(ColorDepth::None)))
        .unwrap();
    let buffer = terminal.backend().buffer();
    (0..height)
        .map(|y| {
            (0..width)
                .map(|x| buffer[(x, y)].symbol())
                .collect::<Vec<_>>()
                .concat()
                .trim_end()
                .to_string()
        })
        .collect::<Vec<_>>()
        .join("\n")
}

fn diagnostic(severity: &str, message: &str) -> wake_app::DiagnosticInfo {
    wake_app::DiagnosticInfo {
        severity: severity.to_string(),
        code: None,
        message: message.to_string(),
        path: None,
        start: None,
        end: None,
        location: None,
        notes: Vec::new(),
    }
}

fn contract_diagnostic(value: &serde_json::Value) -> wake_app::DiagnosticInfo {
    let location = value
        .get("location")
        .map(|location| wake_app::DiagnosticLocation {
            line: location["line"].as_u64().unwrap() as u32,
            column: location["column"].as_u64().unwrap() as u32,
            end_line: location["endLine"].as_u64().unwrap() as u32,
            end_column: location["endColumn"].as_u64().unwrap() as u32,
            line_text: location["lineText"].as_str().unwrap().to_string(),
            label: location
                .get("label")
                .and_then(serde_json::Value::as_str)
                .map(str::to_string),
        });
    wake_app::DiagnosticInfo {
        severity: value["severity"].as_str().unwrap().to_string(),
        code: value
            .get("code")
            .and_then(serde_json::Value::as_str)
            .map(str::to_string),
        message: value["message"].as_str().unwrap().to_string(),
        path: value
            .get("path")
            .and_then(serde_json::Value::as_str)
            .map(str::to_string),
        start: None,
        end: None,
        location,
        notes: value
            .get("notes")
            .and_then(serde_json::Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(serde_json::Value::as_str)
            .map(str::to_string)
            .collect(),
    }
}

fn contract_diagnostic_text(diagnostic: &wake_app::DiagnosticInfo) -> String {
    let code = diagnostic
        .code
        .as_ref()
        .map_or_else(String::new, |code| format!(" [{code}]"));
    let mut text = format!(
        "{}{code}: {}",
        diagnostic.severity.to_ascii_uppercase(),
        diagnostic.message
    );
    if let (Some(path), Some(location)) = (&diagnostic.path, &diagnostic.location) {
        text.push_str(&format!(
            "\n --> {path}:{}:{}\n{} | {}",
            location.line, location.column, location.line, location.line_text
        ));
    }
    for note in &diagnostic.notes {
        text.push_str(&format!("\n  = note: {note}"));
    }
    text
}

#[test]
fn full_dashboard_contains_brand_metrics_and_controls() {
    let mut state =
        DashboardState::new("dev", Path::new("demo"), "LOCAL", "Live reload · watching");
    state.set_endpoint("http://127.0.0.1:5173/");
    state.built(
        BuildMetrics {
            modules: 128,
            updated_modules: 128,
            cached_modules: 0,
            chunks: 3,
            assets: 4,
            duration_ms: 42.0,
        },
        true,
        None,
        None,
    );
    let text = render_text(90, 24, &state);
    assert!(text.contains("WAKE"), "{text}");
    assert!(text.contains("128 modules"), "{text}");
    assert!(text.contains("ACTIVITY"), "{text}");
    assert!(text.contains("drag copy"), "{text}");
    assert!(text.contains("›"), "{text}");

    state.built(
        BuildMetrics {
            modules: 128,
            updated_modules: 1,
            cached_modules: 127,
            chunks: 3,
            assets: 4,
            duration_ms: 13.0,
        },
        false,
        None,
        None,
    );
    let activity = &state.activity.back().unwrap().message;
    assert!(activity.contains("Updated 1 module"), "{activity}");
    assert!(activity.contains("127 cache hits"), "{activity}");
}

#[test]
fn compact_and_minimal_layouts_keep_status_visible() {
    let mut state = DashboardState::new("build --watch", Path::new("demo"), "WATCH", "src");
    let compact = render_text(70, 18, &state);
    let minimal = render_text(50, 10, &state);
    assert!(compact.contains("STARTING"), "{compact}");
    assert!(minimal.contains("Resize for views"), "{minimal}");

    state.view = DashboardView::Problems;
    let empty_problems = render_text(90, 24, &state);
    assert!(
        empty_problems.contains("No recent problems"),
        "{empty_problems}"
    );
    state.view = DashboardView::Changes;
    let empty_changes = render_text(90, 24, &state);
    assert!(
        empty_changes.contains("Edit a file to trigger a rebuild"),
        "{empty_changes}"
    );
}

#[test]
fn activity_history_is_bounded() {
    let mut state = DashboardState::new("dev", Path::new("demo"), "LOCAL", "watching");
    for index in 0..250 {
        state.error(format!("error {index}"));
    }
    assert_eq!(state.activity.len(), MAX_ACTIVITY);
    assert!(state.activity.front().unwrap().message.contains("error 50"));
}

#[test]
fn multiline_diagnostics_expand_into_scrollable_activity_rows() {
    let mut state = DashboardState::new("dev", Path::new("demo"), "LOCAL", "watching");
    state.error(
            "ERROR [WAKE_PARSE]: Unexpected token\n --> src/App.tsx:12:8\n   |\n12 | const value = ;\n   |               ^",
        );
    assert_eq!(state.activity_row_count(), 6);
    state.scroll_up(3);
    assert_eq!(state.current_scroll().from_bottom, 3);
    state.scroll_down(3);
    let text = render_text(90, 24, &state);
    assert!(text.contains("src/App.tsx:12:8"), "{text}");
    assert!(text.contains("12 | const value = ;"), "{text}");
}

#[test]
fn shared_dashboard_contract_preserves_problems_changes_and_workspaces() {
    let contract: serde_json::Value = serde_json::from_str(include_str!(
        "../../../../fixtures/terminal-dashboard-contract.json"
    ))
    .unwrap();
    let mut state = DashboardState::new(
        "docs dev",
        Path::new("demo"),
        "LOCAL",
        "MDX · Live reload · watching",
    );
    for event in contract["events"].as_array().unwrap() {
        match event["type"].as_str().unwrap() {
            "rebuildStart" => state.rebuilding(
                event["changedPaths"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .map(|path| path.as_str().unwrap().to_string())
                    .collect(),
                event
                    .get("workspace")
                    .and_then(serde_json::Value::as_str)
                    .map(str::to_string),
                event
                    .get("basePath")
                    .and_then(serde_json::Value::as_str)
                    .map(str::to_string),
            ),
            "rebuilt" => {
                state.built(
                    BuildMetrics {
                        modules: event["modules"].as_u64().unwrap() as usize,
                        updated_modules: event["updatedModules"].as_u64().unwrap() as usize,
                        cached_modules: event["cachedModules"].as_u64().unwrap() as usize,
                        chunks: event["chunks"].as_u64().unwrap() as usize,
                        assets: event["assets"].as_u64().unwrap() as usize,
                        duration_ms: event["durationMs"].as_f64().unwrap(),
                    },
                    event["initial"].as_bool().unwrap(),
                    event
                        .get("workspace")
                        .and_then(serde_json::Value::as_str)
                        .map(str::to_string),
                    event
                        .get("basePath")
                        .and_then(serde_json::Value::as_str)
                        .map(str::to_string),
                );
            }
            "diagnostic" => {
                let diagnostic = contract_diagnostic(&event["diagnostic"]);
                let rendered = contract_diagnostic_text(&diagnostic);
                state.diagnostic(diagnostic, rendered);
            }
            "workspaceState" => state.workspace_state(
                event["total"].as_u64().unwrap() as usize,
                event["loaded"].as_u64().unwrap() as usize,
                event["failed"].as_u64().unwrap() as usize,
                event
                    .get("current")
                    .and_then(serde_json::Value::as_str)
                    .map(str::to_string),
                event["failedNames"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .map(|name| name.as_str().unwrap().to_string())
                    .collect(),
            ),
            other => panic!("unsupported dashboard contract event: {other}"),
        }
    }

    let expected = &contract["expected"];
    assert_eq!(state.state.label().to_ascii_lowercase(), expected["status"]);
    assert_eq!(state.activity.len(), expected["activityCount"]);
    assert_eq!(state.problems.len(), expected["problemCount"]);
    assert_eq!(
        state
            .problems
            .iter()
            .map(|problem| problem.diagnostic.severity.as_str())
            .collect::<Vec<_>>(),
        vec!["warning", "note", "error"]
    );
    assert_eq!(state.changes.len(), expected["changeCount"]);
    assert_eq!(
        state.changes[0].changed_paths.len(),
        expected["changePathCount"]
    );
    assert_eq!(state.changes[0].metrics.unwrap().duration_ms, 18.0);
    assert_eq!(
        state.workspace_state.as_ref().unwrap().failed_names,
        vec!["rc-beta"]
    );

    state.view = DashboardView::Problems;
    let problems = render_text(120, 26, &state);
    assert!(problems.contains("[RECENT PROBLEMS 3]"), "{problems}");
    assert!(
        problems.contains("WARNING [WAKE_DOCS]: Missing summary"),
        "{problems}"
    );
    assert!(problems.contains(":12:8"), "{problems}");
    assert_eq!(
        state.problems.back().unwrap().diagnostic.path.as_deref(),
        Some("src/你好.tsx")
    );

    state.view = DashboardView::Changes;
    let changes = render_text(120, 26, &state);
    assert!(changes.contains("[CHANGES 1]"), "{changes}");
    assert!(
        changes.contains("rc-alpha · /components/rc-alpha/"),
        "{changes}"
    );
    assert_eq!(state.changes[0].changed_paths[0], "src/你好.tsx");
    assert!(
        changes.contains("2 updated · 22 cache hits · 18ms"),
        "{changes}"
    );
    assert!(changes.contains("1 failed: rc-beta"), "{changes}");
}

#[test]
fn only_error_diagnostics_change_run_state_to_error() {
    let mut state = DashboardState::new("dev", Path::new("demo"), "LOCAL", "watching");
    state.built(BuildMetrics::default(), true, None, None);
    for severity in ["warning", "note", "help"] {
        state.diagnostic(diagnostic(severity, severity), severity);
        assert_eq!(state.state, RunState::Ready);
    }
    assert_eq!(
        state
            .activity
            .iter()
            .rev()
            .take(3)
            .map(|item| item.level)
            .collect::<Vec<_>>(),
        vec![
            ActivityLevel::Info,
            ActivityLevel::Info,
            ActivityLevel::Warning
        ]
    );
    state.diagnostic(diagnostic("error", "broken"), "ERROR: broken");
    assert_eq!(state.state, RunState::Error);
}

#[test]
fn view_scroll_and_clear_history_are_independent_and_bounded() {
    let mut state = DashboardState::new("dev", Path::new("demo"), "LOCAL", "watching");
    state.set_endpoint("http://127.0.0.1:5173/");
    state.metrics = Some(BuildMetrics {
        modules: 4,
        ..BuildMetrics::default()
    });
    state.scroll[DashboardView::Activity.index()].from_bottom = 1;
    state.diagnostic(diagnostic("warning", "warning"), "WARNING: warning");
    assert_eq!(state.scroll[DashboardView::Activity.index()].unread, 1);
    assert!(state.scroll[DashboardView::Activity.index()].from_bottom > 1);
    assert_eq!(state.scroll[DashboardView::Problems.index()].unread, 0);

    state.view = DashboardView::Problems;
    state.scroll[DashboardView::Problems.index()].from_bottom = 1;
    state.diagnostic(diagnostic("note", "note"), "NOTE: note");
    assert_eq!(state.scroll[DashboardView::Problems.index()].unread, 1);
    state.scroll_to_bottom();
    assert_eq!(state.current_scroll(), ViewScroll::default());

    state.clear_history();
    assert!(state.activity.is_empty());
    assert!(state.problems.is_empty());
    assert!(state.changes.is_empty());
    assert_eq!(state.endpoint, "http://127.0.0.1:5173/");
    assert_eq!(state.metrics.unwrap().modules, 4);
}

#[test]
fn tui_follows_latest_update_and_recovers_at_every_size() {
    let display: serde_json::Value = serde_json::from_str(include_str!(
        "../../../../fixtures/terminal-display-contract.json"
    ))
    .unwrap();
    let url = display["url"].as_str().unwrap();
    let mut state = DashboardState::new("dev", Path::new("demo"), "LOCAL", "watching");
    state.set_endpoint(url);
    state.error("bad-source");
    assert!(render_text(50, 10, &state).contains("bad-source"));
    for n in 1..=24 {
        state.built(
            BuildMetrics {
                modules: 24,
                updated_modules: n,
                cached_modules: 24 - n,
                duration_ms: 10.0,
                ..Default::default()
            },
            false,
            None,
            None,
        );
    }
    for size in display["sizes"].as_array().unwrap() {
        let text = render_text(
            size[0].as_u64().unwrap() as u16,
            size[1].as_u64().unwrap() as u16,
            &state,
        );
        for expected in [url, "READY", "Updated 24 modules", "Ctrl-C quit"] {
            assert!(text.contains(expected), "missing {expected}\n{text}");
        }
        assert!(!text.contains("bad-source"));
    }
    state.view = DashboardView::Problems;
    assert!(render_text(80, 24, &state).contains("bad-source"));
}
