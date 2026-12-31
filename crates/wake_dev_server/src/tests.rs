use super::*;
use futures_util::{FutureExt as _, SinkExt as _};
use std::future::Future as _;
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::Barrier;
use std::sync::atomic::AtomicUsize;
use std::task::{Context, Poll};

use wake_bundler::{BuildOutput, ChunkKind, OutputChunk};
use wake_common::MemoryFileSystem;

static NETWORK_TEST_LOCK: Mutex<()> = Mutex::new(());

struct AdvancingSourceFileSystem {
    base: MemoryFileSystem,
    source_path: PathBuf,
    first_source: String,
    later_source: String,
    source_reads: AtomicUsize,
}

impl AdvancingSourceFileSystem {
    fn new(source_path: PathBuf, first_source: &str, later_source: &str) -> Self {
        let base = MemoryFileSystem::new();
        base.insert(&source_path, first_source.as_bytes().to_vec());
        Self {
            base,
            source_path: wake_common::fs::normalize(&source_path),
            first_source: first_source.to_owned(),
            later_source: later_source.to_owned(),
            source_reads: AtomicUsize::new(0),
        }
    }

    fn source_read_count(&self) -> usize {
        self.source_reads.load(Ordering::SeqCst)
    }

    fn is_source(&self, path: &Path) -> bool {
        wake_common::fs::normalize(path) == self.source_path
    }
}

impl FileSystem for AdvancingSourceFileSystem {
    fn canonicalize(&self, path: &Path) -> std::io::Result<PathBuf> {
        self.base.canonicalize(path)
    }

    fn read_to_string(&self, path: &Path) -> std::io::Result<String> {
        if !self.is_source(path) {
            return self.base.read_to_string(path);
        }
        let read = self.source_reads.fetch_add(1, Ordering::SeqCst);
        Ok(if read == 0 {
            self.first_source.clone()
        } else {
            self.later_source.clone()
        })
    }

    fn read(&self, path: &Path) -> std::io::Result<Vec<u8>> {
        self.base.read(path)
    }

    fn exists(&self, path: &Path) -> bool {
        self.base.exists(path)
    }

    fn is_file(&self, path: &Path) -> bool {
        self.base.is_file(path)
    }

    fn is_dir(&self, path: &Path) -> bool {
        self.base.is_dir(path)
    }

    fn read_dir(&self, path: &Path) -> std::io::Result<Vec<PathBuf>> {
        self.base.read_dir(path)
    }
}

fn lock_network_test() -> std::sync::MutexGuard<'static, ()> {
    NETWORK_TEST_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

#[test]
#[allow(clippy::result_large_err)]
fn refresh_candidate_completion_is_move_only_and_exactly_once() {
    let outcomes = Arc::new(Mutex::new(Vec::new()));
    let captured = Arc::clone(&outcomes);
    let candidate = DevMountCandidate::new(
        Vec::new(),
        || Err(Diagnostic::error("unused")),
        move |outcome| captured.lock().unwrap().push(outcome),
    );
    candidate.finish(RefreshOutcome::Committed);
    assert_eq!(*outcomes.lock().unwrap(), vec![RefreshOutcome::Committed]);

    let captured = Arc::clone(&outcomes);
    let candidate = DevMountCandidate::new(
        Vec::new(),
        || Err(Diagnostic::error("unused")),
        move |outcome| captured.lock().unwrap().push(outcome),
    );
    drop(candidate);
    assert_eq!(
        *outcomes.lock().unwrap(),
        vec![RefreshOutcome::Committed, RefreshOutcome::Aborted]
    );
}

#[test]
#[allow(clippy::result_large_err)]
fn pending_candidate_expands_compile_coverage_only_when_needed() {
    let controls = WatchInterest::exact_file("wake.config.toml");
    let archive = WatchInterest::exact_file("dep.zip");
    let reads = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let count = Arc::clone(&reads);
    let package = archive.clone();
    let candidate = DevMountCandidate::new(vec![controls.clone()], || unreachable!(), |_| {})
        .with_materialization_watches(move || {
            count.fetch_add(1, Ordering::SeqCst);
            vec![package]
        });
    let mut registered = vec![controls.clone()];
    assert!(!extend_watch_interests(
        &mut registered,
        &candidate.pending_interests
    ));
    assert_eq!(reads.load(Ordering::SeqCst), 0);
    assert!(extend_watch_interests(
        &mut registered,
        candidate.watch_interests()
    ));
    assert!(registered.contains(&controls) && registered.contains(&archive));
    assert!(!extend_watch_interests(
        &mut registered,
        candidate.watch_interests()
    ));
    assert_eq!(reads.load(Ordering::SeqCst), 1);
}

#[test]
#[allow(clippy::result_large_err)]
fn materialization_failure_completes_as_retryable_once() {
    let outcomes = Arc::new(Mutex::new(Vec::new()));
    let captured = Arc::clone(&outcomes);
    let mut candidate = DevMountCandidate::new(
        vec![WatchInterest::tree("candidate-source")],
        || Err(Diagnostic::error("materialization failed")),
        move |outcome| captured.lock().unwrap().push(outcome),
    );

    assert_eq!(candidate.watch_interests().len(), 1);
    assert!(candidate.materialize().is_err());
    drop(candidate);
    assert_eq!(
        *outcomes.lock().unwrap(),
        vec![RefreshOutcome::RetryableFailure]
    );
}

#[allow(clippy::result_large_err)]
fn candidate_recording(outcomes: &Arc<Mutex<Vec<RefreshOutcome>>>) -> DevMountCandidate {
    let outcomes = Arc::clone(outcomes);
    DevMountCandidate::new(
        Vec::new(),
        || -> Result<DevMountMaterialization, Diagnostic> {
            panic!("publication-fence tests do not materialize the candidate")
        },
        move |outcome| outcomes.lock().unwrap().push(outcome),
    )
}

#[test]
fn backend_revocation_rejects_blocked_publication_and_successor_can_publish() {
    let failed_generation = Arc::new(AtomicU64::new(0));
    let stop = Arc::new(StopSignal::new());
    let lease = WatchBackendLease::new(1, Arc::clone(&failed_generation), Arc::clone(&stop));
    let published = Arc::new(AtomicUsize::new(1));
    let outcomes = Arc::new(Mutex::new(Vec::new()));
    let (ready_tx, ready_rx) = mpsc::channel();
    let (release_tx, release_rx) = mpsc::channel();
    let worker_lease = lease.clone();
    let worker_published = Arc::clone(&published);
    let worker_outcomes = Arc::clone(&outcomes);
    let worker = std::thread::spawn(move || {
        let candidate = candidate_recording(&worker_outcomes);
        ready_tx.send(()).unwrap();
        release_rx.recv().unwrap();
        commit_watch_backend_publication(
            &worker_lease,
            Some(candidate),
            RefreshOutcome::Committed,
            || worker_published.store(2, Ordering::Release),
        )
    });

    ready_rx.recv_timeout(Duration::from_secs(1)).unwrap();
    lease.revoke();
    release_tx.send(()).unwrap();
    assert_eq!(
        worker.join().unwrap(),
        Err(WatchCommitRejected::BackendLost)
    );
    assert_eq!(published.load(Ordering::Acquire), 1);
    assert_eq!(
        *outcomes.lock().unwrap(),
        vec![RefreshOutcome::RetryableFailure]
    );

    let successor = WatchBackendLease::new(2, failed_generation, stop);
    commit_watch_backend_publication(
        &successor,
        Some(candidate_recording(&outcomes)),
        RefreshOutcome::Committed,
        || published.store(3, Ordering::Release),
    )
    .unwrap();
    assert_eq!(published.load(Ordering::Acquire), 3);
    assert_eq!(
        *outcomes.lock().unwrap(),
        vec![RefreshOutcome::RetryableFailure, RefreshOutcome::Committed]
    );
    assert!(!is_current_watch_generation(&successor, 1));
    assert!(is_current_watch_generation(&successor, 2));
}

#[test]
fn revocation_is_visible_before_waiting_for_linearized_commit() {
    let lease = WatchBackendLease::new(1, Arc::new(AtomicU64::new(0)), Arc::new(StopSignal::new()));
    let (commit_entered_tx, commit_entered_rx) = mpsc::channel();
    let (release_commit_tx, release_commit_rx) = mpsc::channel();
    let commit_lease = lease.clone();
    let commit = std::thread::spawn(move || {
        commit_lease.commit(|| {
            commit_entered_tx.send(()).unwrap();
            release_commit_rx.recv().unwrap();
        })
    });
    commit_entered_rx
        .recv_timeout(Duration::from_secs(1))
        .unwrap();

    let (revoked_tx, revoked_rx) = mpsc::channel();
    let revoke_lease = lease.clone();
    let revoke = std::thread::spawn(move || {
        revoke_lease.revoke();
        revoked_tx.send(()).unwrap();
    });
    let deadline = Instant::now() + Duration::from_secs(1);
    while !lease.is_revoked() && Instant::now() < deadline {
        std::thread::yield_now();
    }
    assert!(lease.is_revoked(), "revocation watermark was not published");
    assert!(matches!(
        revoked_rx.try_recv(),
        Err(mpsc::TryRecvError::Empty)
    ));

    release_commit_tx.send(()).unwrap();
    assert_eq!(commit.join().unwrap(), Ok(()));
    revoked_rx.recv_timeout(Duration::from_secs(1)).unwrap();
    revoke.join().unwrap();
}

#[test]
fn shutdown_rejects_publication_and_aborts_candidate() {
    let stop = Arc::new(StopSignal::new());
    let lease = WatchBackendLease::new(1, Arc::new(AtomicU64::new(0)), Arc::clone(&stop));
    let published = AtomicUsize::new(1);
    let outcomes = Arc::new(Mutex::new(Vec::new()));
    stop.request();

    assert_eq!(
        commit_watch_backend_publication(
            &lease,
            Some(candidate_recording(&outcomes)),
            RefreshOutcome::Committed,
            || published.store(2, Ordering::Release),
        ),
        Err(WatchCommitRejected::Stopped)
    );
    assert_eq!(published.load(Ordering::Acquire), 1);
    assert_eq!(*outcomes.lock().unwrap(), vec![RefreshOutcome::Aborted]);
}

#[test]
fn atomic_save_keeps_the_full_watch_window_after_notification_routing() {
    use notify::event::{ModifyKind, RenameMode};
    let lease = WatchBackendLease::new(3, Arc::new(AtomicU64::new(0)), Arc::new(StopSignal::new()));
    let (tx, rx) = mpsc::channel();
    let rename = notify::EventKind::Modify(ModifyKind::Name(RenameMode::To));
    let event = notify::Event::new(rename).add_path("app.tsx".into());
    forward_dev_watch_notification(&tx, &lease, Ok(event));
    let WatchBackendNotification::Paths { events, .. } = rx.try_recv().unwrap() else {
        panic!("expected a path notification")
    };
    assert_eq!(events, vec![(PathBuf::from("app.tsx"), true)]);
    assert_eq!(watch_quiet(&events, false), WATCH_SETTLE_QUIET);
}

#[test]
fn rescan_notification_revokes_lease_before_it_is_enqueued() {
    let lease = WatchBackendLease::new(7, Arc::new(AtomicU64::new(0)), Arc::new(StopSignal::new()));
    let (tx, rx) = mpsc::channel();
    let event = notify::Event::new(notify::EventKind::Other).set_flag(notify::event::Flag::Rescan);

    forward_dev_watch_notification(&tx, &lease, Ok(event));

    assert!(lease.is_revoked());
    assert!(matches!(
        rx.recv_timeout(Duration::from_secs(1)).unwrap(),
        WatchBackendNotification::Rescan { generation: 7 }
    ));
}

#[test]
fn backend_error_is_retained_by_failed_generation_and_stale_for_successor() {
    let failed_generation = Arc::new(AtomicU64::new(0));
    let stop = Arc::new(StopSignal::new());
    let failed = WatchBackendLease::new(3, Arc::clone(&failed_generation), Arc::clone(&stop));
    let (tx, rx) = mpsc::channel();

    forward_dev_watch_notification(&tx, &failed, Err(notify::Error::generic("lost")));

    assert!(failed.is_revoked());
    assert!(
        failed
            .take_error()
            .expect("backend error retained outside the queue")
            .contains("lost")
    );
    assert!(matches!(
        rx.recv_timeout(Duration::from_secs(1)).unwrap(),
        WatchBackendNotification::Error {
            generation: 3,
            message
        } if message.contains("lost")
    ));
    let successor = WatchBackendLease::new(4, failed_generation, stop);
    assert!(!is_current_watch_generation(&successor, 3));
    assert!(is_current_watch_generation(&successor, 4));
    assert!(!successor.is_revoked());
}

#[test]
fn typed_watch_interests_route_controls_public_assets_and_loader_inputs() {
    let root = PathBuf::from("project");
    let source = WatchInterest::tree(root.join("src"));
    for extension in ["mjs", "cjs", "mp4", "webm", "mp3", "wav", "ogg"] {
        assert!(source.matches(&root.join("src").join(format!("input.{extension}"))));
    }
    assert!(!source.matches(&root.join("src/readme.txt")));
    assert!(!WatchInterest::tree(&root).matches(&root.join(".wake/entry.tsx")));

    let public = WatchInterest::all_files_tree(root.join("public"));
    assert!(public.matches(&root.join("public/CNAME")));
    assert!(public.matches(&root.join("public/robots.txt")));

    let browsers = WatchInterest::exact_file(root.join(".browserslistrc"));
    assert!(browsers.matches(&root.join(".browserslistrc")));
    assert!(!browsers.matches(&root.join("nested/.browserslistrc")));
}

#[test]
fn project_resource_watch_covers_workers_missing_files_and_binary_assets() {
    let root = PathBuf::from("project");
    let interest = WatchInterest::project_resources(&root);
    for input in [
        "scripts/monaco-workers/editor.js",
        "assets/new-file.data",
        "src/image.svg",
    ] {
        assert!(interest.matches(&root.join(input)), "{input}");
    }
    for generated in [
        ".wake/entry.js",
        ".tmp/run/data",
        ".yarn/cache/file",
        "node_modules/pkg/index.js",
        "target/debug/a",
        "dist/bundle.js",
        "docs-dist/index.html",
        ".git/index",
        ".wake-output-stage-test/bundle.js",
        "packages/ui/node_modules/pkg/index.js",
        "docs/workspace/.wake/entry.js",
    ] {
        assert!(!interest.matches(&root.join(generated)), "{generated}");
    }
}

#[cfg(windows)]
#[test]
fn reported_watch_paths_coalesce_windows_verbatim_aliases() {
    let root = tempfile::tempdir().unwrap();
    let source = root.path().join("source.js");
    std::fs::write(&source, "export default 1").unwrap();
    let canonical = std::fs::canonicalize(&source).unwrap();
    let normalized = wake_common::fs::normalize(&canonical);
    let verbatim = PathBuf::from(format!(r"\\?\{}", normalized.display()));
    let uppercase = PathBuf::from(normalized.to_string_lossy().to_uppercase());

    let batch = WatchBatch::new(vec![
        (verbatim, false),
        (uppercase, false),
        (normalized.clone(), false),
    ]);
    let paths: Vec<_> = batch.changes.keys().cloned().collect();
    assert_eq!(batch.reported_paths(&paths), vec![normalized]);
}

#[test]
fn watch_invalidations_use_physical_identity_and_preserve_missing_suffixes() {
    let root = tempfile::tempdir().unwrap();
    let source = root.path().join("src/index.js");
    std::fs::create_dir_all(source.parent().unwrap()).unwrap();
    std::fs::write(&source, "export default 1").unwrap();
    let missing = root.path().join("src/missing/dependency.js");

    let WatchInvalidation::Paths(paths) =
        WatchInvalidation::Paths(vec![source.clone(), missing.clone()]).normalized()
    else {
        unreachable!();
    };
    assert_eq!(paths[0], normalize_watch_path(&source));
    assert_eq!(paths[1], normalize_watch_path(&missing));
}

#[test]
fn structural_events_match_descendants_and_missing_interest_ancestors() {
    let root = tempfile::tempdir().unwrap();
    let nested = root.path().join("missing/a/b");
    let tree = WatchInterest::tree(&nested).resolve_against(root.path());
    let exact =
        WatchInterest::exact_file(nested.join("wake.config.toml")).resolve_against(root.path());

    assert!(tree.matches_event(&root.path().join("missing"), true));
    assert!(exact.matches_event(&root.path().join("missing"), true));
    assert!(
        WatchInterest::tree(root.path().join("src"))
            .matches_event(&root.path().join("src/new-directory"), true)
    );
    assert_eq!(
        tree.registrations(),
        vec![(
            normalize_watch_path(root.path()),
            RecursiveMode::NonRecursive,
        )]
    );
}

#[test]
fn exact_file_registration_stays_on_parent_across_replacements() {
    let root = tempfile::tempdir().unwrap();
    let control = root.path().join("wake.config.toml");
    std::fs::write(&control, "first").unwrap();
    let parent = normalize_watch_path(root.path());
    let interest = WatchInterest::exact_file(&control).resolve_against(root.path());
    let expected = vec![(parent, RecursiveMode::NonRecursive)];

    assert_eq!(interest.registrations(), expected);
    for contents in ["second", "third"] {
        std::fs::remove_file(&control).unwrap();
        std::fs::write(&control, contents).unwrap();
        assert_eq!(interest.registrations(), expected);
    }
}

#[test]
fn watch_batch_structural_match_resolves_the_event_only_once() {
    let root = tempfile::tempdir().unwrap();
    let parent = root.path().join("pending");
    let control =
        WatchInterest::exact_file(parent.join("wake.config.toml")).resolve_against(root.path());
    let before = WATCH_PATH_RESOLUTIONS.get();
    assert!(control.matches_event(&parent, true));
    assert_eq!(WATCH_PATH_RESOLUTIONS.get() - before, 1);
}

#[test]
fn watch_batch_repeated_paths_share_one_resolution_and_keep_structural_changes() {
    let root = tempfile::tempdir().unwrap();
    let source = normalize_watch_path(root.path()).join("missing.js");
    let before = WATCH_PATH_RESOLUTIONS.get();
    let batch = WatchBatch::new(vec![
        (source.clone(), false),
        (source.clone(), true),
        (source.clone(), false),
    ]);
    assert_eq!(batch.changes, BTreeMap::from([(source.clone(), true)]));
    assert_eq!(
        batch.reported_paths(std::slice::from_ref(&source)),
        vec![source]
    );
    assert_eq!(WATCH_PATH_RESOLUTIONS.get() - before, 1);
}

