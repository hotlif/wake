use super::*;
use std::net::{TcpListener, TcpStream};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering as AtomicOrdering};
use std::time::Duration;

mod bootstrap;
mod build_context;
mod bundle;
mod dev_server;
mod docs;
mod generation;

static NEXT_FIXTURE: AtomicUsize = AtomicUsize::new(0);

#[test]
fn persistent_cache_path_does_not_create_optional_state() {
    let directory = tempfile::tempdir().unwrap();
    let root = directory.path();

    assert_eq!(persistent_cache_path(root, false, "cache.bin"), None);
    assert_eq!(
        persistent_cache_path(root, true, "cache.bin"),
        Some(root.join(".wake").join("cache.bin"))
    );
    assert!(!root.join(".wake").exists());
}

fn http_get(port: u16, path: &str) -> String {
    let mut stream = TcpStream::connect(("127.0.0.1", port)).unwrap();
    stream
        .set_read_timeout(Some(Duration::from_secs(60)))
        .unwrap();
    write!(
        stream,
        "GET {path} HTTP/1.1\r\nHost: 127.0.0.1\r\nConnection: close\r\n\r\n"
    )
    .unwrap();
    // Connection: close ends the exchange after the response. Sending FIN here
    // would cancel the request under the development server's HTTP/1 policy.
    let mut response = String::new();
    stream.read_to_string(&mut response).unwrap();
    response
}

fn assert_same_existing_file(actual: impl AsRef<Path>, expected: impl AsRef<Path>) {
    let actual = std::fs::canonicalize(actual.as_ref()).unwrap();
    let expected = std::fs::canonicalize(expected.as_ref()).unwrap();
    assert_eq!(
        wake_common::fs::normalize(&actual),
        wake_common::fs::normalize(&expected)
    );
}

#[test]
fn diagnostic_locations_preserve_unicode_crlf_and_safe_fallbacks() {
    let text = "const first = 1;\r\n\tconst 名 = ;\r\n";
    let start = text.find('名').unwrap() as u32;
    let end = start + '名'.len_utf8() as u32;
    let source = SourceFile::new("src/index.ts", text);
    let diagnostic = Diagnostic::error("Unexpected token")
        .with_code("WAKE_PARSE")
        .with_path("src/index.ts")
        .with_primary(wake_common::Span::new(start, end), "expected expression");
    let info = DiagnosticInfo::from_diagnostic(&diagnostic, Some(&source));
    let location = info.location.expect("valid source location");
    assert_eq!(location.line, 2);
    assert_eq!(location.column, 8);
    assert_eq!(location.end_line, 2);
    assert_eq!(location.end_column, 9);
    assert_eq!(location.line_text, "\tconst 名 = ;");
    assert_eq!(location.label.as_deref(), Some("expected expression"));

    let invalid = Diagnostic::error("invalid")
        .with_path("src/index.ts")
        .with_primary(wake_common::Span::new(0, source.len() + 1), "outside");
    assert!(
        DiagnosticInfo::from_diagnostic(&invalid, Some(&source))
            .location
            .is_none()
    );
    let missing = diagnostic_infos(
        &[Diagnostic::error("missing")
            .with_path("does-not-exist.ts")
            .with_primary(wake_common::Span::new(0, 1), "missing")],
        Path::new("."),
        &OsFileSystem,
    );
    assert!(missing[0].location.is_none());
}

#[test]
fn diagnostic_locations_read_the_owned_generation_instead_of_shadowed_host_files() {
    let directory = tempfile::tempdir().unwrap();
    let root = directory.path();
    let logical_root = root.join(".wake");
    std::fs::create_dir_all(&logical_root).unwrap();
    std::fs::write(logical_root.join("generated.ts"), "rogue host bytes\n").unwrap();

    let overlay_text = "first line\nconst generated = ;\n";
    let mut files = OwnedFileTreeBuilder::new();
    files
        .insert(
            ProjectedRelativePath::new("generated.ts").unwrap(),
            Arc::<[u8]>::from(overlay_text.as_bytes()),
        )
        .unwrap();
    let file_system =
        OwnedOverlayFileSystem::try_new(Arc::new(OsFileSystem), &logical_root, files.seal())
            .unwrap();
    let start = overlay_text.find("generated").unwrap() as u32;
    let end = start + "generated".len() as u32;
    let infos = diagnostic_infos(
        &[Diagnostic::error("generated source error")
            .with_path(".wake/generated.ts")
            .with_primary(wake_common::Span::new(start, end), "generated binding")],
        root,
        &file_system,
    );

    let location = infos[0].location.as_ref().expect("overlay source location");
    assert_eq!(location.line, 2);
    assert_eq!(location.line_text, "const generated = ;");
    assert_eq!(location.label.as_deref(), Some("generated binding"));
}

#[test]
fn build_defines_keep_the_unsupported_hot_module_api_false() {
    let mut config = wake_config::Config::default();
    config
        .define
        .insert("import.meta.hot".to_owned(), "true".to_owned());
    let defines = build_defines(&config, true);

    assert!(
        defines
            .iter()
            .any(|(key, value)| key == "import.meta.hot" && value == "false")
    );
    assert!(
        defines
            .iter()
            .any(|(key, value)| key == "import.meta.url" && value == "__wake_require__.metaUrl()")
    );
}

struct Fixture(PathBuf);

