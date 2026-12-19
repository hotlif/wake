#![cfg(windows)]

use std::io::{BufRead, BufReader};
use std::process::{Child, Command, Stdio};
use std::time::Duration;

fn wake() -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_wake"));
    command.env_remove("WAKE_LAUNCHER_PID");
    command
}

#[test]
fn a_launcher_lost_before_startup_prevents_dispatch() {
    // Keep the exited process handle alive so Windows cannot reuse the PID.
    let mut launcher = wake()
        .arg("--version")
        .stdout(Stdio::null())
        .spawn()
        .unwrap();
    assert!(launcher.wait().unwrap().success());
    let output = wake()
        .env("WAKE_LAUNCHER_PID", launcher.id().to_string())
        .arg("--version")
        .output()
        .unwrap();
    assert!(!output.status.success());
    assert!(output.stdout.is_empty());
}

struct ChildGuard(Child);

impl Drop for ChildGuard {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

#[test]
fn dev_closes_its_stderr_pipe_when_the_launcher_is_killed() {
    let project = tempfile::tempdir().unwrap();
    std::fs::write(
        project.path().join("wake.config.toml"),
        "[html]\nentry='index.js'",
    )
    .unwrap();
    std::fs::write(project.path().join("index.js"), "console.log(42)").unwrap();
    // Stand in for Node with a process blocked on stdin, requiring no Node install.
    let launcher = ChildGuard(
        wake()
            .args(["lint", "--stdin", "--stdin-filename", "file.js"])
            .stdin(Stdio::piped())
            .spawn()
            .unwrap(),
    );
    let mut dev = ChildGuard(
        wake()
            .env("WAKE_LAUNCHER_PID", launcher.0.id().to_string())
            .current_dir(project.path())
            .args(["dev", "--port", "0", "--ui", "plain"])
            .stderr(Stdio::piped())
            .spawn()
            .unwrap(),
    );
    let stderr = dev.0.stderr.take().unwrap();
    let (send, receive) = std::sync::mpsc::channel();
    let reader = std::thread::spawn(move || {
        for line in BufReader::new(stderr).lines().map_while(Result::ok) {
            if line.contains("http://127.0.0.1:") {
                send.send("ready").unwrap();
            }
        }
        let _ = send.send("closed");
    });
    assert_eq!(
        receive.recv_timeout(Duration::from_secs(30)).unwrap(),
        "ready"
    );
    drop(launcher);
    assert_eq!(
        receive.recv_timeout(Duration::from_secs(5)).unwrap(),
        "closed"
    );
    reader.join().unwrap();
    assert!(!dev.0.wait().unwrap().success());
}