#[test]
fn watch_batch_observes_new_symlinks_and_keeps_both_invalidation_identities() {
    let fixture = tempfile::tempdir().unwrap();
    let root = normalize_watch_path(fixture.path());
    let link = root.join("link");
    let target = root.join("target");
    let declared = link.join("missing.js");
    let resolved = target.join("missing.js");
    let before = WatchBatch::new(vec![(declared.clone(), false)]);
    std::fs::create_dir(&target).unwrap();
    #[cfg(unix)]
    std::os::unix::fs::symlink(&target, &link).unwrap();
    #[cfg(windows)]
    if let Err(error) = std::os::windows::fs::symlink_dir(&target, &link) {
        // Windows CI can lack SeCreateSymbolicLinkPrivilege.
        if error.raw_os_error() == Some(1314) {
            return;
        }
        panic!("cannot create directory symlink: {error}");
    }
    let after = WatchBatch::new(vec![(declared.clone(), true), (resolved.clone(), false)]);
    assert_eq!(before.physical(&declared), declared);
    assert_eq!(after.physical(&declared), resolved);
    assert_eq!(
        after.changes,
        BTreeMap::from([(declared.clone(), true), (resolved.clone(), true)])
    );
    assert_eq!(
        after.reported_paths(&[declared, resolved.clone()]),
        vec![resolved]
    );
}

#[test]
fn watch_batch_eager_save_does_not_resolve_the_source_per_dependency() {
    let _guard = lock_network_test();
    let root = tempfile::tempdir().unwrap();
    let project = root.path().join("project");
    let cache = root.path().join("cache");
    std::fs::create_dir(&project).unwrap();
    std::fs::create_dir(&cache).unwrap();
    let source = project.join("index.js");
    std::fs::write(&source, "export default 1").unwrap();
    let expected = normalize_watch_path(&source);
    let interests = (0..64)
        .flat_map(|id| {
            [
                WatchInterest::exact_file(cache.join(format!("package-{id}.zip"))),
                WatchInterest::all_files_tree(cache.join(format!("dependency-{id}"))),
            ]
        })
        .collect();
    let (tx, rx) = mpsc::channel();
    let reservation = TcpListener::bind(("127.0.0.1", 0)).unwrap();
    let port = reservation.local_addr().unwrap().port();
    drop(reservation);
    let server = start(
        &project,
        port,
        ServeOptions {
            entry: source.clone(),
            quiet: true,
            watch_interests: interests,
            event_handler: Some(Arc::new(move |event| match event {
                ServerEvent::Rebuilt { .. } => WATCH_PATH_RESOLUTIONS.set(0),
                ServerEvent::RebuildStart { changed_paths, .. } if !changed_paths.is_empty() => {
                    let _ = tx.send((changed_paths, WATCH_PATH_RESOLUTIONS.get()));
                }
                _ => {}
            })),
            ..ServeOptions::default()
        },
    )
    .unwrap();
    std::fs::write(&source, "export default 2").unwrap();
    let (paths, resolutions) = rx.recv_timeout(Duration::from_secs(10)).unwrap();
    server.close().unwrap();
    assert_eq!(paths, vec![expected]);
    // Include startup's final registration and coverage checks as well as the
    // save itself. Only two distinct directories exist across 128 interests.
    assert!(
        resolutions <= 16,
        "resolved watch paths {resolutions} times"
    );
}

#[test]
fn watch_targets_resolve_shared_archive_directory_once_per_plan() {
    let root = tempfile::tempdir().unwrap();
    let cache = root.path().join("cache");
    let interests = (0..54)
        .map(|id| WatchInterest::exact_file(cache.join(format!("package-{id}.zip"))))
        .collect::<Vec<_>>();

    for expected in [root.path(), cache.as_path()] {
        std::fs::create_dir_all(expected).unwrap();
        let physical = normalize_watch_path(expected);
        let before = WATCH_PATH_RESOLUTIONS.get();
        assert_eq!(
            watch_targets(&interests),
            BTreeMap::from([(physical, RecursiveMode::NonRecursive)])
        );
        assert_eq!(WATCH_PATH_RESOLUTIONS.get() - before, 1);
    }
}

#[test]
fn recovery_rescan_fences_without_consuming_queued_lazy_load() {
    let (load_tx, load_rx) = mpsc::channel();
    let ticket = MountLoadTicket { index: 7, epoch: 3 };
    load_tx.send(ticket).unwrap();

    assert_eq!(next_mount_load(&load_rx, true), None);
    assert_eq!(next_mount_load(&load_rx, false), Some(ticket));
}

#[test]
fn lazy_ticket_claim_is_exact_and_stale_or_duplicate_epochs_are_noops() {
    let (load_tx, _load_rx) = mpsc::channel();
    let loading = MountLoadingState::new(1, MountLoadPhase::Pending, load_tx);
    let MountReadiness::Enqueue(first) = loading.poll_readiness() else {
        panic!("pending mount must issue its first ticket");
    };
    assert_eq!(first, MountLoadTicket { index: 1, epoch: 1 });
    assert!(loading.claim(first));
    assert!(
        !loading.claim(first),
        "a duplicate ticket cannot claim Building"
    );
    assert!(loading.complete_attempt(first.epoch, MountAttemptCompletion::Retryable));

    let MountReadiness::Enqueue(second) = loading.poll_readiness() else {
        panic!("a recovered mount must issue a new epoch");
    };
    assert_eq!(second, MountLoadTicket { index: 1, epoch: 2 });
    assert!(
        !loading.claim(first),
        "the prior epoch cannot claim a new attempt"
    );
    assert!(!loading.claim(MountLoadTicket { index: 9, ..second }));
    assert!(loading.claim(second));
    assert!(!loading.complete_attempt(
        first.epoch,
        MountAttemptCompletion::Failed("stale failure".to_owned()),
    ));
    assert_eq!(loading.phase(), MountLoadPhase::Building(second.epoch));
    assert!(loading.complete_attempt(
        second.epoch,
        MountAttemptCompletion::Stopped("server stopped".to_owned()),
    ));
    loading.set_idle_phase(MountIdlePhase::Loaded);
    assert_eq!(
        loading.phase(),
        MountLoadPhase::Stopped("server stopped".to_owned()),
        "an unowned transition cannot overwrite the terminal stop"
    );
}

#[test]
fn queued_ticket_survives_recovery_and_building_restarts_at_next_epoch() {
    let (load_tx, _load_rx) = mpsc::channel();
    let loading = MountLoadingState::new(2, MountLoadPhase::Pending, load_tx);
    let MountReadiness::Enqueue(first) = loading.poll_readiness() else {
        panic!("pending mount must queue");
    };

    assert!(!loading.recover_backend_loss());
    assert_eq!(loading.phase(), MountLoadPhase::Queued(first.epoch));
    assert!(!loading.set_idle_phase(MountIdlePhase::Pending));
    assert!(!loading.set_idle_phase(MountIdlePhase::Failed("rescan failed".to_owned())));
    assert_eq!(loading.phase(), MountLoadPhase::Queued(first.epoch));

    assert!(loading.claim(first));
    assert!(!loading.set_idle_phase(MountIdlePhase::Pending));
    assert!(loading.recover_backend_loss());
    assert_eq!(loading.phase(), MountLoadPhase::Pending);
    let MountReadiness::Enqueue(second) = loading.poll_readiness() else {
        panic!("recovered build must queue a replacement ticket");
    };
    assert_eq!(second.epoch, first.epoch + 1);
    assert!(!loading.claim(first));
}

#[test]
fn lazy_epoch_overflow_is_terminal_instead_of_reusing_a_capability() {
    let (load_tx, load_rx) = mpsc::channel();
    let loading = MountLoadingState::new(1, MountLoadPhase::Pending, load_tx);
    loading.state.lock().unwrap().next_epoch = u64::MAX;

    assert!(matches!(
        loading.poll_readiness(),
        MountReadiness::Failed(_)
    ));
    assert!(matches!(loading.phase(), MountLoadPhase::Failed(_)));
    assert!(matches!(load_rx.try_recv(), Err(mpsc::TryRecvError::Empty)));
}

#[test]
fn recovery_rescan_restores_eager_readiness_even_when_session_was_retained() {
    assert!(is_recovering_eager_mount(true, DevLoading::Eager));
    assert!(!is_recovering_eager_mount(false, DevLoading::Eager));
    assert!(!is_recovering_eager_mount(true, DevLoading::Lazy));
}

#[test]
fn successful_normal_rebuild_restores_failed_mount_to_loaded() {
    let (load_tx, _load_rx) = mpsc::channel();
    let (federation_tx, _federation_rx) = broadcast::channel(1);
    let mount = Arc::new(MountedAppState {
        name: Some("workspace".to_owned()),
        base_path: "/workspace/".to_owned(),
        published: Arc::new(RwLock::new(PublishedMountGeneration::default())),
        public_dir: PathBuf::new(),
        federation_tx,
        loading: Arc::new(MountLoadingState::new(
            0,
            MountLoadPhase::Failed("old failure".to_owned()),
            load_tx,
        )),
    });
    let mounts = vec![Arc::clone(&mount)];

    mark_mount_rebuild_succeeded(&mounts, 0, None);

    assert_eq!(mount.loading.phase(), MountLoadPhase::Loaded);
}

#[test]
fn readiness_subscription_observes_publish_between_check_and_await() {
    let (load_tx, _load_rx) = mpsc::channel();
    let loading = MountLoadingState::new(1, MountLoadPhase::Building(1), load_tx);
    let mut changed = loading.subscribe();
    assert_eq!(loading.poll_readiness(), MountReadiness::Wait);
    // Model the worker transition after the authoritative state check but before the handler
    // first polls `changed()`. The pre-read subscription must retain this unseen version.
    assert!(loading.complete_attempt(1, MountAttemptCompletion::Loaded));
    assert!(changed.has_changed().unwrap());

    assert!(
        matches!(changed.changed().now_or_never(), Some(Ok(()))),
        "the pre-read subscription must retain the unseen version"
    );
    changed.borrow_and_update();
    assert_eq!(loading.phase(), MountLoadPhase::Loaded);
}

#[test]
fn thirty_two_waiters_issue_one_ticket_and_share_one_result() {
    let (load_tx, load_rx) = mpsc::channel();
    let loading = Arc::new(MountLoadingState::new(1, MountLoadPhase::Pending, load_tx));
    let stop = Arc::new(StopSignal::new());
    let mut waiters = (0..32)
        .map(|_| Box::pin(ensure_loading_ready(&loading, &stop)))
        .collect::<Vec<_>>();
    let waker = futures_util::task::noop_waker();
    let mut context = Context::from_waker(&waker);
    for waiter in &mut waiters {
        assert!(
            matches!(waiter.as_mut().poll(&mut context), Poll::Pending),
            "every waiter must be parked before the loader completes"
        );
    }

    let ticket = load_rx
        .try_recv()
        .expect("the first waiter must enqueue exactly one ticket");
    assert!(matches!(load_rx.try_recv(), Err(mpsc::TryRecvError::Empty)));
    assert_eq!(loading.phase(), MountLoadPhase::Queued(ticket.epoch));
    assert!(loading.claim(ticket));
    assert_eq!(loading.phase(), MountLoadPhase::Building(ticket.epoch));
    assert!(loading.complete_attempt(ticket.epoch, MountAttemptCompletion::Loaded));

    let results = actix_web::rt::System::new()
        .block_on(async { futures_util::future::join_all(waiters).await });
    assert!(results.into_iter().all(|result| result.is_ok()));
}

#[test]
fn loader_disconnect_is_terminal_and_wakes_readiness() {
    let (load_tx, load_rx) = mpsc::channel();
    drop(load_rx);
    let loading = MountLoadingState::new(1, MountLoadPhase::Pending, load_tx);
    let stop = StopSignal::new();

    let error = actix_web::rt::System::new()
        .block_on(ensure_loading_ready(&loading, &stop))
        .unwrap_err();
    assert!(error.contains("loader stopped"));
    assert!(matches!(loading.phase(), MountLoadPhase::Stopped(_)));
    assert!(!loading.set_idle_phase(MountIdlePhase::Pending));
    assert!(!loading.set_idle_phase(MountIdlePhase::Failed("retry".to_owned())));
    assert!(matches!(loading.phase(), MountLoadPhase::Stopped(_)));
}

#[test]
fn shutdown_wakes_an_async_lazy_waiter() {
    let (load_tx, load_rx) = mpsc::channel();
    let loading = Arc::new(MountLoadingState::new(1, MountLoadPhase::Pending, load_tx));
    let stop = Arc::new(StopSignal::new());
    let waiter_loading = Arc::clone(&loading);
    let waiter_stop = Arc::clone(&stop);
    let (done_tx, done_rx) = mpsc::channel();
    let waiter = std::thread::spawn(move || {
        let result = actix_web::rt::System::new()
            .block_on(ensure_loading_ready(&waiter_loading, &waiter_stop));
        done_tx.send(result).unwrap();
    });
    load_rx.recv_timeout(Duration::from_secs(1)).unwrap();
    stop.request();

    let error = done_rx
        .recv_timeout(Duration::from_secs(1))
        .expect("stop must wake the async waiter")
        .unwrap_err();
    assert!(error.contains("stopping"));
    waiter.join().unwrap();
}

#[test]
fn worker_exit_unblocks_a_queued_lazy_waiter() {
    let (load_tx, load_rx) = mpsc::channel();
    let loading = Arc::new(MountLoadingState::new(1, MountLoadPhase::Pending, load_tx));
    let finalizer = MountWaiterFinalizer {
        loading: vec![Arc::clone(&loading)],
    };
    let stop = Arc::new(StopSignal::new());
    let waiter_stop = Arc::clone(&stop);
    let (done_tx, done_rx) = mpsc::channel();
    let waiter = std::thread::spawn(move || {
        let result =
            actix_web::rt::System::new().block_on(ensure_loading_ready(&loading, &waiter_stop));
        done_tx.send(result).unwrap();
    });
    assert_eq!(
        load_rx.recv_timeout(Duration::from_secs(1)).unwrap(),
        MountLoadTicket { index: 1, epoch: 1 }
    );

    drop(finalizer);
    let error = done_rx
        .recv_timeout(Duration::from_secs(1))
        .expect("worker finalization must wake the async waiter")
        .unwrap_err();
    assert!(error.contains("worker stopped"));
    waiter.join().unwrap();
}

#[derive(Default)]
struct FakeWatcher {
    actual: BTreeMap<PathBuf, RecursiveMode>,
    fail_watch_once: BTreeSet<PathBuf>,
    fail_unwatch_once: BTreeSet<PathBuf>,
    operations: Vec<(bool, PathBuf, RecursiveMode)>,
}

impl Watcher for FakeWatcher {
    fn new<F: notify::EventHandler>(
        _event_handler: F,
        _config: notify::Config,
    ) -> notify::Result<Self> {
        Ok(Self::default())
    }

    fn watch(&mut self, path: &Path, mode: RecursiveMode) -> notify::Result<()> {
        if self.fail_watch_once.remove(path) {
            return Err(notify::Error::generic("injected watch failure"));
        }
        self.actual.insert(path.to_path_buf(), mode);
        self.operations.push((true, path.to_path_buf(), mode));
        Ok(())
    }

    fn unwatch(&mut self, path: &Path) -> notify::Result<()> {
        if self.fail_unwatch_once.remove(path) {
            return Err(notify::Error::generic("injected unwatch failure"));
        }
        let mode = self
            .actual
            .remove(path)
            .ok_or_else(notify::Error::watch_not_found)?;
        self.operations.push((false, path.to_path_buf(), mode));
        Ok(())
    }

    fn kind() -> notify::WatcherKind {
        notify::WatcherKind::NullWatcher
    }
}

#[test]
fn watch_registration_state_is_truthful_across_failure_retry_and_cleanup() {
    let root = tempfile::tempdir().unwrap();
    let first = root.path().join("first");
    let second = root.path().join("second");
    std::fs::create_dir_all(&first).unwrap();
    std::fs::create_dir_all(&second).unwrap();
    let first = normalize_watch_path(&first);
    let second = normalize_watch_path(&second);
    let first_tree = WatchInterest::tree(&first).resolve_against(root.path());
    let second_tree = WatchInterest::tree(&second).resolve_against(root.path());
    let mut watcher = FakeWatcher::default();
    let mut state = WatchRegistrationState::default();

    reconcile_watch_interests(&mut watcher, &mut state, std::slice::from_ref(&first_tree)).unwrap();
    assert_eq!(watcher.actual.get(&first), Some(&RecursiveMode::Recursive));

    // Recursive coverage is stronger than the same backend path requested non-recursively;
    // reconciliation must not create a lossy downgrade window.
    let exact_child =
        WatchInterest::exact_file(first.join("missing.js")).resolve_against(root.path());
    watcher.operations.clear();
    reconcile_watch_interests(&mut watcher, &mut state, std::slice::from_ref(&exact_child))
        .unwrap();
    assert!(
        watcher
            .operations
            .iter()
            .all(|(added, _, mode)| !*added && *mode == RecursiveMode::Recursive)
    );
    assert!(
        watcher
            .actual
            .values()
            .all(|mode| *mode == RecursiveMode::Recursive)
    );
    assert!(state.is_coverage_complete(std::slice::from_ref(&exact_child)));

    watcher.fail_watch_once.insert(second.clone());
    assert!(
        reconcile_watch_interests(
            &mut watcher,
            &mut state,
            &[first_tree.clone(), second_tree.clone()],
        )
        .is_err()
    );
    assert!(!state.is_coverage_complete(&[first_tree.clone(), second_tree.clone()]));
    assert!(!watcher.actual.contains_key(&second));

    let retry = reconcile_watch_interests(
        &mut watcher,
        &mut state,
        &[first_tree.clone(), second_tree.clone()],
    )
    .unwrap();
    assert!(retry.coverage_changed);
    assert!(state.is_coverage_complete(&[first_tree.clone(), second_tree.clone()]));

    watcher.fail_unwatch_once.insert(second.clone());
    let cleanup =
        reconcile_watch_interests(&mut watcher, &mut state, std::slice::from_ref(&first_tree))
            .unwrap();
    assert_eq!(cleanup.cleanup_errors.len(), 1);
    assert!(state.is_coverage_complete(std::slice::from_ref(&first_tree)));
    assert!(!state.is_converged(std::slice::from_ref(&first_tree)));
    reconcile_watch_interests(&mut watcher, &mut state, std::slice::from_ref(&first_tree)).unwrap();
    assert!(!watcher.actual.contains_key(&second));
    assert!(state.is_converged(std::slice::from_ref(&first_tree)));
}

