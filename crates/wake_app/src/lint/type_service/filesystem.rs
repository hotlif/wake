//! Frozen, read-only filesystem callbacks with resolver-owned PnP installation queries.
use super::super::module_snapshot::SnapshotFs;
use crate::{CancellationToken, WakeError};
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use wake_common::{FileSystem, fs::normalize};
use wake_resolver::{NodeModulesPath, NodeModulesView, ResolutionContext, ResolutionEnvironment};

struct Projection {
    context: ResolutionContext,
    volume: PathBuf,
    prefix: PathBuf,
}

pub(super) struct TypeFileSystem {
    snapshot: Arc<SnapshotFs>,
    environment: ResolutionEnvironment,
    view: NodeModulesView,
    namespace: tempfile::TempDir,
    projections: Vec<Projection>,
}

fn failure(message: impl std::fmt::Display) -> WakeError {
    WakeError::new("WAKE_LINT_ANALYSIS", format!("Type filesystem: {message}"))
}

fn missing(error: &io::Error) -> bool {
    matches!(
        error.kind(),
        io::ErrorKind::NotFound | io::ErrorKind::NotADirectory | io::ErrorKind::IsADirectory
    )
}

fn key(path: &Path) -> PathBuf {
    let path = normalize(path).into_os_string();
    #[cfg(windows)]
    let path = {
        let mut path = path;
        path.make_ascii_lowercase();
        path
    };
    path.into()
}

impl TypeFileSystem {
    pub(super) fn new(
        base: Arc<dyn FileSystem>,
        overlays: BTreeMap<PathBuf, Arc<str>>,
        root: &Path,
        cancellation: CancellationToken,
    ) -> Result<Self, WakeError> {
        let snapshot = Arc::new(SnapshotFs::new(base, overlays, cancellation)?);
        let environment = ResolutionEnvironment::new(snapshot.clone());
        let view = environment.node_modules_view(root).map_err(failure)?;
        snapshot.check()?;
        Ok(Self {
            snapshot,
            environment,
            view,
            namespace: tempfile::Builder::new()
                .prefix("wake-lint-types-")
                .tempdir()
                .map_err(failure)?,
            projections: Vec::new(),
        })
    }

    pub(super) fn backend(
        &self,
        root: &Path,
        compiler: &str,
    ) -> Result<super::backend::Backend, WakeError> {
        self.snapshot.check()?;
        let result = super::backend::Backend::locate(&self.environment, root, compiler);
        self.snapshot.check()?;
        result
    }

    pub(super) fn observed_paths(&self) -> Vec<PathBuf> {
        self.snapshot
            .observed_paths()
            .into_iter()
            .map(|path| self.environment.watch_path(&path))
            .collect()
    }

    fn resolve(&self, path: &Path) -> Result<(NodeModulesPath, NodeModulesView), WakeError> {
        let normalized = normalize(path);
        let path_key = key(&normalized);
        for projection in &self.projections {
            if path_key.starts_with(key(&projection.prefix)) {
                let suffix: PathBuf = normalized
                    .components()
                    .skip(projection.prefix.components().count())
                    .collect();
                let actual = projection.volume.join(suffix);
                let view = self.view.in_context(projection.context.clone());
                return Ok((view.resolve(&actual).map_err(failure)?, view));
            }
        }
        let view = self.view.clone();
        if path_key.starts_with(key(self.namespace.path())) {
            return Ok((NodeModulesPath::Missing, view));
        }
        Ok((view.resolve(path).map_err(failure)?, view))
    }

    fn canonical(
        &mut self,
        actual: PathBuf,
        context: ResolutionContext,
    ) -> Result<PathBuf, WakeError> {
        let physical = self
            .environment
            .context_for_issuer(&actual)
            .map_err(failure)?;
        if context == physical {
            return Ok(actual);
        }
        let volume = actual
            .ancestors()
            .last()
            .filter(|path| path.is_absolute())
            .ok_or_else(|| failure("expected an absolute canonical path"))?
            .to_owned();
        let index = match self.projections.iter().position(|projection| {
            projection.context == context && key(&projection.volume) == key(&volume)
        }) {
            Some(index) => index,
            None => {
                if self.projections.len() >= 256 {
                    return Err(failure("authority/volume projection budget exceeded"));
                }
                let index = self.projections.len();
                self.projections.push(Projection {
                    context,
                    volume: volume.clone(),
                    prefix: self.namespace.path().join(index.to_string()),
                });
                index
            }
        };
        Ok(self.projections[index]
            .prefix
            .join(actual.strip_prefix(&volume).map_err(failure)?))
    }

