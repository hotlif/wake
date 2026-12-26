//! Exact-file library layout for independently addressable package entries.
use super::*;
use crate::BuildResult;
use wake_bundler::library::LibraryModules;

fn io(path: &Path, error: std::io::Error) -> WakeError {
    WakeError::new("WAKE_IO", error.to_string()).at(path)
}

fn inputs(directory: &Path, files: &mut Vec<PathBuf>) -> Result<(), WakeError> {
    let metadata = std::fs::symlink_metadata(directory).map_err(|e| io(directory, e))?;
    if !metadata.is_dir() {
        return Err(
            WakeError::new("WAKE_LIBRARY_BUILD", "expected a source directory").at(directory),
        );
    }
    for entry in std::fs::read_dir(directory).map_err(|e| io(directory, e))? {
        let entry = entry.map_err(|e| io(directory, e))?;
        let path = entry.path();
        let kind = entry.file_type().map_err(|e| io(&path, e))?;
        if kind.is_symlink() {
            return Err(
                WakeError::new("WAKE_LIBRARY_BUILD", "symlink in library source tree").at(&path),
            );
        }
        if entry.file_name().to_string_lossy().starts_with('.')
            || entry.file_name() == "node_modules"
        {
            continue;
        }
        if kind.is_dir() {
            inputs(&path, files)?;
        } else if kind.is_file() && path.extension().is_some_and(|ext| ext == "ts") {
            files.push(path);
        }
    }
    Ok(())
}

#[derive(Default, Clone, Copy, Deserialize)]
#[serde(rename_all = "kebab-case")]
enum Format {
    #[default]
    Esm,
    Cjs,
    Dual,
    Node,
    NodeDefault,
}

impl Format {
    fn outputs(self) -> &'static [PreserveModuleFormat] {
        use PreserveModuleFormat::{CommonJs, EsModule};
        match self {
            Self::Esm => &[EsModule],
            Self::Cjs => &[CommonJs],
            Self::Dual | Self::Node | Self::NodeDefault => &[EsModule, CommonJs],
        }
    }
}

#[derive(Default, Deserialize)]
#[serde(default, deny_unknown_fields, rename_all = "camelCase")]
struct Config {
    out_dir: Option<PathBuf>,
    format: Format,
    overrides: BTreeMap<String, Format>,
}

fn output_directory(root: &Path, src: &Path, relative: &Path) -> Result<PathBuf, WakeError> {
    let target = crate::output_file_path(root, relative).map_err(|_| {
        WakeError::new(
            "WAKE_CONFIG",
            "outDir must be a relative directory inside the package",
        )
        .at(relative)
    })?;
    for parent in target.ancestors().take_while(|p| *p != root) {
        if parent.is_symlink() || parent == src || parent.canonicalize().is_ok_and(|p| p == src) {
            return Err(
                WakeError::new("WAKE_OUTPUT_COLLISION", "invalid module destination").at(parent),
            );
        }
    }
    Ok(target)
}

fn runtime_path(path: &Path, format: &PreserveModuleFormat) -> PathBuf {
    path.with_extension(match format {
        PreserveModuleFormat::EsModule => "mjs",
        PreserveModuleFormat::CommonJs => "cjs",
    })
}

