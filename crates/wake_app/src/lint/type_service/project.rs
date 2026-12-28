//! One native compiler snapshot, explicit program membership and source-bound queries.
use super::{
    filesystem::TypeFileSystem,
    transport::{Limits, Session},
    wire::{EnumMemberValues, PropertyPermissions, WireSource},
};
use crate::{CancellationToken, WakeError};
use base64::Engine as _;
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use wake_common::fs::normalize;

static NEXT_SESSION: AtomicU64 = AtomicU64::new(1);

#[derive(Clone, Copy, Debug)]
pub(super) struct ProjectId {
    session: u64,
    index: usize,
}

struct Project {
    handle: u64,
    config: PathBuf,
    files: BTreeMap<PathBuf, PathBuf>,
}

pub(super) struct TypeProject {
    process: Session,
    filesystem: TypeFileSystem,
    snapshot: u64,
    identity: u64,
    case_sensitive: bool,
    projects: Vec<Project>,
}

fn failure(message: impl std::fmt::Display) -> WakeError {
    WakeError::new("WAKE_LINT_ANALYSIS", format!("Type project: {message}"))
}

fn key(path: &Path, case_sensitive: bool) -> PathBuf {
    let mut value = normalize(path).into_os_string();
    if !case_sensitive {
        value.make_ascii_lowercase();
    }
    value.into()
}

fn absolute(value: &Value) -> Result<PathBuf, WakeError> {
    let path = value
        .as_str()
        .filter(|path| !path.contains('\0'))
        .map(Path::new)
        .filter(|path| path.is_absolute())
        .ok_or_else(|| failure("invalid absolute path in compiler response"))?;
    Ok(normalize(path))
}

impl TypeProject {
    pub(super) fn observed_paths(&self) -> Vec<PathBuf> {
        self.filesystem.observed_paths()
    }

    pub(super) fn start(
        mut filesystem: TypeFileSystem,
        root: &Path,
        compiler: &str,
        configurations: &[PathBuf],
        cancellation: CancellationToken,
    ) -> Result<Self, WakeError> {
        let root = normalize(root);
        let root = root.as_path();
        let configurations: Vec<_> = configurations.iter().map(|path| normalize(path)).collect();
        if configurations.is_empty() || configurations.len() > 64 {
            return Err(failure("expected 1–64 explicit tsconfig projects"));
        }
        for config in &configurations {
            if filesystem.callback("fileExists", &json!(config))? != true {
                return Err(failure("configuration does not exist").at(config));
            }
        }
        let backend = filesystem.backend(root, compiler)?;
        let mut process =
            Session::spawn(&backend.executable, root, cancellation, Limits::default())?;
        let initialized = process.request("initialize", Value::Null, |method, path| {
            filesystem.callback(method, path)
        })?;
        let case_sensitive = match initialized["caseSensitivity"].as_u64() {
            Some(0) => false,
            Some(1) => true,
            _ => return Err(failure("invalid initialize response")),
        };
        if key(&absolute(&initialized["currentDirectory"])?, case_sensitive)
            != key(root, case_sensitive)
        {
            return Err(failure("compiler initialized in a different directory"));
        }
        let expected: BTreeSet<_> = configurations
            .iter()
            .map(|path| key(path, case_sensitive))
            .collect();
        if expected.len() != configurations.len() {
            return Err(failure("duplicate configuration paths"));
        }
        let response = process.request(
            "createSnapshot",
            json!({"openProjects":configurations}),
            |method, path| filesystem.callback(method, path),
        )?;
        let snapshot = response["snapshot"]
            .as_u64()
            .ok_or_else(|| failure("invalid snapshot handle"))?;
        let entries = response["projects"]
            .as_array()
            .filter(|projects| !projects.is_empty() && projects.len() <= 64)
            .ok_or_else(|| failure("invalid or oversized project list"))?;
        let mut projects = Vec::new();
        let mut seen = BTreeSet::new();
        let mut handles = BTreeSet::new();
        let mut files = 0usize;
        for entry in entries {
            let config = absolute(&entry["configFileName"])?;
            let id = absolute(&entry["id"])?;
            let config_key = key(&config, case_sensitive);
            if key(&id, case_sensitive) != config_key
                || !seen.insert(config_key)
                || !entry["parsedCommandLine"]["options"].is_object()
            {
                return Err(failure("invalid or duplicate project identity"));
            }
            let roots = entry["parsedCommandLine"]["fileNames"]
                .as_array()
                .filter(|paths| paths.len() <= 100_000)
                .ok_or_else(|| failure("invalid project root list"))?;
            for path in roots {
                absolute(path)?;
            }
            let id = entry["handle"]
                .as_u64()
                .filter(|id| handles.insert(*id))
                .ok_or_else(|| failure("invalid or duplicate project handle"))?;
            for (method, label) in [
                ("getConfigFileParsingDiagnostics", "configuration"),
                ("getGlobalDiagnostics", "global environment"),
            ] {
                let diagnostics = process.request(
                    method,
                    json!({"snapshot":snapshot,"project":id}),
                    |method, path| filesystem.callback(method, path),
                )?;
                let diagnostics = diagnostics
                    .as_array()
                    .ok_or_else(|| failure("invalid diagnostics response"))?;
                for diagnostic in diagnostics {
                    let category = diagnostic["category"]
                        .as_u64()
                        .filter(|value| *value <= 3)
                        .ok_or_else(|| failure("invalid diagnostic category"))?;
                    if category == 1 {
                        let description: String =
                            diagnostic.to_string().chars().take(2048).collect();
                        return Err(failure(format!("{label} error: {description}")).at(&config));
                    }
                }
            }
            let names = process.request(
                "getSourceFileNames",
                json!({"snapshot":snapshot,"project":id}),
                |method, path| filesystem.callback(method, path),
            )?;
            let names = names
                .as_array()
                .ok_or_else(|| failure("invalid program file list"))?;
            files = files
                .checked_add(names.len())
                .filter(|count| *count <= 100_000)
                .ok_or_else(|| failure("program file identity budget exceeded"))?;
            let names = names
                .iter()
                .map(|value| absolute(value).map(|path| (key(&path, case_sensitive), path)))
                .collect::<Result<BTreeMap<_, _>, _>>()?;
            projects.push(Project {
                handle: id,
                config,
                files: names,
            });
        }
        if !expected.is_subset(&seen) {
            return Err(failure("compiler omitted a requested configuration"));
        }
        let identity = NEXT_SESSION
            .try_update(Ordering::Relaxed, Ordering::Relaxed, |value| {
                value.checked_add(1)
            })
            .map_err(|_| failure("session identity space exhausted"))?;
        Ok(Self {
            process,
            filesystem,
            snapshot,
            identity,
            case_sensitive,
            projects,
        })
    }

