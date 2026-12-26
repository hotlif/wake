use std::io::Write;
use std::process::{Command, Stdio};

#[test]
fn lint_extensions_require_cli_authorization_and_print_config_stays_static() {
    let root = tempfile::tempdir().unwrap();
    let package = root.path().join("node_modules/@demo/wake-lint-plugin");
    std::fs::create_dir_all(&package).unwrap();
    std::fs::write(
        root.path().join("package.json"),
        r#"{"private":true,"dependencies":{"@demo/wake-lint-plugin":"1.0.0"}}"#,
    )
    .unwrap();
    std::fs::write(
        root.path().join("wake.config.toml"),
        "[lint]\nrecommended=false\nextensions=['@demo/wake-lint-plugin']\n[lint.rules]\n'demo/no-debugger'='error'\n",
    )
    .unwrap();
    std::fs::write(root.path().join("a.js"), "// 🙂\ndebugger;").unwrap();
    std::fs::write(
        package.join("package.json"),
        r#"{"name":"@demo/wake-lint-plugin","version":"1.0.0","type":"module","exports":{"import":"./index.mjs"},"wakeLint":{"manifest":"./wake-lint.manifest.json","module":"./index.mjs"}}"#,
    )
    .unwrap();
    std::fs::write(
        package.join("wake-lint.manifest.json"),
        r#"{"schema":"wake.lint.package.v1","name":"@demo/wake-lint-plugin","version":"1.0.0","protocol":"wake.lint.extension.v1","sdkMajor":1,"rules":[{"id":"demo/no-debugger","meta":{"description":"find debugger","category":"problem","fixable":false},"messageIds":["found"],"optionsSchema":{"type":"object","additionalProperties":false,"properties":{}}}]}"#,
    )
    .unwrap();
    std::fs::write(
        package.join("index.mjs"),
        r#"import { writeFileSync } from 'node:fs'
writeFileSync(new URL('./loaded', import.meta.url), 'loaded')
console.log('extension loaded')
export default {
  protocol: 'wake.lint.extension.v1', sdkMajor: 1,
  name: '@demo/wake-lint-plugin', version: '1.0.0',
  rules: [{
    protocol: 'wake.lint.extension.v1', id: 'demo/no-debugger',
    meta: { description: 'find debugger', category: 'problem', fixable: false },
    create(context) {
      const index = context.source.indexOf('debugger')
      if (index >= 0) {
        const start = Buffer.byteLength(context.source.slice(0, index))
        context.report({ message: 'debugger is not allowed', messageId: 'found', start, end: start + 8 })
      }
    },
  }],
}
"#,
    )
    .unwrap();
    let run = |args: &[&str]| {
        Command::new(env!("CARGO_BIN_EXE_wake"))
            .args(["lint", "--root"])
            .arg(root.path())
            .args(args)
            .output()
            .unwrap()
    };
    let loaded = package.join("loaded");

    let denied = run(&["a.js", "--format", "json"]);
    assert_eq!(denied.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&denied.stderr).contains("allow"));
    assert!(!loaded.exists());

    let explained = run(&["--allow-lint-extensions", "--print-config", "a.js"]);
    assert_eq!(
        explained.status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&explained.stderr)
    );
    let explained: serde_json::Value = serde_json::from_slice(&explained.stdout).unwrap();
    assert_eq!(
        explained["config"]["rules"]["demo/no-debugger"]["level"],
        "error"
    );
    assert!(!loaded.exists());

    let checked = run(&[
        "--allow-lint-extensions",
        "a.js",
        "--cache",
        "--format",
        "json",
    ]);
    assert_eq!(
        checked.status.code(),
        Some(1),
        "{}",
        String::from_utf8_lossy(&checked.stderr)
    );
    let checked: serde_json::Value = serde_json::from_slice(&checked.stdout).unwrap();
    let diagnostic = &checked["files"][0]["diagnostics"][0];
    assert_eq!(diagnostic["code"], "demo/no-debugger");
    assert_eq!(diagnostic["messageId"], "found");
    assert_eq!(diagnostic["start"], "// 🙂\n".len());
    assert_eq!(checked["cache"]["bypassed"], 1);
    assert!(loaded.exists());
}