/// Build the entire package's explicit module set in one publication transaction.
pub fn build_library_modules(
    project: ProjectOptions,
    cancellation: &CancellationToken,
) -> Result<BuildResult, WakeError> {
    cancellation.check()?;
    let start = Instant::now();
    let root = canonical_project_root(project.cwd.as_deref().unwrap_or(Path::new(".")))?;
    let src = root.join("src");
    let config_path = root.join("wake.library.json");
    let mut config: Config = match std::fs::read(&config_path) {
        Ok(bytes) => serde_json::from_slice(&bytes)
            .map_err(|e| WakeError::new("WAKE_CONFIG", e.to_string()).at(&config_path))?,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Config::default(),
        Err(e) => return Err(io(&config_path, e)),
    };
    let out_dir = match &config.out_dir {
        Some(path) => output_directory(&root, &src, path)?,
        None => root.clone(),
    };
    let mut sources = Vec::new();
    inputs(&src, &mut sources)?;
    sources.sort();
    let mut runtime = BTreeSet::new();
    let mut plans = Vec::new();
    for source in &sources {
        let relative = source.strip_prefix(&src).expect("walked src");
        let mut parent = out_dir.clone();
        for dir in relative.parent().unwrap_or(Path::new("")).components() {
            parent.push(dir);
            if parent == src || parent.is_symlink() {
                return Err(
                    WakeError::new("WAKE_OUTPUT_COLLISION", "invalid module destination")
                        .at(&parent),
                );
            }
        }
        let key = path_to_slash(relative);
        if key.ends_with(".d.ts") {
            plans.push((source, relative, None));
            continue;
        }
        let layout = config.overrides.remove(&key).unwrap_or(config.format);
        plans.push((source, relative, Some(layout)));
        for format in layout.outputs() {
            let path = runtime_path(relative, format);
            if !runtime.insert(path.clone()) {
                return Err(
                    WakeError::new("WAKE_OUTPUT_COLLISION", "duplicate module output")
                        .at(&out_dir.join(path)),
                );
            }
        }
    }
    if let Some(key) = config.overrides.keys().next() {
        return Err(
            WakeError::new("WAKE_CONFIG", format!("unknown library module: {key}"))
                .at(&config_path),
        );
    }
    if runtime.is_empty() {
        return Err(
            WakeError::new("WAKE_LIBRARY_BUILD", "no TypeScript modules under src").at(&src),
        );
    }
    let mut compiler = LibraryModules::default();
    compiler.jsx = library_jsx(&root, None)?;
    let mut outputs = Vec::new();
    let mut module_count = 0;
    for (source, relative, layout) in plans {
        cancellation.check()?;
        let body = std::fs::read_to_string(source).map_err(|e| io(source, e))?;
        let Some(layout) = layout else {
            outputs.push((out_dir.join(relative), OutputFileKind::Declaration, body));
            continue;
        };
        let formats = layout.outputs();
        let node_default = match layout {
            Format::Node => Some(false),
            Format::NodeDefault => Some(true),
            _ => None,
        };
        module_count += 1;
        let emitted = compiler
            .compile(relative, &body, formats, &runtime, node_default)
            .map_err(|e| WakeError::new("WAKE_LIBRARY_BUILD", e).at(source))?;
        for (format, code) in formats.iter().zip(emitted) {
            outputs.push((
                out_dir.join(runtime_path(relative, format)),
                OutputFileKind::Entry,
                code,
            ));
        }
        if matches!(layout, Format::Dual) {
            let mut declarations = wake_tsdoc::emit_library_declarations(&root, source)
                .map_err(|e| WakeError::new("WAKE_LIBRARY_TYPE", e.to_string()).at(source))?;
            if declarations.len() != 1 {
                return Err(WakeError::new(
                    "WAKE_LIBRARY_TYPE",
                    "dual-format modules must have self-contained declarations",
                )
                .at(source));
            }
            outputs.push((
                out_dir.join(relative.with_extension("d.ts")),
                OutputFileKind::Declaration,
                declarations.remove(0).code,
            ));
        }
    }
    compiler
        .validate()
        .map_err(|e| WakeError::new("WAKE_LIBRARY_BUILD", e).at(&src))?;
    let candidates = outputs
        .iter()
        .map(|(path, _, code)| ExactOutput::write(path, code.as_bytes()))
        .collect::<Vec<_>>();
    if config_path.exists() {
        sources.push(config_path);
    }
    cancellation.commit(|| publish_exact_outputs(&candidates, &sources))?;
    let files = outputs
        .into_iter()
        .map(|(path, kind, code)| OutputFile {
            path: path.to_string_lossy().into_owned(),
            kind,
            bytes: code.len(),
        })
        .collect();
    Ok(BuildResult {
        success: true,
        module_count,
        updated_module_count: module_count,
        cached_module_count: 0,
        duration_ms: start.elapsed().as_secs_f64() * 1000.0,
        output_dir: Some(out_dir.to_string_lossy().into_owned()),
        files,
        code: None,
        diagnostics: Vec::new(),
    })
}
