use super::{GeneratedFiles, commit_with_generated};
use crate::{BuildOptions, CancellationToken, ProjectOptions, WakeError, build};
use std::cell::Cell;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::mpsc;

type Inspector = Box<dyn FnOnce(&Path)>;
thread_local! {
    static INSPECTOR: Cell<Option<Inspector>> = const { Cell::new(None) };
}

pub(super) fn inspect_staging(stage: &Path) {
    if let Some(inspect) = INSPECTOR.take() {
        inspect(stage);
    }
}

fn options(root: &Path) -> BuildOptions {
    fs::write(root.join(wake_config::CONFIG_FILE), "").unwrap();
    BuildOptions {
        project: ProjectOptions {
            cwd: Some(root.to_path_buf()),
            ..Default::default()
        },
        entry: Some(root.join("entry.js")),
        outdir: Some(root.join("dist")),
        ..Default::default()
    }
}

#[test]
fn application_publishes_generated_bytes_without_staging_a_second_copy() {
    let project = tempfile::tempdir().unwrap();
    let root = project.path();
    fs::write(root.join("entry.js"), "console.log('published-once')").unwrap();
    let (send, receive) = mpsc::channel();
    let entry = if cfg!(feature = "experimental-isolated-chunks") {
        "bundle.js"
    } else {
        "assets/startup/bundle.js"
    };
    INSPECTOR.set(Some(Box::new(move |stage| {
        let script = stage.join(entry);
        send.send((
            fs::metadata(&script).unwrap().len(),
            fs::OpenOptions::new().write(true).open(&script).is_err(),
        ))
        .unwrap();
    })));
    build(options(root), &CancellationToken::default()).unwrap();
    let script = fs::read_to_string(root.join("dist").join(entry)).unwrap();
    assert!(script.contains("published-once"));
    assert_eq!(
        receive.try_recv().unwrap(),
        (0, true),
        "the staging name must be reserved without a writable copy of the JS"
    );
}

#[test]
fn unexpected_staged_copy_of_a_reservation_cannot_be_published() {
    let project = tempfile::tempdir().unwrap();
    let root = project.path();
    fs::write(root.join("entry.js"), "console.log('safe')").unwrap();
    fs::create_dir(root.join("public")).unwrap();
    fs::write(root.join("public/asset.txt"), "asset").unwrap();
    let options = BuildOptions {
        source_map: true,
        ..options(root)
    };
    build(options.clone(), &CancellationToken::default()).unwrap();
    let script = fs::read(root.join("dist/bundle.js")).unwrap();
    assert!(root.join("dist/bundle.js.map").exists());
    assert!(root.join("dist/asset.txt").exists());
    fs::write(root.join("entry.js"), "console.log('should not commit')").unwrap();
    INSPECTOR.set(Some(Box::new(|stage| {
        let empty = fs::read(stage.join("bundle.js")).unwrap();
        assert!(empty.is_empty());
        fs::write(stage.join("extra.js"), empty).unwrap();
    })));
    let error = build(options, &CancellationToken::default()).unwrap_err();
    assert_eq!(error.code, "WAKE_OUTPUT_COLLISION");
    assert_eq!(fs::read(root.join("dist/bundle.js")).unwrap(), script);
    assert!(!root.join("dist/extra.js").exists());
}

fn publish(
    stage: &Path,
    target: &Path,
    generated: GeneratedFiles<'_>,
    fail_after: Option<usize>,
) -> Result<(), WakeError> {
    commit_with_generated(
        stage,
        target,
        None,
        "application",
        ".wake-app-backup-",
        || Ok(generated),
        fail_after,
    )
}