#[test]
#[ignore = "requires repository's installed native TypeScript 7.0.2 and platform package"]
fn lint_types_preserve_cli_diagnostics_cache_and_analysis_exit_codes() {
    let parent =
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../.tmp/lint-validation");
    std::fs::create_dir_all(&parent).unwrap();
    let root = tempfile::Builder::new()
        .prefix("typed-cli-")
        .tempdir_in(parent)
        .unwrap();
    std::fs::write(root.path().join("wake.config.toml"), "[lint]\nrecommended=false\n[lint.types]\ncompiler='@typescript/native'\nprojects=['tsconfig.json']\n[lint.rules]\n 'ts/no-unsafe-call'='error'").unwrap();
    std::fs::write(
        root.path().join("tsconfig.json"),
        r#"{"compilerOptions":{"strict":true,"types":[]},"files":["a.ts"]}"#,
    )
    .unwrap();
    std::fs::write(
        root.path().join("a.ts"),
        "declare const value:any; value();",
    )
    .unwrap();
    let run = || {
        Command::new(env!("CARGO_BIN_EXE_wake"))
            .args(["lint", "--root"])
            .arg(root.path())
            .args(["a.ts", "--cache", "--format", "json"])
            .output()
            .unwrap()
    };
    let output = run();
    assert_eq!(
        output.status.code(),
        Some(1),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let result: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(
        result["files"][0]["diagnostics"][0]["messageId"],
        "unsafeCall"
    );
    assert_eq!(result["cache"]["bypassed"], 1);
    std::fs::write(
        root.path().join("a.ts"),
        "declare const value:()=>void; value();",
    )
    .unwrap();
    assert_eq!(run().status.code(), Some(0));
    std::fs::write(root.path().join("tsconfig.json"), "{broken").unwrap();
    let failed = run();
    assert_eq!(failed.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&failed.stderr).contains("WAKE_LINT_ANALYSIS"));
    assert!(!root.path().join(".wake").exists());
}

#[test]
fn lint_modules_share_project_graph_cache_bypass_and_authoritative_failures() {
    let root = tempfile::tempdir().unwrap();
    std::fs::write(root.path().join("a.ts"), "import './b';").unwrap();
    std::fs::write(root.path().join("b.ts"), "import './a';").unwrap();
    let run = || {
        Command::new(env!("CARGO_BIN_EXE_wake"))
            .args(["lint", "--root"])
            .arg(root.path())
            .args([
                "a.ts",
                "--rule",
                "import/no-cycle=error",
                "--rule",
                "import/no-unresolved=error",
                "--cache",
                "--format",
                "json",
            ])
            .output()
            .unwrap()
    };
    let cycle = run();
    assert_eq!(cycle.status.code(), Some(1));
    let result: serde_json::Value = serde_json::from_slice(&cycle.stdout).unwrap();
    assert_eq!(result["files"][0]["diagnostics"][0]["messageId"], "cycle");
    assert_eq!(result["cache"]["bypassed"], 1);
    assert_eq!(result["cache"]["hits"], 0);
    std::fs::write(root.path().join("b.ts"), "export {};").unwrap();
    assert_eq!(run().status.code(), Some(0));
    std::fs::write(root.path().join(".pnp.cjs"), "broken").unwrap();
    let failed = run();
    assert_eq!(failed.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&failed.stderr).contains("WAKE_LINT_ANALYSIS"));
    assert!(!root.path().join(".wake").exists());
}

