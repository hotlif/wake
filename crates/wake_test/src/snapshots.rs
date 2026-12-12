use super::{RuntimeSnapshot, SnapshotUpdate, TestError, stable_id};
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};

use std::io::Write;
use wake_test_contract::SnapshotSummary;

pub(super) fn snapshot_path(test_path: &Path, directory: &str, project: Option<&str>) -> PathBuf {
    let file_name = test_path
        .file_name()
        .and_then(|value| value.to_str())
        .unwrap_or("test");
    let project_suffix = project
        .map(|project| format!(".{}", stable_id("project", project)))
        .unwrap_or_default();
    test_path
        .parent()
        .unwrap_or_else(|| Path::new("."))
        .join(directory)
        .join(format!("{file_name}{project_suffix}.snap"))
}

pub(super) fn load_snapshots(path: &Path) -> Result<BTreeMap<String, String>, TestError> {
    let text = match fs::read_to_string(path) {
        Ok(text) => text,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(BTreeMap::new()),
        Err(error) => {
            return Err(TestError::new(
                "WAKE_TEST_SNAPSHOT",
                format!("could not read snapshot file: {error}"),
            )
            .at(path));
        }
    };
    let mut snapshots = BTreeMap::new();
    for (index, line) in text.lines().enumerate() {
        let Some(assignment) = line.strip_prefix("exports[") else {
            continue;
        };
        let Some(assignment) = assignment.strip_suffix(';') else {
            return Err(TestError::new(
                "WAKE_TEST_SNAPSHOT",
                format!("invalid snapshot assignment on line {}", index + 1),
            )
            .at(path));
        };
        let Some((key, value)) = assignment.rsplit_once("] = ") else {
            return Err(TestError::new(
                "WAKE_TEST_SNAPSHOT",
                format!("invalid snapshot assignment on line {}", index + 1),
            )
            .at(path));
        };
        let key = serde_json::from_str::<String>(key).map_err(|error| {
            TestError::new(
                "WAKE_TEST_SNAPSHOT",
                format!("invalid snapshot key on line {}: {error}", index + 1),
            )
            .at(path)
        })?;
        let value = serde_json::from_str::<String>(value).map_err(|error| {
            TestError::new(
                "WAKE_TEST_SNAPSHOT",
                format!("invalid snapshot value on line {}: {error}", index + 1),
            )
            .at(path)
        })?;
        snapshots.insert(key, value);
    }
    Ok(snapshots)
}

pub(super) fn reconcile_snapshots(
    path: &Path,
    mut expected: BTreeMap<String, String>,
    received: &[RuntimeSnapshot],
    update: SnapshotUpdate,
) -> Result<(SnapshotSummary, Vec<String>), TestError> {
    let mut summary = SnapshotSummary::default();
    let mut failures = Vec::new();
    let mut seen = BTreeSet::new();
    let mut changed = false;
    for snapshot in received {
        seen.insert(snapshot.key.clone());
        match expected.get(&snapshot.key) {
            Some(value) if value == &snapshot.value => summary.matched += 1,
            Some(_) if update == SnapshotUpdate::All => {
                expected.insert(snapshot.key.clone(), snapshot.value.clone());
                summary.updated += 1;
                changed = true;
            }
            Some(_) => summary.unmatched += 1,
            None if update != SnapshotUpdate::None => {
                expected.insert(snapshot.key.clone(), snapshot.value.clone());
                summary.added += 1;
                changed = true;
            }
            None => summary.unmatched += 1,
        }
    }
    let obsolete = expected
        .keys()
        .filter(|key| !seen.contains(*key))
        .cloned()
        .collect::<Vec<_>>();
    if update == SnapshotUpdate::All {
        for key in &obsolete {
            expected.remove(key);
        }
        if !obsolete.is_empty() {
            changed = true;
            summary.files_removed += usize::from(expected.is_empty());
        }
    } else {
        summary.obsolete = obsolete.len();
        failures.extend(
            obsolete
                .iter()
                .map(|key| format!("Obsolete snapshot: {key}")),
        );
    }
    if changed {
        write_snapshots(path, &expected)?;
    }
    Ok((summary, failures))
}

fn write_snapshots(path: &Path, snapshots: &BTreeMap<String, String>) -> Result<(), TestError> {
    let parent = path.parent().unwrap_or_else(|| Path::new("."));
    fs::create_dir_all(parent).map_err(|error| {
        TestError::new(
            "WAKE_TEST_SNAPSHOT",
            format!("could not create snapshot directory: {error}"),
        )
        .at(parent)
    })?;
    let mut output = String::from("// Wake Snapshot v1\n\n");
    for (key, value) in snapshots {
        let key = serde_json::to_string(key).expect("snapshot keys are serializable strings");
        let value = serde_json::to_string(value).expect("snapshot values are serializable strings");
        output.push_str(&format!("exports[{key}] = {value};\n"));
    }
    let mut temporary = tempfile::Builder::new()
        .prefix(".wake-snapshot-")
        .tempfile_in(parent)
        .map_err(|error| {
            TestError::new(
                "WAKE_TEST_SNAPSHOT",
                format!("could not stage snapshot file: {error}"),
            )
            .at(path)
        })?;
    temporary
        .write_all(output.as_bytes())
        .and_then(|()| temporary.flush())
        .and_then(|()| temporary.as_file().sync_all())
        .map_err(|error| {
            TestError::new(
                "WAKE_TEST_SNAPSHOT",
                format!("could not write snapshot file: {error}"),
            )
            .at(path)
        })?;
    temporary.persist(path).map_err(|error| {
        TestError::new(
            "WAKE_TEST_SNAPSHOT",
            format!("could not replace snapshot file: {}", error.error),
        )
        .at(path)
    })?;
    Ok(())
}