#[test]
fn mixed_stage_preserves_identical_files_and_rolls_back_partial_installs() {
    let target = tempfile::tempdir().unwrap();
    let script = target.path().join("a.js");
    let map = target.path().join("a.js.map");
    let stale = target.path().join("stale");
    fs::write(&script, b"old").unwrap();
    fs::write(&map, b"old map").unwrap();
    fs::write(&stale, b"old asset").unwrap();
    for fail_after in [Some(1), None, None] {
        let stage = tempfile::tempdir().unwrap();
        let mut generated = GeneratedFiles::default();
        generated.write(&stage.path().join("a.js"), b"new").unwrap();
        generated
            .write(&stage.path().join("a.js.map"), b"new map")
            .unwrap();
        fs::write(stage.path().join("asset"), b"disk").unwrap();
        assert_eq!(generated.files.len(), 2);
        generated
            .expected
            .extend(["a.js", "a.js.map", "asset"].map(PathBuf::from));
        // A live handle may deny replacement on Windows. Hold one only on the
        // last publish, where the destination must remain untouched.
        let previous = (fs::read(&script).unwrap() == b"new")
            .then(|| same_file::Handle::from_path(&script).unwrap());
        let result = publish(stage.path(), target.path(), generated, fail_after);
        if fail_after.is_some() {
            assert_eq!(result.unwrap_err().code, "WAKE_IO");
            assert_eq!(fs::read(&script).unwrap(), b"old");
            assert_eq!(fs::read(&map).unwrap(), b"old map");
            assert_eq!(fs::read(&stale).unwrap(), b"old asset");
        } else {
            result.unwrap();
            assert_eq!(fs::read(&script).unwrap(), b"new");
            assert_eq!(fs::read(&map).unwrap(), b"new map");
            assert_eq!(fs::read(target.path().join("asset")).unwrap(), b"disk");
            assert!(!stale.exists());
            if let Some(previous) = previous {
                assert_eq!(previous, same_file::Handle::from_path(&script).unwrap());
            }
        }
    }
}

#[test]
fn missing_replaced_linked_or_damaged_reservation_aborts_before_mutation() {
    for damage in ["missing", "replaced", "linked", "nonempty"] {
        let stage = tempfile::tempdir().unwrap();
        let target = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();
        let script = stage.path().join("bundle.js");
        let published = target.path().join("bundle.js");
        fs::write(&published, b"previous").unwrap();
        // Allow injection of changes normally denied by the reservation's share mode.
        let pin = fs::File::create_new(&script).unwrap();
        let mut generated = GeneratedFiles::default();
        generated.files.insert(script.clone(), (b"new", pin));
        generated.expected.insert("bundle.js".into());
        match damage {
            "missing" => fs::rename(&script, outside.path().join("other")).unwrap(),
            "replaced" => {
                fs::rename(&script, outside.path().join("other")).unwrap();
                fs::write(&script, b"").unwrap();
            }
            "linked" => fs::hard_link(&script, outside.path().join("alias")).unwrap(),
            "nonempty" => fs::write(&script, b"unexpected").unwrap(),
            _ => unreachable!(),
        }
        let error = publish(stage.path(), target.path(), generated, None).unwrap_err();
        assert_eq!(error.code, "WAKE_OUTPUT_COLLISION", "{damage}");
        assert_eq!(fs::read(&published).unwrap(), b"previous");
        assert_eq!(fs::read_dir(target.path()).unwrap().count(), 1);
    }
}

#[test]
fn reserved_name_blocks_public_collision_and_excess_chunks_use_disk() {
    let stage = tempfile::tempdir().unwrap();
    let public = tempfile::tempdir().unwrap();
    let mut generated = GeneratedFiles::default();
    for index in 0..65 {
        generated
            .write(&stage.path().join(format!("chunk-{index}.js")), b"chunk")
            .unwrap();
    }
    assert_eq!(generated.files.len(), 64);
    assert_eq!(
        fs::read(stage.path().join("chunk-64.js")).unwrap(),
        b"chunk"
    );
    fs::write(public.path().join("chunk-0.js"), b"public").unwrap();
    assert!(
        crate::stage_public_assets(public.path(), stage.path(), generated.inventory(), false)
            .is_err()
    );
}