impl Fixture {
    fn new(label: &str) -> Self {
        let sequence = NEXT_FIXTURE.fetch_add(1, AtomicOrdering::Relaxed);
        let root = std::env::temp_dir().join(format!(
            "wake-app-{label}-{}-{sequence}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("src")).unwrap();
        std::fs::write(
            root.join(wake_config::CONFIG_FILE),
            "[html]\nentry = \"src/index.js\"\n",
        )
        .unwrap();
        std::fs::write(root.join("src/index.js"), "export const value = 42;\n").unwrap();
        Self(root)
    }

    fn project(&self) -> ProjectOptions {
        ProjectOptions {
            cwd: Some(self.0.clone()),
            config_path: None,
        }
    }

    fn write(&self, path: &str, contents: impl AsRef<[u8]>) {
        let path = self.0.join(path);
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).unwrap();
        }
        std::fs::write(path, contents).unwrap();
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

#[test]
fn absolute_project_outputs_rebase_only_the_declared_root_alias() {
    #[cfg(unix)]
    let (configured, physical, outside) = (
        Path::new("/var/folders/project"),
        Path::new("/private/var/folders/project"),
        Path::new("/opt/wake-output"),
    );
    #[cfg(windows)]
    let (configured, physical, outside) = (
        Path::new(r"C:\Users\RUNNER~1\project"),
        Path::new(r"C:\Users\runneradmin\project"),
        Path::new(r"D:\wake-output"),
    );

    assert_eq!(
        absolute_from_project_root(configured, physical, &configured.join("dist")),
        physical.join("dist")
    );
    assert_eq!(
        absolute_from_project_root(configured, physical, &configured.join("linked/dist")),
        physical.join("linked/dist")
    );
    assert_eq!(
        absolute_from_project_root(configured, physical, outside),
        outside
    );
}

#[cfg(unix)]
#[test]
fn output_safety_accepts_only_symlink_ancestors_above_the_physical_project() {
    use std::os::unix::fs::symlink;

    let outer = tempfile::tempdir().unwrap();
    let real_parent = outer.path().join("real");
    let project = real_parent.join("project");
    std::fs::create_dir_all(&project).unwrap();
    let alias = outer.path().join("alias");
    symlink(&real_parent, &alias).unwrap();
    let physical_project = canonical_project_root(&project).unwrap();

    assert_eq!(
        resolve_physical_output_path_with_project_root(
            &alias.join("project/dist"),
            Some(&physical_project),
            false,
        )
        .unwrap(),
        physical_project.join("dist")
    );
    assert_eq!(
        resolve_physical_output_path_with_project_root(
            &alias.join("project/dist"),
            Some(&alias.join("project")),
            false,
        )
        .unwrap(),
        physical_project.join("dist")
    );

    let internal_alias = project.join("internal-alias");
    symlink(&real_parent, &internal_alias).unwrap();
    let error = resolve_physical_output_path_with_project_root(
        &internal_alias.join("escape"),
        Some(&physical_project),
        false,
    )
    .unwrap_err();
    assert_eq!(error.code, "WAKE_CONFIG");
    assert_eq!(error.path.as_deref(), internal_alias.to_str());

    assert_eq!(
        resolve_physical_lock_path(&alias.join("wake-output-publication-v1.lock")).unwrap(),
        real_parent.join("wake-output-publication-v1.lock")
    );
}

fn generation_seal_count(root: &Path) -> usize {
    let root = canonical_project_root(root).unwrap();
    GENERATION_SEALS
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .get(&root)
        .copied()
        .unwrap_or_default()
}

#[test]
fn build_rejects_project_root_and_source_output_without_touching_inputs() {
    for (label, outdir) in [("root-outdir", "."), ("source-outdir", "src")] {
        let fixture = Fixture::new(label);
        fixture.write("sentinel.txt", "keep-root");
        fixture.write("src/sentinel.txt", "keep-source");

        let error = build(
            BuildOptions {
                project: fixture.project(),
                outdir: Some(PathBuf::from(outdir)),
                ..BuildOptions::default()
            },
            &CancellationToken::default(),
        )
        .unwrap_err();

        assert_eq!(error.code, "WAKE_CONFIG");
        assert_eq!(
            std::fs::read_to_string(fixture.0.join("sentinel.txt")).unwrap(),
            "keep-root"
        );
        assert_eq!(
            std::fs::read_to_string(fixture.0.join("src/sentinel.txt")).unwrap(),
            "keep-source"
        );
        assert!(fixture.0.join(wake_config::CONFIG_FILE).is_file());
    }
}

#[test]
fn build_rejects_project_ancestor_output_without_touching_siblings() {
    let outer = tempfile::tempdir().unwrap();
    let project = outer.path().join("project");
    std::fs::create_dir_all(project.join("src")).unwrap();
    std::fs::write(
        project.join(wake_config::CONFIG_FILE),
        "[html]\nentry = \"src/index.js\"\n",
    )
    .unwrap();
    std::fs::write(project.join("src/index.js"), "export const value = 42;\n").unwrap();
    std::fs::write(outer.path().join("sibling.txt"), "keep-sibling").unwrap();

    let error = build(
        BuildOptions {
            project: ProjectOptions {
                cwd: Some(project.clone()),
                config_path: None,
            },
            outdir: Some(PathBuf::from("..")),
            ..BuildOptions::default()
        },
        &CancellationToken::default(),
    )
    .unwrap_err();

    assert_eq!(error.code, "WAKE_CONFIG");
    assert_eq!(
        std::fs::read_to_string(outer.path().join("sibling.txt")).unwrap(),
        "keep-sibling"
    );
    assert!(project.join("src/index.js").is_file());
}

#[test]
fn build_rejects_nonempty_unowned_output_directory() {
    let fixture = Fixture::new("unowned-output");
    fixture.write("custom-output/sentinel.txt", "keep-unowned");

    let error = build(
        BuildOptions {
            project: fixture.project(),
            outdir: Some(PathBuf::from("custom-output")),
            ..BuildOptions::default()
        },
        &CancellationToken::default(),
    )
    .unwrap_err();

    assert_eq!(error.code, "WAKE_CONFIG");
    assert_eq!(
        std::fs::read_to_string(fixture.0.join("custom-output/sentinel.txt")).unwrap(),
        "keep-unowned"
    );
}

#[test]
fn unowned_output_reports_recovery_without_changing_files() {
    for product in [OutputProduct::Application, OutputProduct::Documentation] {
        let fixture = Fixture::new("unowned-output-recovery");
        fixture.write("old-output/index.html", "previous build");
        let output = fixture.0.join("old-output");
        let before = output_snapshot(&output);

        let error = validate_output_ownership(&output, product).unwrap_err();

        assert_eq!(error.code, "WAKE_CONFIG");
        assert!(
            error.message.contains("missing .wake-output.json"),
            "{error}"
        );
        assert!(error.message.contains("older Wake version"), "{error}");
        assert!(error.message.contains("--outdir"), "{error}");
        assert!(error.message.contains("only build artifacts"), "{error}");
        assert!(error.message.contains("backup"), "{error}");
        assert!(error.message.contains("rebuild"), "{error}");
        assert_eq!(output_snapshot(&output), before);
    }
}

fn output_snapshot(root: &Path) -> std::collections::BTreeMap<PathBuf, Vec<u8>> {
    collect_output_tree_files(root, "test snapshot", false)
        .unwrap()
        .into_iter()
        .map(|relative| {
            let bytes = std::fs::read(root.join(&relative)).unwrap();
            (relative, bytes)
        })
        .collect()
}

#[test]
fn build_publishes_an_owned_tree_and_removes_stale_files() {
    let fixture = Fixture::new("owned-output");
    let options = BuildOptions {
        project: fixture.project(),
        outdir: Some(PathBuf::from("dist")),
        ..BuildOptions::default()
    };

    build(options.clone(), &CancellationToken::default()).unwrap();
    let output = fixture.0.join("dist");
    let ownership: OutputOwnership =
        serde_json::from_slice(&std::fs::read(output.join(OUTPUT_OWNERSHIP_FILE)).unwrap())
            .unwrap();
    assert_eq!(ownership, OutputOwnership::wake(OutputProduct::Application));
    std::fs::write(output.join("stale.txt"), "stale").unwrap();
    fixture.write("src/index.js", "export const value = 43;\n");

    build(options, &CancellationToken::default()).unwrap();

    assert!(!output.join("stale.txt").exists());
    assert!(output.join("index.html").is_file());
    assert_eq!(
        output.join("manifest.json").is_file(),
        cfg!(feature = "experimental-isolated-chunks")
    );
}

#[test]
fn build_failure_preserves_the_last_published_tree() {
    let fixture = Fixture::new("publish-failure");
    let options = BuildOptions {
        project: fixture.project(),
        outdir: Some(PathBuf::from("dist")),
        ..BuildOptions::default()
    };
    build(options.clone(), &CancellationToken::default()).unwrap();
    let output = fixture.0.join("dist");
    let before = output_snapshot(&output);
    fixture.write("src/index.js", "export const = ;\n");

    let error = build(options, &CancellationToken::default()).unwrap_err();

    assert_eq!(error.code, "WAKE_BUILD");
    assert_eq!(output_snapshot(&output), before);
}

#[test]
fn cancellation_is_visible_while_waiting_for_an_inflight_commit() {
    let cancellation = CancellationToken::default();
    let commit_cancellation = cancellation.clone();
    let (entered_tx, entered_rx) = mpsc::channel();
    let (release_tx, release_rx) = mpsc::channel();
    let commit = thread::spawn(move || {
        commit_cancellation.commit(|| {
            entered_tx.send(()).unwrap();
            release_rx.recv().unwrap();
            Ok(())
        })
    });
    entered_rx.recv().unwrap();

    let cancel_cancellation = cancellation.clone();
    let (cancelled_tx, cancelled_rx) = mpsc::channel();
    let cancel = thread::spawn(move || {
        cancel_cancellation.cancel();
        cancelled_tx.send(()).unwrap();
    });
    let deadline = Instant::now() + Duration::from_secs(1);
    while !cancellation.is_cancelled() && Instant::now() < deadline {
        thread::yield_now();
    }
    assert!(
        cancellation.is_cancelled(),
        "cancellation must be published before waiting for the commit writer gate"
    );
    assert!(
        matches!(cancelled_rx.try_recv(), Err(mpsc::TryRecvError::Empty)),
        "cancel should still be waiting for the in-flight commit"
    );

    release_tx.send(()).unwrap();
    commit.join().unwrap().unwrap();
    cancel.join().unwrap();
    cancelled_rx.recv().unwrap();
    assert_eq!(
        cancellation.commit(|| Ok(())).unwrap_err().code,
        "WAKE_CANCELLED"
    );
}

#[test]
fn progress_cancelled_build_child() {
    if std::env::var_os("WAKE_PROGRESS_CANCEL_CHILD").is_none() {
        return;
    }
    let fixture = Fixture::new("progress-cancel");
    let cancelled = CancellationToken::default();
    cancelled.cancel();
    let options = BuildOptions {
        project: fixture.project(),
        write: false,
        ..BuildOptions::default()
    };
    assert_eq!(
        build(options.clone(), &cancelled).unwrap_err().code,
        "WAKE_CANCELLED"
    );
    assert!(
        build(options, &CancellationToken::default())
            .unwrap()
            .success
    );
    let context = BuildContext::create(BuildOptions {
        project: fixture.project(),
        write: false,
        ..BuildOptions::default()
    })
    .unwrap();
    assert_eq!(
        context.rebuild(Vec::new(), cancelled).unwrap_err().code,
        "WAKE_CANCELLED"
    );
    for _ in 0..2 {
        assert!(
            context
                .rebuild(Vec::new(), CancellationToken::default())
                .unwrap()
                .success
        );
    }
    context.close();
}

#[test]
fn progress_cancelled_build_does_not_leak_into_next_request() {
    let output = std::process::Command::new(std::env::current_exe().unwrap())
        .args([
            "--exact",
            "tests::progress_cancelled_build_child",
            "--nocapture",
        ])
        .env("WAKE_PROGRESS", "1")
        .env("WAKE_PROGRESS_CANCEL_CHILD", "1")
        .output()
        .unwrap();
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(output.status.success(), "{stderr}");
    let summaries = stderr
        .lines()
        .filter(|row| row.contains("summary build "))
        .collect::<Vec<_>>();
    assert_eq!(summaries.len(), 2, "{stderr}");
    assert_ne!(
        summaries[0].split(']').next(),
        summaries[1].split(']').next(),
        "{stderr}"
    );
    assert!(summaries[0].contains("operations=1"), "{stderr}");
    let rebuilds = stderr
        .lines()
        .filter(|row| row.contains("summary rebuild "))
        .collect::<Vec<_>>();
    assert_eq!(rebuilds.len(), 3, "{stderr}");
    let ids = rebuilds
        .iter()
        .map(|row| row.split(']').next().unwrap())
        .collect::<std::collections::BTreeSet<_>>();
    assert_eq!(ids.len(), 3, "{stderr}");
    assert!(rebuilds[0].contains("operations=1"), "{stderr}");
}

#[test]
fn cancelled_exact_publication_never_reaches_the_destination() {
    let fixture = tempfile::tempdir().unwrap();
    let output = fixture.path().join("bundle.js");
    std::fs::write(&output, "last-good").unwrap();
    let cancellation = CancellationToken::default();
    cancellation.cancel();

    let error = cancellation
        .commit(|| publish_exact_outputs(&[ExactOutput::write(&output, b"cancelled")], &[]))
        .unwrap_err();

    assert_eq!(error.code, "WAKE_CANCELLED");
    assert_eq!(std::fs::read_to_string(output).unwrap(), "last-good");
}

#[test]
fn backend_cancellation_fences_staged_commit_until_recovery() {
    let fixture = Fixture::new("backend-cancelled-output-commit");
    let output = fixture.0.join("dist");
    std::fs::create_dir_all(&output).unwrap();
    write_output_ownership_marker(&output, OutputProduct::Application).unwrap();
    std::fs::write(output.join("sentinel.txt"), "accepted").unwrap();

    let cancellation = CancellationToken::default();
    let worker_cancellation = cancellation.clone();
    let project = fixture.0.clone();
    let worker_output = output.clone();
    let (staged_tx, staged_rx) = mpsc::channel();
    let (release_tx, release_rx) = mpsc::channel();
    let worker = thread::spawn(move || {
        publish_staged_output(
            &project,
            &[],
            &worker_output,
            OutputProduct::Application,
            &worker_cancellation,
            |stage| {
                std::fs::write(stage.join("index.html"), "stale")
                    .map_err(|error| WakeError::new("WAKE_IO", error.to_string()))?;
                staged_tx.send(()).unwrap();
                release_rx.recv().unwrap();
                Ok(())
            },
        )
    });
    staged_rx.recv().unwrap();
    cancellation.cancel();
    release_tx.send(()).unwrap();
    let error = worker.join().unwrap().unwrap_err();
    assert_eq!(error.code, "WAKE_CANCELLED");
    assert_eq!(
        std::fs::read_to_string(output.join("sentinel.txt")).unwrap(),
        "accepted"
    );
    assert!(!output.join("index.html").exists());

    let recovered = CancellationToken::default();
    publish_staged_output(
        &fixture.0,
        &[],
        &output,
        OutputProduct::Application,
        &recovered,
        |stage| {
            std::fs::write(stage.join("index.html"), "recovered")
                .map_err(|error| WakeError::new("WAKE_IO", error.to_string()))
        },
    )
    .unwrap();
    assert!(!output.join("sentinel.txt").exists());
    assert_eq!(
        std::fs::read_to_string(output.join("index.html")).unwrap(),
        "recovered"
    );
}

#[test]
fn build_rejects_output_owned_by_another_product() {
    let fixture = Fixture::new("product-mismatch");
    let output = fixture.0.join("dist");
    std::fs::create_dir_all(&output).unwrap();
    write_output_ownership_marker(&output, OutputProduct::Documentation).unwrap();
    std::fs::write(output.join("sentinel.txt"), "keep").unwrap();

    let error = build(
        BuildOptions {
            project: fixture.project(),
            outdir: Some(PathBuf::from("dist")),
            ..BuildOptions::default()
        },
        &CancellationToken::default(),
    )
    .unwrap_err();

    assert_eq!(error.code, "WAKE_CONFIG");
    assert_eq!(
        std::fs::read_to_string(output.join("sentinel.txt")).unwrap(),
        "keep"
    );
}

#[test]
fn build_allows_a_new_external_output_directory() {
    let outer = tempfile::tempdir().unwrap();
    let project = outer.path().join("project");
    let output = outer.path().join("published");
    std::fs::create_dir_all(project.join("src")).unwrap();
    std::fs::write(
        project.join(wake_config::CONFIG_FILE),
        "[html]\nentry = \"src/index.js\"\n",
    )
    .unwrap();
    std::fs::write(project.join("src/index.js"), "export const value = 42;\n").unwrap();

    let result = build(
        BuildOptions {
            project: ProjectOptions {
                cwd: Some(project),
                config_path: None,
            },
            outdir: Some(output.clone()),
            ..BuildOptions::default()
        },
        &CancellationToken::default(),
    )
    .unwrap();

    assert_same_existing_file(result.output_dir.as_deref().unwrap(), &output);
    assert!(output.join(OUTPUT_OWNERSHIP_FILE).is_file());
}

#[test]
fn staged_output_paths_reject_absolute_and_parent_traversal() {
    let stage = Path::new("stage");
    assert!(output_file_path(stage, "nested/file.js").is_ok());
    assert!(output_file_path(stage, "../escape.js").is_err());
    assert!(output_file_path(stage, Path::new("/absolute.js")).is_err());
    assert!(output_file_path(stage, "").is_err());
}

#[cfg(unix)]
#[test]
fn output_symlink_is_rejected_without_touching_its_target() {
    use std::os::unix::fs::symlink;

    let fixture = Fixture::new("output-symlink");
    let outside = tempfile::tempdir().unwrap();
    std::fs::write(outside.path().join("sentinel.txt"), "keep").unwrap();
    symlink(outside.path(), fixture.0.join("dist")).unwrap();

    let error = build(
        BuildOptions {
            project: fixture.project(),
            outdir: Some(PathBuf::from("dist")),
            ..BuildOptions::default()
        },
        &CancellationToken::default(),
    )
    .unwrap_err();
    assert_eq!(error.code, "WAKE_CONFIG");
    assert_eq!(
        std::fs::read_to_string(outside.path().join("sentinel.txt")).unwrap(),
        "keep"
    );
}

#[cfg(windows)]
#[test]
fn output_reparse_point_is_rejected_without_touching_its_target() {
    use std::os::windows::fs::symlink_dir;

    let fixture = Fixture::new("output-reparse");
    let outside = tempfile::tempdir().unwrap();
    std::fs::write(outside.path().join("sentinel.txt"), "keep").unwrap();
    if symlink_dir(outside.path(), fixture.0.join("dist")).is_err() {
        return;
    }

    let error = build(
        BuildOptions {
            project: fixture.project(),
            outdir: Some(PathBuf::from("dist")),
            ..BuildOptions::default()
        },
        &CancellationToken::default(),
    )
    .unwrap_err();
    assert_eq!(error.code, "WAKE_CONFIG");
    assert_eq!(
        std::fs::read_to_string(outside.path().join("sentinel.txt")).unwrap(),
        "keep"
    );
}

#[test]
fn docs_output_commit_skips_equal_files_and_removes_stale_files() {
    let fixture = Fixture::new("docs-commit");
    let staging = fixture.0.join("stage");
    let target = fixture.0.join("docs-dist");
    std::fs::create_dir_all(staging.join("assets")).unwrap();
    std::fs::create_dir_all(target.join("assets")).unwrap();
    std::fs::write(staging.join("index.html"), "same").unwrap();
    std::fs::write(staging.join("assets/new.js"), "new").unwrap();
    std::fs::write(target.join("index.html"), "same").unwrap();
    std::fs::write(target.join("assets/stale.js"), "stale").unwrap();
    let original_modified = std::fs::metadata(target.join("index.html"))
        .unwrap()
        .modified()
        .unwrap();

    commit_output_tree(&staging, &target).unwrap();
    assert_eq!(
        std::fs::read_to_string(target.join("index.html")).unwrap(),
        "same"
    );
    assert_eq!(
        std::fs::metadata(target.join("index.html"))
            .unwrap()
            .modified()
            .unwrap(),
        original_modified
    );
    assert_eq!(
        std::fs::read_to_string(target.join("assets/new.js")).unwrap(),
        "new"
    );
    assert!(!target.join("assets/stale.js").exists());
    commit_output_tree(&staging, &target).unwrap();
}

#[test]
fn directory_output_rejects_a_staged_commit_lock_file() {
    let fixture = Fixture::new("directory-output-reserved-lock");
    let staging = fixture.0.join("stage");
    let target = fixture.0.join("docs-dist");
    std::fs::create_dir_all(&staging).unwrap();
    std::fs::create_dir_all(&target).unwrap();
    std::fs::write(staging.join(".wake-output.lock"), "artifact").unwrap();
    std::fs::write(target.join("index.html"), "accepted").unwrap();

    let error = commit_output_tree(&staging, &target).unwrap_err();

    assert_eq!(error.code, "WAKE_OUTPUT_COLLISION");
    assert_eq!(
        std::fs::read_to_string(target.join("index.html")).unwrap(),
        "accepted"
    );
    assert!(!target.join(".wake-output.lock").exists());
}

#[test]
fn directory_output_preserves_existing_reserved_lock_metadata() {
    let fixture = Fixture::new("directory-output-preserves-reserved-lock");
    let staging = fixture.0.join("stage");
    let target = fixture.0.join("docs-dist");
    std::fs::create_dir_all(&staging).unwrap();
    std::fs::create_dir_all(&target).unwrap();
    std::fs::write(staging.join("index.html"), "new").unwrap();
    let lock_path = target.join(".wake-output.lock");
    std::fs::write(&lock_path, "reserved").unwrap();
    std::fs::write(target.join("stale.txt"), "stale").unwrap();
    let original = same_file::Handle::from_path(&lock_path).unwrap();

    commit_output_tree(&staging, &target).unwrap();

    assert_eq!(same_file::Handle::from_path(&lock_path).unwrap(), original);
    assert_eq!(std::fs::read_to_string(&lock_path).unwrap(), "reserved");
    assert!(!target.join("stale.txt").exists());
}

#[test]
fn directory_output_lock_serializes_injected_rollback_before_the_next_commit() {
    let fixture = Fixture::new("directory-output-lock-rollback");
    let target = fixture.0.join("docs-dist");
    let failed_staging = fixture.0.join("failed-stage");
    let successful_staging = fixture.0.join("successful-stage");
    for directory in [&target, &failed_staging, &successful_staging] {
        std::fs::create_dir_all(directory).unwrap();
    }
    for (directory, generation) in [
        (&target, "old"),
        (&failed_staging, "failed"),
        (&successful_staging, "accepted"),
    ] {
        std::fs::write(directory.join("a.txt"), format!("{generation}-a")).unwrap();
        std::fs::write(directory.join("b.txt"), format!("{generation}-b")).unwrap();
    }

    let (locked_tx, locked_rx) = mpsc::channel();
    let (release_tx, release_rx) = mpsc::channel();
    let failed_target = target.clone();
    let failed_writer = thread::spawn(move || {
        commit_staged_output_with(
            &failed_staging,
            &failed_target,
            None,
            "documentation",
            ".wake-docs-backup-",
            || {
                locked_tx.send(()).unwrap();
                release_rx.recv().unwrap();
                Ok(())
            },
            Some(1),
        )
    });
    locked_rx.recv().unwrap();

    let (completed_tx, completed_rx) = mpsc::channel();
    let successful_target = target.clone();
    let successful_writer = thread::spawn(move || {
        let result = commit_output_tree(&successful_staging, &successful_target);
        completed_tx.send(()).unwrap();
        result
    });
    assert!(
        matches!(
            completed_rx.recv_timeout(Duration::from_millis(200)),
            Err(mpsc::RecvTimeoutError::Timeout)
        ),
        "a writer for the same target entered while rollback still owned the target lock"
    );

    release_tx.send(()).unwrap();
    let failure = failed_writer.join().unwrap().unwrap_err();
    assert_eq!(failure.code, "WAKE_IO");
    assert!(
        failure
            .message
            .contains("injected directory output install failure")
    );
    successful_writer.join().unwrap().unwrap();
    completed_rx.recv().unwrap();

    assert_eq!(
        std::fs::read_to_string(target.join("a.txt")).unwrap(),
        "accepted-a"
    );
    assert_eq!(
        std::fs::read_to_string(target.join("b.txt")).unwrap(),
        "accepted-b"
    );
}

#[test]
fn nested_directory_outputs_share_one_commit_lock() {
    let fixture = Fixture::new("nested-directory-output-lock");
    let parent_target = fixture.0.join("dist");
    let child_target = parent_target.join("nested");
    let parent_staging = fixture.0.join("parent-stage");
    let child_staging = fixture.0.join("child-stage");
    for directory in [
        &parent_target,
        &child_target,
        &parent_staging,
        &child_staging,
    ] {
        std::fs::create_dir_all(directory).unwrap();
    }
    std::fs::write(child_target.join("old.txt"), "old").unwrap();
    std::fs::write(parent_staging.join("parent.txt"), "parent").unwrap();
    std::fs::write(child_staging.join("child.txt"), "child").unwrap();

    let (locked_tx, locked_rx) = mpsc::channel();
    let (release_tx, release_rx) = mpsc::channel();
    let parent_writer = thread::spawn(move || {
        commit_staged_output_with(
            &parent_staging,
            &parent_target,
            None,
            "documentation",
            ".wake-docs-backup-",
            || {
                locked_tx.send(()).unwrap();
                release_rx.recv().unwrap();
                Ok(())
            },
            None,
        )
    });
    locked_rx.recv().unwrap();

    let (completed_tx, completed_rx) = mpsc::channel();
    let child_writer = thread::spawn(move || {
        let result = commit_output_tree(&child_staging, &child_target);
        completed_tx.send(()).unwrap();
        result
    });
    assert!(
        matches!(
            completed_rx.recv_timeout(Duration::from_millis(200)),
            Err(mpsc::RecvTimeoutError::Timeout)
        ),
        "a nested directory publisher bypassed the parent publisher's commit lock"
    );

    release_tx.send(()).unwrap();
    parent_writer.join().unwrap().unwrap();
    child_writer.join().unwrap().unwrap();
    completed_rx.recv().unwrap();
    assert_eq!(
        std::fs::read_to_string(fixture.0.join("dist/parent.txt")).unwrap(),
        "parent"
    );
    assert_eq!(
        std::fs::read_to_string(fixture.0.join("dist/nested/child.txt")).unwrap(),
        "child"
    );
}

#[test]
fn exact_staging_inside_a_directory_target_is_locked_before_creation() {
    let fixture = Fixture::new("exact-inside-directory-staging-lock");
    let target = fixture.0.join("dist");
    let parent_staging = fixture.0.join("parent-stage");
    let exact_path = target.join("bundle.js");
    std::fs::create_dir_all(&target).unwrap();
    std::fs::create_dir_all(&parent_staging).unwrap();
    std::fs::write(parent_staging.join("bundle.js"), "parent").unwrap();

    let (staged_tx, staged_rx) = mpsc::channel();
    let (release_tx, release_rx) = mpsc::channel();
    let exact_writer = thread::spawn(move || {
        output::publish_exact_outputs_with_staging_hook(
            &[ExactOutput::write(&exact_path, b"exact")],
            &[],
            || {
                staged_tx.send(()).unwrap();
                release_rx.recv().unwrap();
            },
        )
    });
    staged_rx.recv().unwrap();

    let (completed_tx, completed_rx) = mpsc::channel();
    let parent_writer = thread::spawn(move || {
        let result = commit_output_tree(&parent_staging, &target);
        completed_tx.send(()).unwrap();
        result
    });
    assert!(
        matches!(
            completed_rx.recv_timeout(Duration::from_millis(200)),
            Err(mpsc::RecvTimeoutError::Timeout)
        ),
        "an ancestor directory publisher reached commit while exact staging was live"
    );

    release_tx.send(()).unwrap();
    exact_writer.join().unwrap().unwrap();
    parent_writer.join().unwrap().unwrap();
    completed_rx.recv().unwrap();
    assert_eq!(
        std::fs::read_to_string(fixture.0.join("dist/bundle.js")).unwrap(),
        "parent"
    );
}

#[test]
fn child_directory_materialization_stays_outside_the_parent_output_tree() {
    let fixture = Fixture::new("child-directory-safe-staging-domain");
    let project_root = fixture.0.clone();
    let parent_target = fixture.0.join("dist");
    let child_target = parent_target.join("child");
    std::fs::create_dir_all(&parent_target).unwrap();
    write_output_ownership_marker(&parent_target, OutputProduct::Application).unwrap();
    std::fs::write(parent_target.join("old.txt"), "old").unwrap();

    let (staged_tx, staged_rx) = mpsc::channel();
    let (release_tx, release_rx) = mpsc::channel();
    let child_root = project_root.clone();
    let child_writer = thread::spawn(move || {
        publish_staged_output(
            &child_root,
            &[],
            &child_target,
            OutputProduct::Application,
            &CancellationToken::default(),
            |stage| {
                std::fs::write(stage.join("child.txt"), "child").unwrap();
                staged_tx.send(stage.to_path_buf()).unwrap();
                release_rx.recv().unwrap();
                Ok(())
            },
        )
    });
    let child_stage = staged_rx.recv().unwrap();
    let stage_was_safe = !child_stage.starts_with(&parent_target);

    let parent_result = publish_staged_output(
        &project_root,
        &[],
        &parent_target,
        OutputProduct::Application,
        &CancellationToken::default(),
        |stage| {
            std::fs::write(stage.join("parent.txt"), "parent").unwrap();
            Ok(())
        },
    );
    release_tx.send(()).unwrap();

    assert!(
        stage_was_safe,
        "child staging was materialized inside an ancestor output's cleanup scope"
    );
    parent_result.unwrap();
    child_writer.join().unwrap().unwrap();
    assert_eq!(
        std::fs::read_to_string(parent_target.join("parent.txt")).unwrap(),
        "parent"
    );
    assert_eq!(
        std::fs::read_to_string(parent_target.join("child/child.txt")).unwrap(),
        "child"
    );
}

#[cfg(unix)]
#[test]
fn directory_output_rejects_a_scope_containing_a_live_commit_lock() {
    let commit = acquire_output_commit_lock("directory lock collision test").unwrap();
    let scope = commit.lock_paths()[0]
        .parent()
        .expect("global Unix lock has a parent")
        .to_path_buf();

    let error = directory_output::validate_directory_output_commit_scope(
        std::slice::from_ref(&scope),
        commit.lock_paths(),
        "documentation",
    )
    .unwrap_err();

    assert_eq!(error.code, "WAKE_OUTPUT_COLLISION");
}

#[test]
fn output_commit_lock_blocks_directory_and_exact_publishers_in_a_separate_process() {
    const READY_ENV: &str = "WAKE_TEST_OUTPUT_LOCK_READY";
    const RELEASE_ENV: &str = "WAKE_TEST_OUTPUT_LOCK_RELEASE";

    let fixture = Fixture::new("directory-output-process-lock");
    let target = fixture.0.join("docs-dist");
    let staging = fixture.0.join("stage");
    let exact = fixture.0.join("bundle.js");
    let ready = fixture.0.join("lock-ready");
    let release = fixture.0.join("lock-release");
    std::fs::create_dir_all(&target).unwrap();
    std::fs::create_dir_all(&staging).unwrap();
    std::fs::write(target.join("index.html"), "old").unwrap();
    std::fs::write(staging.join("index.html"), "new").unwrap();

    let mut child = Command::new(std::env::current_exe().unwrap())
        .args([
            "--ignored",
            "--exact",
            "tests::directory_output_lock_process_helper",
        ])
        .env(READY_ENV, &ready)
        .env(RELEASE_ENV, &release)
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let deadline = Instant::now() + Duration::from_secs(10);
    while !ready.is_file() && Instant::now() < deadline {
        if let Some(status) = child.try_wait().unwrap() {
            panic!("output lock helper exited before acquiring its lock: {status}");
        }
        thread::sleep(Duration::from_millis(10));
    }
    if !ready.is_file() {
        let _ = child.kill();
        let _ = child.wait();
        panic!("output lock helper did not acquire its lock");
    }

    let (directory_completed_tx, directory_completed_rx) = mpsc::channel();
    let directory_writer = thread::spawn(move || {
        let result = commit_output_tree(&staging, &target);
        directory_completed_tx.send(()).unwrap();
        result
    });
    let (exact_completed_tx, exact_completed_rx) = mpsc::channel();
    let exact_writer = thread::spawn(move || {
        let result = publish_exact_outputs(&[ExactOutput::write(&exact, b"exact")], &[]);
        exact_completed_tx.send(()).unwrap();
        result
    });
    let directory_blocked = matches!(
        directory_completed_rx.recv_timeout(Duration::from_millis(200)),
        Err(mpsc::RecvTimeoutError::Timeout)
    );
    let exact_blocked = matches!(
        exact_completed_rx.recv_timeout(Duration::from_millis(200)),
        Err(mpsc::RecvTimeoutError::Timeout)
    );
    std::fs::write(&release, "release").unwrap();
    let helper_status = child.wait().unwrap();
    let directory_result = directory_writer.join().unwrap();
    let exact_result = exact_writer.join().unwrap();

    assert!(helper_status.success(), "output lock helper failed");
    assert!(
        directory_blocked,
        "a directory publisher bypassed the separate process commit lock"
    );
    assert!(
        exact_blocked,
        "an exact publisher bypassed the separate process commit lock"
    );
    directory_result.unwrap();
    exact_result.unwrap();
    assert_eq!(
        std::fs::read_to_string(fixture.0.join("docs-dist/index.html")).unwrap(),
        "new"
    );
    assert_eq!(
        std::fs::read_to_string(fixture.0.join("bundle.js")).unwrap(),
        "exact"
    );
}

#[test]
fn output_commit_lock_recovers_after_a_holder_process_exits() {
    const READY_ENV: &str = "WAKE_TEST_OUTPUT_LOCK_READY";
    const RELEASE_ENV: &str = "WAKE_TEST_OUTPUT_LOCK_RELEASE";
    const ABANDON_ENV: &str = "WAKE_TEST_OUTPUT_LOCK_ABANDON";

    let fixture = Fixture::new("output-process-lock-abandonment");
    let ready = fixture.0.join("lock-ready");
    let release = fixture.0.join("unused-release");
    let output = fixture.0.join("bundle.js");
    let mut child = Command::new(std::env::current_exe().unwrap())
        .args([
            "--ignored",
            "--exact",
            "tests::directory_output_lock_process_helper",
        ])
        .env(READY_ENV, &ready)
        .env(RELEASE_ENV, &release)
        .env(ABANDON_ENV, "1")
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let deadline = Instant::now() + Duration::from_secs(10);
    while !ready.is_file() && Instant::now() < deadline {
        if let Some(status) = child.try_wait().unwrap() {
            assert!(
                !status.success(),
                "abandonment helper unexpectedly succeeded"
            );
            break;
        }
        thread::sleep(Duration::from_millis(10));
    }
    assert!(
        ready.is_file(),
        "abandonment helper never acquired the lock"
    );
    let status = child.wait().unwrap();
    assert!(
        !status.success(),
        "abandonment helper unexpectedly succeeded"
    );

    publish_exact_outputs(&[ExactOutput::write(&output, b"recovered")], &[]).unwrap();
    assert_eq!(std::fs::read_to_string(output).unwrap(), "recovered");
}

#[test]
#[ignore = "invoked as a child process by the output commit lock regression"]
fn directory_output_lock_process_helper() {
    const READY_ENV: &str = "WAKE_TEST_OUTPUT_LOCK_READY";
    const RELEASE_ENV: &str = "WAKE_TEST_OUTPUT_LOCK_RELEASE";
    const ABANDON_ENV: &str = "WAKE_TEST_OUTPUT_LOCK_ABANDON";
    if std::env::var_os(READY_ENV).is_none() {
        return;
    }
    let ready = PathBuf::from(std::env::var_os(READY_ENV).expect("missing ready path"));
    let release = PathBuf::from(std::env::var_os(RELEASE_ENV).expect("missing release path"));
    let _lock = acquire_output_commit_lock("test helper").unwrap();
    std::fs::write(ready, "ready").unwrap();
    if std::env::var_os(ABANDON_ENV).is_some() {
        std::process::exit(86);
    }
    let deadline = Instant::now() + Duration::from_secs(30);
    while !release.is_file() && Instant::now() < deadline {
        thread::sleep(Duration::from_millis(10));
    }
    assert!(
        release.is_file(),
        "parent did not release output lock helper"
    );
}

#[cfg(windows)]
#[test]
fn docs_output_commit_rolls_back_after_a_locked_stale_file() {
    use std::os::windows::fs::OpenOptionsExt;

    let fixture = Fixture::new("docs-commit-rollback");
    let staging = fixture.0.join("stage");
    let target = fixture.0.join("docs-dist");
    std::fs::create_dir_all(&staging).unwrap();
    std::fs::create_dir_all(&target).unwrap();
    std::fs::write(staging.join("a.txt"), "new-a").unwrap();
    std::fs::write(target.join("a.txt"), "old-a").unwrap();
    std::fs::write(target.join("z-stale.txt"), "old-z").unwrap();
    let _locked = std::fs::OpenOptions::new()
        .read(true)
        .share_mode(0x0000_0001)
        .open(target.join("z-stale.txt"))
        .unwrap();

    let error = commit_output_tree(&staging, &target).unwrap_err();
    assert_eq!(error.code, "WAKE_IO");
    assert_eq!(
        std::fs::read_to_string(target.join("a.txt")).unwrap(),
        "old-a"
    );
    assert_eq!(
        std::fs::read_to_string(target.join("z-stale.txt")).unwrap(),
        "old-z"
    );
}

#[test]
fn build_bundle_and_context_share_the_application_layer() {
    let fixture = Fixture::new("build");
    let options = BuildOptions {
        project: fixture.project(),
        outdir: Some(PathBuf::from("dist-node")),
        ..BuildOptions::default()
    };
    let result = build(options.clone(), &CancellationToken::default()).unwrap();
    assert!(result.success);
    assert!(
        result
            .files
            .iter()
            .any(|file| file.kind == OutputFileKind::Html)
    );

    let bundled = bundle(
        BundleOptions {
            project: fixture.project(),
            entry: Some(PathBuf::from("src/index.js")),
            ..BundleOptions::default()
        },
        &CancellationToken::default(),
    )
    .unwrap();
    assert!(!bundled.code.is_empty());
    assert!(bundled.output_file.is_none());

    let context = BuildContext::create(options).unwrap();
    let first = context.clone();
    let second = context.clone();
    let first = thread::spawn(move || first.rebuild(Vec::new(), CancellationToken::default()));
    let second = thread::spawn(move || second.rebuild(Vec::new(), CancellationToken::default()));
    assert!(first.join().unwrap().unwrap().success);
    assert!(second.join().unwrap().unwrap().success);

    let cancelled = CancellationToken::default();
    cancelled.cancel();
    assert_eq!(
        context.rebuild(Vec::new(), cancelled).unwrap_err().code,
        "WAKE_CANCELLED"
    );
    let first_close = context.clone();
    let second_close = context.clone();
    let first_close = thread::spawn(move || first_close.close());
    let second_close = thread::spawn(move || second_close.close());
    first_close.join().unwrap();
    second_close.join().unwrap();
    context.close();
    assert_eq!(
        context
            .rebuild(Vec::new(), CancellationToken::default())
            .unwrap_err()
            .code,
        "WAKE_INTERNAL"
    );
}

#[test]
fn build_errors_include_numbered_source_location_data() {
    let fixture = Fixture::new("diagnostic-location");
    fixture.write(
        "src/index.js",
        "const first = 1;\nconst second = 2;\nconst broken = ;\n",
    );
    let error = build(
        BuildOptions {
            project: fixture.project(),
            ..BuildOptions::default()
        },
        &CancellationToken::default(),
    )
    .unwrap_err();
    let diagnostic = error
        .diagnostics
        .iter()
        .find(|diagnostic| diagnostic.severity == "error")
        .expect("parse diagnostic");
    let location = diagnostic.location.as_ref().expect("source location");
    assert_eq!(location.line, 3);
    assert_eq!(location.line_text, "const broken = ;");
    assert!(location.column > 1);
}

#[test]
fn atomic_write_concurrently_replaces_with_one_complete_payload() {
    let fixture = Fixture::new("atomic-write");
    let target = fixture.0.join("artifacts/extension.js");
    let barrier = Arc::new(std::sync::Barrier::new(3));
    let first_barrier = barrier.clone();
    let first_target = target.clone();
    let first = thread::spawn(move || {
        first_barrier.wait();
        atomic_write(&first_target, &vec![b'A'; 128 * 1024])
    });
    let second_barrier = barrier.clone();
    let second_target = target.clone();
    let second = thread::spawn(move || {
        second_barrier.wait();
        atomic_write(&second_target, &vec![b'B'; 128 * 1024])
    });
    barrier.wait();
    first.join().unwrap().unwrap();
    second.join().unwrap().unwrap();

    let contents = std::fs::read(&target).unwrap();
    assert!(contents == vec![b'A'; 128 * 1024] || contents == vec![b'B'; 128 * 1024]);
    assert_eq!(
        std::fs::read_dir(target.parent().unwrap())
            .unwrap()
            .filter_map(Result::ok)
            .filter(|entry| entry
                .file_name()
                .to_string_lossy()
                .starts_with(".wake-bundle-"))
            .count(),
        0
    );
}

#[test]
fn programmatic_defines_override_config_in_build_and_bundle() {
    let fixture = Fixture::new("programmatic-define");
    fixture.write(wake_config::CONFIG_FILE, "[html]\nentry = \"src/index.js\"\n[define]\n__VALUE__ = '\"CONFIG\"'\n__OTHER__ = '\"KEEP\"'\n");
    fixture.write(
        "src/index.js",
        "globalThis.values = [__VALUE__, __OTHER__];",
    );
    let define = std::collections::BTreeMap::from([("__VALUE__".into(), "\"API\"".into())]);
    let result = build(
        BuildOptions {
            project: fixture.project(),
            entry: Some("src/index.js".into()),
            define: define.clone(),
            write: false,
            ..BuildOptions::default()
        },
        &CancellationToken::default(),
    )
    .unwrap();
    let code = result.code.unwrap();
    assert!(
        code.contains("API") && code.contains("KEEP") && !code.contains("CONFIG"),
        "{code}"
    );
    let result = bundle(
        BundleOptions {
            project: fixture.project(),
            entry: Some("src/index.js".into()),
            define,
            ..BundleOptions::default()
        },
        &CancellationToken::default(),
    )
    .unwrap();
    assert!(
        result.code.contains("API")
            && result.code.contains("KEEP")
            && !result.code.contains("CONFIG"),
        "{}",
        result.code
    );
    let error = build(
        BuildOptions {
            project: fixture.project(),
            define: std::collections::BTreeMap::from([("import.meta.hot".into(), "true".into())]),
            write: false,
            ..BuildOptions::default()
        },
        &CancellationToken::default(),
    )
    .unwrap_err();
    assert_eq!(error.code, "WAKE_CONFIG");
}

#[test]
fn application_public_assets_publish_and_rollback_with_generation() {
    let fixture = Fixture::new("application-public-assets");
    fixture.write("public/monaco-workers/0.js", "self.onmessage = () => {};\n");
    fixture.write("public/robots.txt", "User-agent: *\n");
    let options = BuildOptions {
        project: fixture.project(),
        outdir: Some(fixture.0.join("dist")),
        ..BuildOptions::default()
    };
    let result = build(options.clone(), &CancellationToken::default()).unwrap();
    assert_eq!(
        std::fs::read_to_string(fixture.0.join("dist/robots.txt")).unwrap(),
        "User-agent: *\n"
    );
    assert!(result.files.iter().any(|file| file.path
        == if cfg!(feature = "experimental-isolated-chunks") {
            "monaco-workers/0.js"
        } else {
            "assets/public/monaco-workers/0.js"
        }
        && file.kind == OutputFileKind::Asset));
    std::fs::remove_file(fixture.0.join("public/robots.txt")).unwrap();
    build(options.clone(), &CancellationToken::default()).unwrap();
    assert!(!fixture.0.join("dist/robots.txt").exists());
    let previous = std::fs::read(fixture.0.join("dist/index.html")).unwrap();
    let entry = result
        .files
        .iter()
        .find(|file| file.kind == OutputFileKind::Chunk)
        .unwrap();
    fixture.write(&format!("public/{}", entry.path), "collision");
    assert!(build(options, &CancellationToken::default()).is_err());
    assert_eq!(
        std::fs::read(fixture.0.join("dist/index.html")).unwrap(),
        previous
    );
}

#[test]
fn cancellation_request_closes_admission_inside_commit() {
    let token = CancellationToken::default();
    token
        .commit(|| {
            token.request_cancel();
            assert!(token.is_cancelled());
            assert!(token.commit(|| Ok(())).is_err());
            Ok(())
        })
        .unwrap();
    token.cancel();
}

#[test]
fn context_accepts_worker_submission_without_waiting_for_a_worker() {
    let fixture = Fixture::new("submit");
    let context = BuildContext::create(BuildOptions {
        project: fixture.project(),
        ..BuildOptions::default()
    })
    .unwrap();
    let client = context.clone();
    let pool = wake_dataflow_engine::global_executor();
    let edge = pool
        .start(move || {
            client.submit_rebuild(
                WatchInvalidation::Rescan,
                CancellationToken::default(),
                None,
            )
        })
        .finish()
        .unwrap();
    assert!(edge.then(pool, |result| result.unwrap().success).finish());
    context.close();
    assert!(
        context
            .submit_rebuild(
                WatchInvalidation::Rescan,
                CancellationToken::default(),
                None
            )
            .is_err()
    );
}
