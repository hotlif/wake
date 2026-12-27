use std::io::{BufRead, BufReader};
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::sync::mpsc;
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

fn fixture_file() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/hello-esm/src/index.js")
}

#[test]
fn progress_is_opt_in_and_preserves_bundle_bytes() {
    let root = tempfile::tempdir().unwrap();
    let entry = root.path().join("entry.js");
    std::fs::write(&entry, "console.log(40 + 2);").unwrap();
    let run = |name: &str, flag: bool, env: bool| {
        let outfile = root.path().join(name);
        let mut command = Command::new(env!("CARGO_BIN_EXE_wake"));
        command
            .env_remove("WAKE_PROGRESS")
            .env_remove("WAKE_TIMING")
            .arg("bundle")
            .arg(&entry)
            .arg("--outfile")
            .arg(&outfile);
        if flag {
            command.args(["--progress", "--ui", "tui"]);
        }
        if env {
            command.env("WAKE_PROGRESS", "1");
        }
        let output = command.output().unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        assert!(!String::from_utf8_lossy(&output.stdout).contains("[wake-progress"));
        (
            std::fs::read(outfile).unwrap(),
            String::from_utf8(output.stderr).unwrap(),
        )
    };
    let (plain, stderr) = run("plain.js", false, false);
    assert!(!stderr.contains("[wake-progress"));
    for (name, flag, env) in [("flag.js", true, false), ("env.js", false, true)] {
        let (observed, stderr) = run(name, flag, env);
        assert_eq!(plain, observed);
        for stage in ["prepare", "scan", "link", "codegen", "emit", "publish"] {
            assert!(stderr.contains(stage), "missing {stage}: {stderr}");
        }
        assert!(stderr.contains("slowest"), "{stderr}");
        assert!(
            stderr.contains("summary")
                && stderr.contains("count=")
                && stderr.contains("avg=")
                && stderr.contains("max="),
            "{stderr}"
        );
        assert!(!stderr.contains('\x1b'), "{stderr}");
    }
}

#[test]
fn progress_preserves_failure_diagnostics() {
    let root = tempfile::tempdir().unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_wake"))
        .arg("bundle")
        .arg(root.path().join("missing.js"))
        .arg("--outfile")
        .arg(root.path().join("out.js"))
        .arg("--progress")
        .output()
        .unwrap();
    assert!(!output.status.success());
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("[wake-progress"), "{stderr}");
    assert!(stderr.contains("WAKE_"), "{stderr}");
    assert!(!root.path().join("out.js").exists());
}

#[test]
fn progress_reports_css_and_source_map_steps() {
    let root = tempfile::tempdir().unwrap();
    let entry = root.path().join("entry.js");
    let outfile = root.path().join("out.js");
    std::fs::write(&entry, "import './style.css'; console.log(40 + 2);").unwrap();
    std::fs::write(root.path().join("style.css"), "body { color: red; }").unwrap();
    let mut prior = None;
    for enabled in [false, true] {
        let mut command = Command::new(env!("CARGO_BIN_EXE_wake"));
        command
            .env_remove("WAKE_PROGRESS")
            .arg("bundle")
            .arg(&entry)
            .arg("--outfile")
            .arg(&outfile)
            .args(["--minify", "--sourcemap", "--cache"]);
        if enabled {
            command.arg("--progress");
        }
        let output = command.output().unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        let bytes = std::fs::read(&outfile).unwrap();
        if let Some(prior) = &prior {
            assert_eq!(prior, &bytes);
        } else {
            prior = Some(bytes);
        }
        if enabled {
            let stderr = String::from_utf8_lossy(&output.stderr);
            for step in ["css-", "sourcemap-merge", "sourcemap-serialize", "summary"] {
                assert!(stderr.contains(step), "missing {step}: {stderr}");
            }
        }
    }
}

