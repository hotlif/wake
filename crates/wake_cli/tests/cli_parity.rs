use std::fs;
use std::io::{BufRead, BufReader};
use std::net::TcpListener;
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::mpsc;
use std::thread;
use std::time::Duration;

fn wake(root: &Path) -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_wake"));
    command
        .current_dir(root)
        .env_remove("WAKE_PROGRESS")
        .args(["--no-color", "--ui", "plain"]);
    command
}

#[test]
fn both_development_commands_expose_server_options() {
    for args in [&["dev", "--help"][..], &["docs", "dev", "--help"]] {
        let output = Command::new(env!("CARGO_BIN_EXE_wake"))
            .args(args)
            .output()
            .unwrap();
        assert!(output.status.success());
        let help = String::from_utf8(output.stdout).unwrap();
        for flag in ["--host", "--port", "--open", "--config"] {
            assert!(help.contains(flag), "{args:?} missing {flag}: {help}");
        }
    }
}

fn project(port: u16) -> tempfile::TempDir {
    let root = tempfile::tempdir().unwrap();
    let app = root.path().join("app");
    fs::create_dir_all(app.join("src")).unwrap();
    fs::write(app.join("src/entry.ts"), "console.log('app')").unwrap();
    fs::write(
        app.join("wake.config.toml"),
        format!("[html]\nentry = 'src/entry.ts'\n[dev_server]\nport = {port}\n"),
    )
    .unwrap();
    root
}

#[test]
fn build_selects_a_nested_config_and_publishes_in_its_project() {
    let root = project(5173);
    let output = wake(root.path())
        .args(["build", "--config", "app/wake.config.toml"])
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(root.path().join("app/dist/index.html").is_file());
    assert!(!root.path().join("dist").exists());
}

#[test]
fn docs_commands_pass_explicit_configuration_to_the_project_loader() {
    let root = project(5173);
    for action in ["build", "dev"] {
        let output = wake(root.path())
            .args([
                "docs",
                action,
                "app",
                "--config",
                "missing/wake.config.toml",
            ])
            .output()
            .unwrap();
        let stderr = String::from_utf8_lossy(&output.stderr).replace('\\', "/");
        assert!(!output.status.success());
        assert!(stderr.contains("WAKE_CONFIG"), "{stderr}");
        assert!(stderr.contains("app/missing/wake.config.toml"), "{stderr}");
    }
}

fn run_until(root: &Path, args: &[&str], marker: &'static str) -> String {
    let mut child = wake(root)
        .args(args)
        .stdin(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let reader = BufReader::new(child.stderr.take().unwrap());
    let (sender, receiver) = mpsc::channel();
    let handle = thread::spawn(move || {
        let mut log = String::new();
        for line in reader.lines().map_while(Result::ok) {
            if line.contains(marker) {
                let _ = sender.send(line);
                break;
            }
            log.push_str(&line);
        }
        log
    });
    let ready = receiver.recv_timeout(Duration::from_secs(30));
    let _ = child.kill();
    child.wait().unwrap();
    let log = handle.join().unwrap();
    ready.unwrap_or_else(|error| panic!("{args:?}: {error}: {log}"))
}

#[test]
fn watch_build_honors_the_same_explicit_config_and_outdir() {
    let root = project(5173);
    run_until(
        root.path(),
        &[
            "build",
            "--watch",
            "--config",
            "app/wake.config.toml",
            "--outdir",
            "watch-dist",
        ],
        "Initial build completed",
    );
    assert!(root.path().join("app/watch-dist/index.html").is_file());
    assert!(!root.path().join("watch-dist").exists());
}

#[test]
fn dev_uses_configured_port_unless_the_command_overrides_it() {
    let port = || {
        TcpListener::bind(("127.0.0.1", 0))
            .unwrap()
            .local_addr()
            .unwrap()
            .port()
    };
    let configured = port();
    let root = project(configured);
    let url = run_until(root.path(), &["dev", "app"], "http://");
    assert!(
        url.contains(&format!("http://127.0.0.1:{configured}/")),
        "{url}"
    );

    let explicit = port();
    let url = run_until(
        root.path(),
        &[
            "dev",
            "--config",
            "app/wake.config.toml",
            "--host",
            "localhost",
            "--port",
            &explicit.to_string(),
        ],
        "http://",
    );
    assert!(
        url.contains(&format!("http://localhost:{explicit}/")),
        "{url}"
    );
}