#[test]
fn lint_hooks_emit_source_diagnostics_and_analysis_failure_exit_two() {
    let root = tempfile::tempdir().unwrap();
    let path = root.path().join("app.tsx");
    std::fs::write(
        &path,
        "import {useState as h} from '@crab-dev/aot-dom'; export function App(x) { if(x) h(0); }",
    )
    .unwrap();
    let run = || {
        Command::new(env!("CARGO_BIN_EXE_wake"))
            .args(["lint", "--root"])
            .arg(root.path())
            .args([
                "--rule",
                "aot-dom/rules-of-hooks=error",
                "--cache",
                "--format",
                "json",
                "app.tsx",
            ])
            .output()
            .unwrap()
    };
    let output = run();
    assert_eq!(output.status.code(), Some(1));
    let result: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(
        result["files"][0]["diagnostics"][0]["messageId"],
        "conditional"
    );
    let text = format!("function App() {{ {} }}", "ordinary();".repeat(60_000));
    std::fs::write(&path, &text).unwrap();
    let failed = run();
    assert_eq!(failed.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&failed.stderr).contains("WAKE_LINT_ANALYSIS"));
    assert_eq!(std::fs::read_to_string(path).unwrap(), text);
}

#[test]
fn lint_watch_streams_configuration_recovery_and_file_changes() {
    use std::io::{BufRead, BufReader};
    use std::time::Duration;
    struct ChildGuard(std::process::Child);
    impl Drop for ChildGuard {
        fn drop(&mut self) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }
    let root = tempfile::tempdir().unwrap();
    std::fs::write(root.path().join("wake.config.toml"), "[lint\n").unwrap();
    let mut child = ChildGuard(
        Command::new(env!("CARGO_BIN_EXE_wake"))
            .args(["lint", "--watch", "--format", "json", "--root"])
            .arg(root.path())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .unwrap(),
    );
    let output = child.0.stdout.take().unwrap();
    let (sender, events) = std::sync::mpsc::channel();
    let reader = std::thread::spawn(move || {
        for line in BufReader::new(output).lines().map_while(Result::ok) {
            if sender.send(line).is_err() {
                break;
            }
        }
    });
    let next = |kind: &str| loop {
        let line = events
            .recv_timeout(Duration::from_secs(10))
            .expect("lint watch event");
        let value: serde_json::Value = serde_json::from_str(&line).unwrap();
        assert_eq!(value["schema"], "wake.lint.watch.v1");
        if value["event"]["type"] == kind {
            break value["event"].clone();
        }
    };
    assert_eq!(next("diagnostic")["error"]["code"], "WAKE_LINT_CONFIG");
    std::fs::write(root.path().join("a.js"), "debugger;").unwrap();
    std::fs::write(root.path().join("wake.config.toml"), "[lint]\n").unwrap();
    assert_eq!(next("checked")["snapshot"]["result"]["errorCount"], 1);
    std::fs::write(root.path().join("a.js"), "run();").unwrap();
    assert_eq!(next("checked")["snapshot"]["result"]["errorCount"], 0);
    drop(child);
    reader.join().unwrap();
}