    pub(super) fn callback(&mut self, method: &str, params: &Value) -> Result<Value, WakeError> {
        self.snapshot.check()?;
        let result = self.query(method, params);
        // Boolean PnP/filesystem methods cannot hide latched cancellation, budgets or I/O.
        self.snapshot.check()?;
        result
    }

    fn query(&mut self, method: &str, params: &Value) -> Result<Value, WakeError> {
        if !matches!(
            method,
            "readFile" | "fileExists" | "directoryExists" | "getAccessibleEntries" | "realpath"
        ) {
            return Err(failure("unsupported callback"));
        }
        let text = params
            .as_str()
            .filter(|text| !text.contains('\0'))
            .ok_or_else(|| failure("expected a path string"))?;
        let requested = normalize(Path::new(text));
        if !requested.is_absolute() {
            return Err(failure("callback paths must be absolute"));
        }
        let (resolved, view) = self.resolve(&requested)?;
        let (path, context) = match resolved {
            NodeModulesPath::Missing => {
                return Ok(match method {
                    "readFile" => json!({"content":null}),
                    "getAccessibleEntries" => json!({"files":[],"directories":[]}),
                    "realpath" => json!(requested),
                    _ => json!(false),
                });
            }
            NodeModulesPath::Directory(names) => {
                return Ok(match method {
                    "readFile" => json!({"content":null}),
                    "getAccessibleEntries" => json!({"files":[],"directories":names}),
                    "realpath" => json!(requested),
                    "directoryExists" => json!(true),
                    _ => json!(false),
                });
            }
            NodeModulesPath::Native(path) => {
                let context = view.context_for_issuer(&path).map_err(failure)?;
                (path, context)
            }
            NodeModulesPath::Projected { path, context } => (path, context),
        };
        let fs = self.environment.file_system();
        Ok(match method {
            "readFile" => match fs.read_to_string(&path) {
                Ok(text) => json!({"content":text}),
                Err(error) if missing(&error) => json!({"content":null}),
                Err(error) => return Err(failure(error).at(&path)),
            },
            "fileExists" | "directoryExists" => {
                // PnP's legacy boolean probes suppress ZIP decoding errors. A checked lookup
                // must distinguish a missing entry from an unreadable installation snapshot.
                match fs.canonicalize(&path) {
                    Ok(_) => json!(if method == "fileExists" {
                        fs.is_file(&path)
                    } else {
                        fs.is_dir(&path)
                    }),
                    Err(error) if missing(&error) => json!(false),
                    Err(error) => return Err(failure(error).at(&path)),
                }
            }
            "realpath" => {
                let canonical = match fs.canonicalize(&path) {
                    Ok(canonical) => normalize(&canonical),
                    Err(error) if missing(&error) => path,
                    Err(error) => return Err(failure(error).at(&path)),
                };
                let context = view
                    .in_context(context)
                    .context_for_issuer(&canonical)
                    .map_err(failure)?;
                json!(self.canonical(canonical, context)?)
            }
            "getAccessibleEntries" => {
                let entries = match fs.read_dir(&path) {
                    Ok(entries) => entries,
                    Err(error) if missing(&error) => Vec::new(),
                    Err(error) => return Err(failure(error).at(&path)),
                };
                let mut files = Vec::new();
                let mut directories = Vec::new();
                for child in entries {
                    self.snapshot.check()?;
                    let name = child
                        .file_name()
                        .and_then(|name| name.to_str())
                        .ok_or_else(|| failure("directory entry is not UTF-8"))?;
                    if fs.is_dir(&child) {
                        directories.push(name.to_owned());
                    } else if fs.is_file(&child) {
                        files.push(name.to_owned());
                    }
                }
                files.sort();
                files.dedup();
                directories.sort();
                directories.dedup();
                json!({"files":files,"directories":directories})
            }
            _ => unreachable!(),
        })
    }
}

#[cfg(test)]
mod tests;