#[test]
fn missing_tree_promotion_adds_recursive_coverage_before_removing_parent() {
    let root = tempfile::tempdir().unwrap();
    let declared = root.path().join("missing");
    let interest = WatchInterest::tree(&declared).resolve_against(root.path());
    let root_identity = normalize_watch_path(root.path());
    let mut watcher = FakeWatcher::default();
    let mut state = WatchRegistrationState::default();
    reconcile_watch_interests(&mut watcher, &mut state, &[interest]).unwrap();
    assert_eq!(
        watcher.actual.get(&root_identity),
        Some(&RecursiveMode::NonRecursive)
    );

    std::fs::create_dir(&declared).unwrap();
    let promoted = WatchInterest::tree(&declared).resolve_against(root.path());
    let promoted_identity = normalize_watch_path(&declared);
    watcher.operations.clear();
    reconcile_watch_interests(&mut watcher, &mut state, &[promoted]).unwrap();

    let removed_parent = watcher
        .operations
        .iter()
        .position(|operation| {
            *operation == (false, root_identity.clone(), RecursiveMode::NonRecursive)
        })
        .expect("parent cleanup");
    assert!(
        watcher.operations[..removed_parent]
            .iter()
            .all(|operation| { operation.0 && operation.2 == RecursiveMode::Recursive })
    );
    assert!(
        watcher.operations[..removed_parent]
            .iter()
            .any(|operation| operation.1 == promoted_identity)
    );
    assert_eq!(
        watcher.operations[removed_parent],
        (false, root_identity, RecursiveMode::NonRecursive)
    );
}

#[test]
fn source_tree_rejects_owned_outputs_but_not_similarly_named_sources() {
    let fixture = tempfile::tempdir().unwrap();
    let root = fixture.path().to_path_buf();
    let interest = WatchInterest::tree(&root)
        .excluding_tree(root.join("dist"))
        .resolve_against(&root);
    let all_files = WatchInterest::all_files_tree(&root).resolve_against(&root);

    assert!(!interest.matches(&root.join("dist/chunk.js")));
    assert!(!interest.matches(&root.join(".wake-output-stage-7/chunk.js")));
    assert!(!interest.matches(&root.join(".wake/generated.js")));
    assert!(interest.matches(&root.join(".wakeful/source.js")));
    assert!(interest.matches(&root.join("src/index.js")));
    assert!(!all_files.matches(&root.join(".wake-docs-next-7/CNAME")));
    assert!(!all_files.matches(&root.join(".wake-app-backup-7/CNAME")));
    assert!(all_files.matches(&root.join(".wake/generated.js")));
    assert!(all_files.matches(&root.join(".wakeful/CNAME")));
}

#[test]
fn resolved_tree_symlink_also_watches_its_declared_parent() {
    let fixture = tempfile::tempdir().unwrap();
    let declared = fixture.path().join("linked");
    let target = fixture.path().join("target");
    std::fs::create_dir(&target).unwrap();
    #[cfg(unix)]
    let linked = std::os::unix::fs::symlink(&target, &declared);
    #[cfg(windows)]
    let linked = std::os::windows::fs::symlink_dir(&target, &declared);
    if linked.is_err() {
        // Creating symlinks can require an OS capability unavailable to Windows CI users.
        return;
    }

    let interest = WatchInterest::tree(&declared).resolve_against(fixture.path());
    let registrations = interest.registrations();
    assert!(registrations.iter().any(|(path, mode)| {
        paths_equal(path, &normalize_watch_path(&target)) && *mode == RecursiveMode::Recursive
    }));
    assert!(registrations.iter().any(|(path, mode)| {
        paths_equal(path, &normalize_watch_path(fixture.path()))
            && *mode == RecursiveMode::NonRecursive
    }));
}

#[test]
fn mount_watch_plan_unions_default_source_entry_public_and_extra_roots() {
    let root = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(root.path().join("src")).unwrap();
    std::fs::create_dir_all(root.path().join("extra")).unwrap();
    let entry = root.path().join("entry.tsx");
    std::fs::write(&entry, "export default 1").unwrap();
    let spec = MountSpec {
        hot_css: false,
        entry_options: EntryOptions::default(),
        worker_cache_dir: None,
        name: None,
        root: root.path().to_path_buf(),
        base_path: "/".to_owned(),
        loading: DevLoading::Eager,
        plan: Some(DevMountPlan {
            html_template: None,
            entry: entry.clone(),
            file_system: Arc::new(OsFileSystem),
            resolve_options: ResolveOptions::default(),
            define: Vec::new(),
            target_env: TargetEnv::default(),
            typescript_files: Vec::new(),
            script: Default::default(),
            auto_import_style: Default::default(),
            jsx_import_source: "@crab-dev/aot-dom".to_owned(),
        }),
        watch_interests: vec![WatchInterest::tree(root.path().join("extra"))],
        refresh: None,
        deferred_refresh: None,
        deferred_validation: DeferredValidation::OnChange,
        federation: FederationBuildOptions::default(),
        federation_updates_url: String::new(),
    };
    let interests = mount_watch_interests(&spec);
    for path in [
        root.path().join("src/app.tsx"),
        root.path().join("extra/component.tsx"),
        entry,
        root.path().join("public/CNAME"),
        root.path().join("index.html"),
    ] {
        assert!(
            interests.iter().any(|interest| interest.matches(&path)),
            "missing watch interest for {}",
            path.display()
        );
    }
    std::fs::remove_dir(root.path().join("src")).unwrap();
    let root_fallback = mount_watch_interests(&spec);
    for output in ["dist/bundle.js", "docs-dist/bundle.js", ".tmp/generated.js"] {
        assert!(
            !root_fallback
                .iter()
                .any(|interest| interest.matches(&root.path().join(output))),
            "{output}"
        );
    }
}

fn http_request_with_headers(port: u16, method: &str, path: &str, headers: &str) -> String {
    let mut stream = TcpStream::connect(("127.0.0.1", port)).unwrap();
    stream
            .write_all(
                format!(
                    "{method} {path} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\n{headers}Connection: close\r\n\r\n"
                )
                .as_bytes(),
            )
            .unwrap();
    let mut response = String::new();
    stream.read_to_string(&mut response).unwrap();
    response
}

fn http_request(port: u16, method: &str, path: &str) -> String {
    http_request_with_headers(port, method, path, "")
}

fn http_get(port: u16, path: &str) -> String {
    http_request(port, "GET", path)
}

fn test_federation_options(container_name: &str) -> FederationBuildOptions {
    FederationBuildOptions {
        enabled: true,
        container_name: container_name.to_owned(),
        browser_target: "chromium>=120".to_owned(),
        remote_entry_template: Some(format!(
            "export const wakeDevBuildId={};",
            serde_json::to_string(FEDERATION_BUILD_ID_PLACEHOLDER).unwrap()
        )),
        ..FederationBuildOptions::default()
    }
}

fn publication_output(bundle: &str) -> BuildOutput {
    BuildOutput {
        bundle: bundle.to_owned(),
        module_count: 1,
        updated_module_count: 1,
        cached_module_count: 0,
        hot: None,
        component_plan: None,
        browser_startup: None,
        diagnostics: Vec::new(),
        chunks: vec![OutputChunk {
            name: "container".to_owned(),
            file_name: "container.js".to_owned(),
            code: bundle.to_owned(),
            kind: ChunkKind::Initial,
            is_entry: true,
            chunk_id: 0,
            module_ids: vec![0],
            imports: Vec::new(),
            dynamic_imports: Vec::new(),
            styles: Vec::new(),
            source_map: None,
        }],
        entry_chunk: 0,
        assets: Vec::new(),
    }
}

fn publication_snapshot(
    bundle: &str,
    previous: Option<&federation::FederationSnapshot>,
) -> federation::FederationSnapshot {
    let output = publication_output(bundle);
    federation::FederationSnapshot::assemble(
        &FederationBuildOptions {
            enabled: true,
            container_name: "catalog".to_owned(),
            browser_target: "chromium>=120".to_owned(),
            remote_entry_template: Some(format!(
                "export const buildId={};",
                serde_json::to_string(FEDERATION_BUILD_ID_PLACEHOLDER).unwrap()
            )),
            ..FederationBuildOptions::default()
        },
        &output,
        Arc::new(OsFileSystem),
        "/",
        "ws://localhost/__wake_federation_updates?remote=catalog",
        previous,
    )
    .unwrap()
    .0
}

#[test]
fn published_files_share_compiler_storage_and_pin_their_generation() {
    let mut output = publication_output("const entry = '🍃';");
    output.chunks[0].source_map = Some("entry map".into());
    output.chunks.push(OutputChunk {
        file_name: "lazy.js".into(),
        code: "const lazy = true;".into(),
        chunk_id: 1,
        is_entry: false,
        source_map: Some("lazy map".into()),
        ..output.chunks[0].clone()
    });
    output.assets.push(wake_bundler::OutputAsset {
        file_name: "blob.bin".into(),
        bytes: vec![17; 1 << 20],
        is_css: false,
        owner_module_ids: vec![0],
        unscoped_css_owner_module_ids: vec![],
    });
    let output = Arc::new(output);
    let bundle = bundle_state_from_output(&output);
    let files = [
        (
            bundle.js.as_ptr(),
            output.bundle.as_ptr(),
            output.bundle.len(),
        ),
        (
            bundle.maps["bundle.js.map"].ready().as_ptr(),
            output.entry().source_map.as_ref().unwrap().as_ptr(),
            9,
        ),
        (
            bundle.chunks["lazy.js"].as_ptr(),
            output.chunks[1].code.as_ptr(),
            output.chunks[1].code.len(),
        ),
        (
            bundle.maps["lazy.js.map"].ready().as_ptr(),
            output.chunks[1].source_map.as_ref().unwrap().as_ptr(),
            8,
        ),
        (
            bundle.assets["blob.bin"].as_ptr(),
            output.assets[0].bytes.as_ptr(),
            output.assets[0].bytes.len(),
        ),
    ];
    let copied_bytes: usize = files
        .iter()
        .filter(|(view, source, _)| view != source)
        .map(|(_, _, len)| *len)
        .sum();
    assert_eq!(copied_bytes, 0);
    let weak = Arc::downgrade(&output);
    let response = bundle.assets["blob.bin"].clone();
    assert_eq!(response.as_ptr(), output.assets[0].bytes.as_ptr());
    drop(bundle);
    drop(output);
    assert!(weak.upgrade().is_some());
    assert_eq!(response[0], 17);
    drop(response);
    assert!(weak.upgrade().is_none());
}

#[test]
fn repeated_shared_publications_release_generations_after_the_last_reader() {
    let fs = Arc::new(MemoryFileSystem::default());
    let mut session = BuildSession::new(
        fs.clone(),
        BundlerBuildOptions {
            module_hot: true,
            source_map: true,
            ..Default::default()
        },
    );
    let mut published = PublishedMountGeneration::default();
    let mut generations = Vec::new();
    let mut slow_reader = None;
    for id in 0..64 {
        fs.insert("index.js", format!("console.log('edit-{id}');"));
        session.invalidate_paths(&["index.js".into()], false);
        let (output, deferred) = session.build_for_dev_server_shared(BuildRequest::new("index.js"));
        assert!(!output.has_errors(), "{:?}", output.diagnostics);
        generations.push(Arc::downgrade(&output));
        let mut bundle = bundle_state_from_output(&output);
        bundle.deferred = deferred;
        published.install(PublishedMountCandidate {
            bundle,
            html: id.to_string(),
            federation: None,
        });
        if id == 0 {
            slow_reader = Some(published.bundle.maps["bundle.js.map"].ready().clone());
        }
        drop(output);
        for (index, generation) in generations.iter().enumerate() {
            assert_eq!(generation.upgrade().is_some(), index == 0 || index == id);
        }
    }
    drop(slow_reader);
    assert!(generations[0].upgrade().is_none());
    drop(published);
    drop(session);
    assert!(generations.iter().all(|item| item.upgrade().is_none()));
}

#[test]
fn published_mount_generation_never_exposes_crossed_bundle_and_manifest() {
    let first_snapshot = publication_snapshot("bundle-first", None);
    let second_snapshot = publication_snapshot("bundle-second", Some(&first_snapshot));
    let first_build_id = first_snapshot.manifest.build_id.as_str().to_owned();
    let second_build_id = second_snapshot.manifest.build_id.as_str().to_owned();
    assert_ne!(first_build_id, second_build_id);

    let published = Arc::new(RwLock::new(PublishedMountGeneration::default()));
    let _ = published.write().unwrap().install(PublishedMountCandidate {
        bundle: BundleState {
            js: "bundle-first".into(),
            ..BundleState::default()
        },
        html: "first".to_owned(),
        federation: Some((first_snapshot.clone(), None)),
    });

    let barrier = Arc::new(Barrier::new(2));
    let done = Arc::new(AtomicBool::new(false));
    let writer_state = Arc::clone(&published);
    let writer_barrier = Arc::clone(&barrier);
    let writer_done = Arc::clone(&done);
    let writer = std::thread::spawn(move || {
        writer_barrier.wait();
        for generation in 0..2_000 {
            let (bundle, snapshot) = if generation % 2 == 0 {
                ("bundle-second", second_snapshot.clone())
            } else {
                ("bundle-first", first_snapshot.clone())
            };
            let _ = writer_state
                .write()
                .unwrap()
                .install(PublishedMountCandidate {
                    bundle: BundleState {
                        js: bundle.into(),
                        ..BundleState::default()
                    },
                    html: bundle.to_owned(),
                    federation: Some((snapshot, None)),
                });
        }
        writer_done.store(true, Ordering::Release);
    });

    barrier.wait();
    let mut observations = 0;
    while !done.load(Ordering::Acquire) || observations == 0 {
        let generation = published.read().unwrap();
        let build_id = generation
            .federation
            .current()
            .expect("installed Federation snapshot")
            .manifest
            .build_id
            .as_str();
        match std::str::from_utf8(&generation.bundle.js).unwrap() {
            "bundle-first" => assert_eq!(build_id, first_build_id),
            "bundle-second" => assert_eq!(build_id, second_build_id),
            bundle => panic!("unexpected bundle `{bundle}`"),
        }
        observations += 1;
    }
    writer.join().unwrap();
    assert!(observations > 0);
}

#[test]
fn json_escape_handles_control_chars() {
    assert_eq!(json_escape("a\"b\\c\nd"), "a\\\"b\\\\c\\nd");
}