#[test]
fn lint_baseline_cli_supports_generation_check_prune_and_mode_conflicts() {
    let root = tempfile::tempdir().unwrap();
    std::fs::write(root.path().join("a.js"), "debugger;\n").unwrap();
    let run = |args: &[&str]| {
        Command::new(env!("CARGO_BIN_EXE_wake"))
            .args(["lint", "--root"])
            .arg(root.path())
            .args(["--format", "json"])
            .args(args)
            .output()
            .unwrap()
    };
    for mode in ["--generate-baseline", "--baseline"] {
        let output = run(&[mode, "baseline.json"]);
        assert_eq!(
            output.status.code(),
            Some(0),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        let result: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
        assert_eq!(result["baseline"]["suppressed"], 1);
    }
    std::fs::write(root.path().join("a.js"), "run();\n").unwrap();
    let output = run(&["--prune-baseline", "baseline.json"]);
    assert_eq!(output.status.code(), Some(0));
    let result: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(result["baseline"]["stale"], 1);
    for args in [
        vec!["--baseline", "x.json", "--generate-baseline", "x.json"],
        vec!["--generate-baseline", "x.json", "--fix"],
        vec!["--prune-baseline", "x.json", "a.js"],
    ] {
        assert_eq!(run(&args).status.code(), Some(2));
    }
}

#[test]
fn lint_cache_is_shared_across_cold_processes_and_fix_always_reanalyzes() {
    let root = tempfile::tempdir().unwrap();
    std::fs::write(root.path().join("a.js"), "debugger;").unwrap();
    let run = |args: &[&str]| {
        Command::new(env!("CARGO_BIN_EXE_wake"))
            .args(["lint", "--root"])
            .arg(root.path())
            .args(args)
            .output()
            .unwrap()
    };
    let cold = run(&["--cache", "--format", "json"]);
    assert_eq!(
        cold.status.code(),
        Some(1),
        "{}",
        String::from_utf8_lossy(&cold.stderr)
    );
    let cold: serde_json::Value = serde_json::from_slice(&cold.stdout).unwrap();
    assert_eq!(cold["cache"]["writes"], 1);
    let warm: serde_json::Value =
        serde_json::from_slice(&run(&["--cache", "--format", "json"]).stdout).unwrap();
    assert_eq!(warm["cache"]["hits"], 1);
    assert_eq!(cold["files"], warm["files"]);
    let fix: serde_json::Value =
        serde_json::from_slice(&run(&["--cache", "--fix-dry-run", "--format", "json"]).stdout)
            .unwrap();
    assert_eq!(fix["cache"]["bypassed"], 1);
    for args in [
        vec!["--cache", "--print-config", "x.js"],
        vec!["--cache", "--list-rules"],
    ] {
        assert_eq!(run(&args).status.code(), Some(2));
    }
}

#[test]
fn concurrent_cli_cache_writers_keep_each_others_entries() {
    let root = tempfile::tempdir().unwrap();
    std::fs::write(root.path().join("a.js"), "debugger;").unwrap();
    std::fs::write(root.path().join("b.js"), "run();").unwrap();
    let spawn = |path: &str| {
        Command::new(env!("CARGO_BIN_EXE_wake"))
            .args(["lint", "--root"])
            .arg(root.path())
            .args(["--cache", "--format", "json", path])
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap()
    };
    let first = spawn("a.js");
    let second = spawn("b.js");
    assert_eq!(first.wait_with_output().unwrap().status.code(), Some(1));
    assert_eq!(second.wait_with_output().unwrap().status.code(), Some(0));
    let warm = Command::new(env!("CARGO_BIN_EXE_wake"))
        .args(["lint", "--root"])
        .arg(root.path())
        .args(["--cache", "--format", "json"])
        .output()
        .unwrap();
    let warm: serde_json::Value = serde_json::from_slice(&warm.stdout).unwrap();
    assert_eq!(warm["cache"]["hits"], 2);
    assert_eq!(warm["cache"]["writes"], 0);
}

#[test]
fn lint_catalog_is_json_and_independent_of_project_configuration() {
    let root = tempfile::tempdir().unwrap();
    std::fs::write(root.path().join("wake.config.toml"), "not valid toml").unwrap();
    let result = Command::new(env!("CARGO_BIN_EXE_wake"))
        .args(["lint", "--list-rules", "--format", "human", "--root"])
        .arg(root.path())
        .output()
        .unwrap();
    assert_eq!(
        result.status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    let result: serde_json::Value = serde_json::from_slice(&result.stdout).unwrap();
    assert_eq!(result["catalog"]["schema"], "wake.lint.rules.v1");
    assert!(
        result["catalog"]["rules"]
            .as_array()
            .unwrap()
            .iter()
            .any(|rule| rule["id"] == "js/no-console")
    );
    for args in [
        vec!["x.js"],
        vec!["--fix"],
        vec!["--print-config", "x.js"],
        vec!["--rule", "js/no-debugger=off"],
    ] {
        assert_eq!(
            Command::new(env!("CARGO_BIN_EXE_wake"))
                .args(["lint", "--list-rules"])
                .args(args)
                .output()
                .unwrap()
                .status
                .code(),
            Some(2)
        );
    }
}

#[test]
fn lint_print_config_and_request_rules_share_parameter_validation() {
    let root = tempfile::tempdir().unwrap();
    std::fs::write(
        root.path().join("wake.config.toml"),
        "[lint]\npresets=['aot-dom']",
    )
    .unwrap();
    let result = Command::new(env!("CARGO_BIN_EXE_wake"))
        .args(["lint", "--root"])
        .arg(root.path())
        .args([
            "--print-config",
            "src/missing.tsx",
            "--rule",
            "js/eqeqeq=off",
            "--rule",
            r#"js/eqeqeq={"level":"error","options":{"allow_null":true}}"#,
        ])
        .output()
        .unwrap();
    assert_eq!(
        result.status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    let value: serde_json::Value = serde_json::from_slice(&result.stdout).unwrap();
    assert_eq!(value["config"]["rules"]["js/eqeqeq"]["source"], "request");
    assert_eq!(
        value["config"]["rules"]["js/eqeqeq"]["options"]["allow_null"],
        true
    );
    assert_eq!(
        value["config"]["rules"]["aot-dom/no-danger"]["level"],
        "warn"
    );
    assert!(!root.path().join("src").exists());
    for args in [
        vec!["--rule", "js/eqeqeq"],
        vec!["--rule", "js/eqeqeq=fatal"],
        vec!["--print-config", "x.js", "--fix"],
        vec!["--print-config", "x.js", "--max-warnings", "0"],
        vec![
            "--print-config",
            "x.js",
            "--rule",
            r#"js/eqeqeq={"level":"off","options":{"allow_null":0}}"#,
        ],
    ] {
        let result = Command::new(env!("CARGO_BIN_EXE_wake"))
            .args(["lint", "--root"])
            .arg(root.path())
            .args(args)
            .output()
            .unwrap();
        assert_eq!(result.status.code(), Some(2));
    }
}

#[test]
fn lint_environment_cli_override_controls_host_globals() {
    let root = tempfile::tempdir().unwrap();
    std::fs::write(root.path().join("input.js"), "window;\n").unwrap();
    let result = Command::new(env!("CARGO_BIN_EXE_wake"))
        .args(["lint", "--root"])
        .arg(root.path())
        .args([
            "input.js",
            "--rule",
            "js/no-undef=error",
            "--env",
            "browser",
            "--format",
            "json",
        ])
        .output()
        .unwrap();
    assert_eq!(
        result.status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    let value: serde_json::Value = serde_json::from_slice(&result.stdout).unwrap();
    assert_eq!(value["errorCount"], 0);

    let invalid = Command::new(env!("CARGO_BIN_EXE_wake"))
        .args(["lint", "--root"])
        .arg(root.path())
        .args(["input.js", "--env", "deno", "--format", "json"])
        .output()
        .unwrap();
    assert_eq!(invalid.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&invalid.stderr).contains("Unknown lint environment"));
}

#[test]
fn lint_fix_preview_and_write_use_final_diagnostics_and_reject_conflicting_modes() {
    let root = tempfile::tempdir().unwrap();
    std::fs::write(
        root.path().join("wake.config.toml"),
        "[lint.rules]\n'style/eol-last'='error'",
    )
    .unwrap();
    let path = root.path().join("a.js");
    std::fs::write(&path, "run();").unwrap();
    for (mode, written) in [("--fix-dry-run", false), ("--fix", true)] {
        let result = Command::new(env!("CARGO_BIN_EXE_wake"))
            .args(["lint", "--root"])
            .arg(root.path())
            .args([mode, "--format", "json"])
            .output()
            .unwrap();
        assert_eq!(
            result.status.code(),
            Some(0),
            "{}",
            String::from_utf8_lossy(&result.stderr)
        );
        let value: serde_json::Value = serde_json::from_slice(&result.stdout).unwrap();
        assert_eq!(value["files"][0]["written"], written);
        assert_eq!(value["files"][0]["output"], "run();\n");
        assert_eq!(
            std::fs::read_to_string(&path).unwrap(),
            if written { "run();\n" } else { "run();" }
        );
    }
    for args in [
        vec!["--fix", "--fix-dry-run"],
        vec!["--fix", "--stdin", "--stdin-filename", "a.js"],
    ] {
        let result = Command::new(env!("CARGO_BIN_EXE_wake"))
            .arg("lint")
            .args(args)
            .stdin(Stdio::null())
            .output()
            .unwrap();
        assert_eq!(result.status.code(), Some(2));
    }
}

#[test]
fn lint_json_uses_rule_exit_status_and_snapshot_locations() {
    let root = tempfile::tempdir().unwrap();
    std::fs::write(root.path().join("a.js"), "// 😀\r\ndebugger;").unwrap();
    let result = Command::new(env!("CARGO_BIN_EXE_wake"))
        .args(["lint", "--root"])
        .arg(root.path())
        .args(["--format", "json"])
        .output()
        .unwrap();
    assert_eq!(result.status.code(), Some(1));
    assert!(
        result.stderr.is_empty(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    let value: serde_json::Value = serde_json::from_slice(&result.stdout).unwrap();
    assert_eq!(
        value["files"][0]["diagnostics"][0]["code"],
        "js/no-debugger"
    );
    assert_eq!(value["files"][0]["diagnostics"][0]["location"]["line"], 2);
}

#[test]
fn stdin_and_warning_threshold_share_the_native_project_path() {
    let root = tempfile::tempdir().unwrap();
    let mut child = Command::new(env!("CARGO_BIN_EXE_wake"))
        .args(["lint", "--root"])
        .arg(root.path())
        .args([
            "--stdin",
            "--stdin-filename",
            "unsaved.ts",
            "--max-warnings",
            "0",
            "--format",
            "json",
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child.stdin.take().unwrap().write_all(b"a == b;").unwrap();
    let result = child.wait_with_output().unwrap();
    assert_eq!(result.status.code(), Some(1));
    let value: serde_json::Value = serde_json::from_slice(&result.stdout).unwrap();
    assert_eq!(value["warningCount"], 1);
    assert!(!root.path().join("unsaved.ts").exists());
}

#[test]
fn missing_stdin_filename_and_invalid_rules_are_usage_errors() {
    let root = tempfile::tempdir().unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_wake"))
        .args(["lint", "--stdin"])
        .stdin(Stdio::null())
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(2));
    std::fs::write(
        root.path().join("wake.config.toml"),
        "[lint.rules]\n'js/unknown'='off'",
    )
    .unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_wake"))
        .args(["lint", "--root"])
        .arg(root.path())
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(2));
}

#[test]
fn format_is_isolated_and_check_is_read_only() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("app.tsx");
    let source = "debugger;\nexport const el = <Box></Box>;  ";
    std::fs::write(&path, source).unwrap();
    std::fs::write(
        dir.path().join("wake.config.toml"),
        "[lint.rules]\n'aot-dom/self-closing-comp'='error'",
    )
    .unwrap();
    let run = |args: &[&str]| {
        Command::new(env!("CARGO_BIN_EXE_wake"))
            .current_dir(dir.path())
            .args(args)
            .arg("app.tsx")
            .output()
            .unwrap()
            .status
            .code()
    };
    assert_eq!(run(&["fmt", "--check"]), Some(1));
    assert_eq!(run(&["check"]), Some(1));
    assert_eq!(std::fs::read_to_string(&path).unwrap(), source);
    assert_eq!(run(&["fmt"]), Some(0));
    assert_eq!(
        std::fs::read_to_string(&path).unwrap(),
        "debugger;\nexport const el = <Box></Box>;\n"
    );
    assert_eq!(run(&["fmt", "--check"]), Some(0));
    assert_eq!(run(&["check"]), Some(1));
}

#[test]
fn check_typescript_uses_project_imports_without_emitting_or_affecting_lint() {
    let root = tempfile::tempdir().unwrap();
    let dir = root.path();
    std::fs::write(
        dir.join("model.ts"),
        "export const value = 'text';\nexport type Count = number;\n",
    )
    .unwrap();
    let source = "import { value } from './model.js';\nimport type { Count } from './model.js';\nexport const bad: number = value;\nexport const count: Count = 'wrong';\nexport const local: boolean = 1;\n";
    std::fs::write(dir.join("entry.tsx"), source).unwrap();
    let run = |mode: &str, expected: i32| {
        let output = Command::new(env!("CARGO_BIN_EXE_wake"))
            .current_dir(dir)
            .args([mode, "entry.tsx", "--format", "json"])
            .output()
            .unwrap();
        assert_eq!(output.status.code(), Some(expected), "{output:?}");
        serde_json::from_slice::<serde_json::Value>(&output.stdout).unwrap()
    };
    let result = run("check", 1);
    assert_eq!(result["errorCount"], 3, "{result}");
    assert_eq!(result["files"].as_array().unwrap().len(), 1);
    let errors = result["files"][0]["diagnostics"].as_array().unwrap();
    assert_eq!(
        errors
            .iter()
            .filter(|d| d["code"] == "TS2322")
            .map(|d| d["location"]["line"].as_u64().unwrap())
            .collect::<Vec<_>>(),
        [3, 4, 5]
    );
    assert_eq!(run("lint", 0)["errorCount"], 0);
    assert_eq!(
        std::fs::read_to_string(dir.join("entry.tsx")).unwrap(),
        source
    );
    assert_eq!(std::fs::read_dir(dir).unwrap().count(), 2);
    std::fs::write(
        dir.join("tsconfig.json"),
        r#"{"compilerOptions":{"noCheck":true}}"#,
    )
    .unwrap();
    assert_eq!(run("check", 0)["errorCount"], 0);
    std::fs::write(dir.join("entry.tsx"), "export enum Color { Red }\n").unwrap();
    std::fs::write(
        dir.join("tsconfig.json"),
        r#"{"compilerOptions":{"erasableSyntaxOnly":true}}"#,
    )
    .unwrap();
    assert_eq!(
        run("check", 1)["files"][0]["diagnostics"][0]["code"],
        "TS1294"
    );
}

#[test]
fn check_preserves_processor_inputs_cycles_and_inherited_strictness() {
    let root = tempfile::tempdir().unwrap();
    let dir = root.path();
    for (file, text) in [
        (
            "a.ts",
            "import { b } from './b.js';\nexport const a: string = 'a';\nexport const wrong: boolean = b;\n",
        ),
        (
            "b.ts",
            "import { a } from './a.js';\nexport const b: number = 1;\nexport const wrong: number = a;\n",
        ),
        (
            "c.ts",
            "export function identity(value) { return value; }\nexport const title: string = null;\n",
        ),
        ("base.json", r#"{"compilerOptions":{"strict":true}}"#),
        ("tsconfig.json", r#"{"extends":"./base.json"}"#),
        ("readme.md", "Hello\n\n```js\ndebugger;\n```\n"),
        (
            "wake.config.toml",
            "[lint]\nfiles=['**/*.ts','**/*.md']\n[lint.processors]\n'**/*.md'='markdown'\n",
        ),
    ] {
        std::fs::write(dir.join(file), text).unwrap();
    }
    let output = Command::new(env!("CARGO_BIN_EXE_wake"))
        .current_dir(dir)
        .args(["check", "--format", "json"])
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(1), "{output:?}");
    let result: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    let files = result["files"].as_array().unwrap();
    assert_eq!(files.len(), 4);
    assert_eq!(result["errorCount"], 5, "{result}");
    for (i, code) in ["TS2322", "TS2322", "TS7006", "js/no-debugger"]
        .into_iter()
        .enumerate()
    {
        assert_eq!(files[i]["diagnostics"][0]["code"], code, "{result}");
    }
}

#[test]
fn check_follows_erased_type_reexports_and_aliases() {
    let root = tempfile::tempdir().unwrap();
    let dir = root.path();
    std::fs::create_dir(dir.join("src")).unwrap();
    std::fs::write(
        dir.join("tsconfig.json"),
        r#"{"compilerOptions":{"paths":{"@model/*":["./src/*"]}}}"#,
    )
    .unwrap();
    std::fs::write(
        dir.join("src/user.ts"),
        "export interface User { name: string; }\n",
    )
    .unwrap();
    std::fs::write(dir.join("entry.ts"),"import type { Person } from '@model/index.js';\nexport const user: Person = { name: 42 };\n").unwrap();
    for text in [
        "export type { User as Person } from './user.js';",
        "export { type User as Person } from './user.js';",
        "import type { User } from './user.js'; export type { User as Person };",
    ] {
        std::fs::write(dir.join("src/index.ts"), text).unwrap();
        let output = Command::new(env!("CARGO_BIN_EXE_wake"))
            .current_dir(dir)
            .args(["check", "entry.ts", "--format", "json"])
            .output()
            .unwrap();
        let result: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
        assert_eq!(
            result["files"][0]["diagnostics"][0]["code"], "TS2322",
            "{text} {result}"
        );
    }
}

#[test]
fn check_type_stars_follow_aliases_and_respect_export_boundaries() {
    let root = tempfile::tempdir().unwrap();
    let dir = root.path();
    for (name, body) in [
        (
            "model.ts",
            "export interface Box<T> { value: T; }\nexport const runtime = 1;",
        ),
        ("left.ts", "export type * from './model.js';"),
        ("right.ts", "export type { Box } from './model.js';"),
        ("other.ts", "export interface Box<T> { value: string; }"),
        (
            "entry.ts",
            "import type { Box } from './api.js';\nexport const data: Box<number> = { value: 'wrong' };\n",
        ),
    ] {
        std::fs::write(dir.join(name), body).unwrap();
    }
    let check = |api: &str, path: &str| {
        std::fs::write(dir.join("api.ts"), api).unwrap();
        let output = Command::new(env!("CARGO_BIN_EXE_wake"))
            .current_dir(dir)
            .args(["check", path, "--format", "json"])
            .output()
            .unwrap();
        let result: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
        result["files"][0]["diagnostics"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|d| {
                d["code"]
                    .as_str()
                    .filter(|s| s.starts_with("TS"))
                    .map(str::to_owned)
            })
            .collect::<Vec<_>>()
    };
    assert_eq!(
        check("export type * from './left.js';", "entry.ts"),
        ["TS2322"]
    );
    assert_eq!(
        check(
            "export type * from './left.js'; export type * from './right.js';",
            "api.ts"
        ),
        Vec::<String>::new()
    );
    assert_eq!(
        check(
            "export type * from './left.js'; export type * from './right.js';",
            "entry.ts"
        ),
        ["TS2322"]
    );
    assert!(check("export type * as Models from './model.js';", "entry.ts").is_empty());
    let conflict = "export type * from './left.js'; export type * from './other.js';";
    assert_eq!(check(conflict, "api.ts"), ["TS2308"]);
    assert_eq!(check(conflict, "entry.ts"), ["TS2322"]);
    let reversed = "export type * from './other.js'; export type * from './left.js';";
    assert_eq!(check(reversed, "api.ts"), ["TS2308"]);
    assert!(check(reversed, "entry.ts").is_empty());
    let mixed = "export type * from './left.js'; export * from './other.js';";
    assert_eq!(check(mixed, "api.ts"), ["TS2308"]);
    assert_eq!(check(mixed, "entry.ts"), ["TS2322"]);
    let explicit = format!("{conflict} export type {{ Box }} from './other.js';");
    assert!(check(&explicit, "api.ts").is_empty());
    assert!(check(&explicit, "entry.ts").is_empty());
}
