use std::fs;
use std::process::Command;

fn run(args: &[&str]) -> std::process::Output {
    Command::new(env!("CARGO_BIN_EXE_wake"))
        .args(args)
        .output()
        .unwrap()
}

#[test]
fn help_and_version_are_stable_across_binary_names() {
    assert_eq!(
        run(&["--version"]).stdout,
        format!("{}\n", env!("CARGO_PKG_VERSION")).as_bytes()
    );
    let help = String::from_utf8(run(&["--help"]).stdout).unwrap();
    for heading in ["Development", "Quality", "Tools"] {
        assert!(help.contains(heading), "{help}");
    }
    for line in help.lines() {
        assert!(line.chars().count() <= 80, "{line}");
    }
    assert!(run(&[]).status.success());
}

#[test]
fn lint_and_docs_test_explain_their_options() {
    for args in [&["lint", "--help"][..], &["docs", "test", "--help"]] {
        let output = run(args);
        assert!(output.status.success());
        let help = String::from_utf8(output.stdout).unwrap();
        let mut lines = help.lines().peekable();
        while let Some(line) = lines.next() {
            let flag = line.trim_start();
            if flag.starts_with("--") && !flag.contains("  ") {
                let next = lines.peek().unwrap_or(&"").trim();
                assert!(!next.is_empty() && !next.starts_with('-'), "{flag}");
            }
        }
    }
}

#[test]
fn usage_errors_are_classified_without_leaking_to_stdout() {
    for (args, category) in [
        (&["parse", "--unknown"][..], "WAKE_CONFIG"),
        (&["docs", "test", "--theme", "nope"], "WAKE_TEST_CONFIG"),
        (&["test", "--ui", "tui"], "WAKE_TEST_CONFIG"),
        (&["lint", "--format", "nope"], "WAKE_LINT_CONFIG"),
        (
            &["build", "--config", "no-such-config-file.toml"],
            "WAKE_CONFIG",
        ),
    ] {
        let output = run(args);
        assert_eq!(output.status.code(), Some(2), "{args:?}");
        assert!(output.stdout.is_empty());
        assert!(
            String::from_utf8_lossy(&output.stderr).contains(category),
            "{args:?}"
        );
    }
}

#[test]
fn invalid_source_has_one_diagnostic_channel_per_format() {
    let root = tempfile::tempdir().unwrap();
    let file = root.path().join("broken.ts");
    fs::write(&file, "const text = \"unfinished").unwrap();
    for command in ["parse", "tokenize"] {
        let json = run(&[command, file.to_str().unwrap(), "--format", "json"]);
        assert_eq!(json.status.code(), Some(1));
        assert!(json.stderr.is_empty());
        let report: serde_json::Value = serde_json::from_slice(&json.stdout).unwrap();
        assert_eq!(report["diagnostics"][0]["location"]["line"], 1);
        let human = run(&[command, file.to_str().unwrap(), "--format", "human"]);
        assert_eq!(human.status.code(), Some(1));
        assert!(String::from_utf8_lossy(&human.stderr).contains("broken.ts:1:"));
    }
}