#[test]
fn parse_json_keeps_stdout_machine_readable() {
    let output = Command::new(env!("CARGO_BIN_EXE_wake"))
        .args(["parse", fixture_file().to_str().unwrap()])
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(
        output.stderr.is_empty(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let value: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert!(value["statementCount"].as_u64().unwrap() > 0);
    assert!(value["diagnostics"].is_array());

    let tsx_fixture = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../fixtures/aot-dom-docs/docs/components/demos/basic.demo.tsx");
    let output = Command::new(env!("CARGO_BIN_EXE_wake"))
        .args(["parse", tsx_fixture.to_str().unwrap()])
        .output()
        .unwrap();
    assert!(output.status.success());
    let value: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(value["diagnostics"], serde_json::json!([]));
}

#[test]
fn tokenize_json_keeps_stdout_machine_readable() {
    let output = Command::new(env!("CARGO_BIN_EXE_wake"))
        .args([
            "tokenize",
            fixture_file().to_str().unwrap(),
            "--format",
            "json",
        ])
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let value: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert!(
        value["tokens"]
            .as_array()
            .is_some_and(|tokens| !tokens.is_empty())
    );
}

#[test]
fn forced_tui_is_rejected_for_static_commands_without_escape_sequences() {
    let output = Command::new(env!("CARGO_BIN_EXE_wake"))
        .args(["--ui", "tui", "parse", fixture_file().to_str().unwrap()])
        .output()
        .unwrap();
    assert!(!output.status.success());
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("only available"), "{stderr}");
    assert!(!stderr.contains('\x1b'));
}

#[test]
fn removed_test_flags_report_the_wake_test_config_category() {
    let output = Command::new(env!("CARGO_BIN_EXE_wake"))
        .args(["test", "--testNamePattern", "renders"])
        .output()
        .unwrap();

    assert_eq!(output.status.code(), Some(2));
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("WAKE_TEST_CONFIG"), "{stderr}");
    assert!(stderr.contains("--testNamePattern"), "{stderr}");
}

#[test]
fn progress_keeps_test_usage_error_category() {
    let output = Command::new(env!("CARGO_BIN_EXE_wake"))
        .args(["--progress", "test", "--testNamePattern", "renders"])
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(2));
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("WAKE_TEST_CONFIG"), "{stderr}");
}