    pub(super) fn project_for(&self, file: &Path) -> Result<ProjectId, WakeError> {
        let file = key(file, self.case_sensitive);
        let mut candidates: Vec<_> = self
            .projects
            .iter()
            .enumerate()
            .filter(|(_, project)| project.files.contains_key(&file))
            .map(|(index, project)| {
                let directory = key(
                    project.config.parent().expect("absolute config"),
                    self.case_sensitive,
                );
                let depth = if file.starts_with(&directory) {
                    directory.components().count()
                } else {
                    0
                };
                (depth, index)
            })
            .collect();
        candidates.sort_unstable_by(|a, b| b.cmp(a));
        let Some(&(depth, index)) = candidates.first() else {
            return Err(failure("selected source belongs to no configured program").at(&file));
        };
        if candidates.get(1).is_some_and(|next| next.0 == depth) {
            return Err(failure("ambiguous program membership; select one tsconfig").at(&file));
        }
        Ok(ProjectId {
            session: self.identity,
            index,
        })
    }

    fn selected(&self, project: ProjectId) -> Result<&Project, WakeError> {
        if project.session != self.identity {
            return Err(failure("project belongs to a different type session"));
        }
        self.projects
            .get(project.index)
            .ok_or_else(|| failure("invalid project handle"))
    }

    pub(super) fn request(
        &mut self,
        project: ProjectId,
        method: &str,
        mut params: Value,
    ) -> Result<Value, WakeError> {
        let id = self.selected(project)?.handle;
        let fields = params
            .as_object_mut()
            .ok_or_else(|| failure("query parameters must be an object"))?;
        if fields.contains_key("snapshot") || fields.contains_key("project") {
            return Err(failure("query cannot replace its snapshot or project"));
        }
        fields.insert("snapshot".into(), json!(self.snapshot));
        fields.insert("project".into(), json!(id));
        self.process.request(method, params, |method, path| {
            self.filesystem.callback(method, path)
        })
    }

    pub(super) fn source<'source>(
        &mut self,
        project: ProjectId,
        file: &Path,
        source: &'source str,
    ) -> Result<WireSource<'source>, WakeError> {
        let result = (|| {
            if !self
                .selected(project)?
                .files
                .contains_key(&key(file, self.case_sensitive))
            {
                return Err(failure("source is outside the selected program").at(file));
            }
            let encoded =
                self.request(project, "getSourceFile", json!({"file":normalize(file)}))?;
            let encoded = encoded["data"]
                .as_str()
                .ok_or_else(|| failure("compiler omitted the selected source"))?;
            let bytes = base64::engine::general_purpose::STANDARD
                .decode(encoded)
                .map_err(failure)?;
            WireSource::parse(&bytes, source, file, self.case_sensitive)
        })();
        if result.is_err() {
            self.process.shutdown();
        }
        result
    }

    pub(super) fn property_permissions(
        &mut self,
        project: ProjectId,
        file: &Path,
        file_id: u64,
    ) -> Result<PropertyPermissions, WakeError> {
        // Node handles use canonical case; the program's original spelling owns sparse overlays.
        let file = self
            .selected(project)?
            .files
            .get(&key(file, self.case_sensitive))
            .cloned()
            .ok_or_else(|| failure("declaration is outside the selected program").at(file))?;
        let text = self.filesystem.callback("readFile", &json!(file))?;
        let text = text["content"]
            .as_str()
            .ok_or_else(|| failure("property declaration source is unavailable").at(&file))?;
        // `source` validates membership and exact backend text before exposing any address facts.
        let source = self.source(project, &file, text)?;
        source.verify_file(file_id)?;
        Ok(source.property_permissions())
    }

    pub(super) fn enum_member_values(
        &mut self,
        project: ProjectId,
        file: &Path,
        file_id: u64,
    ) -> Result<EnumMemberValues, WakeError> {
        let file = self
            .selected(project)?
            .files
            .get(&key(file, self.case_sensitive))
            .cloned()
            .ok_or_else(|| failure("enum declaration is outside the selected program").at(file))?;
        let text = self.filesystem.callback("readFile", &json!(file))?;
        let text = text["content"]
            .as_str()
            .ok_or_else(|| failure("enum declaration source is unavailable").at(&file))?;
        let source = self.source(project, &file, text)?;
        source.verify_file(file_id)?;
        Ok(source.enum_member_values())
    }
}

#[cfg(test)]
mod tests;