#[test]
fn msg_error_is_valid_shape() {
    let m = msg_error("boom \"x\"\nline2", Some("rc-grid"));
    assert!(m.starts_with(r#"{"type":"error","message":""#));
    assert!(m.ends_with(r#""}"#));
    assert!(m.contains("\\\"x\\\""));
    assert!(m.contains(r#""mount":"rc-grid""#));
}

#[test]
fn federation_update_uses_the_versioned_contract_shape() {
    let mut update = DevUpdate::new(
        "catalog".into(),
        Some("build-old".into()),
        "build-new".into(),
        7,
        DevUpdateAction::IsolatedRemount,
    );
    update.changed_exposes = vec!["./Z".into(), "./Button".into(), "./Z".into()];
    update.types_hash = Some("types-2".to_string());
    let message = msg_federation_update(&update.normalized()).unwrap();

    assert_eq!(
        message,
        r#"{"schemaVersion":"wake.federation.dev-update.v1","remote":"catalog","oldBuildId":"build-old","newBuildId":"build-new","changedExposes":["./Button","./Z"],"typesHash":"types-2","generation":7,"action":"isolated-remount"}"#
    );
}

#[test]
fn dedicated_federation_transport_rejects_non_protocol_frames() {
    let valid = msg_federation_update(&DevUpdate::new(
        "catalog".into(),
        Some("old".into()),
        "new".into(),
        2,
        DevUpdateAction::FullReload,
    ))
    .unwrap();
    assert!(accepts_federation_update(&valid, "catalog"));
    assert!(!accepts_federation_update(&valid, "checkout"));
    assert!(!accepts_federation_update(
        r#"{"type":"reload","mount":"catalog"}"#,
        "catalog"
    ));
    assert!(!accepts_federation_update("not-json", "catalog"));
}

#[test]
fn federation_rebuilds_use_separate_remote_and_local_update_semantics() {
    for (action, expected_local_type) in [
        (DevUpdateAction::TypesOnly, None),
        (
            DevUpdateAction::IsolatedRemount,
            Some("wake.federation.dev-update.v1"),
        ),
        (DevUpdateAction::FullReload, Some("reload")),
    ] {
        let (federation_tx, mut federation_rx) = broadcast::channel(4);
        let (local_tx, mut local_rx) = broadcast::channel(4);
        let update = DevUpdate::new(
            "catalog".into(),
            Some("old".into()),
            "new".into(),
            2,
            action,
        );
        publish_federation_build_update(
            &update,
            Some("catalog-preview"),
            &federation_tx,
            &local_tx,
            None,
        );

        let remote: serde_json::Value =
            serde_json::from_str(&federation_rx.try_recv().unwrap()).unwrap();
        assert_eq!(remote["schemaVersion"], "wake.federation.dev-update.v1");
        match expected_local_type {
            Some(expected) => {
                let local: serde_json::Value =
                    serde_json::from_str(&local_rx.try_recv().unwrap()).unwrap();
                let observed = local
                    .get("schemaVersion")
                    .or_else(|| local.get("type"))
                    .and_then(serde_json::Value::as_str);
                assert_eq!(observed, Some(expected));
            }
            None => assert!(matches!(
                local_rx.try_recv(),
                Err(broadcast::error::TryRecvError::Empty)
            )),
        }
    }
}

#[test]
fn browser_client_routes_federation_actions_through_the_window_broker() {
    let runtime = client_runtime();
    assert!(runtime.contains(r#"Symbol.for("wake.federation.v1")"#));
    assert!(runtime.contains("broker.applyDevUpdate(message)"));
    assert!(runtime.contains(r#"message.action === "types-only""#));
    assert!(runtime.contains(r#"update.action === "full-reload""#));
    assert!(runtime.contains(r#"wake:federation:isolated-remount"#));
    let invalidate = runtime.find("broker.applyDevUpdate(message)").unwrap();
    let dispatch = runtime
        .find(r#"window.dispatchEvent(new CustomEvent("wake:federation:isolated-remount""#)
        .unwrap();
    assert!(invalidate < dispatch);
}

#[test]
fn style_update_requires_a_single_changed_entry_link_and_identical_other_outputs() {
    let build = |name: &str| PublishedMountGeneration {
        html: render_dev_html(&[name.to_owned()], "<head></head>", "/app/", None, false),
        bundle: BundleState {
            entry_style: Some(name.to_owned()),
            assets: [
                (name.to_owned(), vec![0].into()),
                ("icon.svg".into(), vec![1].into()),
            ]
            .into(),
            ..Default::default()
        },
        ..Default::default()
    };
    let mut old = build("a.css");
    let new = build("b.css");
    let message = || style_update(&old, &new.bundle, &new.html, "/app/");
    let update: serde_json::Value = serde_json::from_str(&message().unwrap()).unwrap();
    assert_eq!(update["type"], "style");
    assert_eq!(update["from"], "/app/a.css");
    assert_eq!(update["to"], "/app/b.css");
    assert!(style_update(&old, &old.bundle, &old.html, "/app/").is_none());
    for change in [
        |old: &mut PublishedMountGeneration| old.bundle.js = "x".into(),
        |old: &mut PublishedMountGeneration| old.html.push('x'),
        |old: &mut PublishedMountGeneration| {
            *old.bundle.assets.get_mut("icon.svg").unwrap() = vec![1, 2].into()
        },
        |old: &mut PublishedMountGeneration| old.bundle.error = Some("failed".into()),
        |old: &mut PublishedMountGeneration| old.bundle.entry_style = None,
        |old: &mut PublishedMountGeneration| old.html.push_str(&old.html.clone()),
    ] {
        old = build("a.css");
        change(&mut old);
        assert!(style_update(&old, &new.bundle, &new.html, "/app/").is_none());
    }
}

#[test]
fn ordinary_browser_updates_are_a_closed_live_reload_contract() {
    assert_eq!(msg_ready(), r#"{"type":"ready"}"#);
    assert_eq!(
        msg_reload(Some("docs")),
        r#"{"type":"reload","mount":"docs"}"#
    );
    assert_eq!(
        msg_error("bad \"source\"\nline", None),
        r#"{"type":"error","message":"bad \"source\"\nline","mount":""}"#
    );

    let runtime = client_runtime();
    assert!(runtime.contains(LIVE_RELOAD_ENDPOINT));
    assert!(!runtime.contains("/__wake_hmr"));
    assert!(runtime.contains(r#"m.type === "reload""#));
    assert!(runtime.contains("location.reload()"));
    assert!(!runtime.contains("import.meta.hot"));
}

#[test]
fn federation_build_options_reach_the_single_mount_session() {
    let root = tempfile::Builder::new()
        .prefix("wake-dev-federation-options-")
        .tempdir()
        .unwrap();
    let source_dir = root.path().join("src");
    std::fs::create_dir_all(&source_dir).unwrap();
    let entry = source_dir.join("index.js");
    std::fs::write(
            &entry,
            "import * as DOM from '@crab-dev/aot-dom';export async function load(){return [typeof DOM.mount,await import('catalog/Button')]} ",
        )
        .unwrap();
    let spec = MountSpec {
        hot_css: false,
        entry_options: EntryOptions::default(),
        worker_cache_dir: None,
        name: None,
        root: root.path().to_path_buf(),
        base_path: "/".to_string(),
        loading: DevLoading::Eager,
        plan: Some(DevMountPlan {
            html_template: None,
            entry: entry.clone(),
            file_system: Arc::new(OsFileSystem),
            resolve_options: ResolveOptions::default(),
            define: Vec::new(),
            target_env: TargetEnv::default(),
            typescript_files: Vec::new(),
            script: Default::default(),
            auto_import_style: Default::default(),
            jsx_import_source: "@crab-dev/aot-dom".to_string(),
        }),
        watch_interests: Vec::new(),
        refresh: None,
        deferred_refresh: None,
        deferred_validation: DeferredValidation::OnChange,
        federation: FederationBuildOptions {
            enabled: true,
            container_name: "shell".to_string(),
            remotes: vec!["catalog".to_string()],
            shared: vec![(
                "@crab-dev/aot-dom".to_string(),
                "@crab-dev/aot-dom".to_string(),
                "dom".to_string(),
            )],
            entry_export: Some("./App".to_string()),
            bootstrap: None,
            ..FederationBuildOptions::default()
        },
        federation_updates_url: "ws://localhost/__wake_federation_updates?remote=shell".to_owned(),
    };

    let mut session = create_mount_session(&spec);
    let (output, _) = session.build_current_generation(BuildRequest::new(&entry));

    assert!(!output.has_errors(), "{:?}", output.diagnostics);
    assert!(
        output
            .bundle
            .contains("__wake_require__.runtimeImport(\"catalog/Button\")"),
        "{}",
        output.bundle
    );
    assert!(
        output
            .bundle
            .contains("__wake_require__.shared(\"@crab-dev/aot-dom\", \"dom\")"),
        "{}",
        output.bundle
    );
    assert!(output.bundle.contains("wake.federation.exposes.v1"));
}

#[test]
fn host_only_synthetic_container_publishes_its_application_loader() {
    let root = tempfile::Builder::new()
        .prefix("wake-dev-federation-host-container-")
        .tempdir()
        .unwrap();
    let source_dir = root.path().join("src");
    std::fs::create_dir_all(&source_dir).unwrap();
    let entry = source_dir.join("container.js");
    std::fs::write(
        &entry,
        "export const __wakeApp=()=>Promise.resolve({started:true});",
    )
    .unwrap();
    let spec = MountSpec {
        hot_css: false,
        entry_options: EntryOptions::default(),
        worker_cache_dir: None,
        name: None,
        root: root.path().to_path_buf(),
        base_path: "/".to_owned(),
        loading: DevLoading::Eager,
        plan: Some(DevMountPlan {
            html_template: None,
            entry: entry.clone(),
            file_system: Arc::new(OsFileSystem),
            resolve_options: ResolveOptions::default(),
            define: Vec::new(),
            target_env: TargetEnv::default(),
            typescript_files: Vec::new(),
            script: Default::default(),
            auto_import_style: Default::default(),
            jsx_import_source: "@crab-dev/aot-dom".to_owned(),
        }),
        watch_interests: Vec::new(),
        refresh: None,
        deferred_refresh: None,
        deferred_validation: DeferredValidation::OnChange,
        federation: FederationBuildOptions {
            enabled: true,
            container_name: "shell".to_owned(),
            application_loader_export: Some("__wakeApp".to_owned()),
            ..FederationBuildOptions::default()
        },
        federation_updates_url: "ws://localhost/__wake_federation_updates?remote=shell".to_owned(),
    };

    let mut session = create_mount_session(&spec);
    let (output, _) = session.build_current_generation(BuildRequest::new(&entry));

    assert!(!output.has_errors(), "{:?}", output.diagnostics);
    assert!(output.bundle.contains("wake.federation.exposes.v1"));
    assert!(output.bundle.contains("./__wake_container__"));
    assert!(output.bundle.contains("__wakeApp"));
}

#[test]
fn federation_runtime_and_types_share_one_mount_generation_snapshot() {
    let root = tempfile::Builder::new()
        .prefix("wake-dev-federation-generation-")
        .tempdir()
        .unwrap();
    let entry = root.path().join("src/index.js");
    let first_source = "export const generation = 'dev-snapshot-v1';";
    let later_source = "export const generation = 'dev-snapshot-v2';";
    let source_file_system = Arc::new(AdvancingSourceFileSystem::new(
        entry.clone(),
        first_source,
        later_source,
    ));
    let spec = MountSpec {
        hot_css: false,
        entry_options: EntryOptions::default(),
        worker_cache_dir: None,
        name: None,
        root: root.path().to_path_buf(),
        base_path: "/".to_owned(),
        loading: DevLoading::Eager,
        plan: Some(DevMountPlan {
            html_template: None,
            entry: entry.clone(),
            file_system: source_file_system.clone(),
            resolve_options: ResolveOptions::default(),
            define: Vec::new(),
            target_env: TargetEnv::default(),
            typescript_files: Vec::new(),
            script: Default::default(),
            auto_import_style: Default::default(),
            jsx_import_source: "@crab-dev/aot-dom".to_owned(),
        }),
        watch_interests: Vec::new(),
        refresh: None,
        deferred_refresh: None,
        deferred_validation: DeferredValidation::OnChange,
        federation: FederationBuildOptions::default(),
        federation_updates_url: "ws://localhost/__wake_federation_updates?remote=catalog"
            .to_owned(),
    };

    let observed_type_sources = Arc::new(Mutex::new(Vec::new()));
    let mut federation = test_federation_options("catalog");
    federation.type_emitter = Some(FederationTypeEmitter::new({
        let entry = entry.clone();
        let observed_type_sources = Arc::clone(&observed_type_sources);
        move |file_system| {
            let source = file_system
                .read_to_string(&entry)
                .map_err(|error| error.to_string())?;
            observed_type_sources.lock().unwrap().push(source.clone());
            Ok(FederationTypeGeneration::new(
                source.as_bytes().to_vec(),
                move |build_id| {
                    Ok(FederationTypeOutput {
                        bundle_json: serde_json::to_vec(&serde_json::json!({
                            "schemaVersion": "wake.federation.types.v1",
                            "name": "catalog",
                            "buildId": build_id.as_str(),
                            "exposes": {},
                            "modules": {"catalog/generation": source},
                        }))
                        .unwrap(),
                        ambient_declaration: "declare module \"catalog/generation\" {}\n"
                            .to_owned(),
                    })
                },
            ))
        }
    }));

    let mut session = create_mount_session(&spec);
    let (first_output, first_file_system) =
        session.build_current_generation(BuildRequest::new(&entry));
    assert!(first_output.bundle.contains("dev-snapshot-v1"));
    let first_diagnostic_file_system = Arc::clone(&first_file_system);
    let (first_snapshot, _) = federation::FederationSnapshot::assemble(
        &federation,
        first_output,
        first_file_system,
        "/",
        &spec.federation_updates_url,
        None,
    )
    .unwrap();
    assert_eq!(
        capture_diagnostic_sources(
            &[Diagnostic::error("generation probe")
                .with_path(entry.to_string_lossy().into_owned())],
            first_diagnostic_file_system.as_ref(),
        ),
        vec![DiagnosticSource {
            path: entry.clone(),
            text: first_source.to_owned(),
        }]
    );
    assert_eq!(source_file_system.source_read_count(), 1);
    assert_eq!(
        *observed_type_sources.lock().unwrap(),
        vec![first_source.to_owned()]
    );

    session.invalidate_paths(std::slice::from_ref(&entry), false);
    assert_eq!(session.generation.generation(), 1);
    assert_eq!(session.session.generation(), 1);
    let (second_output, second_file_system) =
        session.build_current_generation(BuildRequest::new(&entry));
    assert!(
        second_output.bundle.contains("dev-snapshot-v2"),
        "source reads: {}; bundle: {}",
        source_file_system.source_read_count(),
        second_output.bundle
    );
    let (second_snapshot, _) = federation::FederationSnapshot::assemble(
        &federation,
        second_output,
        second_file_system,
        "/",
        &spec.federation_updates_url,
        Some(&first_snapshot),
    )
    .unwrap();

    assert_ne!(
        first_snapshot.manifest.build_id,
        second_snapshot.manifest.build_id
    );
    assert_eq!(source_file_system.source_read_count(), 2);
    assert_eq!(
        *observed_type_sources.lock().unwrap(),
        vec![first_source.to_owned(), later_source.to_owned()]
    );
}

#[test]
fn javascript_sourcemap_header_keeps_the_body_unchanged() {
    let code = "globalThis.answer = 42;";
    let response = javascript_response(code.to_string(), Some("/async.123.js.map"));

    assert_eq!(
        response
            .headers()
            .get("SourceMap")
            .and_then(|value| value.to_str().ok()),
        Some("/async.123.js.map")
    );
    let body = actix_web::rt::System::new()
        .block_on(actix_web::body::to_bytes(response.into_body()))
        .unwrap();
    assert_eq!(body.as_ref(), code.as_bytes());
    assert!(
        !body
            .windows(b"sourceMappingURL".len())
            .any(|window| { window == b"sourceMappingURL" })
    );
}

#[test]
fn federation_lease_frames_are_canonical_bounded_and_remote_scoped() {
    assert!(!invalid_federation_non_text_frame(
        &actix_ws::Message::Pong(web::Bytes::new())
    ));
    assert!(!invalid_federation_non_text_frame(&actix_ws::Message::Nop));
    assert!(invalid_federation_non_text_frame(
        &actix_ws::Message::Binary(web::Bytes::new())
    ));
    let valid = serde_json::to_string(&DevLeaseMessage::lease(
        "catalog".into(),
        vec!["build-a".into(), "build-b".into()],
    ))
    .unwrap();
    let (build_ids, canonical) = decode_federation_lease(&valid, "catalog").unwrap();
    assert_eq!(build_ids, vec!["build-a".into(), "build-b".into()]);
    assert_eq!(canonical, build_ids.into_iter().collect());

    assert_eq!(
        decode_federation_lease(&valid, "checkout"),
        Err(DevLeaseReloadReason::InvalidLease)
    );
    let duplicate = serde_json::to_string(&DevLeaseMessage::lease(
        "catalog".into(),
        vec!["build-a".into(), "build-a".into()],
    ))
    .unwrap();
    assert_eq!(
        decode_federation_lease(&duplicate, "catalog"),
        Err(DevLeaseReloadReason::InvalidLease)
    );
    let over_limit = serde_json::to_string(&DevLeaseMessage::lease(
        "catalog".into(),
        (0..=FEDERATION_DEV_MAX_BUILD_LEASES)
            .map(|index| format!("build-{index:02}").into())
            .collect(),
    ))
    .unwrap();
    assert_eq!(
        decode_federation_lease(&over_limit, "catalog"),
        Err(DevLeaseReloadReason::LeaseLimit)
    );
    let server_only = serde_json::to_string(&DevLeaseMessage::lease_ack(
        "catalog".into(),
        vec!["build-a".into()],
        "build-a".into(),
        1,
    ))
    .unwrap();
    assert_eq!(
        decode_federation_lease(&server_only, "catalog"),
        Err(DevLeaseReloadReason::InvalidLease)
    );
}

#[test]
fn federation_gone_head_exposes_the_typed_cross_origin_reload_control() {
    let cursor = federation::FederationSnapshotCursor {
        remote: "catalog".into(),
        current_build_id: "current".into(),
        generation: 9,
    };
    let get = federation_gone_response(cursor.clone(), "expired".into(), false);
    assert_eq!(get.status(), actix_web::http::StatusCode::GONE);
    for (header, expected) in [
        (
            FEDERATION_CONTROL_HEADER,
            FEDERATION_DEV_LEASE_SCHEMA_VERSION,
        ),
        (FEDERATION_ACTION_HEADER, "full-reload"),
        (FEDERATION_REMOTE_HEADER, "catalog"),
        (FEDERATION_CURRENT_BUILD_HEADER, "current"),
        (FEDERATION_GENERATION_HEADER, "9"),
        (FEDERATION_EXPIRED_BUILD_HEADER, "expired"),
        (FEDERATION_REASON_HEADER, "build-gone"),
        ("Access-Control-Allow-Origin", "*"),
        (
            "Access-Control-Expose-Headers",
            FEDERATION_CONTROL_EXPOSE_HEADERS,
        ),
    ] {
        assert_eq!(
            get.headers()
                .get(header)
                .and_then(|value| value.to_str().ok()),
            Some(expected),
            "header {header}"
        );
    }
    let representation_length = get.headers().get("Content-Length").unwrap().clone();
    let body = actix_web::rt::System::new()
        .block_on(actix_web::body::to_bytes(get.into_body()))
        .unwrap();
    let decoded: DevLeaseMessage = serde_json::from_slice(&body).unwrap();
    assert_eq!(
        decoded,
        DevLeaseMessage::full_reload(
            "catalog".into(),
            "current".into(),
            9,
            Some("expired".into()),
            DevLeaseReloadReason::BuildGone,
        )
    );

    let head = federation_gone_response(cursor, "expired".into(), true);
    assert_eq!(
        head.headers().get("Content-Length").unwrap(),
        representation_length
    );
    assert_eq!(
        head.headers()
            .get("Access-Control-Expose-Headers")
            .unwrap()
            .to_str()
            .unwrap(),
        FEDERATION_CONTROL_EXPOSE_HEADERS
    );
    let body = actix_web::rt::System::new()
        .block_on(actix_web::body::to_bytes(head.into_body()))
        .unwrap();
    assert!(body.is_empty());
}

#[test]
fn federation_head_matches_get_headers_without_downloading_the_body() {
    let route = federation::FederationRoute {
        bytes: b"export const answer = 42;".to_vec(),
        mime: "text/javascript".to_owned(),
        source_map_url: Some("/@wake/build/answer.js.map".to_owned()),
    };
    let get = federation_route_response(route.clone(), false, false);
    assert_eq!(
        get.headers()
            .get("Content-Type")
            .and_then(|value| value.to_str().ok()),
        Some("text/javascript")
    );
    assert_eq!(
        get.headers()
            .get("Content-Length")
            .and_then(|value| value.to_str().ok()),
        Some("25")
    );
    assert_eq!(
        get.headers()
            .get("Access-Control-Allow-Origin")
            .and_then(|value| value.to_str().ok()),
        Some("*")
    );
    assert_eq!(
        get.headers()
            .get("Cache-Control")
            .and_then(|value| value.to_str().ok()),
        Some("no-cache")
    );

    let head = federation_route_response(route, false, true);
    assert_eq!(
        head.headers()
            .get("Content-Length")
            .and_then(|value| value.to_str().ok()),
        Some("25")
    );
    let body = actix_web::rt::System::new()
        .block_on(actix_web::body::to_bytes(head.into_body()))
        .unwrap();
    assert!(body.is_empty());

    let manifest = federation_route_response(
        federation::FederationRoute {
            bytes: b"{}".to_vec(),
            mime: "application/json".to_owned(),
            source_map_url: None,
        },
        true,
        false,
    );
    assert_eq!(
        manifest
            .headers()
            .get("Cache-Control")
            .and_then(|value| value.to_str().ok()),
        Some("no-store")
    );
}

#[test]
fn duplicate_enabled_federation_container_names_are_rejected_across_mounts() {
    let root = tempfile::Builder::new()
        .prefix("wake-dev-duplicate-federation-site-")
        .tempdir()
        .unwrap();
    let workspace = tempfile::Builder::new()
        .prefix("wake-dev-duplicate-federation-mount-")
        .tempdir()
        .unwrap();
    for directory in [root.path(), workspace.path()] {
        std::fs::create_dir_all(directory.join("src")).unwrap();
        std::fs::write(directory.join("src/index.js"), "export const ready = true;").unwrap();
    }
    let result = start(
        root.path(),
        0,
        ServeOptions {
            entry: root.path().join("src/index.js"),
            quiet: true,
            federation: test_federation_options("catalog"),
            mounts: vec![MountedServeOptions {
                html_template: None,
                name: "workspace".to_owned(),
                root: workspace.path().to_path_buf(),
                base_path: "/workspace/".to_owned(),
                loading: DevLoading::Eager,
                entry: workspace.path().join("src/index.js"),
                file_system: None,
                resolve_options: ResolveOptions::default(),
                define: Vec::new(),
                target_env: TargetEnv::default(),
                typescript_files: Vec::new(),
                script: Default::default(),
                auto_import_style: Default::default(),
                jsx_import_source: "@crab-dev/aot-dom".to_owned(),
                watch_interests: vec![WatchInterest::tree(workspace.path().join("src"))],
                refresh: None,
                federation: test_federation_options("catalog"),
            }],
            ..ServeOptions::default()
        },
    );
    let error = match result {
        Ok(server) => {
            server.close().unwrap();
            panic!("duplicate Federation containers unexpectedly started")
        }
        Err(error) => error,
    };
    assert!(
        error
            .to_string()
            .contains("duplicate enabled Federation container name `catalog`"),
        "{error}"
    );
}

#[test]
fn sibling_remote_broadcast_lag_cannot_refresh_or_starve_this_socket() {
    let _network_guard = lock_network_test();
    let root = tempfile::Builder::new()
        .prefix("wake-dev-federation-channel-site-")
        .tempdir()
        .unwrap();
    let workspace = tempfile::Builder::new()
        .prefix("wake-dev-federation-channel-mount-")
        .tempdir()
        .unwrap();
    for directory in [root.path(), workspace.path()] {
        std::fs::create_dir_all(directory.join("src")).unwrap();
        std::fs::write(directory.join("src/index.js"), "export const ready = true;").unwrap();
    }
    let reservation = TcpListener::bind(("127.0.0.1", 0)).unwrap();
    let port = reservation.local_addr().unwrap().port();
    drop(reservation);
    let server = start(
        root.path(),
        port,
        ServeOptions {
            entry: root.path().join("src/index.js"),
            quiet: true,
            federation: test_federation_options("alpha"),
            mounts: vec![MountedServeOptions {
                html_template: None,
                name: "beta-workspace".to_owned(),
                root: workspace.path().to_path_buf(),
                base_path: "/beta/".to_owned(),
                loading: DevLoading::Eager,
                entry: workspace.path().join("src/index.js"),
                file_system: None,
                resolve_options: ResolveOptions::default(),
                define: Vec::new(),
                target_env: TargetEnv::default(),
                typescript_files: Vec::new(),
                script: Default::default(),
                auto_import_style: Default::default(),
                jsx_import_source: "@crab-dev/aot-dom".to_owned(),
                watch_interests: vec![WatchInterest::tree(workspace.path().join("src"))],
                refresh: None,
                federation: test_federation_options("beta"),
            }],
            ..ServeOptions::default()
        },
    )
    .unwrap();
    let manifest_response = http_get(port, "/wake-federation.json");
    let (_, manifest_body) = manifest_response.split_once("\r\n\r\n").unwrap();
    let manifest: wake_federation_contract::Manifest = serde_json::from_str(manifest_body).unwrap();
    let mut beta_rx = server
        .inner
        .federation_senders
        .get("beta")
        .unwrap()
        .subscribe();

    actix_web::rt::System::new().block_on(async {
        let url = format!("ws://127.0.0.1:{port}/__wake_federation_updates?remote=alpha");
        let (_, mut socket) = awc::Client::new().ws(url).connect().await.unwrap();
        let lease = serde_json::to_string(&DevLeaseMessage::lease(
            "alpha".into(),
            vec![manifest.build_id.clone()],
        ))
        .unwrap();
        socket
            .send(awc::ws::Message::Text(lease.into()))
            .await
            .unwrap();
        let ack = socket.next().await.unwrap().unwrap();
        assert!(matches!(ack, awc::ws::Frame::Text(_)));

        for generation in 1..=256 {
            server
                .publish_federation_update(DevUpdate::new(
                    "beta".into(),
                    Some(format!("beta-{generation}").into()),
                    format!("beta-{}", generation + 1).into(),
                    generation + 1,
                    DevUpdateAction::TypesOnly,
                ))
                .unwrap();
        }
        assert!(matches!(
            beta_rx.try_recv(),
            Err(broadcast::error::TryRecvError::Lagged(_))
        ));
        assert!(
            tokio::time::timeout(Duration::from_millis(50), socket.next())
                .await
                .is_err(),
            "alpha received a sibling remote frame or full-reload control"
        );

        let alpha_update = DevUpdate::new(
            "alpha".into(),
            Some(manifest.build_id.clone()),
            "alpha-next".into(),
            2,
            DevUpdateAction::TypesOnly,
        );
        server
            .publish_federation_update(alpha_update.clone())
            .unwrap();
        let update = tokio::time::timeout(Duration::from_secs(1), socket.next())
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        let awc::ws::Frame::Text(update) = update else {
            panic!("expected alpha update text frame, got {update:?}");
        };
        assert_eq!(
            serde_json::from_slice::<DevUpdate>(&update).unwrap(),
            alpha_update
        );
    });
    server.close().unwrap();
}

#[test]
fn running_remote_serves_manifest_and_build_scoped_head_assets() {
    let _network_guard = lock_network_test();
    let root = tempfile::Builder::new()
        .prefix("wake-dev-federation-http-")
        .tempdir()
        .unwrap();
    std::fs::create_dir_all(root.path().join("src")).unwrap();
    let entry = root.path().join("src/container.js");
    std::fs::write(&entry, "export const containerReady = true;").unwrap();
    let reservation = TcpListener::bind(("127.0.0.1", 0)).unwrap();
    let port = reservation.local_addr().unwrap().port();
    drop(reservation);
    let server = start(
        root.path(),
        port,
        ServeOptions {
            entry,
            quiet: true,
            federation: FederationBuildOptions {
                enabled: true,
                container_name: "catalog".to_owned(),
                browser_target: "chromium>=120".to_owned(),
                remote_entry_template: Some(format!(
                    "export const wakeDevBuildId={};",
                    serde_json::to_string(FEDERATION_BUILD_ID_PLACEHOLDER).unwrap()
                )),
                ..FederationBuildOptions::default()
            },
            ..ServeOptions::default()
        },
    )
    .unwrap();

    let response = http_get(port, "/wake-federation.json");
    let (headers, body) = response.split_once("\r\n\r\n").unwrap();
    assert!(headers.starts_with("HTTP/1.1 200"), "{headers}");
    assert!(
        headers
            .to_ascii_lowercase()
            .contains("cache-control: no-store"),
        "{headers}"
    );
    let manifest: wake_federation_contract::Manifest = serde_json::from_str(body).unwrap();
    let development = manifest.development.as_ref().unwrap();
    assert_eq!(development.generation, 1);
    assert_eq!(
        development.updates_url,
        format!("ws://127.0.0.1:{port}/__wake_federation_updates?remote=catalog")
    );
    let remote_path = format!("/{}", manifest.remote_entry.url.trim_start_matches("./"));
    assert!(
        remote_path.contains(&format!("/builds/{}/", manifest.build_id)),
        "{remote_path}"
    );

    let head = http_request(port, "HEAD", &remote_path);
    let (head_headers, head_body) = head.split_once("\r\n\r\n").unwrap();
    let lower_headers = head_headers.to_ascii_lowercase();
    assert!(head_headers.starts_with("HTTP/1.1 200"), "{head_headers}");
    assert!(
        lower_headers.contains("content-type: text/javascript"),
        "{head_headers}"
    );
    assert!(
        lower_headers.contains("access-control-allow-origin: *"),
        "{head_headers}"
    );
    assert!(
        lower_headers.contains(&format!("content-length: {}", manifest.remote_entry.size)),
        "{head_headers}"
    );
    assert!(head_body.is_empty());

    let shadow_root = root
        .path()
        .join("public/@wake/federation/builds")
        .join(manifest.build_id.as_str());
    std::fs::create_dir_all(&shadow_root).unwrap();
    std::fs::write(
        shadow_root.join("not-exported.js"),
        "globalThis.__public_federation_shadow = true;",
    )
    .unwrap();
    std::fs::write(
        shadow_root.join("extensionless"),
        "public federation shadow",
    )
    .unwrap();
    let known_build_unknown_file = http_get(
        port,
        &format!(
            "/@wake/federation/builds/{}/not-exported.js",
            manifest.build_id
        ),
    );
    assert!(
        known_build_unknown_file.starts_with("HTTP/1.1 404"),
        "{known_build_unknown_file}"
    );
    assert!(!known_build_unknown_file.contains("__public_federation_shadow"));
    let reserved_extensionless = http_get(
        port,
        &format!(
            "/@wake/federation/builds/{}/extensionless",
            manifest.build_id
        ),
    );
    assert!(
        reserved_extensionless.starts_with("HTTP/1.1 404"),
        "{reserved_extensionless}"
    );
    assert!(!reserved_extensionless.contains("public federation shadow"));
    assert!(!reserved_extensionless.contains("<!doctype html>"));

    let mut broadcasts = server
        .inner
        .federation_senders
        .get("catalog")
        .unwrap()
        .subscribe();
    let gone_path = "/@wake/federation/builds/pruned-build/lazy.js";
    let cross_origin_head = http_request_with_headers(
        port,
        "HEAD",
        gone_path,
        "Origin: http://127.0.0.1:65530\r\n",
    );
    let (gone_headers, gone_body) = cross_origin_head.split_once("\r\n\r\n").unwrap();
    let gone_headers_lower = gone_headers.to_ascii_lowercase();
    assert!(gone_headers.starts_with("HTTP/1.1 410"), "{gone_headers}");
    assert!(gone_headers_lower.contains("access-control-allow-origin: *"));
    assert!(gone_headers_lower.contains("access-control-expose-headers:"));
    assert!(
        gone_headers_lower.contains(
            &format!("wake-federation-control: {FEDERATION_DEV_LEASE_SCHEMA_VERSION}")
                .to_ascii_lowercase()
        )
    );
    assert!(gone_headers_lower.contains("wake-federation-action: full-reload"));
    assert!(gone_headers_lower.contains("wake-federation-remote: catalog"));
    assert!(gone_headers_lower.contains("wake-federation-expired-build-id: pruned-build"));
    assert!(gone_headers_lower.contains("wake-federation-generation: 1"));
    assert!(gone_body.is_empty());

    let gone_get = http_get(port, gone_path);
    let (gone_get_headers, gone_get_body) = gone_get.split_once("\r\n\r\n").unwrap();
    assert!(gone_get_headers.starts_with("HTTP/1.1 410"));
    let control: DevLeaseMessage = serde_json::from_str(gone_get_body).unwrap();
    assert_eq!(
        control,
        DevLeaseMessage::full_reload(
            "catalog".into(),
            manifest.build_id.clone(),
            1,
            Some("pruned-build".into()),
            DevLeaseReloadReason::BuildGone,
        )
    );
    assert!(matches!(
        broadcasts.try_recv(),
        Err(broadcast::error::TryRecvError::Empty)
    ));
    server.close().unwrap();
}

#[test]
fn running_federation_socket_acknowledges_current_and_reloads_only_invalid_lease() {
    let _network_guard = lock_network_test();
    let root = tempfile::Builder::new()
        .prefix("wake-dev-federation-lease-ws-")
        .tempdir()
        .unwrap();
    std::fs::create_dir_all(root.path().join("src")).unwrap();
    let entry = root.path().join("src/container.js");
    std::fs::write(&entry, "export const containerReady = true;").unwrap();
    let reservation = TcpListener::bind(("127.0.0.1", 0)).unwrap();
    let port = reservation.local_addr().unwrap().port();
    drop(reservation);
    let server = start(
        root.path(),
        port,
        ServeOptions {
            entry,
            quiet: true,
            federation: FederationBuildOptions {
                enabled: true,
                container_name: "catalog".to_owned(),
                browser_target: "chromium>=120".to_owned(),
                remote_entry_template: Some(format!(
                    "export const wakeDevBuildId={};",
                    serde_json::to_string(FEDERATION_BUILD_ID_PLACEHOLDER).unwrap()
                )),
                ..FederationBuildOptions::default()
            },
            ..ServeOptions::default()
        },
    )
    .unwrap();
    let manifest_response = http_get(port, "/wake-federation.json");
    let (_, manifest_body) = manifest_response.split_once("\r\n\r\n").unwrap();
    let manifest: wake_federation_contract::Manifest = serde_json::from_str(manifest_body).unwrap();

    actix_web::rt::System::new().block_on(async {
        let url = format!("ws://127.0.0.1:{port}/__wake_federation_updates?remote=catalog");
        let (_, mut socket) = awc::Client::new().ws(url).connect().await.unwrap();
        let lease = serde_json::to_string(&DevLeaseMessage::lease(
            "catalog".into(),
            vec![manifest.build_id.clone()],
        ))
        .unwrap();
        socket
            .send(awc::ws::Message::Text(lease.into()))
            .await
            .unwrap();
        let ack = socket.next().await.unwrap().unwrap();
        let awc::ws::Frame::Text(ack) = ack else {
            panic!("expected lease ack text frame, got {ack:?}");
        };
        assert_eq!(
            serde_json::from_slice::<DevLeaseMessage>(&ack).unwrap(),
            DevLeaseMessage::lease_ack(
                "catalog".into(),
                vec![manifest.build_id.clone()],
                manifest.build_id.clone(),
                1,
            )
        );

        let invalid = serde_json::to_string(&DevLeaseMessage::lease(
            "catalog".into(),
            vec!["not-retained".into()],
        ))
        .unwrap();
        socket
            .send(awc::ws::Message::Text(invalid.into()))
            .await
            .unwrap();
        let reload = socket.next().await.unwrap().unwrap();
        let awc::ws::Frame::Text(reload) = reload else {
            panic!("expected full reload text frame, got {reload:?}");
        };
        assert_eq!(
            serde_json::from_slice::<DevLeaseMessage>(&reload).unwrap(),
            DevLeaseMessage::full_reload(
                "catalog".into(),
                manifest.build_id.clone(),
                1,
                Some("not-retained".into()),
                DevLeaseReloadReason::BuildGone,
            )
        );
    });
    server.close().unwrap();
}

#[test]
fn default_html_has_hooks() {
    let h = default_html("/docs/", Some("rc-grid"), false);
    assert!(h.contains("/__wake/client.js"));
    assert!(h.contains("/docs/bundle.js"));
    assert!(h.contains("id=\"root\""));
    assert!(h.contains("window.__WAKE_MOUNT__=\"rc-grid\""));
    assert!(!h.contains("@wake/federation/bootstrap.mjs"));
    assert!(h.contains("<script defer src=\"/docs/bundle.js\"></script>"));
}

#[test]
fn federation_bootstrap_is_the_single_ordered_application_entry() {
    let html = default_html("/docs/", Some("rc-grid"), true);
    assert!(
        html.contains(
            "<script type=\"module\" src=\"/docs/@wake/federation/bootstrap.mjs\"></script>"
        ),
        "{html}"
    );
    assert_eq!(html.matches("<script type=\"module\"").count(), 1, "{html}");
    assert!(!html.contains("src=\"/docs/bundle.js\""), "{html}");
    assert!(!html.contains("standalone.mjs"), "{html}");
}

#[test]
fn federation_bootstrap_route_uses_javascript_mime() {
    let _network_guard = lock_network_test();
    let root = tempfile::Builder::new()
        .prefix("wake-dev-federation-bootstrap-")
        .tempdir()
        .unwrap();
    std::fs::create_dir_all(root.path().join("src")).unwrap();
    let entry = root.path().join("src/index.js");
    std::fs::write(&entry, "globalThis.__wake_app_loaded = true;").unwrap();
    let reservation = TcpListener::bind(("127.0.0.1", 0)).unwrap();
    let port = reservation.local_addr().unwrap().port();
    drop(reservation);
    let server = start(
        root.path(),
        port,
        ServeOptions {
            entry,
            quiet: true,
            federation: FederationBuildOptions {
                bootstrap: Some("globalThis.__wake_broker_ready = true;".to_string()),
                ..test_federation_options("app")
            },
            ..ServeOptions::default()
        },
    )
    .unwrap();

    let html = http_get(port, "/");
    let bootstrap = http_get(port, "/@wake/federation/bootstrap.mjs");
    assert!(html.contains("/@wake/federation/bootstrap.mjs"), "{html}");
    assert!(!html.contains("src=\"/bundle.js\""), "{html}");
    assert!(
        bootstrap
            .to_ascii_lowercase()
            .contains("content-type: text/javascript"),
        "{bootstrap}"
    );
    assert!(bootstrap.contains("globalThis.__wake_broker_ready = true;"));
    assert!(
        bootstrap.contains("await import(new URL('../../bundle.js',import.meta.url).href);"),
        "{bootstrap}"
    );
    server.close().unwrap();
}

#[test]
fn federation_publish_hook_emits_the_structured_server_event() {
    let _network_guard = lock_network_test();
    let root = tempfile::Builder::new()
        .prefix("wake-dev-federation-publish-")
        .tempdir()
        .unwrap();
    std::fs::create_dir_all(root.path().join("src")).unwrap();
    let entry = root.path().join("src/index.js");
    std::fs::write(&entry, "export const ready = true;").unwrap();
    let reservation = TcpListener::bind(("127.0.0.1", 0)).unwrap();
    let port = reservation.local_addr().unwrap().port();
    drop(reservation);
    let events = Arc::new(Mutex::new(Vec::<ServerEvent>::new()));
    let captured = Arc::clone(&events);
    let server = start(
        root.path(),
        port,
        ServeOptions {
            entry,
            quiet: true,
            event_handler: Some(Arc::new(move |event| {
                captured.lock().unwrap().push(event);
            })),
            federation: test_federation_options("catalog"),
            ..ServeOptions::default()
        },
    )
    .unwrap();
    let mut update = DevUpdate::new(
        "catalog".into(),
        Some("old".into()),
        "new".into(),
        3,
        DevUpdateAction::TypesOnly,
    );
    update.changed_exposes = vec!["./Button".into()];
    update.types_hash = Some("types-3".to_string());

    server.publish_federation_update(update).unwrap();

    assert!(events.lock().unwrap().iter().any(|event| matches!(
        event,
        ServerEvent::FederationUpdated {
            remote,
            old_build_id: Some(old_build_id),
            new_build_id,
            changed_exposes,
            types_hash: Some(types_hash),
            action: DevUpdateAction::TypesOnly,
        } if remote == "catalog"
            && old_build_id == "old"
            && new_build_id == "new"
            && changed_exposes == &["./Button"]
            && types_hash == "types-3"
    )));
    server.close().unwrap();
}

#[test]
fn html_changes_are_watched() {
    assert!(is_watched_ext("html"));
}

#[test]
fn native_worker_watch_updates_and_recovers_outside_src() {
    let _network_guard = lock_network_test();
    let root = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(root.path().join("src")).unwrap();
    std::fs::create_dir_all(root.path().join("scripts/monaco-workers")).unwrap();
    let entry = root.path().join("src/index.js");
    let worker = root.path().join("scripts/monaco-workers/editor.js");
    std::fs::write(
        &entry,
        "new Worker(new URL('../scripts/monaco-workers/editor.js',import.meta.url));",
    )
    .unwrap();
    std::fs::write(&worker, "self.postMessage('first-worker');").unwrap();
    let reservation = TcpListener::bind(("127.0.0.1", 0)).unwrap();
    let port = reservation.local_addr().unwrap().port();
    drop(reservation);
    let events = Arc::new(Mutex::new(Vec::new()));
    let captured = events.clone();
    let server = start(
        root.path(),
        port,
        ServeOptions {
            entry,
            quiet: true,
            event_handler: Some(Arc::new(move |event| captured.lock().unwrap().push(event))),
            ..ServeOptions::default()
        },
    )
    .unwrap();
    let name = regex::Regex::new(r"editor\.[a-f0-9]+\.js").unwrap();
    let first = http_get(port, "/bundle.js");
    let first_name = name
        .find(&first)
        .unwrap_or_else(|| {
            panic!(
                "Worker URL missing from entry response: {first}; events: {:?}",
                events.lock().unwrap()
            )
        })
        .as_str()
        .to_owned();
    assert!(http_get(port, &format!("/{first_name}")).contains("first-worker"));
    std::fs::remove_file(&worker).unwrap();
    let deadline = Instant::now() + Duration::from_secs(10);
    while Instant::now() < deadline && !events.lock().unwrap().iter().any(|event| matches!(event,
            ServerEvent::Diagnostics { diagnostics, .. } if diagnostics.iter().any(|d| d.code.as_deref() == Some("WAKE0304")))) {
            std::thread::sleep(Duration::from_millis(30));
        }
    assert!(events.lock().unwrap().iter().any(|event| matches!(event,
            ServerEvent::Diagnostics { diagnostics, .. } if diagnostics.iter().any(|d| d.code.as_deref() == Some("WAKE0304")))));
    std::fs::write(&worker, "self.postMessage('recovered-worker');").unwrap();
    let deadline = Instant::now() + Duration::from_secs(10);
    let recovered = loop {
        let response = http_get(port, "/bundle.js");
        if let Some(found) = name.find(&response)
            && found.as_str() != first_name
        {
            break found.as_str().to_owned();
        }
        assert!(
            Instant::now() < deadline,
            "Worker did not recover: {response}"
        );
        std::thread::sleep(Duration::from_millis(30));
    };
    assert!(http_get(port, &format!("/{recovered}")).contains("recovered-worker"));
    server.close().unwrap();
}

#[test]
fn request_paths_reject_encoded_and_backslash_traversal() {
    assert_eq!(
        safe_request_relative("assets/a.png"),
        Some("assets/a.png".into())
    );
    assert!(safe_request_relative("../secret").is_none());
    assert!(safe_request_relative("%2e%2e/secret").is_none());
    assert!(safe_request_relative("assets%5csecret").is_none());
    assert!(safe_request_relative("assets\\secret").is_none());
}

#[test]
fn lazy_mounts_build_once_and_route_by_the_longest_base_path() {
    let _network_guard = lock_network_test();
    let root = tempfile::Builder::new()
        .prefix("wake-dev-mount-site-")
        .tempdir()
        .unwrap();
    let workspace = tempfile::Builder::new()
        .prefix("wake-dev-mount-workspace-")
        .tempdir()
        .unwrap();
    std::fs::create_dir_all(root.path().join("src")).unwrap();
    std::fs::create_dir_all(workspace.path().join("src")).unwrap();
    std::fs::write(
        root.path().join("src/index.js"),
        "globalThis.__site_marker = 'site';",
    )
    .unwrap();
    std::fs::write(
        workspace.path().join("src/index.js"),
        "globalThis.__workspace_marker = 'rc-grid';",
    )
    .unwrap();
    let reservation = TcpListener::bind(("127.0.0.1", 0)).unwrap();
    let port = reservation.local_addr().unwrap().port();
    drop(reservation);
    let events = Arc::new(Mutex::new(Vec::<ServerEvent>::new()));
    let captured = Arc::clone(&events);
    let server = start(
        root.path(),
        port,
        ServeOptions {
            entry: root.path().join("src/index.js"),
            quiet: true,
            event_handler: Some(Arc::new(move |event| {
                captured.lock().unwrap().push(event);
            })),
            mounts: vec![MountedServeOptions {
                html_template: None,
                name: "rc-grid".to_string(),
                root: workspace.path().to_path_buf(),
                base_path: "/components/rc-grid/workbench/".to_string(),
                loading: DevLoading::Lazy,
                entry: workspace.path().join("src/index.js"),
                file_system: None,
                resolve_options: ResolveOptions::default(),
                define: Vec::new(),
                target_env: TargetEnv::default(),
                typescript_files: Vec::new(),
                script: Default::default(),
                auto_import_style: Default::default(),
                jsx_import_source: "@crab-dev/aot-dom".to_string(),
                watch_interests: vec![WatchInterest::tree(workspace.path().join("src"))],
                refresh: None,
                federation: FederationBuildOptions::default(),
            }],
            ..ServeOptions::default()
        },
    )
    .unwrap();

    let site_route = http_get(port, "/components/rc-grid/");
    assert!(site_route.starts_with("HTTP/1.1 200"), "{site_route}");
    assert!(site_route.contains("window.__WAKE_MOUNT__=\"\""));

    let first = std::thread::spawn(move || http_get(port, "/components/rc-grid/workbench/"));
    let second =
        std::thread::spawn(move || http_get(port, "/components/rc-grid/workbench/bundle.js"));
    let first = first.join().unwrap();
    let second = second.join().unwrap();
    assert!(first.starts_with("HTTP/1.1 200"), "{first}");
    assert!(first.contains("window.__WAKE_MOUNT__=\"rc-grid\""));
    assert!(second.starts_with("HTTP/1.1 200"), "{second}");
    assert!(second.contains("__workspace_marker"));
    let source_map = second
        .lines()
        .find_map(|line| {
            let (key, value) = line.split_once(':')?;
            key.eq_ignore_ascii_case("SourceMap")
                .then_some(value.trim())
        })
        .expect("mounted script advertises a map");
    assert!(source_map.starts_with("/components/rc-grid/workbench/bundle.js.map?wake_map="));
    let response = http_get(port, source_map);
    assert!(response.starts_with("HTTP/1.1 200"), "{response}");
    assert!(response.contains("__workspace_marker"));
    assert!(!response.contains("__site_marker"));

    let missing = http_get(port, "/components/rc-grid/workbench/missing.js");
    assert!(missing.starts_with("HTTP/1.1 404"), "{missing}");
    let captured = events.lock().unwrap();
    assert_eq!(
        captured
            .iter()
            .filter(|event| matches!(
                event,
                ServerEvent::Rebuilt {
                    initial: true,
                    workspace: Some(workspace),
                    ..
                } if workspace == "rc-grid"
            ))
            .count(),
        1
    );
    assert!(captured.iter().any(|event| matches!(
        event,
        ServerEvent::WorkspaceState {
            total: 1,
            loaded: 1,
            failed: 0,
            ..
        }
    )));
    drop(captured);
    server.close().unwrap();
}

#[test]
fn many_lazy_mount_descriptors_do_not_build_at_startup() {
    let _network_guard = lock_network_test();
    let root = tempfile::Builder::new()
        .prefix("wake-dev-many-lazy-")
        .tempdir()
        .unwrap();
    std::fs::create_dir_all(root.path().join("src")).unwrap();
    std::fs::write(
        root.path().join("src/index.js"),
        "export const site = true;",
    )
    .unwrap();
    let mounts = (0..51)
        .map(|index| MountedServeOptions {
            html_template: None,
            name: format!("rc-{index:02}"),
            root: root.path().to_path_buf(),
            base_path: format!("/components/rc-{index:02}/workbench/"),
            loading: DevLoading::Lazy,
            entry: root.path().join("src/index.js"),
            file_system: None,
            resolve_options: ResolveOptions::default(),
            define: Vec::new(),
            target_env: TargetEnv::default(),
            typescript_files: Vec::new(),
            script: Default::default(),
            auto_import_style: Default::default(),
            jsx_import_source: "@crab-dev/aot-dom".to_string(),
            watch_interests: vec![WatchInterest::tree(root.path().join("src"))],
            refresh: None,
            federation: FederationBuildOptions::default(),
        })
        .collect();
    let reservation = TcpListener::bind(("127.0.0.1", 0)).unwrap();
    let port = reservation.local_addr().unwrap().port();
    drop(reservation);
    let events = Arc::new(Mutex::new(Vec::<ServerEvent>::new()));
    let captured = Arc::clone(&events);
    let server = start(
        root.path(),
        port,
        ServeOptions {
            entry: root.path().join("src/index.js"),
            quiet: true,
            mounts,
            event_handler: Some(Arc::new(move |event| {
                captured.lock().unwrap().push(event);
            })),
            ..ServeOptions::default()
        },
    )
    .unwrap();
    let captured = events.lock().unwrap();
    assert_eq!(
        captured
            .iter()
            .filter(|event| matches!(
                event,
                ServerEvent::Rebuilt {
                    workspace: Some(_),
                    ..
                }
            ))
            .count(),
        0,
        "the startup coverage Rescan must not eagerly build lazy mounts"
    );
    assert_eq!(
        captured
            .iter()
            .filter(|event| matches!(
                event,
                ServerEvent::Rebuilt {
                    workspace: None,
                    ..
                }
            ))
            .count(),
        2,
        "the primary app builds its initial and post-registration Rescan generations"
    );
    assert!(captured.iter().any(|event| matches!(
        event,
        ServerEvent::WorkspaceState {
            total: 51,
            loaded: 0,
            failed: 0,
            ..
        }
    )));
    drop(captured);
    server.close().unwrap();
}

#[test]
#[allow(clippy::result_large_err)]
fn lazy_candidate_is_registered_but_not_materialized_until_first_request() {
    let _network_guard = lock_network_test();
    let root = tempfile::Builder::new()
        .prefix("wake-dev-lazy-candidate-site-")
        .tempdir()
        .unwrap();
    let workspace = tempfile::Builder::new()
        .prefix("wake-dev-lazy-candidate-workspace-")
        .tempdir()
        .unwrap();
    std::fs::create_dir_all(root.path().join("src")).unwrap();
    std::fs::create_dir_all(workspace.path().join("src")).unwrap();
    std::fs::write(
        root.path().join("src/index.js"),
        "export const site = true;",
    )
    .unwrap();
    std::fs::write(
        workspace.path().join("src/index.js"),
        "export const workspace = true;",
    )
    .unwrap();
    let reservation = TcpListener::bind(("127.0.0.1", 0)).unwrap();
    let port = reservation.local_addr().unwrap().port();
    drop(reservation);
    let materializations = Arc::new(AtomicUsize::new(0));
    let completed = Arc::new(Mutex::new(Vec::new()));
    let refresh_materializations = Arc::clone(&materializations);
    let refresh_completed = Arc::clone(&completed);
    let candidate_interest = workspace.path().join("candidate-source");
    let refresh: RefreshMount = Arc::new(move |current, _| {
        let plan = current.clone();
        let materializations = Arc::clone(&refresh_materializations);
        let completed = Arc::clone(&refresh_completed);
        let preliminary = WatchInterest::tree(candidate_interest.clone());
        Ok(DevMountRefresh::Candidate(DevMountCandidate::new(
            vec![preliminary.clone()],
            move || {
                materializations.fetch_add(1, Ordering::SeqCst);
                Ok(DevMountMaterialization {
                    plan,
                    watch_interests: vec![preliminary],
                    generated_paths: Vec::new(),
                })
            },
            move |outcome| completed.lock().unwrap().push(outcome),
        )))
    });
    let server = start(
        root.path(),
        port,
        ServeOptions {
            entry: root.path().join("src/index.js"),
            quiet: true,
            mounts: vec![MountedServeOptions {
                html_template: None,
                name: "lazy".to_owned(),
                root: workspace.path().to_path_buf(),
                base_path: "/lazy/".to_owned(),
                loading: DevLoading::Lazy,
                entry: workspace.path().join("src/index.js"),
                resolve_options: ResolveOptions::default(),
                define: Vec::new(),
                target_env: TargetEnv::default(),
                typescript_files: Vec::new(),
                script: Default::default(),
                auto_import_style: Default::default(),
                jsx_import_source: "@crab-dev/aot-dom".to_owned(),
                file_system: None,
                watch_interests: Vec::new(),
                refresh: Some(refresh),
                federation: FederationBuildOptions::default(),
            }],
            ..ServeOptions::default()
        },
    )
    .unwrap();

    assert_eq!(materializations.load(Ordering::SeqCst), 0);
    assert!(completed.lock().unwrap().is_empty());
    let response = http_get(port, "/lazy/bundle.js");
    assert!(response.starts_with("HTTP/1.1 200"), "{response}");
    assert_eq!(materializations.load(Ordering::SeqCst), 1);
    assert_eq!(*completed.lock().unwrap(), vec![RefreshOutcome::Committed]);
    server.close().unwrap();
}

#[test]
#[allow(clippy::result_large_err)]
fn lazy_load_rejection_registers_new_recovery_interest_before_returning() {
    let _network_guard = lock_network_test();
    let root = tempfile::Builder::new()
        .prefix("wake-dev-lazy-rejected-site-")
        .tempdir()
        .unwrap();
    let workspace = tempfile::Builder::new()
        .prefix("wake-dev-lazy-rejected-workspace-")
        .tempdir()
        .unwrap();
    std::fs::create_dir_all(root.path().join("src")).unwrap();
    std::fs::create_dir_all(workspace.path().join("src")).unwrap();
    std::fs::write(
        root.path().join("src/index.js"),
        "export const site = true;",
    )
    .unwrap();
    std::fs::write(
        workspace.path().join("src/index.js"),
        "export const workspace = true;",
    )
    .unwrap();
    let reservation = TcpListener::bind(("127.0.0.1", 0)).unwrap();
    let port = reservation.local_addr().unwrap().port();
    drop(reservation);

    let calls = Arc::new(AtomicUsize::new(0));
    let outcomes = Arc::new(Mutex::new(Vec::new()));
    let recovery_file = workspace.path().join("recovery/control.token");
    let refresh_calls = Arc::clone(&calls);
    let refresh_outcomes = Arc::clone(&outcomes);
    let refresh_recovery_file = recovery_file.clone();
    let plan = DevMountPlan {
        html_template: None,
        entry: workspace.path().join("src/index.js"),
        resolve_options: ResolveOptions::default(),
        define: Vec::new(),
        target_env: TargetEnv::default(),
        typescript_files: Vec::new(),
        script: Default::default(),
        auto_import_style: Default::default(),
        jsx_import_source: "@crab-dev/aot-dom".to_owned(),
        file_system: Arc::new(OsFileSystem),
    };
    let refresh: DeferredRefreshMount =
        Arc::new(
            move |_| match refresh_calls.fetch_add(1, Ordering::SeqCst) {
                0 => Ok(DevMountRefresh::Invalidate {
                    generated_paths: Vec::new(),
                }),
                1 => Ok(DevMountRefresh::RejectedCandidate {
                    watch_interests: vec![WatchInterest::exact_file(&refresh_recovery_file)],
                    diagnostic: Diagnostic::error("missing recovery control")
                        .with_code("WAKE_TEST_RECOVERY"),
                }),
                _ => {
                    let plan = plan.clone();
                    let recovery_interest =
                        WatchInterest::exact_file(refresh_recovery_file.clone());
                    let completed = Arc::clone(&refresh_outcomes);
                    Ok(DevMountRefresh::Candidate(DevMountCandidate::new(
                        vec![recovery_interest.clone()],
                        move || {
                            Ok(DevMountMaterialization {
                                plan,
                                watch_interests: vec![recovery_interest],
                                generated_paths: Vec::new(),
                            })
                        },
                        move |outcome| completed.lock().unwrap().push(outcome),
                    )))
                }
            },
        );
    let server = start(
        root.path(),
        port,
        ServeOptions {
            entry: root.path().join("src/index.js"),
            quiet: true,
            deferred_mounts: vec![DeferredMountedServeOptions {
                name: "lazy".to_owned(),
                root: workspace.path().to_path_buf(),
                base_path: "/lazy/".to_owned(),
                watch_interests: Vec::new(),
                refresh,
                validation: DeferredValidation::OnChange,
                federation: FederationBuildOptions::default(),
            }],
            ..ServeOptions::default()
        },
    )
    .unwrap();
    assert_eq!(calls.load(Ordering::SeqCst), 1);

    let response = http_get(port, "/lazy/bundle.js");
    assert!(!response.starts_with("HTTP/1.1 200"), "{response}");
    assert_eq!(calls.load(Ordering::SeqCst), 2);

    std::fs::create_dir_all(recovery_file.parent().unwrap()).unwrap();
    std::fs::write(&recovery_file, "ready").unwrap();
    let deadline = Instant::now() + Duration::from_secs(3);
    while calls.load(Ordering::SeqCst) < 3 && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(20));
    }
    assert!(
        calls.load(Ordering::SeqCst) >= 3,
        "the rejected candidate's new exact interest was not registered"
    );
    let mut response = String::new();
    while Instant::now() < deadline {
        response = http_get(port, "/lazy/bundle.js");
        if response.starts_with("HTTP/1.1 200") {
            break;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    assert!(response.starts_with("HTTP/1.1 200"), "{response}");
    assert!(
        outcomes
            .lock()
            .unwrap()
            .contains(&RefreshOutcome::Committed)
    );
    server.close().unwrap();
}

#[test]
#[allow(clippy::result_large_err)]
fn demand_validation_waits_for_requests_and_observes_latest_control() {
    let _network_guard = lock_network_test();
    let root = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(root.path().join("src")).unwrap();
    std::fs::write(root.path().join("src/index.js"), "export default 'shell';").unwrap();
    std::fs::write(
        root.path().join("src/before.js"),
        "export default 'before';",
    )
    .unwrap();
    std::fs::write(
        root.path().join("src/after.js"),
        "export default 'fresh-demand-control';",
    )
    .unwrap();
    let control = root.path().join("entry.txt");
    std::fs::write(&control, "before").unwrap();
    let calls = Arc::new(AtomicUsize::new(0));
    let observed_calls = Arc::clone(&calls);
    let observed_root = root.path().to_path_buf();
    let observed_control = control.clone();
    let refresh: DeferredRefreshMount = Arc::new(move |_| {
        observed_calls.fetch_add(1, Ordering::SeqCst);
        let selected = std::fs::read_to_string(&observed_control).unwrap();
        let plan = DevMountPlan {
            html_template: None,
            entry: observed_root.join(format!("src/{selected}.js")),
            resolve_options: ResolveOptions::default(),
            define: Vec::new(),
            target_env: TargetEnv::default(),
            typescript_files: Vec::new(),
            script: Default::default(),
            auto_import_style: Default::default(),
            jsx_import_source: "@crab-dev/aot-dom".into(),
            file_system: Arc::new(OsFileSystem),
        };
        Ok(DevMountRefresh::Candidate(DevMountCandidate::new(
            vec![WatchInterest::exact_file(&observed_control)],
            move || {
                Ok(DevMountMaterialization {
                    plan,
                    watch_interests: Vec::new(),
                    generated_paths: Vec::new(),
                })
            },
            |_| {},
        )))
    });
    let reservation = TcpListener::bind(("127.0.0.1", 0)).unwrap();
    let port = reservation.local_addr().unwrap().port();
    drop(reservation);
    let server = start(
        root.path(),
        port,
        ServeOptions {
            entry: root.path().join("src/index.js"),
            quiet: true,
            deferred_mounts: vec![DeferredMountedServeOptions {
                name: "demand".into(),
                root: root.path().to_path_buf(),
                base_path: "/demand/".into(),
                watch_interests: vec![WatchInterest::exact_file(&control)],
                refresh,
                validation: DeferredValidation::OnRequest,
                federation: FederationBuildOptions::default(),
            }],
            ..ServeOptions::default()
        },
    )
    .unwrap();
    assert_eq!(
        calls.load(Ordering::SeqCst),
        0,
        "an unrequested entry must not probe configuration"
    );
    std::fs::write(&control, "after").unwrap();
    let response = http_get(port, "/demand/bundle.js");
    assert!(response.starts_with("HTTP/1.1 200") && response.contains("fresh-demand-control"));
    assert!(http_get(port, "/demand/bundle.js").starts_with("HTTP/1.1 200"));
    server.close().unwrap();
}

#[test]
#[allow(clippy::result_large_err)]
fn startup_rescan_failure_is_not_reported_as_ready() {
    let _network_guard = lock_network_test();
    let root = tempfile::Builder::new()
        .prefix("wake-dev-startup-rescan-failure-")
        .tempdir()
        .unwrap();
    std::fs::create_dir_all(root.path().join("src")).unwrap();
    std::fs::write(root.path().join("src/index.js"), "export default 1;").unwrap();
    let reservation = TcpListener::bind(("127.0.0.1", 0)).unwrap();
    let port = reservation.local_addr().unwrap().port();
    drop(reservation);

    let result = start(
        root.path(),
        port,
        ServeOptions {
            entry: root.path().join("src/index.js"),
            quiet: true,
            refresh: Some(Arc::new(|_, invalidation| {
                assert!(invalidation.is_rescan());
                Ok(DevMountRefresh::RestartRequired {
                    reason: "startup configuration changed".to_owned(),
                })
            })),
            ..ServeOptions::default()
        },
    );
    let error = match result {
        Ok(server) => {
            server.close().unwrap();
            panic!("startup must remain behind the failed Rescan fence")
        }
        Err(error) => error,
    };
    assert!(error.to_string().contains("startup configuration changed"));
}

#[test]
#[allow(clippy::result_large_err)]
fn startup_candidate_rescan_builds_once_after_registration() {
    let _network_guard = lock_network_test();
    let root = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(root.path().join("src")).unwrap();
    std::fs::write(
        root.path().join("src/index.js"),
        "import './leaf.js'; export default 1;",
    )
    .unwrap();
    std::fs::write(root.path().join("src/leaf.js"), "console.log('leaf');").unwrap();
    let reservation = TcpListener::bind(("127.0.0.1", 0)).unwrap();
    let port = reservation.local_addr().unwrap().port();
    drop(reservation);
    let events = Arc::new(Mutex::new(Vec::new()));
    let captured = Arc::clone(&events);
    let server = start(
        root.path(),
        port,
        ServeOptions {
            entry: root.path().join("src/index.js"),
            quiet: true,
            refresh: Some(Arc::new(|plan, _| {
                let plan = plan.clone();
                Ok(DevMountRefresh::Candidate(DevMountCandidate::new(
                    Vec::new(),
                    move || {
                        Ok(DevMountMaterialization {
                            plan,
                            watch_interests: Vec::new(),
                            generated_paths: Vec::new(),
                        })
                    },
                    |_| {},
                )))
            })),
            event_handler: Some(Arc::new(move |event| {
                if let ServerEvent::Rebuilt {
                    updated_modules,
                    cached_modules,
                    ..
                } = event
                {
                    captured
                        .lock()
                        .unwrap()
                        .push((updated_modules, cached_modules));
                }
            })),
            ..ServeOptions::default()
        },
    )
    .unwrap();
    server.close().unwrap();
    assert_eq!(
        *events.lock().unwrap(),
        vec![(2, 0)],
        "the authoritative startup Rescan should be the only build"
    );
}

#[test]
fn standalone_dev_prunes_unused_exports_but_keeps_effects() {
    let _guard = lock_network_test();
    let root = tempfile::tempdir().unwrap();
    let entry = root.path().join("index.js");
    std::fs::write(&entry, "import { live } from './a.js'; console.log(live)").unwrap();
    std::fs::write(
        root.path().join("a.js"),
        "console.log('keep-effect'); export const live='keep-value'; export function unused(){return 'dead-marker'}",
    )
    .unwrap();
    let port = TcpListener::bind(("127.0.0.1", 0))
        .unwrap()
        .local_addr()
        .unwrap()
        .port();
    let _server = start(
        root.path(),
        port,
        ServeOptions {
            entry,
            quiet: true,
            ..ServeOptions::default()
        },
    )
    .unwrap();
    let js = http_get(port, "/bundle.js");
    assert!(js.contains("keep-effect") && js.contains("keep-value"));
    assert!(!js.contains("dead-marker"));
}

#[test]
fn worker_disk_cache_corruption_warns_and_repairs_before_startup_ready() {
    let _network_guard = lock_network_test();
    let root = tempfile::tempdir().unwrap();
    let entry = root.path().join("index.js");
    let cache = root.path().join(".wake/worker-cache");
    std::fs::write(&entry, "new Worker(new URL('./task.js',import.meta.url));").unwrap();
    std::fs::write(root.path().join("task.js"), "self.postMessage('ready');").unwrap();
    let run = || {
        let port = TcpListener::bind(("127.0.0.1", 0))
            .unwrap()
            .local_addr()
            .unwrap()
            .port();
        let events = Arc::new(Mutex::new(Vec::new()));
        let captured = Arc::clone(&events);
        let server = start(
            root.path(),
            port,
            ServeOptions {
                entry: entry.clone(),
                worker_cache_dir: Some(cache.clone()),
                quiet: true,
                event_handler: Some(Arc::new(move |event| captured.lock().unwrap().push(event))),
                ..ServeOptions::default()
            },
        )
        .unwrap();
        let bundle = http_get(port, "/bundle.js");
        let name = regex::Regex::new(r"task\.[a-f0-9]+\.js").unwrap();
        let asset = http_get(port, &format!("/{}", name.find(&bundle).unwrap().as_str()));
        assert!(asset.contains("postMessage"));
        server.close().unwrap();
        let events = events.lock().unwrap();
        assert_eq!(
            events
                .iter()
                .filter(|e| matches!(e, ServerEvent::Rebuilt { .. }))
                .count(),
            1
        );
        let warnings: usize = events
            .iter()
            .filter_map(|event| match event {
                ServerEvent::Diagnostics { diagnostics, .. } => Some(
                    diagnostics
                        .iter()
                        .filter(|d| d.code.as_deref() == Some("WAKE_CACHE") && !d.is_error())
                        .count(),
                ),
                _ => None,
            })
            .sum();
        (
            bundle.split_once("\r\n\r\n").unwrap().1.to_owned(),
            asset.split_once("\r\n\r\n").unwrap().1.to_owned(),
            warnings,
        )
    };
    let (original, asset, warnings) = run();
    assert_eq!(warnings, 0);
    let snapshot = std::fs::read_dir(&cache)
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .find(|path| path.extension().is_some_and(|ext| ext == "bin"))
        .unwrap();
    std::fs::write(&snapshot, b"broken").unwrap();
    assert_eq!(run(), (original.clone(), asset.clone(), 1));
    assert_eq!(run(), (original, asset, 0));
}

#[test]
fn proxy_matches_and_rewrites() {
    let p = CompiledProxy::compile(ProxyRule {
        connect_timeout_ms: None,
        request_timeout_ms: None,
        ws: false,
        context: vec!["/api".to_string()],
        target: "http://localhost:8080".to_string(),
        path_rewrite: vec![("^/api".to_string(), "".to_string())],
        change_origin: true,
    });
    assert!(p.matches("/api/users"));
    assert!(p.matches("/api"));
    assert!(!p.matches("/static/app.js"));
    // pathRewrite 去掉 /api 前缀。
    assert_eq!(p.rewrite("/api/users"), "/users");
    assert_eq!(p.rewrite("/other"), "/other");
}

#[test]
fn proxy_waits_for_slow_json_headers() {
    for request_timeout_ms in [None, Some(0), Some(15_000)] {
        actix_web::rt::System::new().block_on(async {
            use std::io::{Read as _, Write as _};
            let listener = std::net::TcpListener::bind(("127.0.0.1", 0)).unwrap();
            let address = listener.local_addr().unwrap();
            let backend = std::thread::spawn(move || {
                let (mut socket, _) = listener.accept().unwrap();
                socket.set_read_timeout(Some(Duration::from_secs(10))).unwrap();
                let mut request = Vec::new();
                while !request.ends_with(b"\r\n\r\n") {
                    let mut byte = [0];
                    socket.read_exact(&mut byte).unwrap();
                    request.push(byte[0]);
                }
                assert!(request.starts_with(b"POST /api/slow "));
                let mut body = [0; 2];
                socket.read_exact(&mut body).unwrap();
                assert_eq!(&body, b"{}");
                std::thread::sleep(Duration::from_millis(6200));
                let _ = socket.write_all(b"HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: 11\r\nConnection: close\r\n\r\n{\"ok\":true}");
            });
            let proxy = CompiledProxy::compile(ProxyRule { connect_timeout_ms: None, request_timeout_ms,
                ws: false, context: vec!["/api".into()], target: format!("http://{address}"),
                path_rewrite: vec![], change_origin: true,
            });
            let request = actix_web::test::TestRequest::post().uri("/api/slow").to_http_request();
            let response = tokio::time::timeout(Duration::from_secs(12), forward(&request, web::Bytes::from_static(b"{}"), &proxy)).await.unwrap();
            backend.join().unwrap();
            assert_eq!(response.status(), actix_web::http::StatusCode::OK);
            assert_eq!(actix_web::body::to_bytes(response.into_body()).await.unwrap().as_ref(), b"{\"ok\":true}");
        });
    }
}

#[test]
fn proxy_streams_the_first_event_before_upstream_eof() {
    actix_web::rt::System::new().block_on(async {
        use actix_web::body::MessageBody as _;
        use std::io::{Read as _, Write as _};
        let listener = std::net::TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let address = listener.local_addr().unwrap();
        let (release, released) = std::sync::mpsc::channel();
        let backend = std::thread::spawn(move || {
            let (mut socket, _) = listener.accept().unwrap();
            let mut request = Vec::new();
            while !request.ends_with(b"\r\n\r\n") {
                assert!(request.len() < 8192);
                let mut byte = [0];
                socket.read_exact(&mut byte).unwrap();
                request.push(byte[0]);
            }
            std::thread::sleep(Duration::from_millis(6200));
            socket.write_all(b"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nTransfer-Encoding: chunked\r\nConnection: close, x-private\r\nx-private: hidden\r\nSet-Cookie: a=1\r\nSet-Cookie: b=2\r\n\r\nD\r\ndata: first\n\n\r\n").unwrap();
            let _ = released.recv_timeout(Duration::from_secs(3));
            let _ = socket.write_all(b"C\r\ndata: last\n\n\r\n0\r\n\r\n");
        });
        let proxy = CompiledProxy::compile(ProxyRule { connect_timeout_ms: None, request_timeout_ms: None,
            ws: false,
            context: vec!["/api".into()], target: format!("http://{address}"),
            path_rewrite: vec![], change_origin: false,
        });
        let request = actix_web::test::TestRequest::get().uri("/api/stream").to_http_request();
        let response = forward(&request, web::Bytes::new(), &proxy).await;
        assert_eq!(response.headers().get_all("set-cookie").count(), 2);
        assert!(!response.headers().contains_key("x-private"));
        let mut body = std::pin::pin!(response.into_body());
        let first = futures_util::future::poll_fn(|cx| body.as_mut().poll_next(cx)).await.unwrap().unwrap();
        assert_eq!(first.as_ref(), b"data: first\n\n");
        release.send(()).unwrap();
        backend.join().unwrap();
        });
}

#[test]
fn proxy_websocket_relays_frames_and_closes() {
    use futures_util::SinkExt as _;
    actix_web::rt::System::new().block_on(async {
            async fn echo(req: HttpRequest, body: web::Payload) -> Result<HttpResponse, actix_web::Error> {
                assert_eq!(req.path(), "/echo");
                assert_eq!(req.query_string(), "token=test");
                let (response, mut session, stream) = actix_ws::handle_with_protocols(&req, body, &["inspector"])?;
                let mut stream = stream.max_frame_size(1024 * 1024);
                actix_web::rt::spawn(async move {
                    while let Some(Ok(message)) = stream.next().await {
                        match message {
                            actix_ws::Message::Text(value) => { if session.text(value).await.is_err() { break; } }
                            actix_ws::Message::Binary(value) => { if session.binary(value).await.is_err() { break; } }
                            actix_ws::Message::Ping(value) => { if session.pong(&value).await.is_err() { break; } }
                            actix_ws::Message::Close(reason) => { let _ = session.close(reason).await; break; }
                            _ => break,
                        }
                    }
                });
                Ok(response)
            }
            let listener = std::net::TcpListener::bind(("127.0.0.1", 0)).unwrap();
            let upstream = listener.local_addr().unwrap();
            let backend = HttpServer::new(|| App::new().default_service(web::to(echo))).workers(1).listen(listener).unwrap().run();
            let backend_handle = backend.handle();
            actix_web::rt::spawn(backend);
            let root = tempfile::tempdir().unwrap();
            std::fs::write(root.path().join("index.js"), "export const ready = true;").unwrap();
            let reservation = std::net::TcpListener::bind(("127.0.0.1", 0)).unwrap();
            let port = reservation.local_addr().unwrap().port(); drop(reservation);
            let server = start(root.path(), port, ServeOptions {
                entry: root.path().join("index.js"), quiet: true,
                proxy: vec![ProxyRule { connect_timeout_ms: None, request_timeout_ms: None, context: vec!["/api".into()], target: format!("http://{upstream}"), ws: true, change_origin: true, path_rewrite: vec![("^/api".into(), "".into())] }, ProxyRule { connect_timeout_ms: None, request_timeout_ms: None, context: vec!["/disabled".into()], target: format!("http://{upstream}"), ws: false, change_origin: true, path_rewrite: vec![] }],
                ..ServeOptions::default()
            }).unwrap();
            let disabled = awc::Client::default().ws(format!("ws://127.0.0.1:{port}/disabled")).connect().await;
            assert!(matches!(disabled, Err(awc::error::WsClientError::InvalidResponseStatus(status)) if status == actix_web::http::StatusCode::FORBIDDEN));
            let (response, mut socket) = awc::Client::default().ws(format!("ws://127.0.0.1:{port}/api/echo?token=test")).protocols(["inspector"]).max_frame_size(1024 * 1024).connect().await.unwrap();
            assert_eq!(response.headers().get("sec-websocket-protocol").unwrap(), "inspector");
            socket.send(awc::ws::Message::Text("hello".into())).await.unwrap();
            assert!(matches!(socket.next().await.unwrap().unwrap(), awc::ws::Frame::Text(value) if value == "hello"));
            socket.send(awc::ws::Message::Binary(web::Bytes::from_static(b"binary"))).await.unwrap();
            assert!(matches!(socket.next().await.unwrap().unwrap(), awc::ws::Frame::Binary(value) if value == "binary"));
            let large = "x".repeat(256 * 1024);
            socket.send(awc::ws::Message::Text(large.clone().into())).await.unwrap();
            assert!(matches!(tokio::time::timeout(Duration::from_secs(2), socket.next()).await.unwrap().unwrap().unwrap(), awc::ws::Frame::Text(value) if value.as_ref() == large.as_bytes()));
            socket.send(awc::ws::Message::Ping(web::Bytes::from_static(b"probe"))).await.unwrap();
            assert!(matches!(socket.next().await.unwrap().unwrap(), awc::ws::Frame::Pong(value) if value == "probe"));
            let reason = awc::ws::CloseReason { code: awc::ws::CloseCode::Normal, description: Some("finished".into()) };
            socket.send(awc::ws::Message::Close(Some(reason.clone()))).await.unwrap();
            assert!(matches!(tokio::time::timeout(Duration::from_secs(2), socket.next()).await.unwrap(), Some(Ok(awc::ws::Frame::Close(Some(received)))) if received == reason));
            let (_, mut socket) = awc::Client::default().ws(format!("ws://127.0.0.1:{port}/api/echo?token=test")).protocols(["inspector"]).connect().await.unwrap();
            let started = Instant::now();
            std::thread::spawn(move || server.close()).join().unwrap().unwrap();
            assert!(started.elapsed() < Duration::from_secs(2));
            assert!(tokio::time::timeout(Duration::from_secs(2), socket.next()).await.is_ok());
            let rebound = std::net::TcpListener::bind(("127.0.0.1", port)).unwrap(); drop(rebound);
            backend_handle.stop(false).await;
        });
}

#[test]
fn proxy_multi_context() {
    let p = CompiledProxy::compile(ProxyRule {
        connect_timeout_ms: None,
        request_timeout_ms: None,
        ws: false,
        context: vec!["/api".to_string(), "/auth".to_string()],
        target: "http://localhost:9000".to_string(),
        path_rewrite: vec![],
        change_origin: false,
    });
    assert!(p.matches("/api/x"));
    assert!(p.matches("/auth/login"));
    assert!(!p.matches("/assets/x"));
    // 无 rewrite → 原样。
    assert_eq!(p.rewrite("/api/x"), "/api/x");
}
#[test]
fn adaptive_watch_quiet_only_shortens_simple_source_writes() {
    let path = (PathBuf::from("src/app.tsx"), false);
    let mut events = vec![path.clone()];
    assert_eq!(watch_quiet(&events, false), Duration::from_millis(25));
    events.push(path.clone());
    assert_eq!(watch_quiet(&events, false), Duration::from_millis(35));
    assert_eq!(watch_quiet(&events, true), WATCH_SETTLE_QUIET);
    events.push(path.clone());
    assert_eq!(watch_quiet(&events, false), WATCH_SETTLE_QUIET);
    for other in [(PathBuf::from("src/b.ts"), false), (path.0.clone(), true)] {
        assert_eq!(
            watch_quiet(&[path.clone(), other], false),
            WATCH_SETTLE_QUIET
        );
    }
    for event in [(PathBuf::from("package.json"), false), (path.0, true)] {
        assert_eq!(watch_quiet(&[event], false), WATCH_SETTLE_QUIET);
    }
    assert_eq!(watch_quiet(&[], true), WATCH_SETTLE_QUIET);
}

#[test]
fn module_updates_use_the_existing_reload_channel() {
    let runtime = client_runtime();
    assert!(runtime.contains(r#"m.type === "module""#));
    assert!(!runtime.contains("eval("));
    assert!(!runtime.contains("new Function("));
}

#[test]
fn module_patch_requires_same_graph_and_single_changed_factory() {
    let fs = Arc::new(MemoryFileSystem::from_files([
        ("index.js", "import('./page.js');"),
        (
            "page.js",
            "import './dep.js'; module.hot.accept(); console.log(1);",
        ),
        ("dep.js", "console.log('dep');"),
    ]));
    let mut session = BuildSession::new(
        fs.clone(),
        BundlerBuildOptions {
            module_hot: true,
            code_splitting: true,
            ..Default::default()
        },
    );
    let mut build = |files: &[&str]| {
        session.invalidate_paths(&files.iter().map(PathBuf::from).collect::<Vec<_>>(), false);
        let (out, deferred) = session.build_for_dev_server_shared(BuildRequest::new("index.js"));
        assert!(!out.has_errors(), "{:?}", out.diagnostics);
        let mut bundle = bundle_state_from_output(&out);
        bundle.deferred = deferred;
        bundle
    };
    let mut prior = PublishedMountGeneration {
        bundle: build(&[]),
        ..Default::default()
    };
    fs.insert(
        "page.js",
        "import './dep.js'; module.hot.accept(); console.log(2);",
    );
    let mut next = build(&["page.js"]);
    let msg = module_update(&prior, &mut next, "", "/").unwrap();
    assert!(msg.contains("\"type\":\"module\""));
    let (_, script) = next.patch.as_ref().unwrap();
    assert!(script.contains("console.log(2)"));
    assert!(!script.contains("console.log('dep')"));
    prior.bundle = next;
    fs.insert(
        "page.js",
        "import './dep.js'; module.hot.accept(); console.log(3);",
    );
    fs.insert("dep.js", "console.log(4);");
    let mut both = build(&["page.js", "dep.js"]);
    assert!(module_update(&prior, &mut both, "", "/").is_none());
    prior.bundle = both;
    fs.insert("page.js", "module.hot.accept(); console.log(3);");
    let mut topology = build(&["page.js"]);
    assert!(module_update(&prior, &mut topology, "", "/").is_none());
}

#[test]
fn module_patch_awaits_imports_but_never_replays_direct_top_level_await() {
    let fs = Arc::new(MemoryFileSystem::from_files([
        ("index.js", "import './page.tsx';"),
        (
            "page.tsx",
            "import './guard.js'; export function Counter(){return 1}",
        ),
        ("guard.js", "await Promise.resolve(1);"),
    ]));
    let mut session = BuildSession::new(
        fs.clone(),
        BundlerBuildOptions {
            module_hot: true,
            code_splitting: true,
            ..Default::default()
        },
    );
    let mut build = |files: &[&str]| {
        session.invalidate_paths(&files.iter().map(PathBuf::from).collect::<Vec<_>>(), false);
        let (out, deferred) = session.build_for_dev_server_shared(BuildRequest::new("index.js"));
        assert!(!out.has_errors(), "{:?}", out.diagnostics);
        let mut bundle = bundle_state_from_output(&out);
        bundle.deferred = deferred;
        bundle
    };
    let mut prior = PublishedMountGeneration {
        bundle: build(&[]),
        ..Default::default()
    };
    assert!(
        std::str::from_utf8(prior.bundle.entry_source())
            .unwrap()
            .contains("module.hot.discover")
    );
    fs.insert(
        "page.tsx",
        "import './guard.js'; export function Counter(){return 2}",
    );
    let mut next = build(&["page.tsx"]);
    assert!(module_update(&prior, &mut next, "", "/").is_some());
    assert!(next.patch.as_ref().unwrap().1.contains("async function("));
    prior.bundle = next;
    fs.insert("guard.js", "await Promise.resolve(2);");
    let mut changed_guard = build(&["guard.js"]);
    assert!(module_update(&prior, &mut changed_guard, "", "/").is_none());
}

#[test]
fn style_update_allows_only_one_runtime_sheet_reference() {
    let build = |file: &str| PublishedMountGeneration {
        bundle: BundleState {
            runtime_style: Some(file.into()),
            js: format!(r#"Object.assign(W.s, {{1:["{file}"]}});"#).into(),
            assets: [(file.to_owned(), vec![0].into())].into(),
            ..Default::default()
        },
        ..Default::default()
    };
    let old = build("a.css");
    let mut next = build("b.css").bundle;
    assert!(style_update(&old, &next, "", "/").is_some());
    assert!(style_update(&old, &next, "new", "/").is_none());
    let append = |bundle: &mut BundleState, suffix: &str| {
        bundle.js = [bundle.js.as_ref(), suffix.as_bytes()].concat().into();
    };
    append(&mut next, "console.log(1)");
    assert!(style_update(&old, &next, "", "/").is_none());
    let mut old = old;
    append(&mut old.bundle, r#""a.css""#);
    let mut next = build("b.css").bundle;
    append(&mut next, r#""a.css""#);
    assert!(style_update(&old, &next, "", "/").is_none());
}

#[test]
fn paged_responses_pin_generation_and_keep_normal_build_filenames() {
    use actix_web::body::{BodySize, MessageBody};
    for lazy in [false, true] {
        let fs = Arc::new(MemoryFileSystem::default());
        let mut source = String::new();
        for id in 0..1024 {
            source.push_str(&format!("import './m{id}.js';"));
            fs.insert(format!("m{id}.js"), format!("console.log('初版{id}');"));
        }
        fs.insert("app.js", source);
        fs.insert(
            "index.js",
            if lazy {
                "import('./app.js');"
            } else {
                "import './app.js';"
            },
        );
        let req = BuildRequest::new("index.js");
        let options = BundlerBuildOptions {
            module_hot: true,
            code_splitting: true,
            tree_shaking: true,
            source_map: true,
            ..Default::default()
        };
        let mut session = BuildSession::new(fs.clone(), options.clone());
        let reference = BuildSession::new(fs.clone(), options).build_current(req.clone());
        let (out, chunk) = session.build_for_dev_server(req.clone());
        let chunk = chunk.unwrap();
        let original = reference
            .chunks
            .iter()
            .find(|c| c.chunk_id == chunk.id())
            .unwrap();
        assert_eq!(chunk.id() != 0, lazy);
        if lazy {
            assert!(out.chunks.iter().any(|c| c.file_name == original.file_name));
        } else {
            assert_eq!(out.entry().file_name, "bundle.js");
            let map = out.entry().source_map.as_ref().unwrap();
            assert_eq!(
                serde_json::from_str::<serde_json::Value>(map).unwrap()["file"],
                "bundle.js"
            );
        }
        let response = paged_javascript_response(chunk.clone(), Some("/test.js.map"));
        assert_eq!(response.headers().get("SourceMap").unwrap(), "/test.js.map");
        assert_eq!(
            response.body().size(),
            BodySize::Sized(original.code.len() as u64)
        );
        let normal = session.build_current_ref(req.clone());
        assert_eq!(normal.entry().file_name, reference.entry().file_name);
        assert_eq!(normal.entry().source_map, reference.entry().source_map);
        fs.insert("m0.js", "console.log('下一版');");
        session.invalidate_paths(&["m0.js".into()], false);
        let (_, new) = session.build_for_dev_server(req);
        let mut next = vec![];
        new.unwrap().write_to(&mut next).unwrap();
        assert!(String::from_utf8(next).unwrap().contains("下一版"));
        let body = actix_web::rt::System::new()
            .block_on(actix_web::body::to_bytes(response.into_body()))
            .unwrap();
        assert_eq!(&body[..], original.code.as_bytes());
        assert!(!chunk.is_materialized());
    }
}

#[test]
fn a10_late_cancelled_and_failed_fragment_writes_preserve_complete_generations() {
    let fs = Arc::new(MemoryFileSystem::default());
    let mut entry = String::new();
    for id in 0..1024 {
        entry.push_str(&format!("import './m{id}.js';"));
        fs.insert(format!("m{id}.js"), format!("console.log({id});"));
    }
    fs.insert("index.js", entry);
    let mut session = BuildSession::new(
        fs.clone(),
        BundlerBuildOptions {
            module_hot: true,
            code_splitting: true,
            source_map: true,
            ..Default::default()
        },
    );
    let mut build = |label: &str| {
        fs.insert("m0.js", format!("console.log('{label}');"));
        session.invalidate_paths(&["m0.js".into()], false);
        let (out, deferred) = session.build_for_dev_server_shared(BuildRequest::new("index.js"));
        assert!(!out.has_errors(), "{:?}", out.diagnostics);
        let mut bundle = bundle_state_from_output(&out);
        bundle.deferred = deferred;
        assert_eq!(bundle.deferred.as_ref().unwrap().id(), 0);
        PublishedMountCandidate {
            bundle,
            html: label.into(),
            federation: None,
        }
    };
    let first = build("first");
    let old = first.bundle.deferred.clone().unwrap();
    let retained_map = first.bundle.maps["bundle.js.map"].ready().clone();
    let published = Arc::new(RwLock::new(PublishedMountGeneration::default()));
    published.write().unwrap().install(first);
    let failed = Arc::new(AtomicU64::new(0));
    let stop = Arc::new(StopSignal::new());
    let lease = WatchBackendLease::new(1, failed.clone(), stop.clone());
    let late = build("late");
    let (ready_tx, ready_rx) = mpsc::channel();
    let (resume_tx, resume_rx) = mpsc::channel();
    let writer = {
        let lease = lease.clone();
        let published = published.clone();
        std::thread::spawn(move || {
            // Stop the producer immediately before its final fragment.
            let pending = late.bundle.deferred.as_ref().unwrap();
            let mut index = 0;
            while pending.part(index + 1).is_some() {
                index += 1;
            }
            ready_tx.send(()).unwrap();
            resume_rx.recv().unwrap();
            assert!(pending.part(index).is_some());
            commit_watch_backend_publication(&lease, None, RefreshOutcome::Committed, || {
                published.write().unwrap().install(late)
            })
        })
    };
    ready_rx.recv_timeout(Duration::from_secs(5)).unwrap();
    let mut partial = vec![0; old.byte_len() - 1];
    assert_eq!(
        old.write_to(&mut partial[..]).unwrap_err().kind(),
        std::io::ErrorKind::WriteZero
    );
    assert_eq!(published.read().unwrap().html, "first");

    lease.revoke();
    let current = WatchBackendLease::new(2, failed, stop.clone());
    let latest = build("latest");
    let expected_map = latest.bundle.maps["bundle.js.map"].ready().clone();
    current
        .commit(|| published.write().unwrap().install(latest))
        .unwrap();
    resume_tx.send(()).unwrap();
    assert!(matches!(
        writer.join().unwrap(),
        Err(WatchCommitRejected::BackendLost)
    ));

    let cancelled = build("cancelled");
    stop.request();
    assert!(matches!(
        current.commit(|| published.write().unwrap().install(cancelled)),
        Err(WatchCommitRejected::Stopped)
    ));
    let snapshot = published.read().unwrap();
    assert_eq!(snapshot.html, "latest");
    assert_eq!(snapshot.bundle.maps["bundle.js.map"].ready(), &expected_map);
    assert_ne!(retained_map, expected_map);
    for (chunk, label) in [
        (&old, "first"),
        (snapshot.bundle.deferred.as_ref().unwrap(), "latest"),
    ] {
        let mut bytes = Vec::new();
        chunk.write_to(&mut bytes).unwrap();
        assert_eq!(bytes.len(), chunk.byte_len());
        assert!(String::from_utf8(bytes).unwrap().contains(label));
        assert!(!chunk.is_materialized());
    }
}

#[test]
fn delayed_source_map_request_resolves_the_generation_that_served_the_script() {
    use actix_web::test::{TestRequest, call_service, init_service, read_body};
    actix_web::rt::System::new().block_on(async {
        let published = Arc::new(RwLock::new(PublishedMountGeneration::default()));
        let mount = Arc::new(MountedAppState {
            name: None,
            base_path: "/app/".into(),
            published: published.clone(),
            public_dir: PathBuf::new(),
            federation_tx: broadcast::channel(1).0,
            loading: Arc::new(MountLoadingState::new(
                0,
                MountLoadPhase::Loaded,
                mpsc::channel().0,
            )),
        });
        let state = AppState {
            mounts: Arc::new(vec![mount]),
            tx: broadcast::channel(1).0,
            proxies: Arc::new(Vec::new()),
            stop: Arc::new(StopSignal::new()),
        };
        let app = init_service(
            App::new()
                .app_data(web::Data::new(state))
                .default_service(web::route().to(serve_default)),
        )
        .await;
        let install = |label: &'static str| {
            let bytes = web::Bytes::from_static(label.as_bytes());
            published.write().unwrap().install(PublishedMountCandidate {
                bundle: BundleState {
                    js: bytes.clone(),
                    chunks: [("lazy.js".into(), bytes.clone())].into(),
                    maps: [
                        ("bundle.js.map".into(), MapBody::Ready(bytes.clone())),
                        ("lazy.js.map".into(), MapBody::Ready(bytes)),
                    ]
                    .into(),
                    ..Default::default()
                },
                html: String::new(),
                federation: None,
            });
        };
        install("first");
        let mut urls = Vec::new();
        for route in ["/app/bundle.js", "/app/lazy.js"] {
            let script = call_service(&app, TestRequest::get().uri(route).to_request()).await;
            urls.push(
                script
                    .headers()
                    .get("SourceMap")
                    .unwrap()
                    .to_str()
                    .unwrap()
                    .to_owned(),
            );
            assert_eq!(read_body(script).await, "first");
        }
        install("second");
        for url in &urls {
            let map = call_service(&app, TestRequest::get().uri(url).to_request()).await;
            assert_eq!(read_body(map).await, "first", "{url}");
        }
        install("third");
        for url in &urls {
            let map = call_service(&app, TestRequest::get().uri(url).to_request()).await;
            assert_eq!(map.status(), actix_web::http::StatusCode::GONE, "{url}");
        }
        let current = call_service(
            &app,
            TestRequest::get().uri("/app/bundle.js.map").to_request(),
        )
        .await;
        assert_eq!(read_body(current).await, "third");
    });
}