#[test]
fn bundle_writes_exact_node_commonjs_outfile_without_web_outputs() {
    let unique = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let root =
        std::env::temp_dir().join(format!("wake_cli_bundle_{}_{}", std::process::id(), unique));
    let source_dir = root.join("src");
    let output = root.join("nested/extension.js");
    std::fs::create_dir_all(&source_dir).unwrap();
    std::fs::write(root.join("package.json"), r#"{"private":true}"#).unwrap();
    std::fs::write(
        source_dir.join("index.ts"),
        "export const answer: number = 42;",
    )
    .unwrap();

    let result = Command::new(env!("CARGO_BIN_EXE_wake"))
        .args([
            "--ui",
            "plain",
            "bundle",
            source_dir.join("index.ts").to_str().unwrap(),
            "--outfile",
            output.to_str().unwrap(),
            "--platform",
            "node",
            "--target",
            "node20",
        ])
        .output()
        .unwrap();
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    let code = std::fs::read_to_string(&output).unwrap();
    assert!(code.contains("module.exports = __wake_entry__"), "{code}");
    assert!(!root.join("index.html").exists());
    assert!(!root.join("manifest.json").exists());

    let mapped_output = root.join("mapped.js");
    let mapped = Command::new(env!("CARGO_BIN_EXE_wake"))
        .args([
            "--ui",
            "plain",
            "bundle",
            source_dir.join("index.ts").to_str().unwrap(),
            "--outfile",
            mapped_output.to_str().unwrap(),
            "--minify",
            "--sourcemap",
        ])
        .output()
        .unwrap();
    assert!(
        mapped.status.success(),
        "{}",
        String::from_utf8_lossy(&mapped.stderr)
    );
    let mapped_code = std::fs::read_to_string(&mapped_output).unwrap();
    assert!(
        mapped_code.ends_with("//# sourceMappingURL=mapped.js.map\n"),
        "{mapped_code}"
    );
    assert!(root.join("mapped.js.map").is_file());

    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn build_watch_recovers_invalid_toml_without_exiting_or_writing_early() {
    let unique = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let root = std::env::temp_dir().join(format!(
        "wake_cli_build_watch_recovery_{}_{}",
        std::process::id(),
        unique
    ));
    std::fs::create_dir_all(root.join("src")).unwrap();
    std::fs::write(root.join("package.json"), r#"{"private":true}"#).unwrap();
    std::fs::write(root.join("wake.config.toml"), "[html\n").unwrap();
    std::fs::write(
        root.join("src/index.js"),
        "export const recovered = true;\n",
    )
    .unwrap();

    let mut child = Command::new(env!("CARGO_BIN_EXE_wake"))
        .current_dir(&root)
        .args(["--ui", "plain", "build", "--watch", "--outdir", "dist"])
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let mut stdout = child.stdout.take().unwrap();
    let stdout_reader = thread::spawn(move || std::io::copy(&mut stdout, &mut std::io::sink()));
    let stderr = child.stderr.take().unwrap();
    let (completed_tx, completed_rx) = mpsc::channel();
    let stderr_reader = thread::spawn(move || {
        let mut captured = String::new();
        for line in BufReader::new(stderr).lines() {
            let line = line?;
            if line.contains("Initial build completed") {
                let _ = completed_tx.send(());
            }
            captured.push_str(&line);
            captured.push('\n');
        }
        Ok::<_, std::io::Error>(captured)
    });
    thread::sleep(Duration::from_millis(500));
    let stayed_alive = child.try_wait().unwrap().is_none();
    let untouched_before_recovery = !root.join(".wake").exists() && !root.join("dist").exists();

    std::fs::write(
        root.join("wake.config.toml"),
        "[html]\nentry = \"src/index.js\"\n",
    )
    .unwrap();
    let deadline = Instant::now() + Duration::from_secs(60);
    let mut early_status = None;
    let mut completed = false;
    // Publication precedes the completion diagnostic. Observe both before stopping the process,
    // while the reader threads keep either output pipe from blocking the watch lifecycle.
    while Instant::now() < deadline && (!root.join("dist/index.html").is_file() || !completed) {
        completed |= completed_rx.try_recv().is_ok();
        if let Some(status) = child.try_wait().unwrap() {
            early_status = Some(status);
            break;
        }
        thread::sleep(Duration::from_millis(50));
    }
    let recovered = root.join("dist/index.html").is_file();
    let _ = child.kill();
    child.wait().unwrap();
    stdout_reader.join().unwrap().unwrap();
    let stderr = stderr_reader.join().unwrap().unwrap();
    let _ = std::fs::remove_dir_all(&root);

    assert!(stayed_alive, "watch exited on recoverable TOML: {stderr}");
    assert!(
        untouched_before_recovery,
        "watch touched generated/output state before coverage: {stderr}"
    );
    assert!(
        recovered,
        "watch did not recover after valid TOML (early status: {early_status:?}): {stderr}"
    );
    assert!(stderr.contains("WAKE_CONFIG"), "{stderr}");
    assert!(stderr.contains("Initial build completed"), "{stderr}");
}

#[test]
fn unavailable_persistent_cache_is_one_non_fatal_cli_warning() {
    let unique = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let root = std::env::temp_dir().join(format!(
        "wake_cli_cache_warning_{}_{}",
        std::process::id(),
        unique
    ));
    std::fs::create_dir_all(root.join("src")).unwrap();
    std::fs::write(root.join("package.json"), r#"{"private":true}"#).unwrap();
    std::fs::write(root.join("src/index.js"), "export const answer = 42;\n").unwrap();
    // A directory at the optional cache-file path forces both load and store I/O failures without
    // making the required `.wake` generation directory itself invalid. The real build must still
    // complete, and both details must be collapsed into one cache warning.
    std::fs::create_dir_all(root.join(".wake/bundle-cache.bin")).unwrap();

    let output = Command::new(env!("CARGO_BIN_EXE_wake"))
        .current_dir(&root)
        .args([
            "--ui",
            "plain",
            "bundle",
            "src/index.js",
            "--outfile",
            "dist/bundle.js",
            "--cache",
        ])
        .output()
        .unwrap();
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(output.status.success(), "{stderr}");
    assert!(root.join("dist/bundle.js").is_file());
    assert_eq!(stderr.matches("WAKE_CACHE").count(), 1, "{stderr}");
    assert!(stderr.contains("WARNING"), "{stderr}");

    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn library_token_generates_configured_typescript_and_fails_strictly() {
    let unique = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let root =
        std::env::temp_dir().join(format!("wake_cli_token_{}_{}", std::process::id(), unique));
    std::fs::create_dir_all(&root).unwrap();
    std::fs::write(
        root.join("design.toml"),
        "[build]\noutput='./src/token.ts'\nprefix='demo'\n[token]\ncolor='red'\n",
    )
    .unwrap();

    let result = Command::new(env!("CARGO_BIN_EXE_wake"))
        .args([
            "--ui",
            "plain",
            "library",
            "token",
            root.to_str().unwrap(),
            "--config",
            "design.toml",
        ])
        .output()
        .unwrap();
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    let generated = std::fs::read_to_string(root.join("src/token.ts")).unwrap();
    assert!(generated.contains("--demo-color"), "{generated}");

    std::fs::write(
        root.join("design.toml"),
        "[build]\noutput='./src/token.ts'\nprefix='demo'\n[token]\ncolor='$ref(missing)'\n",
    )
    .unwrap();
    let failed = Command::new(env!("CARGO_BIN_EXE_wake"))
        .args([
            "--ui",
            "plain",
            "library",
            "token",
            root.to_str().unwrap(),
            "--config",
            "design.toml",
        ])
        .output()
        .unwrap();
    assert!(!failed.status.success());
    assert!(String::from_utf8_lossy(&failed.stderr).contains("WAKE_TOKEN_REF"));
    assert_eq!(
        std::fs::read_to_string(root.join("src/token.ts")).unwrap(),
        generated
    );
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn library_docgen_generates_public_json_and_preserves_it_on_failure() {
    let unique = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let root =
        std::env::temp_dir().join(format!("wake_cli_docgen_{}_{}", std::process::id(), unique));
    std::fs::create_dir_all(root.join("src")).unwrap();
    std::fs::write(root.join("package.json"), r#"{"name":"demo"}"#).unwrap();
    std::fs::write(
        root.join("src/index.ts"),
        "export { default } from './button.js';",
    )
    .unwrap();
    std::fs::write(
        root.join("src/button.tsx"),
        "interface Props { label: string; }\nconst Button = (props: Props) => null;\nexport default Button;\n",
    )
    .unwrap();

    let result = Command::new(env!("CARGO_BIN_EXE_wake"))
        .args(["--ui", "plain", "library", "docgen", root.to_str().unwrap()])
        .output()
        .unwrap();
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    let output = root.join("public/docgen.json");
    let generated = std::fs::read_to_string(&output).unwrap();
    assert!(generated.contains("./src/button.tsx"), "{generated}");
    assert!(
        generated.contains("\"displayName\":\"Button\""),
        "{generated}"
    );

    std::fs::write(root.join("src/index.ts"), "export default Missing;").unwrap();
    let failed = Command::new(env!("CARGO_BIN_EXE_wake"))
        .args(["--ui", "plain", "library", "docgen", root.to_str().unwrap()])
        .output()
        .unwrap();
    assert!(!failed.status.success());
    assert!(String::from_utf8_lossy(&failed.stderr).contains("WAKE_DOCGEN_ENTRY"));
    assert_eq!(std::fs::read_to_string(output).unwrap(), generated);
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn library_build_emits_packify_compatible_entry_paths() {
    let unique = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let root = std::env::temp_dir().join(format!(
        "wake_cli_library_{}_{}",
        std::process::id(),
        unique
    ));
    std::fs::create_dir_all(root.join("src")).unwrap();
    std::fs::write(
        root.join("package.json"),
        r#"{"name":"@demo/button","type":"module"}"#,
    )
    .unwrap();
    std::fs::write(
        root.join("src/index.ts"),
        "import Button from './button.js';\nexport type { ButtonProps } from './button.js';\nexport default Button;\n",
    )
    .unwrap();
    std::fs::write(
        root.join("src/button.tsx"),
        "export interface ButtonProps { label: string; }\nconst Button = (props: ButtonProps) => <button>{props.label}</button>;\nexport default Button;\n",
    )
    .unwrap();

    let result = Command::new(env!("CARGO_BIN_EXE_wake"))
        .args(["--ui", "plain", "library", "build", root.to_str().unwrap()])
        .output()
        .unwrap();
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    assert!(root.join("esm/index.mjs").is_file());
    assert!(root.join("cjs/index.cjs").is_file());
    assert!(root.join("declarations/index.d.ts").is_file());
    assert!(!root.join("css").exists());
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn bundle_missing_outfile_is_a_usage_error() {
    let output = Command::new(env!("CARGO_BIN_EXE_wake"))
        .args(["bundle", fixture_file().to_str().unwrap()])
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&output.stderr).contains("--outfile"));
}

#[test]
fn build_error_prints_numbered_source_code_frame() {
    let unique = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let root = std::env::temp_dir().join(format!(
        "wake_cli_diagnostic_{}_{}",
        std::process::id(),
        unique
    ));
    std::fs::create_dir_all(root.join("src")).unwrap();
    std::fs::write(
        root.join("wake.config.toml"),
        "[html]\nentry = 'src/index.js'\n",
    )
    .unwrap();
    std::fs::write(
        root.join("src/index.js"),
        "const first = 1;\nconst second = 2;\nconst broken = ;\n",
    )
    .unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_wake"))
        .current_dir(&root)
        .args(["--ui", "plain", "build"])
        .output()
        .unwrap();
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(!output.status.success(), "{stderr}");
    assert!(stderr.contains("src/index.js:3:"), "{stderr}");
    assert!(stderr.contains("3 | const broken = ;"), "{stderr}");
    assert!(stderr.contains('^'), "{stderr}");
    std::fs::remove_dir_all(root).unwrap();
}

fn federation_fixture(name: &str) -> PathBuf {
    let unique = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let root = std::env::temp_dir().join(format!(
        "wake_cli_federation_{name}_{}_{}",
        std::process::id(),
        unique
    ));
    std::fs::create_dir_all(&root).unwrap();
    root
}

#[test]
fn federation_component_packs_follow_scope_and_effective_order() {
    let project = tempfile::tempdir().unwrap();
    let root = project.path();
    let mut config = "[federation]\nenabled=true\nname='orders'\n".to_owned();
    let mut components = serde_json::json!({});
    for (key, scope) in [
        ("A", "cards"),
        ("B", "cards"),
        ("C", "other"),
        ("D", "cards"),
    ] {
        config.push_str(&format!(
            "[federation.exposes.{key}]\nentry='{key}.ts'\nmode='isolated'\nscope='{scope}'\n"
        ));
        std::fs::write(
            root.join(format!("{key}.ts")),
            "export default { mount(){}, update(){}, unmount(){} }",
        )
        .unwrap();
        let spec = &mut components[format!("./{key}")];
        *spec = serde_json::json!({"path":key, "apiMajor":1, "adapter":"lifecycle"});
        if key != "D" {
            spec["frequency"] = serde_json::json!(10);
        }
    }
    std::fs::write(root.join("wake.config.toml"), config).unwrap();
    let build = |frequency: u32| {
        let mut spec = serde_json::json!({"publisher":"acme","components":components});
        spec["components"]["./A"]["frequency"] = frequency.into();
        std::fs::write(root.join("components.json"), spec.to_string()).unwrap();
        let output = Command::new(env!("CARGO_BIN_EXE_wake"))
            .args(["federation", "build"])
            .arg(root)
            .args(["--components", "components.json"])
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        let out = root.join("dist-federation");
        let read = |path: &str| std::fs::read_to_string(out.join(path)).unwrap();
        let lock: serde_json::Value =
            serde_json::from_str(&read("wake-components.lock.json")).unwrap();
        assert_eq!(lock["A"]["descriptor"], read("A"));
        assert!(lock["A"].get("manifest").is_none());
        let id = lock["A"]["buildId"].as_str().unwrap();
        let manifest: serde_json::Value =
            serde_json::from_str(&read(&format!("releases/{id}/manifest.json"))).unwrap();
        assert_eq!(manifest["packs"].as_array().unwrap().len(), 1);
        (id.to_owned(), manifest["packs"][0]["members"].clone())
    };
    let first = build(20);
    assert_eq!(first.1, serde_json::json!(["./A", "./B"]));
    assert_eq!(first, build(30));
    let reordered = build(1);
    assert_eq!(reordered.1, serde_json::json!(["./B", "./A"]));
    assert_ne!(first.0, reordered.0);
}

#[test]
fn federation_component_build_binds_split_factories_and_preserves_previous_generation() {
    let project = tempfile::tempdir().unwrap();
    let root = project.path();
    let write = |name: &str, source: &str| std::fs::write(root.join(name), source).unwrap();
    write(
        "wake.config.toml",
        "[federation]\nenabled=true\nname='orders'\n[federation.exposes.Card]\nentry='card.ts'\nmode='isolated'\nscope='cards'\n",
    );
    write(
        "card.ts",
        "import './card.css'; export default { mount(){return import('./detail')}, update(){}, unmount(){} }",
    );
    write("card.css", ".card { color: red }");
    write("detail.ts", "export const state = new Map()");
    write(
        "components.json",
        r#"{"publisher":"acme","components":{"./Card":{"path":"orders/v1/Card","apiMajor":1,"adapter":"lifecycle","props":{"id":"string"}}}}"#,
    );
    let build = || {
        Command::new(env!("CARGO_BIN_EXE_wake"))
            .args(["federation", "build"])
            .arg(root)
            .args(["--components", "components.json", "--sourcemap"])
            .output()
            .unwrap()
    };
    let result = build();
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    let output = root.join("dist-federation");
    let read = |name: &str| std::fs::read_to_string(output.join(name)).unwrap();
    let descriptor = read("orders/v1/Card");
    let desc: serde_json::Value = serde_json::from_str(&descriptor).unwrap();
    let dir = format!("releases/{}", desc["buildId"].as_str().unwrap());
    let lock: serde_json::Value = serde_json::from_str(&read("wake-components.lock.json")).unwrap();
    assert_eq!(
        lock["orders/v1/Card"]["manifest"],
        read(&format!("{dir}/manifest.json"))
    );
    let manifest: serde_json::Value =
        serde_json::from_str(&read(&format!("{dir}/manifest.json"))).unwrap();
    assert_eq!(manifest["runtimeAbi"], "wake.federation.v1");
    assert_eq!(manifest["execution"], "sandbox");
    let chunks = manifest["exposes"]["./Card"]["graph"].as_array().unwrap();
    assert_eq!(chunks.len(), 2);
    assert_eq!(chunks[0]["css"].as_array().unwrap().len(), 1);
    for chunk in chunks {
        let script = read(&format!(
            "{dir}/{}",
            chunk["script"]["url"].as_str().unwrap()
        ));
        assert!(script.contains("wake.federation.factories.v1"));
        assert!(!script.contains("wake.federation.exposes.v1"));
        assert!(script.contains("sourceMappingURL="));
    }
    assert!(build().status.success());
    assert_eq!(read("orders/v1/Card"), descriptor);
    write("detail.ts", "export const state = new Set()");
    assert!(build().status.success());
    let next = read("orders/v1/Card");
    assert_ne!(next, descriptor);
    write(
        "detail.ts",
        "export function load(path) { return import(path) }",
    );
    assert!(!build().status.success());
    write("detail.ts", "export const state = new Set()");
    write(
        "components.json",
        r#"{"publisher":"acme","components":{"./Card":{"path":"Card","apiMajor":1,"adapter":"lifecycle","props":{"view?":[]}}}}"#,
    );
    assert!(!build().status.success());
    write(
        "components.json",
        r#"{"publisher":"acme","components":{"./Card":{"path":"../Card","apiMajor":1,"adapter":"lifecycle"}}}"#,
    );
    assert!(!build().status.success());
    // A malformed publication must fail before reading or compiling any entry.
    write("card.ts", "import './never-resolve';");
    let rejected = build();
    assert!(
        String::from_utf8_lossy(&rejected.stderr)
            .contains("invalid or conflicting public component path")
    );
    assert_eq!(read("orders/v1/Card"), next);
}

#[test]
fn federation_build_publishes_a_remote_without_a_host() {
    let project = tempfile::tempdir().unwrap();
    let root = project.path();
    std::fs::write(
        root.join("wake.config.toml"),
        "[html]\ntemplate='absent.html'\n[federation]\nenabled=true\nname='catalog'\n[federation.exposes.Greeting]\nentry='greeting.ts'\nmode='generic'\n",
    )
    .unwrap();
    std::fs::write(
        root.join("greeting.ts"),
        "export const hello: string = 'hello'",
    )
    .unwrap();
    let result = Command::new(env!("CARGO_BIN_EXE_wake"))
        .args(["federation", "build"])
        .arg(root)
        .args(["--outdir", "remote", "--sourcemap", "--cache"])
        .output()
        .unwrap();
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    let output = root.join("remote");
    let manifest: serde_json::Value =
        serde_json::from_slice(&std::fs::read(output.join("wake-federation.json")).unwrap())
            .unwrap();
    assert!(
        output
            .join(manifest["remoteEntrySourceMap"]["url"].as_str().unwrap())
            .is_file()
    );
    assert!(!output.join("index.html").exists());
    assert!(!output.join("wake-federation-bootstrap.mjs").exists());
}

#[test]
fn federation_init_discovers_root_and_is_idempotent() {
    let root = federation_fixture("init");
    let nested = root.join("packages/catalog/src");
    std::fs::create_dir_all(&nested).unwrap();
    std::fs::write(
        root.join("wake.config.toml"),
        "[federation]\nenabled = true\nname = 'shell'\n",
    )
    .unwrap();

    let invoke = || {
        Command::new(env!("CARGO_BIN_EXE_wake"))
            .args([
                "--ui",
                "plain",
                "federation",
                "init",
                nested.to_str().unwrap(),
            ])
            .output()
            .unwrap()
    };
    let first = invoke();
    assert!(
        first.status.success(),
        "{}",
        String::from_utf8_lossy(&first.stderr)
    );
    assert_eq!(
        std::fs::read_to_string(root.join("wake-federation.d.ts")).unwrap(),
        "/// <reference path=\"./.wake/federation/types/index.d.ts\" />\n"
    );
    let index = std::fs::read_to_string(root.join(".wake/federation/types/index.d.ts")).unwrap();
    assert_eq!(
        index,
        "// Managed by `wake dev`; remote federation declarations are synchronized here.\n"
    );
    assert!(!index.contains(": any"), "{index}");

    let second = invoke();
    assert!(
        second.status.success(),
        "{}",
        String::from_utf8_lossy(&second.stderr)
    );
    assert!(
        String::from_utf8_lossy(&second.stderr).contains("Already initialized"),
        "{}",
        String::from_utf8_lossy(&second.stderr)
    );
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn federation_init_fails_closed_on_conflicting_generated_file() {
    let root = federation_fixture("conflict");
    let types = root.join(".wake/federation/types");
    std::fs::create_dir_all(&types).unwrap();
    std::fs::write(
        root.join("wake.config.toml"),
        "[federation]\nenabled = true\nname = 'shell'\n",
    )
    .unwrap();
    let index = types.join("index.d.ts");
    std::fs::write(&index, "declare module 'owned-by-user';\n").unwrap();

    let output = Command::new(env!("CARGO_BIN_EXE_wake"))
        .args([
            "--ui",
            "plain",
            "federation",
            "init",
            root.to_str().unwrap(),
        ])
        .output()
        .unwrap();
    assert!(!output.status.success());
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("WAKE_FED_INIT_CONFLICT"), "{stderr}");
    assert_eq!(
        std::fs::read_to_string(index).unwrap(),
        "declare module 'owned-by-user';\n"
    );
    assert!(!root.join("wake-federation.d.ts").exists());
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn federation_init_requires_an_enabled_project_config() {
    let root = federation_fixture("disabled");
    std::fs::write(root.join("wake.config.toml"), "[federation]\n").unwrap();

    let output = Command::new(env!("CARGO_BIN_EXE_wake"))
        .args([
            "--ui",
            "plain",
            "federation",
            "init",
            root.to_str().unwrap(),
        ])
        .output()
        .unwrap();
    assert!(!output.status.success());
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("WAKE_FED_INIT_CONFIG"), "{stderr}");
    assert!(stderr.contains("federation.enabled = true"), "{stderr}");
    assert!(!root.join("wake-federation.d.ts").exists());
    assert!(!root.join(".wake").exists());
    std::fs::remove_dir_all(root).unwrap();
}

#[test]
fn federation_init_help_describes_the_stable_types_entry() {
    let output = Command::new(env!("CARGO_BIN_EXE_wake"))
        .args(["federation", "init", "--help"])
        .output()
        .unwrap();
    assert!(output.status.success());
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(stdout.contains("stable TypeScript entry"), "{stdout}");
    assert!(stdout.contains("[ROOT]"), "{stdout}");
}

#[test]
fn federation_component_rejects_a_host_only_dependency() {
    let project = tempfile::tempdir().unwrap();
    let root = project.path();
    std::fs::create_dir_all(root.join("node_modules/widget")).unwrap();
    let write = |name: &str, source: &str| std::fs::write(root.join(name), source).unwrap();
    write(
        "wake.config.toml",
        r#"[federation]
enabled=true
name="demo"
[federation.exposes.Card]
mode="isolated"
scope="card"
entry="card.ts"
[federation.shared.widget]
scope="card"
fallback=false
"#,
    );
    write(
        "components.json",
        r#"{"publisher":"acme","components":{"./Card":{"path":"demo/Card","apiMajor":1,"adapter":"lifecycle"}}}"#,
    );
    write(
        "node_modules/widget/package.json",
        r#"{"name":"widget","version":"1.0.0","main":"index.js"}"#,
    );
    write("node_modules/widget/index.js", "export const value=1");
    write(
        "card.ts",
        "import {value} from 'widget'; export default {mount(){return value},update(){},unmount(){}}",
    );
    let result = Command::new(env!("CARGO_BIN_EXE_wake"))
        .args(["federation", "build"])
        .arg(root)
        .args(["--components", "components.json"])
        .output()
        .unwrap();
    assert!(!result.status.success());
    assert!(
        String::from_utf8_lossy(&result.stderr).contains("sandbox requires a bundled fallback")
    );
    assert!(
        !root
            .join("dist-federation/wake-components.lock.json")
            .exists()
    );
}

#[test]
fn dependency_center_exact_get_uses_local_lazy_graph() {
    let project = tempfile::tempdir().unwrap();
    let root = project.path();
    let dir = root.join("node_modules/@acme/button");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(
        dir.join("package.json"),
        r#"{"name":"@acme/button","version":"1.2.3","main":"index.js"}"#,
    )
    .unwrap();
    std::fs::write(dir.join("index.js"), "export default 'LAZY_BUTTON_VALUE'").unwrap();
    std::fs::write(root.join("wake.config.toml"), "").unwrap();
    let build = |version: &str| {
        std::fs::write(root.join("main.js"), format!("import {{get as load}} from '@crab-dev/dependencies';globalThis.load=()=>load('@acme/button{version}');globalThis.local=(load)=>load('local')")).unwrap();
        Command::new(env!("CARGO_BIN_EXE_wake"))
            .current_dir(root)
            .args(["build", "main.js", "--outdir", "dist"])
            .output()
            .unwrap()
    };
    assert!(build("").status.success());
    let ok = build("@1.2.3");
    assert!(
        ok.status.success(),
        "{}",
        String::from_utf8_lossy(&ok.stderr)
    );
    let mut lazy = false;
    fn scan(dir: &std::path::Path, lazy: &mut bool) {
        for entry in std::fs::read_dir(dir).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                scan(&path, lazy)
            } else if path.extension().is_some_and(|x| x == "js") {
                let code = std::fs::read_to_string(path).unwrap();
                assert!(!code.contains("wake.federation") && !code.contains("MessageChannel"));
                if code.contains("LAZY_BUTTON_VALUE") {
                    assert!(!code.contains("globalThis.load"));
                    *lazy = true;
                }
            }
        }
    }
    scan(&root.join("dist"), &mut lazy);
    assert!(lazy);
    assert!(!build("@^1").status.success());
    let bad = build("@1.2.4");
    assert!(!bad.status.success());
    assert!(String::from_utf8_lossy(&bad.stderr).contains("1.2.4"));
}

#[test]
fn dependency_versions_use_browser_import_conditions_without_executing_packages() {
    let project = tempfile::tempdir().unwrap();
    let root = project.path();
    for (name, condition) in [("visible", "import"), ("hidden", "require")] {
        let dir = root.join("node_modules").join(name);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join("package.json"),
            format!(
                r#"{{"name":"{name}","version":"1.0.0","exports":{{"{condition}":"./index.js"}}}}"#
            ),
        )
        .unwrap();
        std::fs::write(dir.join("index.js"), "throw Error('do not execute')").unwrap();
    }
    let output = Command::new(env!("CARGO_BIN_EXE_wake"))
        .current_dir(root)
        .arg("dependency-versions")
        .args(["visible", "hidden", "missing"])
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(
        serde_json::from_slice::<serde_json::Value>(&output.stdout).unwrap(),
        serde_json::json!({"visible": "1.0.0"})
    );
}
