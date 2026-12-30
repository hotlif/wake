//! Reusable Wake application services.
//!
//! This crate owns project/configuration orchestration. Frontends such as the
//! Rust CLI and the Node-API addon are responsible only for argument parsing,
//! presentation, and process lifecycle.

use std::collections::{BTreeSet, HashMap};
use std::io::{Read, Write};
use std::path::{Component, Path, PathBuf};
use std::sync::{
    Arc, Mutex, RwLock,
    atomic::{AtomicBool, AtomicUsize, Ordering},
    mpsc,
};
use std::thread;
use std::time::Instant;

use ring::digest::{Context as DigestContext, SHA256};
use serde::{Deserialize, Serialize};
use wake_bundler::{
    BuildGeneration, BuildOptions as BundlerBuildOptions, BuildOutput, BuildRequest, BuildSession,
    FederationBuildPlan, FederationEntryExport, JsxOptions, ResolveOptions,
};
pub use wake_bundler::{BuildPlatform, ModuleFormat};
use wake_common::{
    Diagnostic, FileSystem, OsFileSystem, OwnedFileTree, OwnedFileTreeBuilder,
    OwnedOverlayFileSystem, ProjectedRelativePath, SourceFile,
};
use wake_dataflow_engine::worker::flow::{Completion, Flow};

pub use wake_config::{
    ContainerName, ExposeConfig, ExposeKey, ExposeMode, FederationOptions, RemoteConfig,
    ShadowMode, SharedConfig,
};
pub use wake_dev_server::{
    WatchInterest, WatchInvalidation, WatchReconcileError, WatchReconcileOutcome,
    WatchRegistrationState, WatchTreeFilter, reconcile_watch_interests,
};
pub use wake_docs::{DocsMode, DocsPresentation};
pub use wake_test_contract::protocol::WatchControl as TestWatchControl;
pub use wake_test_contract::{
    TestCaseResult, TestDiagnostic, TestEnvironmentKind, TestFailure, TestLeakKind, TestOptions,
    TestRunResult, TestStatus, TestSuiteResult, TestSuiteStatus, TestTerminationReason,
    WorkerOverride,
};
use wake_transform_ecma_env::{BrowserTarget, TargetEnv};

mod directory_output;
mod docs_test;
mod docs_workspace;
mod federation;
mod federation_init;
mod federation_lock;
mod federation_type_sync;
mod federation_type_watch;
mod federation_types;
mod library;
mod lint;
mod output;
mod test_session;
mod topology;
mod typescript;

use directory_output::{GeneratedFiles, collect_output_tree_files, commit_staged_output};
#[cfg(test)]
use directory_output::{commit_output_tree, commit_staged_output_with};
use docs_workspace::{
    DocsWorkspaceTopology, ResolvedDocsWorkspace, discover_docs_workspaces,
    docs_workspace_topology, scope_workspace_error, validate_workspace_route_mounts,
    workspace_output_relative,
};
#[cfg(test)]
use docs_workspace::{effective_workspace_base, wildcard_name_match};
pub use test_session::{TestSession, run_tests, run_tests_with_host};
use topology::{
    build_probe_topology, build_topology, build_topology_change, dev_probe_topology, dev_topology,
    dev_topology_change, docs_dev_topology, docs_probe_topology, docs_topology_change,
};

pub use docs_test::{DocsTestOptions, DocsTestViewport, test_docs, test_docs_with_host};
pub use federation_init::{
    FederationInitFileStatus, FederationInitResult, initialize_federation_types,
};
pub use federation_lock::{
    federation_project_root, generate_federation_lock, generate_project_federation_lock,
};
pub use federation_type_sync::{
    FederationTypeSyncResult, SyncedFederationTypes, sync_federation_types,
};
pub use library::{
    GenerateCssTokenOptions, GenerateCssTokenResult, GenerateDocgenOptions, GenerateDocgenResult,
    LibraryBuildOptions, LibraryBuildResult, build_library, build_library_modules,
    generate_css_token, generate_docgen,
};
pub use lint::{
    LintBaselineMode, LintBaselineOptions, LintBaselineStats, LintCacheStats, LintCheck,
    LintContext, LintDiagnosticInfo, LintDocument, LintEffectiveConfig, LintEffectiveRule,
    LintFileResult, LintFixInfo, LintFixMode, LintProjectOptions, LintProjectResult,
    LintRuleCatalog, LintSnapshot, LintStdin, LintTextEdit, LintWatchEvent, LintWatcher,
    SourceCheck, check_sources, lint_project, parse_lint_environment_argument,
    parse_lint_global_argument, parse_lint_rule_argument,
};
use output::{
    ExactOutput, RecordingFileSystem, acquire_output_commit_lock, is_output_commit_lock_path,
    publish_exact_outputs,
};
pub use output::{OutputFile, OutputFileKind};

pub const VERSION: &str = env!("CARGO_PKG_VERSION");

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct WakeError {
    pub code: String,
    pub message: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub diagnostics: Vec<DiagnosticInfo>,
}

impl WakeError {
    pub fn new(code: impl Into<String>, message: impl Into<String>) -> Self {
        Self {
            code: code.into(),
            message: message.into(),
            path: None,
            diagnostics: Vec::new(),
        }
    }

    pub fn at(mut self, path: &Path) -> Self {
        self.path = Some(path.to_string_lossy().into_owned());
        self
    }

    pub fn with_diagnostics(mut self, diagnostics: &[Diagnostic]) -> Self {
        self.diagnostics = diagnostics
            .iter()
            .map(|diagnostic| DiagnosticInfo::from_diagnostic(diagnostic, None))
            .collect();
        self
    }

    fn with_diagnostic_infos(mut self, diagnostics: Vec<DiagnosticInfo>) -> Self {
        self.diagnostics = diagnostics;
        self
    }

    pub fn cancelled() -> Self {
        Self::new("WAKE_CANCELLED", "Wake operation was cancelled")
    }

    pub fn closed(resource: &str) -> Self {
        Self::new(
            "WAKE_INTERNAL",
            format!("{resource} has already been closed"),
        )
    }
}

impl std::fmt::Display for WakeError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(formatter, "{}: {}", self.code, self.message)
    }
}

impl std::error::Error for WakeError {}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DiagnosticInfo {
    pub severity: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub code: Option<String>,
    pub message: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub start: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub end: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub location: Option<DiagnosticLocation>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub notes: Vec<String>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DiagnosticLocation {
    /// One-based source line.
    pub line: u32,
    /// One-based Unicode-scalar column.
    pub column: u32,
    /// One-based source line containing the exclusive end offset.
    pub end_line: u32,
    /// One-based Unicode-scalar column of the exclusive end offset.
    pub end_column: u32,
    /// Exact source line without its line terminator.
    pub line_text: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
}

impl DiagnosticInfo {
    pub fn from_diagnostic(value: &Diagnostic, source: Option<&SourceFile>) -> Self {
        let span = value.primary_span();
        let primary_label = value
            .labels
            .iter()
            .find(|label| label.primary)
            .or_else(|| value.labels.first());
        let location = span
            .filter(|span| {
                source.is_some_and(|source| {
                    span.lo <= span.hi
                        && span.hi <= source.len()
                        && source.src().is_char_boundary(span.lo as usize)
                        && source.src().is_char_boundary(span.hi as usize)
                })
            })
            .and_then(|span| {
                let source = source?;
                let start = source.location(span.lo);
                let end = source.location(span.hi);
                Some(DiagnosticLocation {
                    line: start.line,
                    column: start.column,
                    end_line: end.line,
                    end_column: end.column,
                    line_text: source
                        .line_text(start.line.saturating_sub(1) as usize)
                        .to_string(),
                    label: primary_label.and_then(|label| label.message.clone()),
                })
            });
        Self {
            severity: value.severity.as_str().to_string(),
            code: value.code.as_ref().map(ToString::to_string),
            message: value.message.clone(),
            path: value.path.clone(),
            start: span.map(|span| span.lo),
            end: span.map(|span| span.hi),
            location,
            notes: value.notes.clone(),
        }
    }
}

fn diagnostic_infos(
    diagnostics: &[Diagnostic],
    root: &Path,
    file_system: &dyn FileSystem,
) -> Vec<DiagnosticInfo> {
    let mut sources = HashMap::<String, Option<SourceFile>>::new();
    diagnostics
        .iter()
        .map(|diagnostic| {
            let source = diagnostic.path.as_deref().and_then(|path| {
                sources
                    .entry(path.to_string())
                    .or_insert_with(|| {
                        let path_buf = PathBuf::from(path);
                        let resolved = if path_buf.is_absolute() {
                            path_buf
                        } else {
                            root.join(path_buf)
                        };
                        file_system
                            .read_to_string(&resolved)
                            .ok()
                            .map(|text| SourceFile::new(path, text))
                    })
                    .as_ref()
            });
            DiagnosticInfo::from_diagnostic(diagnostic, source)
        })
        .collect()
}

fn diagnostic_infos_from_captured_sources(
    diagnostics: &[Diagnostic],
    captured: Vec<wake_dev_server::DiagnosticSource>,
) -> Vec<DiagnosticInfo> {
    let sources = captured
        .into_iter()
        .map(|captured| {
            let path = captured.path.to_string_lossy().into_owned();
            let source = SourceFile::new(path.clone(), captured.text);
            (path, source)
        })
        .collect::<HashMap<_, _>>();
    diagnostics
        .iter()
        .map(|diagnostic| {
            let source = diagnostic
                .path
                .as_deref()
                .and_then(|path| sources.get(path));
            DiagnosticInfo::from_diagnostic(diagnostic, source)
        })
        .collect()
}

#[derive(Debug, Clone, Default)]
pub struct ProjectOptions {
    pub cwd: Option<PathBuf>,
    pub config_path: Option<PathBuf>,
}

#[derive(Debug, Clone)]
pub struct BuildOptions {
    /// JavaScript expression overrides, merged over TOML defines.
    pub define: std::collections::BTreeMap<String, String>,
    pub project: ProjectOptions,
    pub entry: Option<PathBuf>,
    pub outdir: Option<PathBuf>,
    pub cache: bool,
    pub source_map: bool,
    pub write: bool,
    /// Programmatic federation override. `None` uses `wake.config.toml`.
    pub federation: Option<FederationOptions>,
}

impl Default for BuildOptions {
    fn default() -> Self {
        Self {
            define: std::collections::BTreeMap::new(),
            project: ProjectOptions::default(),
            entry: None,
            outdir: None,
            cache: false,
            source_map: false,
            write: true,
            federation: None,
        }
    }
}

/// One production container, using the project's resolution root and no host application.
#[derive(Debug, Clone, Default)]
pub struct FederationBuildOptions {
    pub project: ProjectOptions,
    pub define: std::collections::BTreeMap<String, String>,
    /// Defaults to `dist-federation`. This directory has its own publication ownership.
    pub outdir: Option<PathBuf>,
    pub cache: bool,
    pub source_map: bool,
    /// Omit to use the project's Federation configuration.
    pub federation: Option<FederationOptions>,
}

/// 单文件 library bundle 选项。与 Web application build 明确分离。
#[derive(Debug, Clone, Default)]
pub struct BundleOptions {
    /// JavaScript expression overrides, merged over TOML defines.
    pub define: std::collections::BTreeMap<String, String>,
    pub project: ProjectOptions,
    pub entry: Option<PathBuf>,
    pub outfile: Option<PathBuf>,
    pub platform: Option<BuildPlatform>,
    pub format: Option<ModuleFormat>,
    pub target: Option<String>,
    pub external: Vec<String>,
    /// Verbatim JavaScript inserted on separate lines before/after the generated bundle.
    pub banner: String,
    pub footer: String,
    pub minify: bool,
    pub source_map: bool,
    pub cache: bool,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct BuildResult {
    pub success: bool,
    pub module_count: usize,
    pub updated_module_count: usize,
    pub cached_module_count: usize,
    pub duration_ms: f64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub output_dir: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub code: Option<String>,
    pub files: Vec<OutputFile>,
    pub diagnostics: Vec<DiagnosticInfo>,
}

/// 单文件 bundle 的结果。与 Web build 的目录结果分离，并用类型保证始终返回代码。
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct BundleResult {
    pub success: bool,
    pub module_count: usize,
    pub updated_module_count: usize,
    pub cached_module_count: usize,
    pub duration_ms: f64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub output_file: Option<String>,
    pub code: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub source_map: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub source_map_file: Option<String>,
    pub files: Vec<OutputFile>,
    pub diagnostics: Vec<DiagnosticInfo>,
}

#[derive(Debug, Clone)]
struct ResolvedBundleOptions {
    /// JavaScript expression overrides, merged over TOML defines.
    pub define: std::collections::BTreeMap<String, String>,
    project: ProjectOptions,
    entry: Option<PathBuf>,
    outfile: Option<PathBuf>,
    platform: BuildPlatform,
    format: ModuleFormat,
    target: Option<String>,
    external: Vec<String>,
    banner: String,
    footer: String,
    minify: bool,
    source_map: bool,
    cache: bool,
}

// Closing admission and counting active publications must linearize on
// the same word. The low bits remain valid even after cancellation.
const CANCELLED: usize = 1 << (usize::BITS - 1);

#[derive(Default)]
struct CancellationState {
    admission: AtomicUsize,
    drained: wake_dataflow_engine::Signal,
}

struct CommitPermit<'a>(&'a CancellationState);

impl Drop for CommitPermit<'_> {
    fn drop(&mut self) {
        if self.0.admission.fetch_sub(1, Ordering::AcqRel) == CANCELLED + 1 {
            self.0.drained.notify(true);
        }
    }
}

#[derive(Clone, Default)]
pub struct CancellationToken(Arc<CancellationState>);

impl std::fmt::Debug for CancellationToken {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CancellationToken")
            .field("cancelled", &self.is_cancelled())
            .finish()
    }
}

impl CancellationToken {
    /// Close admission immediately, including when called from a worker.
    pub fn request_cancel(&self) {
        self.0.admission.fetch_or(CANCELLED, Ordering::AcqRel);
    }

    /// Synchronous host fence for publications admitted before cancellation.
    pub fn cancel(&self) {
        self.request_cancel();
        loop {
            let observed = self.0.drained.observe();
            if self.0.admission.load(Ordering::Acquire) == CANCELLED {
                return;
            }
            self.0.drained.wait(observed);
        }
    }

    pub fn is_cancelled(&self) -> bool {
        self.0.admission.load(Ordering::Acquire) & CANCELLED != 0
    }

    fn check(&self) -> Result<(), WakeError> {
        if self.is_cancelled() {
            Err(WakeError::cancelled())
        } else {
            Ok(())
        }
    }

    fn commit<T>(&self, commit: impl FnOnce() -> Result<T, WakeError>) -> Result<T, WakeError> {
        self.0
            .admission
            .try_update(Ordering::AcqRel, Ordering::Acquire, |state| {
                (state < CANCELLED - 1).then(|| state + 1)
            })
            .map_err(|_| WakeError::cancelled())?;
        let _permit = CommitPermit(&self.0);
        commit()
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum ControlFingerprint {
    Present { len: u64, sha256: [u8; 32] },
    Unreadable(std::io::ErrorKind),
}

type ControlFileFingerprint = (PathBuf, ControlFingerprint);

#[derive(Clone)]
struct PreparedBuild {
    config_dir: PathBuf,
    root: PathBuf,
    entry: PathBuf,
    logical_entry: PathBuf,
    explicit_entry: Option<PathBuf>,
    outdir: PathBuf,
    config: wake_config::Config,
    control_fingerprints: Vec<ControlFileFingerprint>,
    aliases: Vec<(String, PathBuf)>,
    core_generation: GenerationView,
    generation: GenerationView,
    docs_demand: Option<DocsDemand>,
}

#[derive(Clone)]
struct PreparedBuildProbe {
    config_dir: PathBuf,
    root: PathBuf,
    logical_entry: PathBuf,
    explicit_entry: Option<PathBuf>,
    outdir: PathBuf,
    config: wake_config::Config,
    control_fingerprints: Vec<ControlFileFingerprint>,
}

/// The only mutable phase of a generated-input generation.
///
/// A draft is deliberately not cloneable and exposes no filesystem view. Every generated byte
/// must be inserted before [`Self::seal`] transfers ownership to an immutable [`GenerationView`].
struct GenerationDraft {
    project_root: PathBuf,
    files: OwnedFileTreeBuilder,
}

impl GenerationDraft {
    fn new(project_root: &Path) -> Self {
        Self {
            project_root: project_root.to_path_buf(),
            files: OwnedFileTreeBuilder::new(),
        }
    }

    fn write_file(
        &mut self,
        relative: impl AsRef<Path>,
        contents: impl Into<Arc<[u8]>>,
    ) -> Result<PathBuf, WakeError> {
        let relative = ProjectedRelativePath::new(relative.as_ref())
            .map_err(|error| generated_input_error(&self.project_root, relative.as_ref(), error))?;
        let logical = self.logical_path(&relative);
        self.files
            .insert(relative, contents)
            .map_err(|error| WakeError::new("WAKE_INTERNAL", error.to_string()).at(&logical))?;
        Ok(logical)
    }

    fn insert_tree(
        &mut self,
        prefix: impl AsRef<Path>,
        tree: &OwnedFileTree,
    ) -> Result<(), WakeError> {
        let prefix = prefix.as_ref();
        for (relative, contents) in tree.iter() {
            self.write_file(prefix.join(relative.as_path()), Arc::clone(contents))?;
        }
        Ok(())
    }

    fn logical_path(&self, relative: &ProjectedRelativePath) -> PathBuf {
        self.project_root.join(".wake").join(relative.as_path())
    }

    fn seal(self) -> Result<GenerationView, WakeError> {
        let (project_root, files) = self.finish();
        GenerationView::from_tree(project_root, files)
    }

    fn finish(self) -> (PathBuf, OwnedFileTree) {
        (self.project_root, self.files.seal())
    }
}

/// Immutable owner of one complete logical `.wake` generated-input generation.
///
/// Clones retain exactly the same byte tree and filesystem capability. There is intentionally no
/// mutation API: adding another producer creates a new view before any bundler session observes it.
#[derive(Clone)]
struct GenerationView {
    inner: Arc<GenerationViewInner>,
}

struct GenerationViewInner {
    project_root: PathBuf,
    files: OwnedFileTree,
    file_system: Arc<dyn FileSystem>,
}

#[cfg(test)]
static GENERATION_SEALS: std::sync::LazyLock<Mutex<HashMap<PathBuf, usize>>> =
    std::sync::LazyLock::new(|| Mutex::new(HashMap::new()));

#[cfg(test)]
static PACKAGE_WATCH_QUERIES: std::sync::LazyLock<Mutex<HashMap<PathBuf, usize>>> =
    std::sync::LazyLock::new(|| Mutex::new(HashMap::new()));

impl GenerationView {
    fn from_tree(project_root: PathBuf, files: OwnedFileTree) -> Result<Self, WakeError> {
        let logical_root = project_root.join(".wake");
        let file_system: Arc<dyn FileSystem> = Arc::new(
            OwnedOverlayFileSystem::try_new(Arc::new(OsFileSystem), &logical_root, files.clone())
                .map_err(|error| {
                WakeError::new("WAKE_INTERNAL", error.to_string()).at(&logical_root)
            })?,
        );
        #[cfg(test)]
        {
            let mut seals = GENERATION_SEALS
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            *seals.entry(project_root.clone()).or_default() += 1;
        }
        Ok(Self {
            inner: Arc::new(GenerationViewInner {
                project_root,
                files,
                file_system,
            }),
        })
    }

    fn file_system(&self) -> Arc<dyn FileSystem> {
        Arc::clone(&self.inner.file_system)
    }

    fn logical_path(&self, relative: &ProjectedRelativePath) -> PathBuf {
        self.inner
            .project_root
            .join(".wake")
            .join(relative.as_path())
    }

    fn logical_inventory(&self) -> Vec<PathBuf> {
        self.inner
            .files
            .inventory()
            .map(|relative| self.logical_path(relative))
            .collect()
    }

    fn owns_logical_file(&self, path: &Path) -> bool {
        if self.inner.files.is_empty() {
            return false;
        }
        path.strip_prefix(self.inner.project_root.join(".wake"))
            .ok()
            .and_then(|relative| ProjectedRelativePath::new(relative).ok())
            .is_some_and(|relative| self.inner.files.get(&relative).is_some())
    }

    fn has_same_files(&self, other: &Self) -> bool {
        self.has_same_tree(&other.inner.files)
    }

    fn has_same_tree(&self, other: &OwnedFileTree) -> bool {
        self.inner.files.len() == other.len()
            && self.inner.files.iter().all(|(path, contents)| {
                other
                    .get(path)
                    .is_some_and(|candidate| candidate == contents.as_ref())
            })
    }

    #[cfg(test)]
    fn is_same_generation(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.inner, &other.inner)
    }
}

fn generated_input_error(
    _project_root: &Path,
    relative: &Path,
    error: wake_common::OwnedFileTreeError,
) -> WakeError {
    WakeError::new(
        "WAKE_INTERNAL",
        format!("invalid generated input `{}`: {error}", relative.display()),
    )
}

impl PreparedBuild {
    /// Replace the final product view with `core_generation + additional` in one sealed tree.
    /// Reinstalling byte-identical inputs preserves the existing view identity and any session
    /// that already owns it.
    fn install_product_inputs(&mut self, additional: &OwnedFileTree) -> Result<bool, WakeError> {
        let candidate = if additional.is_empty() {
            self.core_generation.clone()
        } else {
            let mut draft = GenerationDraft::new(&self.core_generation.inner.project_root);
            draft.insert_tree(Path::new(""), &self.core_generation.inner.files)?;
            draft.insert_tree(Path::new(""), additional)?;
            draft.seal()?
        };
        if self.generation.has_same_files(&candidate) {
            return Ok(false);
        }
        self.generation = candidate;
        Ok(true)
    }
}

fn generation_changed_paths(previous: &GenerationView, next: &GenerationView) -> Vec<PathBuf> {
    let mut changed = BTreeSet::new();
    for (path, contents) in previous.inner.files.iter() {
        if next.inner.files.get(path) != Some(contents.as_ref()) {
            changed.insert(previous.logical_path(path));
        }
    }
    for (path, contents) in next.inner.files.iter() {
        if previous.inner.files.get(path) != Some(contents.as_ref()) {
            changed.insert(next.logical_path(path));
        }
    }
    changed.into_iter().collect()
}

enum CandidateState<T, E = Diagnostic> {
    Stable,
    Pending {
        id: u64,
        draft: T,
        last_error: Option<E>,
    },
    Blocked {
        diagnostic: E,
    },
}

struct RefreshState<A, C, E = Diagnostic> {
    accepted: A,
    next_id: u64,
    candidate: CandidateState<C, E>,
}

#[derive(Clone)]
struct PreparedDocsRefresh {
    prepared: PreparedBuild,
    docs: wake_docs::DocsOptions,
    warnings: Vec<String>,
}

#[derive(Clone)]
struct PreparedDocsProbe {
    prepared: PreparedBuildProbe,
    docs: wake_docs::DocsOptions,
    demand: Option<DocsDemand>,
}

#[derive(Clone, Default)]
struct DocsDemand {
    modules: Option<Arc<Vec<wake_docs::DevModule>>>,
    target: Option<wake_docs::DevModule>,
}

fn docs_probe_from_refresh(prepared: &PreparedDocsRefresh) -> PreparedDocsProbe {
    PreparedDocsProbe {
        prepared: build_probe_from_prepared(&prepared.prepared),
        docs: prepared.docs.clone(),
        demand: prepared.prepared.docs_demand.clone(),
    }
}

const OUTPUT_OWNERSHIP_FILE: &str = ".wake-output.json";
const OUTPUT_OWNERSHIP_SCHEMA: &str = "wake.output.v1";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum OutputProduct {
    Application,
    Documentation,
    Federation,
}

impl OutputProduct {
    const fn as_str(self) -> &'static str {
        match self {
            Self::Application => "application",
            Self::Documentation => "documentation",
            Self::Federation => "federation",
        }
    }

    const fn backup_prefix(self) -> &'static str {
        match self {
            Self::Application => ".wake-app-backup-",
            Self::Documentation => ".wake-docs-backup-",
            Self::Federation => ".wake-federation-backup-",
        }
    }
}

#[derive(Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct OutputOwnership {
    schema_version: String,
    owner: String,
    product: String,
}

impl OutputOwnership {
    fn wake(product: OutputProduct) -> Self {
        Self {
            schema_version: OUTPUT_OWNERSHIP_SCHEMA.to_string(),
            owner: "wake".to_string(),
            product: product.as_str().to_string(),
        }
    }
}

type PreparedDocs = (
    PreparedBuild,
    wake_docs::DocsOptions,
    Vec<wake_docs::RouteInfo>,
    Vec<wake_docs::DemoDescriptor>,
    Vec<String>,
    Vec<PathBuf>,
);

pub fn build(
    options: BuildOptions,
    cancellation: &CancellationToken,
) -> Result<BuildResult, WakeError> {
    execute_build(
        options,
        cancellation,
        wake_bundler::BrowserDelivery::default(),
        None,
    )
}

#[cfg(feature = "experimental-isolated-chunks")]
#[doc(hidden)]
pub use wake_bundler::BrowserDelivery;

#[cfg(feature = "experimental-isolated-chunks")]
#[doc(hidden)]
pub fn build_experimental_browser(
    options: BuildOptions,
    cancellation: &CancellationToken,
    delivery: BrowserDelivery,
) -> Result<BuildResult, WakeError> {
    execute_build(options, cancellation, delivery, None)
}

/// Collect the analysis from this exact build, without publishing a report.
#[cfg(feature = "experimental-isolated-chunks")]
#[doc(hidden)]
pub fn build_experimental_browser_with_analysis(
    options: BuildOptions,
    cancellation: &CancellationToken,
    delivery: BrowserDelivery,
) -> Result<(BuildResult, Vec<wake_bundler::MixedExport>), WakeError> {
    let mut report = Vec::new();
    let result = execute_build(options, cancellation, delivery, Some(&mut report))?;
    Ok((result, report))
}

/// Publish the remote portion of a production build without compiling a host or copying public/.
pub fn build_federation(
    options: FederationBuildOptions,
    cancellation: &CancellationToken,
) -> Result<BuildResult, WakeError> {
    build_federation_product(options, None, cancellation)
}

/// Build URL components from an explicit publication spec and the project's isolated exposes.
pub fn build_federation_components(
    options: FederationBuildOptions,
    publication: &Path,
    cancellation: &CancellationToken,
) -> Result<BuildResult, WakeError> {
    build_federation_product(options, Some(publication), cancellation)
}

fn build_federation_product(
    options: FederationBuildOptions,
    publication: Option<&Path>,
    cancellation: &CancellationToken,
) -> Result<BuildResult, WakeError> {
    let options = BuildOptions {
        project: options.project,
        define: options.define,
        outdir: Some(
            options
                .outdir
                .unwrap_or_else(|| PathBuf::from("dist-federation")),
        ),
        cache: options.cache,
        source_map: options.source_map,
        federation: options.federation,
        ..Default::default()
    };
    let started = Instant::now();
    let _progress = wake_common::progress::build("federation-build", || {
        options
            .project
            .cwd
            .as_deref()
            .unwrap_or(Path::new("."))
            .display()
            .to_string()
    });
    cancellation.check()?;
    let mut prepared = prepare_build(&options)?;
    if publication.is_none() && !prepared.config.federation.enabled {
        return Err(WakeError::new(
            "FED_CONFIG_INVALID",
            "standalone Federation build requires enabled=true",
        ));
    }
    validate_not_reserved(&prepared.root, "Federation output", &prepared.outdir)?;
    cancellation.check()?;
    let inputs = publication
        .is_none()
        .then(|| federation::render_production_inputs(&prepared, &options))
        .transpose()?;
    if let Some(inputs) = &inputs {
        prepared.install_product_inputs(inputs.files())?;
    }
    let observations = RecordingFileSystem::new(prepared.generation.file_system());
    let mut generation = BuildGeneration::new(Arc::new(observations.clone()));
    let artifacts = if let Some(path) = publication {
        federation::component::build(&prepared, &options, path, &mut generation, cancellation)?
    } else {
        let bound = federation::bind_production_generation(
            &prepared,
            &options,
            inputs.as_ref().expect("v1 production inputs"),
            generation.file_system_view(),
        )?;
        federation::build_artifacts(&prepared, None, bound, &mut generation, cancellation)?
    };
    cancellation.check()?;
    let mut protected = observations.inputs();
    protected.push(prepared.config_dir.join(wake_config::CONFIG_FILE));
    protected.push(prepared.config_dir.join("tsconfig.json"));
    let protected = protected.iter().map(PathBuf::as_path).collect::<Vec<_>>();
    let ((), target) = publish_staged_output(
        &prepared.root,
        &protected,
        &prepared.outdir,
        OutputProduct::Federation,
        cancellation,
        |stage| {
            artifacts.write_public_to(stage)?;
            artifacts.write_hidden_source_maps_to(&prepared.root)
        },
    )?;
    Ok(BuildResult {
        success: true,
        module_count: artifacts.module_count,
        updated_module_count: artifacts.updated_module_count,
        cached_module_count: artifacts.cached_module_count,
        duration_ms: started.elapsed().as_secs_f64() * 1000.0,
        output_dir: Some(target.to_string_lossy().into_owned()),
        code: None,
        files: artifacts.output_files().collect(),
        diagnostics: artifacts.diagnostics,
    })
}

pub fn bundle(
    options: BundleOptions,
    cancellation: &CancellationToken,
) -> Result<BundleResult, WakeError> {
    execute_bundle(options, cancellation)
}

#[derive(Debug, Clone, Serialize)]
#[serde(
    tag = "type",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum TestSessionEvent {
    RunStart {
        run_id: String,
        watching: bool,
    },
    TestCaseResult {
        run_id: String,
        suite_id: String,
        result: Box<TestCaseResult>,
    },
    SuiteResult {
        run_id: String,
        result: Box<TestSuiteResult>,
    },
    Diagnostic {
        run_id: Option<String>,
        diagnostic: Box<TestDiagnostic>,
    },
    RunComplete {
        result: Box<TestRunResult>,
    },
    Closed,
}

fn execute_build(
    options: BuildOptions,
    cancellation: &CancellationToken,
    delivery: wake_bundler::BrowserDelivery,
    report: Option<&mut Vec<wake_bundler::MixedExport>>,
) -> Result<BuildResult, WakeError> {
    let _progress = wake_common::progress::build("build", || {
        options
            .entry
            .as_deref()
            .or(options.project.cwd.as_deref())
            .unwrap_or_else(|| Path::new("."))
            .display()
            .to_string()
    });
    cancellation.check()?;
    let started = Instant::now();
    let mut prepared = prepare_build(&options)?;
    _progress.set_target(|| prepared.entry.display().to_string());
    cancellation.check()?;
    let mut bundler_options = application_bundler_options(&prepared, &options, true)?;
    bundler_options.browser_delivery = wake_bundler::BrowserDelivery {
        virtual_entry: bundler_options.browser_delivery.virtual_entry,
        sharded: bundler_options.browser_delivery.sharded,
        analyze: report.is_some(),
        ..delivery
    };
    let federation_inputs = federation::render_production_inputs(&prepared, &options)?;
    prepared.install_product_inputs(federation_inputs.files())?;
    let mut generation = BuildGeneration::new(prepared.generation.file_system());
    let federation_generation = federation::bind_production_generation(
        &prepared,
        &options,
        &federation_inputs,
        generation.file_system_view(),
    )?;
    cancellation.check()?;
    let request = BuildRequest::new(&prepared.entry);
    let mut output = generation.build_files_once(bundler_options, request);
    cancellation.check()?;
    if let Some(report) = report
        && let Some(startup) = &mut Arc::make_mut(&mut output).browser_startup
    {
        *report = std::mem::take(&mut startup.analysis);
    }
    finish_output(
        &prepared,
        &options,
        output,
        started,
        federation_generation,
        &mut generation,
        cancellation,
    )
}

fn execute_bundle(
    options: BundleOptions,
    cancellation: &CancellationToken,
) -> Result<BundleResult, WakeError> {
    let _progress = wake_common::progress::build("bundle-request", || {
        options
            .entry
            .as_deref()
            .or(options.project.cwd.as_deref())
            .unwrap_or_else(|| Path::new("."))
            .display()
            .to_string()
    });
    let timing = std::env::var_os("WAKE_TIMING").is_some();
    let started = Instant::now();
    let phase_started = Instant::now();
    let options = resolve_bundle_options(options)?;
    let resolve_options_elapsed = phase_started.elapsed();
    cancellation.check()?;
    let phase_started = Instant::now();
    let prepared = prepare_build(&BuildOptions {
        define: options.define.clone(),
        project: options.project.clone(),
        entry: options.entry.clone(),
        write: false,
        ..BuildOptions::default()
    })?;
    _progress.set_target(|| prepared.entry.display().to_string());
    let prepare_elapsed = phase_started.elapsed();
    if let Some(outfile) = options.outfile.as_deref() {
        validate_not_reserved(
            &prepared.root,
            "Bundle output",
            &absolute_from(&prepared.root, outfile),
        )?;
    }
    let phase_started = Instant::now();
    let bundler_options = create_bundle_options(&prepared, &options)?;
    let recording_fs = RecordingFileSystem::new(prepared.generation.file_system());
    #[cfg(windows)]
    if options.outfile.is_some() {
        recording_fs.prepare_pins(&prepared.root, 8192);
    }
    let mut generation = BuildGeneration::new(Arc::new(recording_fs.clone()));
    let create_elapsed = phase_started.elapsed();
    let phase_started = Instant::now();
    let request = BuildRequest::new(&prepared.entry);
    let publication = generation.build_once_for_publication(bundler_options, request);
    cancellation.check()?;
    let build_elapsed = phase_started.elapsed();
    let phase_started = Instant::now();
    // Owned generated inputs are immutable bytes in the GenerationView, not host files. Physical
    // identity validation must not canonicalize them; doing so would report that the deliberately
    // absent `.wake` projection disappeared. The reserved-output check above separately prevents
    // an exact output from targeting the logical generated-input namespace.
    let mut protected_inputs = recording_fs
        .take_inputs()
        .into_iter()
        .filter(|path| !prepared.generation.owns_logical_file(path))
        .collect::<Vec<_>>();
    // The read log is sorted. Avoid opening and checking the entry and
    // configuration twice, but keep distinct path spellings for alias checks.
    let recorded = protected_inputs.len();
    let mut protect = |path: PathBuf| {
        if !protected_inputs[..recorded]
            .binary_search(&path)
            .is_ok_and(|i| protected_inputs[i].as_os_str() == path.as_os_str())
        {
            protected_inputs.push(path);
        }
    };
    if !prepared.generation.owns_logical_file(&prepared.entry) {
        protect(prepared.entry.clone());
    }
    for path in [
        prepared.config_dir.join(wake_config::CONFIG_FILE),
        prepared.root.join(".browserslistrc"),
        prepared.root.join("package.json"),
    ] {
        if path.is_file() {
            protect(path);
        }
    }
    let mut result = finish_bundle(
        &prepared,
        &options,
        publication,
        started.elapsed().as_secs_f64() * 1000.0,
        generation.file_system_view().as_ref(),
        output::BundleInputs {
            paths: &protected_inputs,
            pins: recording_fs.take_pins(),
        },
        cancellation,
    )?;
    let finish_elapsed = phase_started.elapsed();
    let phase_started = Instant::now();
    let drop_elapsed = phase_started.elapsed();
    let total_elapsed = started.elapsed();
    result.duration_ms = total_elapsed.as_secs_f64() * 1000.0;
    if timing {
        eprintln!(
            "[wake-app-timing] resolve-options={resolve_options_elapsed:.1?} prepare={prepare_elapsed:.1?} create={create_elapsed:.1?} build={build_elapsed:.1?} finish={finish_elapsed:.1?} drop={drop_elapsed:.1?} total={total_elapsed:.1?}",
        );
    }
    Ok(result)
}

fn resolve_bundle_options(options: BundleOptions) -> Result<ResolvedBundleOptions, WakeError> {
    let platform = options.platform.unwrap_or(BuildPlatform::Browser);
    let format = options.format.unwrap_or(match platform {
        BuildPlatform::Browser => ModuleFormat::Iife,
        BuildPlatform::Node => ModuleFormat::CommonJs,
    });
    let valid_pair = matches!(
        (platform, format),
        (BuildPlatform::Browser, ModuleFormat::Iife)
            | (BuildPlatform::Node, ModuleFormat::CommonJs)
            | (_, ModuleFormat::Esm)
    );
    if !valid_pair {
        return Err(WakeError::new(
            "WAKE_CONFIG",
            "supported bundle combinations are browser+iife, node+cjs, browser+esm and node+esm",
        ));
    }
    if platform == BuildPlatform::Browser && options.target.is_some() {
        return Err(WakeError::new(
            "WAKE_CONFIG",
            "explicit target is currently only supported for Node bundles",
        ));
    }
    for package in &options.external {
        if !is_bare_package_name(package) {
            return Err(WakeError::new(
                "WAKE_CONFIG",
                format!("external must be a bare package name: {package}"),
            ));
        }
    }
    Ok(ResolvedBundleOptions {
        define: options.define,
        project: options.project,
        entry: options.entry,
        outfile: options.outfile,
        platform,
        format,
        target: (platform == BuildPlatform::Node)
            .then(|| options.target.unwrap_or_else(|| "node20".to_string())),
        external: options.external,
        banner: options.banner,
        footer: options.footer,
        minify: options.minify,
        source_map: options.source_map,
        cache: options.cache,
    })
}

fn is_bare_package_name(value: &str) -> bool {
    if value.is_empty()
        || value.starts_with('.')
        || value.starts_with('/')
        || value.contains('\\')
        || value.contains('*')
        || value
            .chars()
            .any(|character| character.is_whitespace() || character.is_control())
        || value
            .chars()
            .any(|character| matches!(character, ':' | '#' | '?' | '%'))
    {
        return false;
    }
    if value.starts_with('@') {
        let mut parts = value.split('/');
        return parts
            .next()
            .is_some_and(|scope| valid_package_part(&scope[1..]))
            && parts.next().is_some_and(valid_package_part)
            && parts.next().is_none();
    }
    !value.contains('/') && valid_package_part(value)
}

fn valid_package_part(value: &str) -> bool {
    !value.is_empty() && value != "." && value != ".." && !value.starts_with('.')
}

/// Resolve a workspace's direct imports for the editor without building any modules.
pub fn dependency_versions(
    issuer: &Path,
    names: &[String],
) -> Result<std::collections::BTreeMap<String, String>, WakeError> {
    let config = wake_config::load(issuer)
        .map_err(|error| WakeError::new("WAKE_CONFIG", error.to_string()))?;
    let resolver = wake_resolver::Resolver::with_options(
        Arc::new(OsFileSystem),
        ResolveOptions {
            alias: config.resolver_aliases(&config.resolved_root(issuer)),
            ..ResolveOptions::default()
        },
    );
    Ok(wake_bundler::dependency_versions(&resolver, issuer, names))
}

fn prepare_build(options: &BuildOptions) -> Result<PreparedBuild, WakeError> {
    let _progress = wake_common::progress::phase("prepare", String::new);
    materialize_build_probe(probe_build_candidate(options)?)
}

// Only an unstable control-file snapshot can be retried. Pass through the
// original diagnostic (including its path) on the third attempt.
fn retry_control_snapshot<T>(
    mut probe: impl FnMut() -> Result<T, WakeError>,
) -> Result<T, WakeError> {
    for _ in 0..2 {
        match probe() {
            Err(error) if error.code == "WAKE_WATCH_SNAPSHOT_CHANGED" => continue,
            result => return result,
        }
    }
    probe()
}

fn checked_project_root(configured_root: &Path) -> Result<PathBuf, WakeError> {
    if !configured_root.is_dir() {
        return Err(WakeError::new(
            "WAKE_CONFIG",
            format!(
                "configured project root does not exist: {}",
                configured_root.display()
            ),
        )
        .at(configured_root));
    }
    canonical_project_root(configured_root)
}

fn probe_build_candidate(options: &BuildOptions) -> Result<PreparedBuildProbe, WakeError> {
    retry_control_snapshot(|| probe_build_candidate_once(options))
}

fn probe_build_candidate_once(options: &BuildOptions) -> Result<PreparedBuildProbe, WakeError> {
    let config_dir = options.project.config_dir()?;
    let config_path = config_dir.join(wake_config::CONFIG_FILE);
    let config_before = config_fingerprints(&config_dir);
    let mut config = wake_config::load(&config_dir)
        .map_err(|error| WakeError::new("WAKE_CONFIG", error.to_string()).at(&config_path))?;
    if options.define.contains_key("import.meta.hot") {
        return Err(WakeError::new(
            "WAKE_CONFIG",
            "import.meta.hot is reserved and cannot be overridden",
        ));
    }
    config.define.extend(options.define.clone());
    if let Some(federation) = &options.federation {
        config.federation = federation
            .clone()
            .validate_and_normalize()
            .map_err(|error| {
                WakeError::new("FED_CONFIG_INVALID", error.to_string()).at(&config_dir)
            })?;
    }
    let configured_root = normalize_path(&config.resolved_root(&config_dir));
    let root = checked_project_root(&configured_root)?;
    validate_reserved_build_inputs(&config, &root, options.entry.as_deref())?;
    let (explicit_entry, logical_entry) = match &options.entry {
        Some(entry) => {
            let entry = absolute_from(&root, entry);
            (Some(entry.clone()), entry)
        }
        None => (None, virtual_entry_target(&root, &config)),
    };
    let outdir = absolute_from_project_root(
        &configured_root,
        &root,
        options
            .outdir
            .as_deref()
            .unwrap_or_else(|| Path::new("dist")),
    );
    let control_fingerprints = stable_project_control_snapshot(
        &config_before,
        &config_dir,
        &root,
        explicit_entry.as_deref(),
        &config.typescript.inherited_configs,
    )?;
    Ok(PreparedBuildProbe {
        config_dir,
        root,
        logical_entry,
        explicit_entry,
        outdir,
        config,
        control_fingerprints,
    })
}

fn materialize_build_probe(probe: PreparedBuildProbe) -> Result<PreparedBuild, WakeError> {
    let PreparedBuildProbe {
        config_dir,
        root,
        logical_entry,
        explicit_entry,
        outdir,
        config,
        control_fingerprints,
    } = probe;
    let mut generation = GenerationDraft::new(&root);
    let aliases = prepare_aliases_and_scans_in(&config, &root, &mut generation)?;
    let entry = match &explicit_entry {
        Some(entry) => {
            if !entry.is_file() {
                return Err(WakeError::new(
                    "WAKE_IO",
                    format!("entry file does not exist: {}", entry.display()),
                )
                .at(entry));
            }
            entry
                .canonicalize()
                .map(|entry| wake_common::fs::normalize(&entry))
                .map_err(|error| WakeError::new("WAKE_IO", error.to_string()).at(entry))?
        }
        None => virtual_entry_in(&config, &mut generation)?,
    };
    let generation = generation.seal()?;
    Ok(PreparedBuild {
        config_dir,
        root,
        entry,
        logical_entry,
        explicit_entry,
        outdir,
        config,
        control_fingerprints,
        aliases,
        core_generation: generation.clone(),
        generation,
        docs_demand: None,
    })
}

fn build_probe_from_prepared(prepared: &PreparedBuild) -> PreparedBuildProbe {
    PreparedBuildProbe {
        config_dir: prepared.config_dir.clone(),
        root: prepared.root.clone(),
        logical_entry: prepared.logical_entry.clone(),
        explicit_entry: prepared.explicit_entry.clone(),
        outdir: prepared.outdir.clone(),
        config: prepared.config.clone(),
        control_fingerprints: prepared.control_fingerprints.clone(),
    }
}

fn validate_reserved_build_inputs(
    config: &wake_config::Config,
    root: &Path,
    explicit_entry: Option<&Path>,
) -> Result<(), WakeError> {
    let mut inputs = Vec::<(&str, PathBuf)>::new();
    let entry = explicit_entry
        .map(|entry| absolute_from(root, entry))
        .unwrap_or_else(|| virtual_entry_target(root, config));
    inputs.push(("entry", entry));
    inputs.extend(
        config
            .alias
            .values()
            .map(|path| ("resolver alias", absolute_from(root, Path::new(path)))),
    );
    inputs.extend(config.component_scan.iter().map(|rule| {
        (
            "component scan root",
            absolute_from(root, Path::new(&rule.cwd)),
        )
    }));
    inputs.extend(config.federation.exposes.values().map(|expose| {
        (
            "Federation expose",
            absolute_from(root, Path::new(&expose.entry)),
        )
    }));
    for (kind, path) in inputs {
        validate_not_reserved(root, kind, &path)?;
    }
    Ok(())
}

fn validate_not_reserved(root: &Path, kind: &str, path: &Path) -> Result<(), WakeError> {
    let reserved = wake_common::fs::normalize(&root.join(".wake"));
    let resolved_reserved = reserved
        .canonicalize()
        .map(|path| wake_common::fs::normalize(&path))
        .unwrap_or_else(|_| reserved.clone());
    let path = wake_common::fs::normalize(path);
    let resolved = path
        .canonicalize()
        .map(|path| wake_common::fs::normalize(&path))
        .unwrap_or_else(|_| path.clone());
    if path.starts_with(&reserved) || resolved.starts_with(&resolved_reserved) {
        return Err(WakeError::new(
            "WAKE_CONFIG",
            format!("{kind} must not point into Wake's reserved `.wake` directory"),
        )
        .at(&path));
    }
    Ok(())
}

impl ProjectOptions {
    fn config_dir(&self) -> Result<PathBuf, WakeError> {
        let cwd = self
            .cwd
            .clone()
            .unwrap_or_else(|| std::env::current_dir().unwrap_or_else(|_| PathBuf::from(".")));
        resolve_config_dir(&cwd, self.config_path.as_deref())
    }
}

fn resolve_config_dir(cwd: &Path, config_path: Option<&Path>) -> Result<PathBuf, WakeError> {
    let cwd = if cwd.is_absolute() {
        normalize_path(cwd)
    } else {
        let process_cwd = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
        normalize_path(&process_cwd.join(cwd))
    };
    if !cwd.is_dir() {
        return Err(
            WakeError::new("WAKE_CONFIG", "cwd does not exist or is not a directory").at(&cwd),
        );
    }
    if let Some(config_path) = config_path {
        let path = absolute_from(&cwd, config_path);
        if path.file_name().and_then(|name| name.to_str()) != Some(wake_config::CONFIG_FILE) {
            return Err(WakeError::new(
                "WAKE_CONFIG",
                format!("configPath must point to {}", wake_config::CONFIG_FILE),
            )
            .at(&path));
        }
        if !path.is_file() {
            return Err(
                WakeError::new("WAKE_CONFIG", "configuration file does not exist").at(&path),
            );
        }
        return Ok(path.parent().unwrap_or(&cwd).to_path_buf());
    }
    Ok(wake_config::find_root(&cwd))
}

fn prepare_aliases_and_scans_in(
    config: &wake_config::Config,
    root: &Path,
    generation: &mut GenerationDraft,
) -> Result<Vec<(String, PathBuf)>, WakeError> {
    let mut aliases = config.resolver_aliases(root);
    if config.component_scan.is_empty() {
        return Ok(aliases);
    }
    for (index, rule) in config.component_scan.iter().enumerate() {
        let source = wake_scan::scan(&wake_scan::ScanRule {
            namespace: &rule.namespace,
            scan_dir: &root.join(&rule.cwd),
            root,
            generate_source: rule.generate_source,
            include: rule.include.as_deref(),
            exclude: rule.exclude.as_deref(),
        })
        .map_err(|error| WakeError::new("WAKE_BUILD", error.to_string()))?;
        let file = generation.write_file(
            PathBuf::from("scan").join(format!(
                "{index:04}-{}.ts",
                sanitize_namespace(&rule.namespace)
            )),
            source.as_bytes(),
        )?;
        aliases.push((format!("@@@/{}", rule.namespace), file));
    }
    Ok(aliases)
}

/// Re-render application-owned virtual inputs after watcher coverage is installed.
///
/// Returning `true` means an already-created bundler session cannot be reused because its source
/// overlay owns a different immutable file tree.
fn refresh_application_generation(prepared: &mut PreparedBuild) -> Result<bool, WakeError> {
    let mut draft = GenerationDraft::new(&prepared.root);
    let aliases = prepare_aliases_and_scans_in(&prepared.config, &prepared.root, &mut draft)?;
    let entry = match &prepared.explicit_entry {
        Some(entry) => entry.clone(),
        None => virtual_entry_in(&prepared.config, &mut draft)?,
    };
    let (project_root, files) = draft.finish();
    let changed = !prepared.core_generation.has_same_tree(&files);
    prepared.aliases = aliases;
    prepared.entry = entry;
    if changed {
        let generation = GenerationView::from_tree(project_root, files)?;
        prepared.core_generation = generation.clone();
        prepared.generation = generation;
    }
    Ok(changed)
}

fn restart_required_error(reason: impl Into<String>) -> WakeError {
    WakeError::new(
        wake_dev_server::DEV_RESTART_REQUIRED_CODE,
        format!("{}; restart the Wake watch process", reason.into()),
    )
}

fn union_watch_interests(left: &[WatchInterest], right: &[WatchInterest]) -> Vec<WatchInterest> {
    let mut interests = left.iter().chain(right).cloned().collect::<Vec<_>>();
    interests.sort();
    interests.dedup();
    interests
}

fn recovery_watch_interests(
    mut interests: Vec<WatchInterest>,
    root: &Path,
    error: &WakeError,
) -> Vec<WatchInterest> {
    if let Some(path) = error.path.as_deref() {
        let path = Path::new(path);
        let interest =
            if path.file_name().and_then(|name| name.to_str()) == Some(wake_config::CONFIG_FILE) {
                WatchInterest::exact_file(path)
            } else {
                WatchInterest::tree(path)
            };
        interests.push(interest.resolve_against(root));
    }
    interests.sort();
    interests.dedup();
    interests
}

fn app_dev_plan(
    prepared: &PreparedBuild,
    entry: PathBuf,
    aliases: Vec<(String, PathBuf)>,
) -> Result<wake_dev_server::DevMountPlan, WakeError> {
    let mut resolve_options = ResolveOptions {
        alias: aliases,
        conditions: ["browser", "development", "import", "module", "default"]
            .iter()
            .map(|value| value.to_string())
            .collect(),
        ..ResolveOptions::default()
    };
    if prepared
        .docs_demand
        .as_ref()
        .is_some_and(|demand| demand.target.is_some())
    {
        let host = wake_resolver::ResolutionEnvironment::with_options(
            prepared.generation.file_system(),
            resolve_options.clone(),
        );
        let resolver = host.resolver();
        for (index, request) in wake_docs::DEV_SHARED_REQUESTS.iter().enumerate() {
            if request.starts_with("@@wake/") {
                continue;
            }
            for kind in ["import", "require"] {
                let conditions = ["browser", "development", kind, "module", "default"]
                    .iter()
                    .map(|value| value.to_string())
                    .collect::<Vec<_>>();
                let source = resolver
                    .resolve_with_conditions(request, &prepared.root, &conditions)
                    .map_err(|error| WakeError::new("WAKE_BUILD", error.to_string()))?;
                resolve_options.resolved_redirects.push((
                    source,
                    prepared
                        .root
                        .join(format!(".wake/docs/generated/dev/shared/{index}.js")),
                ));
            }
        }
        resolve_options.resolved_redirects.sort();
        resolve_options.resolved_redirects.dedup();
    }
    Ok(wake_dev_server::DevMountPlan {
        html_template: prepared.config.html.template.as_ref().map(PathBuf::from),
        entry,
        resolve_options,
        define: build_defines(&prepared.config, true),
        target_env: resolve_target_env(&prepared.config, &prepared.root)?,
        typescript_files: typescript::roots(&prepared.config.typescript)?,
        script: prepared.config.typescript.script.clone(),
        auto_import_style: prepared.config.transform.auto_import_style.clone(),
        jsx_import_source: prepared.config.typescript.jsx_import_source.clone(),
        file_system: prepared.generation.file_system(),
    })
}

fn prepare_dev_refresh_candidate(
    mut prepared: PreparedBuild,
    options: &BuildOptions,
) -> Result<
    (
        PreparedBuild,
        wake_dev_server::DevMountPlan,
        Vec<WatchInterest>,
        Vec<PathBuf>,
    ),
    WakeError,
> {
    refresh_application_generation(&mut prepared)?;
    let captured_lock = if prepared.config.federation.enabled
        && prepared
            .config
            .federation
            .remotes
            .values()
            .any(|remote| !remote.dev_follow)
    {
        federation::load_production_lock(&prepared)?.map(Arc::new)
    } else {
        None
    };
    let dev_federation = federation::prepare_dev(
        &prepared,
        options,
        prepared.generation.file_system(),
        captured_lock,
    )?;
    prepared.install_product_inputs(&dev_federation.generated_inputs)?;
    let mut watch_interests = project_watch_interests(&prepared);
    extend_runtime_source_interests(&prepared, &mut watch_interests, &dev_federation.aliases);
    let mut aliases = prepared.aliases.clone();
    aliases.extend(dev_federation.aliases);
    let plan = app_dev_plan(&prepared, dev_federation.entry, aliases)?;
    let generated_paths = prepared.generation.logical_inventory();
    Ok((prepared, plan, watch_interests, generated_paths))
}

#[allow(clippy::result_large_err)]
fn make_dev_refresh_candidate(
    state: Arc<Mutex<RefreshState<PreparedBuild, PreparedBuildProbe>>>,
    id: u64,
    draft: PreparedBuildProbe,
    options: BuildOptions,
) -> wake_dev_server::DevMountCandidate {
    let preliminary_interests = probe_watch_interests(&draft);
    let accepted_slot = Arc::new(Mutex::new(None::<PreparedBuild>));
    let materialize_slot = Arc::clone(&accepted_slot);
    let materialize_state = Arc::clone(&state);
    let materialize_draft = draft.clone();
    wake_dev_server::DevMountCandidate::new(
        preliminary_interests,
        move || {
            let result = materialize_build_probe(materialize_draft)
                .and_then(|prepared| prepare_dev_refresh_candidate(prepared, &options));
            match result {
                Ok((prepared, plan, watch_interests, _generated_paths)) => {
                    let generated_paths = {
                        let state = materialize_state
                            .lock()
                            .unwrap_or_else(|poisoned| poisoned.into_inner());
                        generation_changed_paths(&state.accepted.generation, &prepared.generation)
                    };
                    *materialize_slot
                        .lock()
                        .unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(prepared);
                    Ok(wake_dev_server::DevMountMaterialization {
                        plan,
                        watch_interests,
                        generated_paths,
                    })
                }
                Err(error) => {
                    let diagnostic = wake_error_diagnostic(error);
                    let mut state = materialize_state
                        .lock()
                        .unwrap_or_else(|poisoned| poisoned.into_inner());
                    if let CandidateState::Pending {
                        id: current_id,
                        last_error,
                        ..
                    } = &mut state.candidate
                        && *current_id == id
                    {
                        *last_error = Some(diagnostic.clone());
                    }
                    Err(diagnostic)
                }
            }
        },
        move |outcome| {
            let mut state = state
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            let current = matches!(
                &state.candidate,
                CandidateState::Pending { id: current_id, .. } if *current_id == id
            );
            if !current {
                return;
            }
            match outcome {
                wake_dev_server::RefreshOutcome::Committed => {
                    if let Some(accepted) = accepted_slot
                        .lock()
                        .unwrap_or_else(|poisoned| poisoned.into_inner())
                        .take()
                    {
                        state.accepted = accepted;
                        state.candidate = CandidateState::Stable;
                    }
                }
                wake_dev_server::RefreshOutcome::Superseded => {
                    state.candidate = CandidateState::Stable;
                }
                wake_dev_server::RefreshOutcome::RetryableFailure
                | wake_dev_server::RefreshOutcome::Aborted => {}
            }
        },
    )
}

fn alias_watch_interest(path: PathBuf) -> WatchInterest {
    // An alias target can change shape while the server is alive (missing -> dotted directory,
    // file -> directory). A source tree matches the exact root in every shape, then promotes to a
    // recursive registration once a directory exists.
    WatchInterest::tree(path)
}

fn project_control_interests(prepared: &PreparedBuild) -> Vec<WatchInterest> {
    project_control_interests_from(
        &prepared.config_dir,
        &prepared.root,
        prepared.explicit_entry.as_deref(),
        &prepared.config.typescript.inherited_configs,
    )
}

fn project_control_paths(
    config_dir: &Path,
    root: &Path,
    explicit_entry: Option<&Path>,
    inherited_configs: &[PathBuf],
) -> Vec<PathBuf> {
    const INSTALL_LOCKS: [&str; 3] = ["yarn.lock", "package-lock.json", "pnpm-lock.yaml"];

    let mut paths = vec![
        config_dir.join(wake_config::CONFIG_FILE),
        config_dir.join("tsconfig.json"),
        root.join(".browserslistrc"),
        root.join("package.json"),
        root.join(".pnp.cjs"),
        root.join("yarn.lock"),
        root.join("package-lock.json"),
        root.join("pnpm-lock.yaml"),
        root.join("wake-federation.lock"),
    ];
    paths.extend_from_slice(inherited_configs);
    if root.join(".pnp.cjs").is_file() {
        paths.push(root.join(".pnp.data.json"));
    }

    // Resolver discovery starts at the logical project entry. A user-supplied entry may live
    // outside the project root, so it contributes a second discovery chain. Generated `.wake`
    // namespaces never become control owners.
    let mut discovery_roots = vec![root];
    if let Some(parent) = explicit_entry.and_then(Path::parent)
        && parent != root
    {
        discovery_roots.push(parent);
    }
    for start in discovery_roots {
        let pnp_root = start
            .ancestors()
            .find(|ancestor| ancestor.join(".pnp.cjs").is_file());
        let install_root = start.ancestors().find(|ancestor| {
            INSTALL_LOCKS
                .iter()
                .any(|name| ancestor.join(name).is_file())
        });
        let discovery_boundary = pnp_root.or(install_root).unwrap_or(start);
        // Match resolver PnP discovery: every closer `.pnp.cjs` marker can replace the currently
        // selected manifest, but sibling data/lock files matter only at the first actual root.
        for ancestor in start.ancestors() {
            let loader = ancestor.join(".pnp.cjs");
            paths.push(loader.clone());
            if loader.is_file() {
                paths.push(ancestor.join(".pnp.data.json"));
                paths.push(ancestor.join("yarn.lock"));
                if ancestor.join("package.json").is_file() {
                    paths.push(ancestor.join("package.json"));
                }
                break;
            }
            if ancestor == discovery_boundary {
                break;
            }
        }

        // Lockfiles are invalidation witnesses rather than resolver configuration. Retain only
        // the nearest discovered installation root, while watching its sibling lock names so a
        // package-manager switch cannot pass unnoticed.
        if let Some(install_root) = install_root {
            paths.extend(INSTALL_LOCKS.iter().map(|name| install_root.join(name)));
            let package = install_root.join("package.json");
            if package.is_file() {
                paths.push(package);
            }
        }
    }
    paths.sort();
    paths.dedup();
    paths
}

fn project_control_interests_from(
    config_dir: &Path,
    root: &Path,
    explicit_entry: Option<&Path>,
    inherited_configs: &[PathBuf],
) -> Vec<WatchInterest> {
    project_control_paths(config_dir, root, explicit_entry, inherited_configs)
        .into_iter()
        .map(|path| WatchInterest::exact_file(path).resolve_against(root))
        .collect()
}

fn project_watch_interests(prepared: &PreparedBuild) -> Vec<WatchInterest> {
    let local = project_local_watch_interests(
        &prepared.config_dir,
        &prepared.root,
        &prepared.logical_entry,
        prepared.explicit_entry.as_deref(),
        &prepared.config,
    );
    union_watch_interests(&local, &package_resource_watch_interests(&prepared.root))
}

fn probe_watch_interests(prepared: &PreparedBuildProbe) -> Vec<WatchInterest> {
    union_watch_interests(
        &probe_local_watch_interests(prepared),
        &package_resource_watch_interests(&prepared.root),
    )
}

fn probe_local_watch_interests(prepared: &PreparedBuildProbe) -> Vec<WatchInterest> {
    project_local_watch_interests(
        &prepared.config_dir,
        &prepared.root,
        &prepared.logical_entry,
        prepared.explicit_entry.as_deref(),
        &prepared.config,
    )
}

fn package_resource_watch_interests(root: &Path) -> Vec<WatchInterest> {
    // Install dependency coverage before building a candidate. Invalid PnP data is reported by
    // the build; existing exact control interests retain recovery coverage for a repaired graph.
    #[cfg(test)]
    {
        *PACKAGE_WATCH_QUERIES
            .lock()
            .unwrap()
            .entry(root.to_owned())
            .or_default() += 1;
    }
    let resolution = wake_resolver::ResolutionEnvironment::new(Arc::new(OsFileSystem));
    resolution
        .package_resource_watches(root)
        .unwrap_or_default()
        .into_iter()
        .map(|watch| match watch {
            wake_resolver::PackageResourceWatch::Archive(path) => WatchInterest::exact_file(path),
            wake_resolver::PackageResourceWatch::Directory(path) => {
                WatchInterest::all_files_tree(path)
            }
        })
        .map(|interest| interest.resolve_against(root))
        .collect()
}

fn project_local_watch_interests(
    config_dir: &Path,
    root: &Path,
    logical_entry: &Path,
    explicit_entry: Option<&Path>,
    config: &wake_config::Config,
) -> Vec<WatchInterest> {
    let mut interests = vec![
        WatchInterest::project_resources(root),
        WatchInterest::all_files_tree(root.join("public")),
        WatchInterest::exact_file(root.join("index.html")),
    ];
    interests.push(WatchInterest::exact_file(wake_html::template_path(
        root,
        config.html.template.as_deref().map(Path::new),
    )));
    // Physical generated entries are projected at stable `.wake` module identities and are
    // driven by their source facts. Only a user-owned source entry is itself a watch input.
    if !logical_entry.starts_with(root.join(".wake")) {
        interests.push(WatchInterest::exact_file(logical_entry.to_path_buf()));
    }
    interests.extend(project_control_interests_from(
        config_dir,
        root,
        explicit_entry,
        &config.typescript.inherited_configs,
    ));
    interests.extend(
        config
            .typescript
            .paths
            .iter()
            .map(|(_, path)| alias_watch_interest(path.clone())),
    );
    interests.extend(
        config
            .typescript
            .files
            .iter()
            .cloned()
            .map(WatchInterest::exact_file),
    );
    interests.extend(
        config
            .component_scan
            .iter()
            .map(|rule| WatchInterest::tree(root.join(&rule.cwd))),
    );
    // Only configured aliases are additional source ownership. Reserved `.wake` inputs were
    // rejected during probing, so no physical generated-output exception is needed here.
    interests.extend(
        config
            .alias
            .values()
            .map(|target| alias_watch_interest(absolute_from(root, Path::new(target)))),
    );
    interests.extend(
        config
            .federation
            .exposes
            .values()
            .map(|expose| alias_watch_interest(absolute_from(root, Path::new(&expose.entry)))),
    );
    interests = interests
        .into_iter()
        .map(|interest| interest.resolve_against(root))
        .collect();
    interests.sort();
    interests.dedup();
    interests
}

fn build_context_watch_interests(
    prepared: &PreparedBuild,
    options: &BuildOptions,
) -> Vec<WatchInterest> {
    let discovery = build_context_discovery_interests(options, &prepared.root);
    build_context_watch_interests_with_floor(prepared, options, &discovery)
}

fn build_context_watch_interests_with_floor(
    prepared: &PreparedBuild,
    options: &BuildOptions,
    discovery: &[WatchInterest],
) -> Vec<WatchInterest> {
    let project = build_context_interests_with_output(
        project_watch_interests(prepared),
        &prepared.root,
        &prepared.outdir,
        options,
    );
    union_watch_interests(&project, discovery)
}

fn build_context_probe_watch_interests(
    prepared: &PreparedBuildProbe,
    options: &BuildOptions,
) -> Vec<WatchInterest> {
    let discovery = build_context_discovery_interests(options, &prepared.root);
    build_context_probe_watch_interests_with_floor(prepared, options, &discovery)
}

fn build_context_probe_watch_interests_with_floor(
    prepared: &PreparedBuildProbe,
    options: &BuildOptions,
    discovery: &[WatchInterest],
) -> Vec<WatchInterest> {
    let project = build_context_interests_with_output(
        probe_watch_interests(prepared),
        &prepared.root,
        &prepared.outdir,
        options,
    );
    union_watch_interests(&project, discovery)
}

fn build_context_interests_with_output(
    mut interests: Vec<WatchInterest>,
    root: &Path,
    outdir: &Path,
    options: &BuildOptions,
) -> Vec<WatchInterest> {
    if options.write {
        interests = interests
            .into_iter()
            .map(|interest| {
                interest
                    .excluding_tree(outdir.to_path_buf())
                    .resolve_against(root)
            })
            .collect();
        interests.sort();
        interests.dedup();
    }
    interests
}

fn extend_runtime_source_interests(
    prepared: &PreparedBuild,
    interests: &mut Vec<WatchInterest>,
    aliases: &[(String, PathBuf)],
) {
    let internal = prepared.root.join(".wake");
    interests.extend(
        aliases
            .iter()
            .map(|(_, path)| path)
            .filter(|path| !path.starts_with(&internal))
            .map(|path| alias_watch_interest(path.clone()).resolve_against(&prepared.root)),
    );
    interests.sort();
    interests.dedup();
}

fn changed_matches(changed: &[PathBuf], interests: &[WatchInterest]) -> bool {
    changed
        .iter()
        .any(|path| interests.iter().any(|interest| interest.matches(path)))
}

fn control_file_fingerprint(path: &Path) -> ControlFingerprint {
    let mut file = match std::fs::File::open(path) {
        Ok(file) => file,
        Err(error) => return ControlFingerprint::Unreadable(error.kind()),
    };
    let mut context = DigestContext::new(&SHA256);
    let mut len = 0_u64;
    let mut buffer = [0_u8; 64 * 1024];
    loop {
        let read = match file.read(&mut buffer) {
            Ok(0) => break,
            Ok(read) => read,
            Err(error) => return ControlFingerprint::Unreadable(error.kind()),
        };
        context.update(&buffer[..read]);
        len = len.saturating_add(read as u64);
    }
    let mut sha256 = [0_u8; 32];
    sha256.copy_from_slice(context.finish().as_ref());
    ControlFingerprint::Present { len, sha256 }
}

fn prepared_control_fingerprint(prepared: &PreparedBuild, path: &Path) -> ControlFingerprint {
    captured_control_fingerprint(&prepared.control_fingerprints, path)
}

fn captured_control_fingerprint(
    controls: &[ControlFileFingerprint],
    path: &Path,
) -> ControlFingerprint {
    controls
        .iter()
        .find_map(|(control, fingerprint)| (control == path).then(|| fingerprint.clone()))
        .expect("authoritative project controls are captured by the build probe")
}

fn control_snapshot_changed_error(config_dir: &Path) -> WakeError {
    WakeError::new(
        "WAKE_WATCH_SNAPSHOT_CHANGED",
        "project control files changed while preparing the build; retry from a fresh snapshot",
    )
    .at(&config_dir.join(wake_config::CONFIG_FILE))
}

fn config_fingerprints(dir: &Path) -> [ControlFingerprint; 2] {
    [wake_config::CONFIG_FILE, "tsconfig.json"]
        .map(|file| control_file_fingerprint(&dir.join(file)))
}

fn stable_project_control_snapshot(
    config_before: &[ControlFingerprint; 2],
    config_dir: &Path,
    root: &Path,
    explicit_entry: Option<&Path>,
    inherited_configs: &[PathBuf],
) -> Result<Vec<ControlFileFingerprint>, WakeError> {
    if config_fingerprints(config_dir) != *config_before {
        return Err(control_snapshot_changed_error(config_dir));
    }
    let first = build_control_fingerprints(config_dir, root, explicit_entry, inherited_configs);
    let second = build_control_fingerprints(config_dir, root, explicit_entry, inherited_configs);
    if first != second {
        return Err(control_snapshot_changed_error(config_dir));
    }
    Ok(second)
}

fn federation_lock_changed(
    changed: &[PathBuf],
    rescan: bool,
    interest: &WatchInterest,
    path: &Path,
    accepted: &ControlFingerprint,
) -> bool {
    (rescan || changed_matches(changed, std::slice::from_ref(interest)))
        && control_file_fingerprint(path) != *accepted
}

fn wake_error_diagnostic(error: WakeError) -> Diagnostic {
    let WakeError {
        code,
        message,
        path,
        diagnostics,
    } = error;
    let mut diagnostic = Diagnostic::error(message).with_code(code);
    if let Some(path) = path {
        diagnostic = diagnostic.with_path(path);
    }
    for detail in diagnostics {
        diagnostic = diagnostic.with_note(format!(
            "{}{}: {}",
            detail
                .code
                .as_deref()
                .map(|code| format!("[{code}] "))
                .unwrap_or_default(),
            detail.path.as_deref().unwrap_or("build"),
            detail.message
        ));
    }
    diagnostic
}

fn use_asset_delivery(prepared: &PreparedBuild, options: &BuildOptions) -> Result<bool, WakeError> {
    let config = &prepared.config;
    let path = config.public_path();
    let supported = !config.federation.enabled
        && !options.source_map
        && options.write
        && path.starts_with('/')
        && !path.contains("//")
        && path.ends_with('/')
        && path
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"/_-.".contains(&b))
        && !path.split('/').any(|part| matches!(part, "." | ".."));
    if config.html.service_worker == Some(true) && !supported {
        return Err(WakeError::new(
            "WAKE_DELIVERY",
            "service_worker requires a disk browser build without federation or source maps and a same-origin /path/",
        ));
    }
    Ok(supported
        && (!cfg!(feature = "experimental-isolated-chunks")
            || config.html.service_worker == Some(true)))
}

// Only the application and its retained watch session opt in. Docs and federation
// also consume create_bundler_options, but own different script-loading contracts.
fn application_bundler_options(
    prepared: &PreparedBuild,
    options: &BuildOptions,
    project_defaults: bool,
) -> Result<BundlerBuildOptions, WakeError> {
    let mut plan = create_bundler_options(prepared, options, project_defaults)?;
    plan.browser_delivery.sharded = project_defaults && use_asset_delivery(prepared, options)?;
    plan.experimental_isolated_chunks = !plan.browser_delivery.sharded
        && cfg!(feature = "experimental-isolated-chunks")
        && project_defaults
        && !prepared.config.federation.enabled;
    plan.browser_delivery.virtual_entry =
        options.entry.is_none() && !prepared.config.federation.enabled;
    Ok(plan)
}

fn create_bundler_options(
    prepared: &PreparedBuild,
    options: &BuildOptions,
    project_defaults: bool,
) -> Result<BundlerBuildOptions, WakeError> {
    let federation = if prepared.config.federation.enabled {
        FederationBuildPlan {
            remotes: prepared
                .config
                .federation
                .remotes
                .keys()
                .map(|name| name.as_str().to_owned())
                .collect(),
            shared: prepared
                .config
                .federation
                .shared
                .iter()
                .map(|(share_key, shared)| {
                    (share_key.clone(), share_key.clone(), shared.scope.clone())
                })
                .collect(),
            entry_export: (!prepared.config.federation.shared.is_empty()).then(|| {
                FederationEntryExport::page_scoped(
                    prepared.config.federation.name.as_str(),
                    federation::HOST_EXPOSE,
                )
            }),
            ..FederationBuildPlan::default()
        }
    } else {
        FederationBuildPlan::default()
    };

    Ok(BundlerBuildOptions {
        auto_import_style: prepared.config.transform.auto_import_style.clone(),
        project_root: Some(prepared.root.clone()),
        resolve: ResolveOptions {
            alias: prepared.aliases.clone(),
            ..ResolveOptions::default()
        },
        define: build_defines(&prepared.config, !project_defaults),
        extract_css: project_defaults,
        asset_inline_limit: 4096,
        public_path: prepared.config.public_path().to_owned(),
        minify: project_defaults,
        dead_module_elimination: project_defaults,
        source_map: options.source_map,
        css_in_js: true,
        tree_shaking: project_defaults,
        code_splitting: project_defaults,
        persistent_cache: persistent_cache_path(&prepared.root, options.cache, "cache.bin"),
        typescript_files: typescript::roots(&prepared.config.typescript)?,
        jsx: JsxOptions {
            development: false,
            script: prepared.config.typescript.script.clone(),
            import_source: prepared.config.typescript.jsx_import_source.clone(),
        },
        federation,
        target_env: resolve_target_env(&prepared.config, &prepared.root)?,
        ..BundlerBuildOptions::default()
    })
}

fn create_bundle_options(
    prepared: &PreparedBuild,
    options: &ResolvedBundleOptions,
) -> Result<BundlerBuildOptions, WakeError> {
    let target_env = match options.platform {
        BuildPlatform::Browser => resolve_target_env(&prepared.config, &prepared.root)?,
        BuildPlatform::Node => node_target_env(
            options
                .target
                .as_deref()
                .expect("Node bundle target is normalized"),
        )?,
    };
    let browser = options.platform == BuildPlatform::Browser;
    Ok(BundlerBuildOptions {
        auto_import_style: prepared.config.transform.auto_import_style.clone(),
        project_root: Some(prepared.root.clone()),
        resolve: ResolveOptions {
            alias: prepared.aliases.clone(),
            ..ResolveOptions::default()
        },
        platform: options.platform,
        module_format: options.format,
        external_packages: options.external.clone(),
        define: build_defines(&prepared.config, browser),
        // 省略 outfile 时保持旧的内存 browser bundle 资源阈值；精确 outfile 是严格
        // 单文件，因此必须内联资源，不能在目标目录旁静默生成额外文件。
        asset_inline_limit: if browser && options.outfile.is_none() {
            4096
        } else {
            usize::MAX
        },
        public_path: if browser {
            prepared.config.public_path().to_owned()
        } else {
            BundlerBuildOptions::default().public_path
        },
        minify: options.minify,
        dead_module_elimination: options.minify,
        source_map: options.source_map,
        css_in_js: browser,
        tree_shaking: options.minify,
        content_hash: false,
        persistent_cache: persistent_cache_path(&prepared.root, options.cache, "bundle-cache.bin"),
        typescript_files: typescript::roots(&prepared.config.typescript)?,
        jsx: JsxOptions {
            development: false,
            script: prepared.config.typescript.script.clone(),
            import_source: prepared.config.typescript.jsx_import_source.clone(),
        },
        target_env,
        ..BundlerBuildOptions::default()
    })
}

fn persistent_cache_path(root: &Path, enabled: bool, file_name: &str) -> Option<PathBuf> {
    enabled.then(|| root.join(".wake").join(file_name))
}

fn node_target_env(target: &str) -> Result<TargetEnv, WakeError> {
    let version = target.strip_prefix("node").unwrap_or("");
    let valid = !version.is_empty()
        && version.split('.').count() <= 2
        && version.split('.').all(|component| {
            !component.is_empty() && component.chars().all(|c| c.is_ascii_digit())
        });
    if !valid {
        return Err(WakeError::new(
            "WAKE_CONFIG",
            format!("invalid Node target `{target}`; expected node20 or node20.0"),
        ));
    }
    Ok(TargetEnv::new(vec![BrowserTarget::new("node", version)]))
}

struct ProjectBuildSession {
    generation: BuildGeneration,
    application: BuildSession,
    federation_inputs: federation::ProductionFederationInputs,
}

fn create_session(
    prepared: &mut PreparedBuild,
    options: &BuildOptions,
    project_defaults: bool,
) -> Result<ProjectBuildSession, WakeError> {
    let bundler_options = application_bundler_options(prepared, options, project_defaults)?;
    let federation_inputs = federation::render_production_inputs(prepared, options)?;
    prepared.install_product_inputs(federation_inputs.files())?;
    let generation = BuildGeneration::new(prepared.generation.file_system());
    let application = generation.retained_session(bundler_options);
    Ok(ProjectBuildSession {
        generation,
        application,
        federation_inputs,
    })
}

mod asset_delivery;
#[cfg(all(
    test,
    feature = "experimental-isolated-chunks",
    any(windows, target_os = "linux")
))]
mod cache_measurement;
mod cache_publication;

struct PreparedApplicationOutput {
    release: Option<cache_publication::Release>,
    result: BuildResult,
    output: Arc<BuildOutput>,
    federation: federation::FederationArtifacts,
    html: String,
}

fn prepare_application_output(
    prepared: &PreparedBuild,
    options: &BuildOptions,
    output: Arc<BuildOutput>,
    duration_ms: f64,
    federation: federation::FederationArtifacts,
    diagnostic_file_system: &dyn FileSystem,
    isolated: bool,
) -> Result<PreparedApplicationOutput, WakeError> {
    let diagnostics = diagnostic_infos(&output.diagnostics, &prepared.root, diagnostic_file_system);
    if output.has_errors() {
        return Err(
            WakeError::new("WAKE_BUILD", "Wake build failed").with_diagnostic_infos(diagnostics)
        );
    }

    let mut files = output
        .chunks
        .iter()
        .map(|chunk| OutputFile {
            path: chunk.file_name.clone(),
            kind: OutputFileKind::Chunk,
            bytes: chunk.code.len(),
        })
        .chain(output.assets.iter().map(|asset| OutputFile {
            path: asset.file_name.clone(),
            kind: if asset.is_css {
                OutputFileKind::Css
            } else {
                OutputFileKind::Asset
            },
            bytes: asset.bytes.len(),
        }))
        .collect::<Vec<_>>();
    // An explicit entry can produce a mutable bundle.js without a split runtime.
    let release = (isolated && output.chunks.len() > 1)
        .then(|| cache_publication::Release::new(&output))
        .transpose()?;
    if let Some(release) = &release {
        for chunk in &output.chunks {
            if let Some(map) = &chunk.source_map {
                files.push(OutputFile {
                    path: release.maps[&chunk.file_name].clone(),
                    kind: OutputFileKind::SourceMap,
                    bytes: map.len(),
                });
            }
        }
    }
    files.extend(federation.output_files());
    let html = emit_html(
        &prepared.root,
        &output,
        &prepared.config,
        federation.bootstrap_file.as_deref(),
    )?;
    if options.write {
        files.push(OutputFile {
            path: "index.html".to_string(),
            kind: OutputFileKind::Html,
            bytes: html.len(),
        });
    }

    Ok(PreparedApplicationOutput {
        release,
        result: BuildResult {
            success: true,
            module_count: output.module_count + federation.module_count,
            updated_module_count: output.updated_module_count + federation.updated_module_count,
            cached_module_count: output.cached_module_count + federation.cached_module_count,
            duration_ms,
            output_dir: None,
            code: (!options.write).then(|| output.entry().code.clone()),
            files,
            diagnostics,
        },
        output,
        federation,
        html,
    })
}

fn write_application_output(
    prepared: &PreparedBuild,
    application: &PreparedApplicationOutput,
    stage: &Path,
) -> Result<(), WakeError> {
    write_application_output_with(prepared, application, stage, None)
}

fn write_application_output_with<'a>(
    prepared: &PreparedBuild,
    application: &'a PreparedApplicationOutput,
    stage: &Path,
    generated: Option<&mut GeneratedFiles<'a>>,
) -> Result<(), WakeError> {
    // Docs, federation and cache-managed releases may consume the staged bytes.
    if let Some(generated) = generated.filter(|_| application.release.is_none()) {
        write_build_output_with(&application.output, stage, None, |path, bytes| {
            !prepared.config.federation.enabled && generated.reserve_chunk(path, bytes)
        })?;
    } else {
        write_build_output(&application.output, stage, application.release.as_ref())?;
    }
    application.federation.write_public_to(stage)?;
    let html_path = output_file_path(stage, "index.html")?;
    atomic_write(&html_path, application.html.as_bytes())?;
    // Hidden source maps are written before the public tree commits. If this step fails, the
    // previously published generation remains untouched.
    application
        .federation
        .write_hidden_source_maps_to(&prepared.root)
}

fn finish_output(
    prepared: &PreparedBuild,
    options: &BuildOptions,
    output: Arc<BuildOutput>,
    started: Instant,
    federation_generation: Option<federation::PreparedFederationGeneration>,
    generation: &mut BuildGeneration,
    cancellation: &CancellationToken,
) -> Result<BuildResult, WakeError> {
    let _progress =
        wake_common::progress::phase("finalize", || prepared.root.display().to_string());
    cancellation.check()?;
    let federation = federation::build_artifacts(
        prepared,
        Some(&output),
        federation_generation,
        generation,
        cancellation,
    )?;
    cancellation.check()?;
    let diagnostic_file_system = generation.file_system_view();
    let mut output = output;
    let grouped = use_asset_delivery(prepared, options)?;
    let embedded = if grouped && !output.has_errors() {
        asset_delivery::link(
            Arc::make_mut(&mut output),
            options.entry.is_none(),
            prepared.config.html.service_worker.unwrap_or(true),
            prepared.config.browser_cache.max_size,
            &mut [],
        )?
    } else {
        String::new()
    };
    let mut application = prepare_application_output(
        prepared,
        options,
        output,
        0.0,
        federation,
        diagnostic_file_system.as_ref(),
        cfg!(feature = "experimental-isolated-chunks")
            && !prepared.config.federation.enabled
            && !grouped,
    )?;
    if !embedded.is_empty() {
        wake_html::inject_head(&mut application.html, &embedded);
        if let Some(html) = application
            .result
            .files
            .iter_mut()
            .find(|f| f.path == "index.html")
        {
            html.bytes = application.html.len();
        }
    }
    if options.write {
        let template = wake_html::template_path(
            &prepared.root,
            prepared.config.html.template.as_deref().map(Path::new),
        );
        let public = prepared.root.join("public");
        let mut extra_worker_bytes = 0;
        let (public_files, target) = publish_staged_output_checked(
            &prepared.root,
            &[
                prepared.entry.as_path(),
                template.as_path(),
                public.as_path(),
            ],
            &prepared.outdir,
            OutputProduct::Application,
            cancellation,
            application.release.as_ref(),
            |stage, generated| {
                write_application_output_with(prepared, &application, stage, Some(generated))?;
                let mut inventory = generated.inventory();
                if let Some(paths) = inventory.as_deref_mut() {
                    for file in &application.result.files {
                        paths.insert(PathBuf::from(&file.path));
                    }
                    // These internal outputs are absent from the application result.
                    for chunk in &application.output.chunks {
                        if chunk.source_map.is_some() {
                            paths.insert(format!("{}.map", chunk.file_name).into());
                        }
                    }
                    if application.release.is_some() {
                        paths.insert("manifest.json".into());
                    }
                    paths.insert(OUTPUT_OWNERSHIP_FILE.into());
                }
                let mut files =
                    stage_public_assets(&public, stage, inventory.as_deref_mut(), grouped)?;
                let budget = prepared.config.browser_cache.max_size;
                if grouped
                    && application.result.success
                    && prepared.config.html.service_worker.unwrap_or(true)
                    && budget > 0
                {
                    let (tables, extra) = asset_delivery::public::publish(stage, &files, budget)?;
                    extra_worker_bytes = extra;
                    if let Some(paths) = inventory {
                        paths.extend(tables.iter().map(|f| PathBuf::from(&f.path)));
                    }
                    files.extend(tables);
                }
                Ok(files)
            },
        )?;
        if let Some(worker) = application
            .result
            .files
            .iter_mut()
            .find(|f| f.path == "wake-sw.js")
        {
            worker.bytes += extra_worker_bytes;
        }
        application.result.files.extend(public_files);
        application.result.output_dir = Some(target.to_string_lossy().into_owned());
    }
    application.result.duration_ms = started.elapsed().as_secs_f64() * 1000.0;
    Ok(application.result)
}

/// Copy fixed-name application assets inside the existing publication transaction.
fn stage_public_assets(
    public: &Path,
    stage: &Path,
    inventory: Option<&mut BTreeSet<PathBuf>>,
    grouped: bool,
) -> Result<Vec<OutputFile>, WakeError> {
    fn visit(
        base: &Path,
        source: &Path,
        stage: &Path,
        files: &mut Vec<OutputFile>,
        mut inventory: Option<&mut BTreeSet<PathBuf>>,
        grouped: bool,
    ) -> Result<(), WakeError> {
        let metadata = std::fs::symlink_metadata(source)
            .map_err(|error| WakeError::new("WAKE_IO", error.to_string()).at(source))?;
        if metadata_is_link_or_reparse_point(&metadata) {
            return Err(WakeError::new(
                "WAKE_IO",
                "public assets cannot contain links or reparse points",
            )
            .at(source));
        }
        if metadata.is_dir() {
            for entry in std::fs::read_dir(source)
                .map_err(|error| WakeError::new("WAKE_IO", error.to_string()).at(source))?
            {
                let entry = entry
                    .map_err(|error| WakeError::new("WAKE_IO", error.to_string()).at(source))?;
                visit(
                    base,
                    &entry.path(),
                    stage,
                    files,
                    inventory.as_deref_mut(),
                    grouped,
                )?;
            }
        } else if metadata.is_file() {
            let relative = source.strip_prefix(base).expect("public descendant");
            if relative == Path::new("index.html") {
                return Ok(());
            }
            if relative == Path::new(OUTPUT_OWNERSHIP_FILE)
                || relative == Path::new(".wake-output.lock")
            {
                return Err(
                    WakeError::new("WAKE_IO", "public asset uses a reserved output name")
                        .at(source),
                );
            }
            let grouped_path;
            let relative = if grouped {
                if ["assets/startup", "assets/chunks"]
                    .iter()
                    .any(|p| relative.starts_with(p))
                {
                    return Err(WakeError::new(
                        "WAKE_IO",
                        "public asset uses a Wake delivery namespace",
                    )
                    .at(source));
                }
                if relative.starts_with("assets")
                    || relative.starts_with(".well-known")
                    || matches!(
                        relative.to_str(),
                        Some("robots.txt" | "sitemap.xml" | "favicon.ico" | "manifest.webmanifest")
                    )
                {
                    relative
                } else {
                    grouped_path = Path::new("assets/public").join(relative);
                    &grouped_path
                }
            } else {
                relative
            };
            let target = output_file_path(stage, relative)?;
            if let Some(parent) = target.parent() {
                std::fs::create_dir_all(parent)
                    .map_err(|error| WakeError::new("WAKE_IO", error.to_string()).at(parent))?;
            }
            let mut destination = std::fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&target)
                .map_err(|error| {
                    WakeError::new(
                        "WAKE_IO",
                        format!("public asset collision or write failure: {error}"),
                    )
                    .at(&target)
                })?;
            let mut input = std::fs::File::open(source)
                .map_err(|error| WakeError::new("WAKE_IO", error.to_string()).at(source))?;
            let bytes = std::io::copy(&mut input, &mut destination)
                .map_err(|error| WakeError::new("WAKE_IO", error.to_string()).at(&target))?;
            if let Some(paths) = inventory {
                paths.insert(relative.to_path_buf());
            }
            files.push(OutputFile {
                path: relative.to_string_lossy().replace('\\', "/"),
                kind: OutputFileKind::Asset,
                bytes: bytes as usize,
            });
        } else {
            return Err(WakeError::new("WAKE_IO", "unsupported public asset type").at(source));
        }
        Ok(())
    }
    match std::fs::symlink_metadata(public) {
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => return Err(WakeError::new("WAKE_IO", error.to_string()).at(public)),
        Ok(_) => {}
    }
    let mut files = Vec::new();
    visit(public, public, stage, &mut files, inventory, grouped)?;
    files.sort_by(|left, right| left.path.cmp(&right.path));
    Ok(files)
}

fn finish_bundle(
    prepared: &PreparedBuild,
    options: &ResolvedBundleOptions,
    publication: (BuildOutput, impl FnOnce(&mut BuildOutput)),
    duration_ms: f64,
    diagnostic_file_system: &dyn FileSystem,
    protected_inputs: output::BundleInputs<'_>,
    cancellation: &CancellationToken,
) -> Result<BundleResult, WakeError> {
    let (mut output, finish_cache) = publication;
    let _progress =
        wake_common::progress::phase("finalize", || prepared.root.display().to_string());
    // A provisional result with diagnostics has already stored synchronously.
    // Render these before publication while all original sources are available.
    let mut diagnostics =
        diagnostic_infos(&output.diagnostics, &prepared.root, diagnostic_file_system);
    if output.has_errors() {
        return Err(
            WakeError::new("WAKE_BUILD", "Wake bundle failed").with_diagnostic_infos(diagnostics)
        );
    }
    if options.platform == BuildPlatform::Node && !output.assets.is_empty() {
        return Err(WakeError::new(
            "WAKE_BUILD",
            "Node bundle cannot emit browser assets",
        ));
    }
    if options.outfile.is_some() && !output.assets.is_empty() {
        return Err(WakeError::new(
            "WAKE_BUILD",
            "single-file bundle cannot emit sibling assets",
        ));
    }

    let output_file = options
        .outfile
        .as_deref()
        .map(|outfile| absolute_from(&prepared.root, outfile));
    let mut source_map = output.entry().source_map.clone();
    if !options.banner.is_empty()
        && let Some(map) = &source_map
    {
        let mut value: serde_json::Value = serde_json::from_str(map)
            .map_err(|error| WakeError::new("WAKE_INTERNAL", error.to_string()))?;
        let mappings = value["mappings"]
            .as_str()
            .ok_or_else(|| WakeError::new("WAKE_INTERNAL", "bundle source map has no mappings"))?;
        // CRLF is one generated line; lone CR and Unicode line separators also terminate JS lines.
        let prefix = format!("{}\n", options.banner);
        let lines = prefix
            .replace("\r\n", "\n")
            .chars()
            .filter(|c| matches!(c, '\n' | '\r' | '\u{2028}' | '\u{2029}'))
            .count();
        value["mappings"] = serde_json::Value::String(format!("{}{mappings}", ";".repeat(lines)));
        source_map = Some(
            serde_json::to_string(&value)
                .map_err(|error| WakeError::new("WAKE_INTERNAL", error.to_string()))?,
        );
    }
    if let (Some(map), Some(output_path)) = (&source_map, &output_file)
        && let Some(file_name) = output_path.file_name().and_then(|name| name.to_str())
    {
        source_map = Some(rewrite_source_map_file(map, file_name)?);
    }
    let source_map_file = output_file
        .as_ref()
        .filter(|_| source_map.is_some())
        .map(|path| append_path_suffix(path, ".map"));
    let mut code = if options.banner.is_empty() {
        std::mem::take(&mut output.bundle)
    } else {
        let mut code = String::with_capacity(options.banner.len() + 1 + output.bundle.len());
        code.push_str(&options.banner);
        code.push('\n');
        code.push_str(&output.bundle);
        code
    };
    // Separate the footer without changing the payload when only a map is requested.
    if !options.footer.is_empty() && !code.ends_with('\n') {
        code.push('\n');
    }
    if !options.footer.is_empty() {
        code.push_str(&options.footer);
        code.push('\n');
    }
    if let Some(map_path) = &source_map_file
        && let Some(map_name) = map_path.file_name().and_then(|name| name.to_str())
    {
        code.push_str("//# sourceMappingURL=");
        code.push_str(map_name);
        code.push('\n');
    }
    if let Some(path) = &output_file {
        let mut candidates = vec![ExactOutput::write(path, code.as_bytes())];
        if let (Some(map), Some(map_path)) = (&source_map, &source_map_file) {
            candidates.push(ExactOutput::write(map_path, map.as_bytes()));
        }
        cancellation.commit(|| {
            output::publish_bundle_outputs(&candidates, protected_inputs, || {
                finish_cache(&mut output)
            })
        })?;
    } else {
        finish_cache(&mut output);
    }
    if diagnostics.is_empty() && !output.diagnostics.is_empty() {
        diagnostics = diagnostic_infos(&output.diagnostics, &prepared.root, diagnostic_file_system);
    }
    let mut files = vec![OutputFile {
        path: output_file
            .as_ref()
            .map(|path| path.to_string_lossy().into_owned())
            .unwrap_or_else(|| output.entry().file_name.clone()),
        kind: OutputFileKind::Chunk,
        bytes: code.len(),
    }];
    if output_file.is_none() {
        files.extend(output.assets.iter().map(|asset| OutputFile {
            path: asset.file_name.clone(),
            kind: if asset.is_css {
                OutputFileKind::Css
            } else {
                OutputFileKind::Asset
            },
            bytes: asset.bytes.len(),
        }));
    }
    if let Some(map) = &source_map {
        files.push(OutputFile {
            path: source_map_file
                .as_ref()
                .map(|path| path.to_string_lossy().into_owned())
                .unwrap_or_else(|| format!("{}.map", output.entry().file_name)),
            kind: OutputFileKind::SourceMap,
            bytes: map.len(),
        });
    }

    Ok(BundleResult {
        success: true,
        module_count: output.module_count,
        updated_module_count: output.updated_module_count,
        cached_module_count: output.cached_module_count,
        duration_ms,
        output_file: output_file.map(|path| path.to_string_lossy().into_owned()),
        code,
        source_map,
        source_map_file: source_map_file.map(|path| path.to_string_lossy().into_owned()),
        files,
        diagnostics,
    })
}

fn rewrite_source_map_file(map: &str, file_name: &str) -> Result<String, WakeError> {
    let mut value = serde_json::from_str::<serde_json::Value>(map).map_err(|error| {
        WakeError::new(
            "WAKE_INTERNAL",
            format!("Wake generated an invalid source map: {error}"),
        )
    })?;
    let object = value.as_object_mut().ok_or_else(|| {
        WakeError::new(
            "WAKE_INTERNAL",
            "Wake generated a source map whose root is not an object",
        )
    })?;
    object.insert(
        "file".to_string(),
        serde_json::Value::String(file_name.to_string()),
    );
    serde_json::to_string(&value).map_err(|error| {
        WakeError::new(
            "WAKE_INTERNAL",
            format!("Wake could not serialize its source map: {error}"),
        )
    })
}

fn atomic_write(path: &Path, bytes: &[u8]) -> Result<(), WakeError> {
    let parent = path.parent().unwrap_or_else(|| Path::new("."));
    std::fs::create_dir_all(parent)
        .map_err(|error| WakeError::new("WAKE_IO", error.to_string()).at(parent))?;
    let temporary = prepare_output_file(path, bytes, ".wake-bundle-")?;
    install_output_file(path, temporary)
}

fn prepare_output_file(
    path: &Path,
    bytes: &[u8],
    prefix: &str,
) -> Result<tempfile::NamedTempFile, WakeError> {
    let parent = path.parent().unwrap_or_else(|| Path::new("."));
    let mut temporary = tempfile::Builder::new()
        .prefix(prefix)
        .tempfile_in(parent)
        .map_err(|error| WakeError::new("WAKE_IO", error.to_string()).at(parent))?;
    temporary
        .write_all(bytes)
        .and_then(|()| temporary.flush())
        .and_then(|()| temporary.as_file().sync_all())
        .map_err(|error| WakeError::new("WAKE_IO", error.to_string()).at(path))?;
    Ok(temporary)
}

fn install_output_file(
    path: &Path,
    mut temporary: tempfile::NamedTempFile,
) -> Result<(), WakeError> {
    for attempt in 0..10_u64 {
        match temporary.persist(path) {
            Ok(_) => return Ok(()),
            Err(error) => {
                let retryable = matches!(
                    error.error.kind(),
                    std::io::ErrorKind::PermissionDenied | std::io::ErrorKind::AlreadyExists
                );
                if !retryable || attempt == 9 {
                    return Err(WakeError::new("WAKE_IO", error.error.to_string()).at(path));
                }
                temporary = error.file;
                thread::sleep(std::time::Duration::from_millis((attempt + 1).min(5)));
            }
        }
    }
    unreachable!("atomic write retry loop returns on every terminal state")
}

fn append_path_suffix(path: &Path, suffix: &str) -> PathBuf {
    let mut value = path.as_os_str().to_os_string();
    value.push(suffix);
    PathBuf::from(value)
}

fn output_file_path(outdir: &Path, relative: impl AsRef<Path>) -> Result<PathBuf, WakeError> {
    let relative = relative.as_ref();
    if relative.as_os_str().is_empty()
        || relative.is_absolute()
        || relative
            .components()
            .any(|component| !matches!(component, Component::Normal(_)))
    {
        return Err(WakeError::new(
            "WAKE_INTERNAL",
            format!(
                "generated output path must be a non-empty relative path without traversal: {}",
                relative.display()
            ),
        ));
    }
    Ok(outdir.join(relative))
}

fn write_build_output(
    output: &Arc<BuildOutput>,
    outdir: &Path,
    release: Option<&cache_publication::Release>,
) -> Result<(), WakeError> {
    write_build_output_with(output, outdir, release, |_, _| false)?;
    if output.entry().file_name.starts_with("assets/startup/") {
        return Ok(());
    }
    write_delivery_inventory(output, outdir, release)
}

fn write_build_output_with<'a>(
    output: &'a Arc<BuildOutput>,
    outdir: &Path,
    release: Option<&cache_publication::Release>,
    mut reserve: impl FnMut(&Path, &'a [u8]) -> bool,
) -> Result<(), WakeError> {
    std::fs::create_dir_all(outdir)
        .map_err(|error| WakeError::new("WAKE_IO", error.to_string()).at(outdir))?;
    // Indices are valid for the entire immutable snapshot, even when a
    // subsequent generation has already replaced the session's output.
    #[derive(Clone, Copy)]
    enum Part {
        Script(usize),
        Map(usize),
        Asset(usize),
    }
    let mut files = Vec::new();
    for (index, chunk) in output.chunks.iter().enumerate() {
        let path = output_file_path(outdir, &chunk.file_name)?;
        if !reserve(&path, chunk.code.as_bytes()) {
            files.push((path, Part::Script(index)));
        }
        if let Some(map) = &chunk.source_map {
            let name = match release {
                Some(release) => release.maps[&chunk.file_name].clone(),
                None => format!("{}.map", chunk.file_name),
            };
            let map_path = output_file_path(outdir, name)?;
            if !reserve(&map_path, map.as_bytes()) {
                files.push((map_path, Part::Map(index)));
            }
        }
    }
    for (index, asset) in output.assets.iter().enumerate() {
        let path = output_file_path(outdir, &asset.file_name)?;
        files.push((path, Part::Asset(index)));
    }
    // Only the host installs prepared files, in source order. Bounded groups
    // limit the number of open temporary files.
    let io = wake_dataflow_engine::worker::flow::writers();
    for group in files.chunks(io.num_threads()) {
        let jobs = group
            .iter()
            .map(|(path, part)| {
                let path = path.clone();
                let output = Arc::clone(output);
                let part = *part;
                io.start(move || {
                    let parent = path.parent().expect("validated output path");
                    std::fs::create_dir_all(parent)
                        .map_err(|e| WakeError::new("WAKE_IO", e.to_string()).at(parent))?;
                    let bytes = match part {
                        Part::Script(i) => output.chunks[i].code.as_bytes(),
                        Part::Map(i) => output.chunks[i]
                            .source_map
                            .as_ref()
                            .expect("planned map")
                            .as_bytes(),
                        Part::Asset(i) => output.assets[i].bytes.as_slice(),
                    };
                    prepare_output_file(&path, bytes, ".wake-bundle-")
                })
            })
            .collect();
        let mut completed = Vec::with_capacity(group.len());
        wake_dataflow_engine::worker::flow::ordered(jobs, |r| completed.push(r));
        for ((path, _), file) in group.iter().zip(completed) {
            install_output_file(path, file?)?;
        }
    }
    Ok(())
}

// Only Docs and isolated releases consume this inventory. Regular applications
// publish their resource list via BuildResult.files and never serialize it.
fn write_delivery_inventory(
    output: &BuildOutput,
    outdir: &Path,
    release: Option<&cache_publication::Release>,
) -> Result<(), WakeError> {
    let mut manifest = serde_json::json!({
        "entry": output.entry().file_name,
        "chunks": output.chunks.iter().map(|chunk| &chunk.file_name).collect::<Vec<_>>(),
        "chunkStyles": output.chunks.iter().map(|chunk| serde_json::json!({
            "chunk": &chunk.file_name,
            "styles": &chunk.styles,
        })).collect::<Vec<_>>(),
        "assets": output.assets.iter().map(|asset| &asset.file_name).collect::<Vec<_>>(),
    });
    if let Some(release) = release {
        manifest["sha256"] = serde_json::json!(release.digests);
        if let Some(startup) = &output.browser_startup {
            manifest["runtime"] = serde_json::json!(startup.runtime);
            manifest["preloads"] = serde_json::json!(startup.preloads);
            manifest["bindingMaps"] = serde_json::json!(startup.layers);
        }
        if !release.maps.is_empty() {
            manifest["sourceMaps"] = serde_json::json!(release.maps);
        }
    }
    let path = output_file_path(outdir, "manifest.json")?;
    atomic_write(
        &path,
        &serde_json::to_vec_pretty(&manifest).expect("manifest serialization"),
    )?;
    Ok(())
}

fn emit_html(
    root: &Path,
    output: &BuildOutput,
    config: &wake_config::Config,
    federation_bootstrap: Option<&str>,
) -> Result<String, WakeError> {
    let versioned = |file: &String| {
        if file.starts_with("assets/startup/") {
            asset_delivery::startup_url(output, file)
        } else {
            file.clone()
        }
    };
    let scripts = if federation_bootstrap.is_some() {
        Vec::new()
    } else {
        output
            .chunks
            .iter()
            .filter(|chunk| chunk.is_entry)
            .map(|chunk| versioned(&chunk.file_name))
            .collect::<Vec<_>>()
    };
    let styles = output
        .entry()
        .styles
        .iter()
        .map(versioned)
        .collect::<Vec<_>>();
    let template = wake_html::load_template(root, config.html.template.as_deref().map(Path::new))
        .map_err(|error| WakeError::new("WAKE_IO", error.to_string()))?;
    if let Some(startup) = &output.browser_startup {
        return Ok(wake_html::generate_browser(
            &template,
            &wake_html::HtmlInputs {
                scripts: &scripts,
                styles: &styles,
                public_path: config.public_path(),
            },
            &startup.runtime,
            &startup.preloads,
            &startup.integrity,
            startup.cross_origin,
        ));
    }
    let mut html = wake_html::generate(
        Some(&template),
        &wake_html::HtmlInputs {
            scripts: &scripts,
            styles: &styles,
            public_path: config.public_path(),
        },
    );
    if output.entry().file_name.starts_with("assets/startup/") {
        for chunk in output
            .chunks
            .iter()
            .filter(|c| !c.is_entry && c.file_name.starts_with("assets/startup/"))
        {
            let version = asset_delivery::version(chunk.code.as_bytes());
            wake_html::inject_head(
                &mut html,
                &format!(
                    "<link rel=\"preload\" as=\"script\" href=\"{}{}?wake={}\">\n",
                    config.public_path(),
                    chunk.file_name,
                    version
                ),
            );
        }
    }
    if let Some(bootstrap) = federation_bootstrap {
        let src = if config.public_path().is_empty() {
            bootstrap.to_owned()
        } else if config.public_path().ends_with('/') {
            format!("{}{bootstrap}", config.public_path())
        } else {
            format!("{}/{bootstrap}", config.public_path())
        };
        let script = format!("<script type=\"module\" src=\"{src}\"></script>\n");
        if let Some(position) = html.find("</head>") {
            html.insert_str(position, &script);
        } else {
            html.push_str(&script);
        }
    }
    Ok(html)
}
fn build_defines(config: &wake_config::Config, development: bool) -> Vec<(String, String)> {
    let node_env = if development {
        "\"development\""
    } else {
        "\"production\""
    };
    let mut values = vec![
        ("process.env.NODE_ENV".to_string(), node_env.to_string()),
        // Wake emits classic-script chunks and currently provides live reload rather than
        // a module-level HMR API. Do not leak this ESM-only syntax into those chunks.
        ("import.meta.hot".to_string(), "false".to_string()),
        (
            "import.meta.url".to_string(),
            "__wake_require__.metaUrl()".to_string(),
        ),
    ];
    for (key, value) in &config.define {
        // `import.meta.hot` is a capability boundary, not an ordinary user define. Wake emits
        // classic-script chunks and its browser protocol performs full-page Live Reload, so no
        // caller may synthesize a truthy module-HMR object through configuration.
        if key == "import.meta.hot" {
            continue;
        }
        if let Some(existing) = values.iter_mut().find(|(name, _)| name == key) {
            existing.1 = value.clone();
        } else {
            values.push((key.clone(), value.clone()));
        }
    }
    values
}

fn resolve_target_env(config: &wake_config::Config, root: &Path) -> Result<TargetEnv, WakeError> {
    let targets = config
        .resolve_browser_targets(root)
        .map_err(|error| WakeError::new("WAKE_CONFIG", error.to_string()).at(root))?
        .into_iter()
        .map(|target| BrowserTarget::new(target.name, target.version))
        .collect();
    let mut environment = TargetEnv::new(targets);
    environment
        .apply_overrides(&config.transforms.include, &config.transforms.exclude)
        .map_err(|error| WakeError::new("WAKE_CONFIG", error))?;
    Ok(environment.with_polyfills(config.env.polyfill))
}

fn virtual_entry_target(root: &Path, config: &wake_config::Config) -> PathBuf {
    let target = config
        .html
        .entry
        .as_deref()
        .unwrap_or("src/entry.tsx")
        .replace('\\', "/");
    absolute_from(root, Path::new(&target))
}

fn virtual_entry_in(
    config: &wake_config::Config,
    generation: &mut GenerationDraft,
) -> Result<PathBuf, WakeError> {
    let target = config
        .html
        .entry
        .as_deref()
        .unwrap_or("src/entry.tsx")
        .replace('\\', "/");
    generation.write_file(
        Path::new("entry.tsx"),
        format!("import(\"@@/{target}\");\n").as_bytes(),
    )
}

fn metadata_is_link_or_reparse_point(metadata: &std::fs::Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt as _;
        const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x0000_0400;
        if metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
            return true;
        }
    }
    metadata.file_type().is_symlink()
}

fn resolve_physical_output_path_with_project_root(
    path: &Path,
    project_root: Option<&Path>,
    trusted_host_path: bool,
) -> Result<PathBuf, WakeError> {
    if !path.is_absolute() {
        return Err(WakeError::new(
            "WAKE_INTERNAL",
            format!(
                "output path was not resolved to an absolute path: {}",
                path.display()
            ),
        )
        .at(path));
    }

    let mut cursor = path.to_path_buf();
    let mut missing = Vec::new();
    let existing = loop {
        match std::fs::symlink_metadata(&cursor) {
            Ok(_) => break cursor,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                let Some(name) = cursor.file_name() else {
                    return Err(WakeError::new(
                        "WAKE_CONFIG",
                        format!("refusing unsafe output directory: {}", path.display()),
                    )
                    .at(path));
                };
                missing.push(name.to_os_string());
                cursor = cursor
                    .parent()
                    .unwrap_or_else(|| Path::new(""))
                    .to_path_buf();
            }
            Err(error) => return Err(WakeError::new("WAKE_IO", error.to_string()).at(&cursor)),
        }
    };
    let mut physical = existing
        .canonicalize()
        .map(|path| wake_common::fs::normalize(&path))
        .map_err(|error| WakeError::new("WAKE_IO", error.to_string()).at(&existing))?;
    for component in missing.into_iter().rev() {
        physical.push(component);
    }
    let physical_project_root = project_root.and_then(|project_root| {
        project_root
            .canonicalize()
            .map(|path| wake_common::fs::normalize(&path))
            .ok()
    });
    for ancestor in path.ancestors() {
        match std::fs::symlink_metadata(ancestor) {
            Ok(metadata) if metadata_is_link_or_reparse_point(&metadata) => {
                // A host-level alias such as macOS `/tmp` is safe only when resolving the complete
                // requested path proves that publication remains inside the physical project.
                // Internal aliases that escape the project still fail closed below.
                let remains_inside_project = physical_project_root
                    .as_ref()
                    .is_some_and(|project_root| physical.starts_with(project_root));
                if !trusted_host_path && !remains_inside_project {
                    return Err(WakeError::new(
                        "WAKE_CONFIG",
                        format!(
                            "refusing to publish output through a symbolic link or reparse point: {}",
                            ancestor.display()
                        ),
                    )
                    .at(ancestor));
                }
            }
            Ok(_) => {}
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => {
                return Err(WakeError::new("WAKE_IO", error.to_string()).at(ancestor));
            }
        }
    }
    Ok(normalize_path(&physical))
}

fn resolve_physical_output_path(path: &Path) -> Result<PathBuf, WakeError> {
    resolve_physical_output_path_with_project_root(path, None, false)
}

fn resolve_physical_lock_path(path: &Path) -> Result<PathBuf, WakeError> {
    resolve_physical_output_path_with_project_root(path, None, true)
}

fn validate_output_ownership(target: &Path, product: OutputProduct) -> Result<(), WakeError> {
    let metadata = match std::fs::symlink_metadata(target) {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(WakeError::new("WAKE_IO", error.to_string()).at(target)),
    };
    if metadata_is_link_or_reparse_point(&metadata) || !metadata.is_dir() {
        return Err(WakeError::new(
            "WAKE_CONFIG",
            format!(
                "output target must be a real directory owned by Wake: {}",
                target.display()
            ),
        )
        .at(target));
    }
    let entries = std::fs::read_dir(target)
        .map_err(|error| WakeError::new("WAKE_IO", error.to_string()).at(target))?;
    let mut contains_output = false;
    for entry in entries {
        let entry =
            entry.map_err(|error| WakeError::new("WAKE_IO", error.to_string()).at(target))?;
        let path = entry.path();
        if is_output_commit_lock_path(&path) {
            let metadata = std::fs::symlink_metadata(&path)
                .map_err(|error| WakeError::new("WAKE_IO", error.to_string()).at(&path))?;
            if metadata_is_link_or_reparse_point(&metadata) || !metadata.is_file() {
                return Err(WakeError::new(
                    "WAKE_CONFIG",
                    "invalid Wake output-commit lock metadata",
                )
                .at(&path));
            }
        } else {
            contains_output = true;
        }
    }
    if !contains_output {
        return Ok(());
    }

    let marker = target.join(OUTPUT_OWNERSHIP_FILE);
    let marker_metadata = std::fs::symlink_metadata(&marker).map_err(|error| {
        let message = if error.kind() == std::io::ErrorKind::NotFound {
            format!(
                "refusing to replace non-empty output: missing {OUTPUT_OWNERSHIP_FILE} ownership marker. \
                 This directory may contain output from an older Wake version. \
                 Choose a new output directory with --outdir, or confirm this directory contains \
                 only build artifacts, move it to a backup location, and rebuild. \
                 Wake will create the marker automatically."
            )
        } else {
            format!(
                "refusing to replace non-empty output without a valid {OUTPUT_OWNERSHIP_FILE}: {error}"
            )
        };
        WakeError::new("WAKE_CONFIG", message).at(target)
    })?;
    if metadata_is_link_or_reparse_point(&marker_metadata) || !marker_metadata.is_file() {
        return Err(WakeError::new(
            "WAKE_CONFIG",
            format!("invalid Wake output ownership marker: {}", marker.display()),
        )
        .at(&marker));
    }
    let bytes = std::fs::read(&marker)
        .map_err(|error| WakeError::new("WAKE_IO", error.to_string()).at(&marker))?;
    let ownership = serde_json::from_slice::<OutputOwnership>(&bytes).map_err(|error| {
        WakeError::new(
            "WAKE_CONFIG",
            format!("invalid Wake output ownership marker: {error}"),
        )
        .at(&marker)
    })?;
    let expected = OutputOwnership::wake(product);
    if ownership != expected {
        return Err(WakeError::new(
            "WAKE_CONFIG",
            format!(
                "output directory is owned by `{}` rather than `{}`",
                ownership.product,
                product.as_str()
            ),
        )
        .at(target));
    }
    Ok(())
}

fn resolve_safe_output_directory(
    project_root: &Path,
    protected_inputs: &[&Path],
    requested: &Path,
    product: OutputProduct,
) -> Result<PathBuf, WakeError> {
    let target =
        resolve_physical_output_path_with_project_root(requested, Some(project_root), false)?;
    if target.file_name().is_none()
        || target == project_root
        || project_root.starts_with(&target)
        || protected_inputs
            .iter()
            .any(|input| input.starts_with(&target))
    {
        return Err(WakeError::new(
            "WAKE_CONFIG",
            format!(
                "refusing to publish {} output over a project, project ancestor, or input: {}",
                product.as_str(),
                target.display()
            ),
        )
        .at(&target));
    }
    validate_output_ownership(&target, product)?;
    Ok(target)
}

fn write_output_ownership_marker(staging: &Path, product: OutputProduct) -> Result<(), WakeError> {
    let marker = staging.join(OUTPUT_OWNERSHIP_FILE);
    let bytes = serde_json::to_vec_pretty(&OutputOwnership::wake(product))
        .expect("output ownership serialization");
    atomic_write(&marker, &bytes)
}

fn publish_staged_output<T>(
    project_root: &Path,
    protected_inputs: &[&Path],
    requested: &Path,
    product: OutputProduct,
    cancellation: &CancellationToken,
    materialize: impl FnOnce(&Path) -> Result<T, WakeError>,
) -> Result<(T, PathBuf), WakeError> {
    publish_staged_output_checked(
        project_root,
        protected_inputs,
        requested,
        product,
        cancellation,
        None,
        |stage, _| materialize(stage),
    )
}

fn publish_staged_output_checked<'a, T>(
    project_root: &Path,
    protected_inputs: &[&Path],
    requested: &Path,
    product: OutputProduct,
    cancellation: &CancellationToken,
    release: Option<&cache_publication::Release>,
    materialize: impl FnOnce(&Path, &mut GeneratedFiles<'a>) -> Result<T, WakeError>,
) -> Result<(T, PathBuf), WakeError> {
    let _progress = wake_common::progress::phase("publish", || requested.display().to_string());
    let target = resolve_safe_output_directory(project_root, protected_inputs, requested, product)?;
    // Application and Docs staging belongs to the project domain, never the target's parent. A
    // valid output target cannot equal or contain `project_root`, so an ancestor output commit
    // cannot move or stale-clean a child publication's uncommitted staging tree.
    let staging = tempfile::Builder::new()
        .prefix(".wake-output-stage-")
        .tempdir_in(project_root)
        .map_err(|error| WakeError::new("WAKE_IO", error.to_string()).at(project_root))?;
    let stage_root = staging.path().join("output");
    std::fs::create_dir_all(&stage_root)
        .map_err(|error| WakeError::new("WAKE_IO", error.to_string()).at(&stage_root))?;
    let mut generated = GeneratedFiles::default();
    let value = materialize(&stage_root, &mut generated)?;
    write_output_ownership_marker(&stage_root, product)?;
    cancellation.commit(|| {
        directory_output::commit_with_generated(
            &stage_root,
            &target,
            None,
            product.as_str(),
            product.backup_prefix(),
            || {
                let locked_target = resolve_safe_output_directory(
                    project_root,
                    protected_inputs,
                    requested,
                    product,
                )?;
                if locked_target != target {
                    return Err(WakeError::new(
                        "WAKE_OUTPUT_COLLISION",
                        "output target identity changed while waiting for its publication lock",
                    )
                    .at(&locked_target));
                }
                if let Some(release) = release {
                    release.check_existing(&stage_root, &locked_target)?;
                }
                Ok(generated)
            },
            None,
        )
    })?;
    Ok((value, target))
}

fn absolute_from(root: &Path, path: &Path) -> PathBuf {
    if path.is_absolute() {
        normalize_path(path)
    } else {
        normalize_path(&root.join(path))
    }
}

fn absolute_from_project_root(
    configured_root: &Path,
    physical_root: &Path,
    path: &Path,
) -> PathBuf {
    if !path.is_absolute() {
        return normalize_path(&physical_root.join(path));
    }
    let path = normalize_path(path);
    path.strip_prefix(configured_root)
        .map(|relative| normalize_path(&physical_root.join(relative)))
        .unwrap_or(path)
}

fn normalize_path(path: &Path) -> PathBuf {
    let mut output = PathBuf::new();
    for component in path.components() {
        match component {
            Component::ParentDir => {
                output.pop();
            }
            Component::CurDir => {}
            other => output.push(other.as_os_str()),
        }
    }
    output
}

/// Resolve one stable physical identity for project-local paths before aliases, entries, caches,
/// and file watchers are created. On Windows this expands 8.3 paths such as `RUNNER~1`; without
/// it, notify can report a long path that does not match the bundler's short-path cache key.
fn canonical_project_root(path: &Path) -> Result<PathBuf, WakeError> {
    path.canonicalize()
        .map(|path| wake_common::fs::normalize(&path))
        .map_err(|error| WakeError::new("WAKE_IO", error.to_string()).at(path))
}

fn sanitize_namespace(namespace: &str) -> String {
    namespace
        .chars()
        .map(|character| {
            if character.is_ascii_alphanumeric() {
                character
            } else {
                '_'
            }
        })
        .collect()
}

enum ContextCommand {
    Rebuild {
        invalidation: WatchInvalidation,
        covered_revision: Option<WatchPlanRevision>,
        cancellation: CancellationToken,
        response: Completion<Result<BuildResult, WakeError>>,
    },
    Close {
        response: mpsc::Sender<()>,
    },
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord)]
pub struct WatchPlanRevision(pub u64);

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WatchPlanSnapshot {
    pub revision: WatchPlanRevision,
    pub root: PathBuf,
    pub interests: Vec<WatchInterest>,
}

/// Probe-only state for a watched build before it is allowed to create generated inputs or a
/// retained build session. A waiting bootstrap is recoverable: callers keep its plan installed,
/// report the diagnostic, and retry activation after a matching filesystem event or Rescan.
#[derive(Debug, Clone)]
pub enum BuildWatchBootstrapState {
    Waiting {
        plan: WatchPlanSnapshot,
        error: WakeError,
    },
    Activatable {
        plan: WatchPlanSnapshot,
    },
    Activated {
        plan: WatchPlanSnapshot,
    },
}

impl BuildWatchBootstrapState {
    pub fn plan(&self) -> &WatchPlanSnapshot {
        match self {
            Self::Waiting { plan, .. } | Self::Activatable { plan } | Self::Activated { plan } => {
                plan
            }
        }
    }
}

enum BuildWatchBootstrapCandidate {
    Waiting,
    Probe {
        identity: BuildProbeIdentity,
        probe: Box<PreparedBuildProbe>,
    },
    Prepared {
        identity: BuildProbeIdentity,
        prepared: Box<PreparedBuild>,
        interests: Vec<WatchInterest>,
    },
    Activated,
}

/// Application-owned startup transaction for `build --watch`.
///
/// Unlike [`BuildContext::create`], construction is strictly probe-only. The caller must install
/// the published plan and present its exact revision to [`Self::activate_at`]. Activation probes
/// again, materializes a candidate, publishes any refined coverage, and creates the retained
/// context only after that refined revision is also covered.
pub struct BuildWatchBootstrap {
    options: BuildOptions,
    fallback_root: PathBuf,
    plan: WatchPlanSnapshot,
    candidate: BuildWatchBootstrapCandidate,
    error: Option<WakeError>,
    #[cfg(test)]
    refined_interest_for_test: Option<WatchInterest>,
}

impl BuildWatchBootstrap {
    pub fn create(options: BuildOptions) -> Result<Self, WakeError> {
        let fallback_root = validate_build_watch_bootstrap_options(&options)?;
        match probe_build_candidate(&options) {
            Ok(probe) => {
                let plan = WatchPlanSnapshot {
                    revision: WatchPlanRevision(0),
                    root: probe.root.clone(),
                    interests: build_watch_bootstrap_probe_interests(
                        &options,
                        &fallback_root,
                        &probe,
                    ),
                };
                let identity = build_probe_identity(&probe);
                let mut bootstrap = Self {
                    options,
                    fallback_root,
                    plan,
                    candidate: BuildWatchBootstrapCandidate::Probe {
                        identity,
                        probe: Box::new(probe),
                    },
                    error: None,
                    #[cfg(test)]
                    refined_interest_for_test: None,
                };
                if let Err(error) = validate_build_watch_probe(match &bootstrap.candidate {
                    BuildWatchBootstrapCandidate::Probe { probe, .. } => probe,
                    _ => unreachable!("a successful constructor owns a probe"),
                }) {
                    bootstrap.set_waiting(error);
                }
                Ok(bootstrap)
            }
            Err(error) => {
                let interests = build_watch_bootstrap_recovery_interests(
                    &options,
                    &fallback_root,
                    &fallback_root,
                    &error,
                );
                Ok(Self {
                    options,
                    fallback_root: fallback_root.clone(),
                    plan: WatchPlanSnapshot {
                        revision: WatchPlanRevision(0),
                        root: fallback_root,
                        interests,
                    },
                    candidate: BuildWatchBootstrapCandidate::Waiting,
                    error: Some(error),
                    #[cfg(test)]
                    refined_interest_for_test: None,
                })
            }
        }
    }

    pub fn state(&self) -> BuildWatchBootstrapState {
        let plan = self.plan.clone();
        match (&self.candidate, &self.error) {
            (BuildWatchBootstrapCandidate::Waiting, Some(error)) => {
                BuildWatchBootstrapState::Waiting {
                    plan,
                    error: error.clone(),
                }
            }
            (BuildWatchBootstrapCandidate::Activated, _) => {
                BuildWatchBootstrapState::Activated { plan }
            }
            _ => BuildWatchBootstrapState::Activatable { plan },
        }
    }

    pub fn watch_plan(&self) -> WatchPlanSnapshot {
        self.plan.clone()
    }

    /// Activate only under a capability for the currently published bootstrap revision.
    /// `WAKE_WATCH_COVERAGE_PENDING` is an internal frontend control signal: callers install the
    /// newly published plan and retry with an authoritative Rescan without reporting it as a build
    /// diagnostic.
    pub fn activate_at(
        &mut self,
        covered_revision: WatchPlanRevision,
    ) -> Result<BuildContext, WakeError> {
        if matches!(self.candidate, BuildWatchBootstrapCandidate::Activated) {
            return Err(WakeError::new(
                "WAKE_INTERNAL",
                "build watch bootstrap was already activated",
            ));
        }
        if covered_revision != self.plan.revision {
            return Err(watch_coverage_pending_error());
        }

        // A previously prepared value was rendered only to discover refined interests. Once the
        // caller presents coverage for that revision, start from a fresh probe and render again;
        // source files may have changed while the watcher was installing the wider plan even when
        // the control-file identity stayed constant.
        self.reprobe(false)?;
        if covered_revision != self.plan.revision {
            return Err(watch_coverage_pending_error());
        }

        if matches!(self.candidate, BuildWatchBootstrapCandidate::Probe { .. }) {
            let (identity, probe) = match &self.candidate {
                BuildWatchBootstrapCandidate::Probe { identity, probe } => {
                    (identity.clone(), probe.as_ref().clone())
                }
                _ => unreachable!("bootstrap probe state was checked"),
            };
            let prepared = match materialize_build_probe(probe) {
                Ok(prepared) => prepared,
                Err(error) => {
                    self.set_waiting(error.clone());
                    return Err(error);
                }
            };
            let refined = build_context_watch_interests(&prepared, &self.options);
            #[cfg(test)]
            let refined = {
                let mut refined = refined;
                if let Some(interest) = self.refined_interest_for_test.take() {
                    refined.push(interest.resolve_against(&prepared.root));
                }
                refined
            };
            self.merge_plan(prepared.root.clone(), refined.clone());
            self.candidate = BuildWatchBootstrapCandidate::Prepared {
                identity,
                prepared: Box::new(prepared),
                interests: refined,
            };
            if covered_revision != self.plan.revision {
                return Err(watch_coverage_pending_error());
            }

            // Materialization can overlap a control-file replacement. Never hand a prepared
            // generation to a retained context until a fresh probe proves it still represents the
            // same authoritative snapshot.
            let prepared_identity = match &self.candidate {
                BuildWatchBootstrapCandidate::Prepared { identity, .. } => identity.clone(),
                _ => unreachable!("candidate was just prepared"),
            };
            self.reprobe(true)?;
            let still_current = matches!(
                &self.candidate,
                BuildWatchBootstrapCandidate::Prepared { identity, .. }
                    if *identity == prepared_identity
            );
            if !still_current || covered_revision != self.plan.revision {
                return Err(watch_coverage_pending_error());
            }
        }

        let (prepared, interests) = match &self.candidate {
            BuildWatchBootstrapCandidate::Prepared {
                prepared,
                interests,
                ..
            } => (prepared.as_ref().clone(), interests.clone()),
            BuildWatchBootstrapCandidate::Waiting => {
                return Err(self.error.clone().unwrap_or_else(|| {
                    WakeError::new("WAKE_INTERNAL", "build watch bootstrap lost its diagnostic")
                }));
            }
            BuildWatchBootstrapCandidate::Activated => {
                return Err(WakeError::new(
                    "WAKE_INTERNAL",
                    "build watch bootstrap was already activated",
                ));
            }
            BuildWatchBootstrapCandidate::Probe { .. } => {
                return Err(watch_coverage_pending_error());
            }
        };
        let context =
            BuildContext::from_prepared_with_interests(self.options.clone(), prepared, interests)?;
        self.candidate = BuildWatchBootstrapCandidate::Activated;
        self.error = None;
        Ok(context)
    }

    fn reprobe(&mut self, retain_matching_prepared: bool) -> Result<(), WakeError> {
        let probe = match probe_build_candidate(&self.options) {
            Ok(probe) => probe,
            Err(error) => {
                self.set_waiting(error.clone());
                return Err(error);
            }
        };
        let identity = build_probe_identity(&probe);
        let interests =
            build_watch_bootstrap_probe_interests(&self.options, &self.fallback_root, &probe);
        self.merge_plan(probe.root.clone(), interests);

        if let Err(error) = validate_build_watch_probe(&probe) {
            self.set_waiting(error.clone());
            return Err(error);
        }

        let retain_prepared = retain_matching_prepared
            && matches!(
                &self.candidate,
                BuildWatchBootstrapCandidate::Prepared {
                    identity: current,
                    ..
                } if *current == identity
            );
        if !retain_prepared {
            self.candidate = BuildWatchBootstrapCandidate::Probe {
                identity,
                probe: Box::new(probe),
            };
        }
        self.error = None;
        Ok(())
    }

    fn set_waiting(&mut self, error: WakeError) {
        let watch_root = self.plan.root.clone();
        let recovery = build_watch_bootstrap_recovery_interests(
            &self.options,
            &self.fallback_root,
            &watch_root,
            &error,
        );
        self.merge_plan(self.plan.root.clone(), recovery);
        self.candidate = BuildWatchBootstrapCandidate::Waiting;
        self.error = Some(error);
    }

    fn merge_plan(&mut self, root: PathBuf, interests: Vec<WatchInterest>) {
        let interests = union_watch_interests(&self.plan.interests, &interests);
        if self.plan.root != root || self.plan.interests != interests {
            self.plan.revision.0 = self.plan.revision.0.saturating_add(1);
            self.plan.root = root;
            self.plan.interests = interests;
        }
    }
}

fn validate_build_watch_probe(probe: &PreparedBuildProbe) -> Result<(), WakeError> {
    if !probe.logical_entry.is_file() {
        return Err(WakeError::new(
            "WAKE_IO",
            format!(
                "entry file does not exist: {}",
                probe.logical_entry.display()
            ),
        )
        .at(&probe.logical_entry));
    }
    Ok(())
}

fn validate_build_watch_bootstrap_options(options: &BuildOptions) -> Result<PathBuf, WakeError> {
    let process_cwd = std::env::current_dir()
        .map_err(|error| WakeError::new("WAKE_CONFIG", error.to_string()))?;
    let cwd = options
        .project
        .cwd
        .as_deref()
        .map(|cwd| absolute_from(&process_cwd, cwd))
        .unwrap_or(process_cwd);
    if !cwd.is_dir() {
        return Err(
            WakeError::new("WAKE_CONFIG", "cwd does not exist or is not a directory").at(&cwd),
        );
    }
    if let Some(config_path) = options.project.config_path.as_deref() {
        let path = absolute_from(&cwd, config_path);
        if path.file_name().and_then(|name| name.to_str()) != Some(wake_config::CONFIG_FILE) {
            return Err(WakeError::new(
                "WAKE_CONFIG",
                format!("configPath must point to {}", wake_config::CONFIG_FILE),
            )
            .at(&path));
        }
    }
    if let Some(federation) = &options.federation {
        federation
            .clone()
            .validate_and_normalize()
            .map_err(|error| WakeError::new("FED_CONFIG_INVALID", error.to_string()).at(&cwd))?;
    }
    // Validate the physical directory without discarding the caller's lexical identity. Exact
    // discovery witnesses resolved from a symlinked cwd must retain both declared and canonical
    // paths so replacing or redirecting that symlink can invalidate the bootstrap.
    canonical_project_root(&cwd)?;
    Ok(cwd)
}

fn build_context_discovery_interests(
    options: &BuildOptions,
    project_root: &Path,
) -> Vec<WatchInterest> {
    let process_cwd = std::env::current_dir().unwrap_or_else(|_| project_root.to_path_buf());
    let fallback_root = options
        .project
        .cwd
        .as_deref()
        .map(|cwd| absolute_from(&process_cwd, cwd))
        .unwrap_or(process_cwd);
    build_watch_bootstrap_discovery_interests(options, &fallback_root)
}

fn build_watch_bootstrap_discovery_interests(
    options: &BuildOptions,
    fallback_root: &Path,
) -> Vec<WatchInterest> {
    let mut paths = Vec::new();
    if let Some(config_path) = options.project.config_path.as_deref() {
        paths.push(absolute_from(fallback_root, config_path));
    } else {
        for ancestor in fallback_root.ancestors() {
            let config = ancestor.join(wake_config::CONFIG_FILE);
            let package = ancestor.join("package.json");
            paths.push(config.clone());
            paths.push(package.clone());
            if config.is_file() || package.is_file() {
                break;
            }
        }
    }
    if let Some(entry) = options.entry.as_deref() {
        paths.push(absolute_from(fallback_root, entry));
    }
    let mut interests = paths
        .into_iter()
        .map(|path| WatchInterest::exact_file(path).resolve_against(fallback_root))
        .collect::<Vec<_>>();
    interests.sort();
    interests.dedup();
    interests
}

fn build_watch_bootstrap_probe_interests(
    options: &BuildOptions,
    fallback_root: &Path,
    probe: &PreparedBuildProbe,
) -> Vec<WatchInterest> {
    union_watch_interests(
        &build_context_probe_watch_interests(probe, options),
        &build_watch_bootstrap_discovery_interests(options, fallback_root),
    )
}

fn build_watch_bootstrap_recovery_interests(
    options: &BuildOptions,
    fallback_root: &Path,
    watch_root: &Path,
    error: &WakeError,
) -> Vec<WatchInterest> {
    let mut interests = build_watch_bootstrap_discovery_interests(options, fallback_root);
    if let Some(path) = error.path.as_deref() {
        let path = absolute_from(watch_root, Path::new(path));
        let generated = path.starts_with(watch_root.join(".wake"));
        let exact = generated
            || path.file_name().and_then(|name| name.to_str()) == Some(wake_config::CONFIG_FILE);
        if !exact
            || !interests
                .iter()
                .any(|interest| interest.matches_exact_file(&path))
        {
            let interest = if exact {
                WatchInterest::exact_file(path)
            } else {
                WatchInterest::tree(path)
            };
            interests.push(interest.resolve_against(watch_root));
        }
    }
    if options.write {
        let outdir = absolute_from(
            watch_root,
            options
                .outdir
                .as_deref()
                .unwrap_or_else(|| Path::new("dist")),
        );
        interests = interests
            .into_iter()
            .map(|interest| {
                interest
                    .excluding_tree(outdir.clone())
                    .resolve_against(watch_root)
            })
            .collect();
        interests.sort();
        interests.dedup();
    }
    interests
}

struct BuildContextInner {
    sender: mpsc::Sender<ContextCommand>,
    join: Mutex<Option<thread::JoinHandle<()>>>,
    closed: AtomicBool,
    watch_plan: Arc<RwLock<WatchPlanSnapshot>>,
}

#[derive(Clone)]
pub struct BuildContext {
    inner: Arc<BuildContextInner>,
}

impl BuildContext {
    pub fn create(options: BuildOptions) -> Result<Self, WakeError> {
        // A retained context owns an isolated generation. Stable `.wake` paths are reserved for
        // one-shot production so concurrent watch/dev processes cannot overwrite one another.
        let prepared = prepare_build(&options)?;
        Self::from_prepared(options, prepared)
    }

    fn from_prepared(options: BuildOptions, prepared: PreparedBuild) -> Result<Self, WakeError> {
        let interests = build_context_watch_interests(&prepared, &options);
        Self::from_prepared_with_interests(options, prepared, interests)
    }

    fn from_prepared_with_interests(
        options: BuildOptions,
        prepared: PreparedBuild,
        interests: Vec<WatchInterest>,
    ) -> Result<Self, WakeError> {
        let discovery_floor = build_context_discovery_interests(&options, &prepared.root);
        let interests = union_watch_interests(&interests, &discovery_floor);
        let watch_plan = Arc::new(RwLock::new(WatchPlanSnapshot {
            revision: WatchPlanRevision(0),
            root: prepared.root.clone(),
            interests,
        }));
        let worker_watch_plan = Arc::clone(&watch_plan);
        let (sender, receiver) = mpsc::channel();
        let join = thread::Builder::new()
            .name("wake-build-context".to_string())
            .spawn(move || {
                let mut prepared = prepared;
                let session = create_session(&mut prepared, &options, true);
                run_build_context(
                    receiver,
                    prepared,
                    options,
                    session,
                    worker_watch_plan,
                    discovery_floor,
                );
            })
            .map_err(|error| WakeError::new("WAKE_INTERNAL", error.to_string()))?;
        Ok(Self {
            inner: Arc::new(BuildContextInner {
                sender,
                join: Mutex::new(Some(join)),
                closed: AtomicBool::new(false),
                watch_plan,
            }),
        })
    }

    /// An empty list requests an authoritative rescan. For a complete list of
    /// changes, a known source that is still an ordinary file can reuse its
    /// resolution graph while its dependency shape is unchanged. Structural
    /// changes and uncertain identities retain full discovery. Even a repeated
    /// notification publishes the application to the requested output directory.
    pub fn rebuild(
        &self,
        changed_paths: Vec<PathBuf>,
        cancellation: CancellationToken,
    ) -> Result<BuildResult, WakeError> {
        let invalidation = if changed_paths.is_empty() {
            WatchInvalidation::Rescan
        } else {
            WatchInvalidation::Paths(changed_paths)
        };
        self.send_rebuild(invalidation, cancellation, None)
    }

    pub fn rebuild_watch(
        &self,
        invalidation: WatchInvalidation,
        cancellation: CancellationToken,
    ) -> Result<BuildResult, WakeError> {
        self.send_rebuild(invalidation, cancellation, None)
    }

    /// Rebuild after a watcher frontend has confirmed complete coverage for `covered_revision`.
    /// If probing or materialization widens the plan, no generated input or build is allowed until
    /// the frontend installs the new revision and calls this method again with that capability.
    pub fn rebuild_watch_at(
        &self,
        invalidation: WatchInvalidation,
        covered_revision: WatchPlanRevision,
        cancellation: CancellationToken,
    ) -> Result<BuildResult, WakeError> {
        self.send_rebuild(invalidation, cancellation, Some(covered_revision))
    }

    fn send_rebuild(
        &self,
        invalidation: WatchInvalidation,
        cancellation: CancellationToken,
        covered_revision: Option<WatchPlanRevision>,
    ) -> Result<BuildResult, WakeError> {
        self.submit_rebuild(invalidation, cancellation, covered_revision)?
            .finish()
    }

    /// Queue a rebuild and immediately return its result edge. Attach a
    /// continuation with Flow::then without occupying a worker for the build.
    pub fn submit_rebuild(
        &self,
        invalidation: WatchInvalidation,
        cancellation: CancellationToken,
        covered_revision: Option<WatchPlanRevision>,
    ) -> Result<Flow<Result<BuildResult, WakeError>>, WakeError> {
        if self.inner.closed.load(Ordering::Acquire) {
            return Err(WakeError::closed("BuildContext"));
        }
        let (response, result) = Flow::pending(|| Err(WakeError::closed("BuildContext")));
        self.inner
            .sender
            .send(ContextCommand::Rebuild {
                invalidation,
                covered_revision,
                cancellation,
                response,
            })
            .map_err(|_| WakeError::closed("BuildContext"))?;
        Ok(result)
    }

    pub fn request_close(&self) {
        if !self.inner.closed.swap(true, Ordering::AcqRel) {
            let (sender, _) = mpsc::channel();
            let _ = self
                .inner
                .sender
                .send(ContextCommand::Close { response: sender });
        }
    }

    pub fn close(&self) {
        let response = if self.inner.closed.swap(true, Ordering::AcqRel) {
            None
        } else {
            let (sender, receiver) = mpsc::channel();
            let _ = self
                .inner
                .sender
                .send(ContextCommand::Close { response: sender });
            Some(receiver)
        };
        if let Some(receiver) = response {
            let _ = receiver.recv();
        }
        let mut join = self
            .inner
            .join
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if let Some(join) = join.take() {
            let _ = join.join();
        }
    }

    pub fn is_closed(&self) -> bool {
        self.inner.closed.load(Ordering::Acquire)
    }

    /// The authoritative typed watch plan for `build --watch` frontends. It can widen after a
    /// failed candidate build so that creating a newly configured alias target triggers recovery.
    pub fn watch_interests(&self) -> Vec<WatchInterest> {
        self.watch_plan().interests
    }

    /// One atomic view of the application-owned watch plan. Frontends install all interests for a
    /// revision before rebuilding and compare the post-build revision to close widening races.
    pub fn watch_plan(&self) -> WatchPlanSnapshot {
        self.inner
            .watch_plan
            .read()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone()
    }
}

impl Drop for BuildContextInner {
    fn drop(&mut self) {
        self.closed.store(true, Ordering::Release);
        let (sender, _) = mpsc::channel();
        let _ = self.sender.send(ContextCommand::Close { response: sender });
    }
}

fn replace_build_watch_plan(
    watch_plan: &RwLock<WatchPlanSnapshot>,
    root: PathBuf,
    mut interests: Vec<WatchInterest>,
) {
    interests.sort();
    interests.dedup();
    let mut plan = watch_plan
        .write()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    if plan.root != root || plan.interests != interests {
        plan.revision.0 = plan.revision.0.saturating_add(1);
        plan.root = root;
        plan.interests = interests;
    }
}

fn union_build_watch_plan(
    watch_plan: &RwLock<WatchPlanSnapshot>,
    root: PathBuf,
    candidate: &[WatchInterest],
) {
    let current = watch_plan
        .read()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .interests
        .clone();
    replace_build_watch_plan(watch_plan, root, union_watch_interests(&current, candidate));
}

struct BuildContextCandidate {
    identity: BuildProbeIdentity,
    probe: PreparedBuildProbe,
    materialized: Option<(PreparedBuild, Option<ProjectBuildSession>)>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct BuildProbeIdentity {
    config_dir: PathBuf,
    root: PathBuf,
    logical_entry: PathBuf,
    explicit_entry: Option<PathBuf>,
    outdir: PathBuf,
    controls: Vec<ControlFileFingerprint>,
}

fn build_control_fingerprints(
    config_dir: &Path,
    root: &Path,
    explicit_entry: Option<&Path>,
    inherited_configs: &[PathBuf],
) -> Vec<ControlFileFingerprint> {
    project_control_paths(config_dir, root, explicit_entry, inherited_configs)
        .into_iter()
        .map(|path| {
            let fingerprint = control_file_fingerprint(&path);
            (path, fingerprint)
        })
        .collect()
}

fn build_probe_identity(probe: &PreparedBuildProbe) -> BuildProbeIdentity {
    BuildProbeIdentity {
        config_dir: probe.config_dir.clone(),
        root: probe.root.clone(),
        logical_entry: probe.logical_entry.clone(),
        explicit_entry: probe.explicit_entry.clone(),
        outdir: probe.outdir.clone(),
        controls: probe.control_fingerprints.clone(),
    }
}

fn watch_coverage_pending_error() -> WakeError {
    WakeError::new(
        "WAKE_WATCH_COVERAGE_PENDING",
        "candidate watch coverage changed; install the latest watch-plan revision and rescan",
    )
}

fn run_build_context(
    receiver: mpsc::Receiver<ContextCommand>,
    prepared: PreparedBuild,
    options: BuildOptions,
    session: Result<ProjectBuildSession, WakeError>,
    watch_plan: Arc<RwLock<WatchPlanSnapshot>>,
    discovery_floor: Vec<WatchInterest>,
) {
    let (mut session, initial_error) = match session {
        Ok(session) => (Some(session), None),
        Err(error) => (None, Some(error)),
    };
    let stable_topology = build_topology(&prepared);
    let stable_federation_lock_fingerprint =
        prepared_control_fingerprint(&prepared, &prepared.root.join("wake-federation.lock"));
    let mut accepted_identity = build_probe_identity(&build_probe_from_prepared(&prepared));
    let mut refresh_state: RefreshState<PreparedBuild, BuildContextCandidate, WakeError> =
        RefreshState {
            accepted: prepared,
            next_id: 1,
            candidate: initial_error.map_or(CandidateState::Stable, |diagnostic| {
                CandidateState::Blocked { diagnostic }
            }),
        };
    while let Ok(command) = receiver.recv() {
        match command {
            ContextCommand::Rebuild {
                invalidation,
                covered_revision,
                cancellation,
                response,
            } => {
                let progress = wake_common::progress::build("rebuild", || {
                    refresh_state.accepted.entry.display().to_string()
                });
                let result = cancellation.check().and_then(|()| {
                    if covered_revision.is_some_and(|covered| {
                        covered
                            != watch_plan
                                .read()
                                .unwrap_or_else(|poisoned| poisoned.into_inner())
                                .revision
                    }) {
                        return Err(watch_coverage_pending_error());
                    }
                    let rescan = invalidation.is_rescan();
                    let paths =
                        context_change_paths(&refresh_state.accepted.root, invalidation.paths());
                    let control_interests = union_watch_interests(
                        &project_control_interests(&refresh_state.accepted),
                        &discovery_floor,
                    );
                    let federation_lock = WatchInterest::exact_file(
                        refresh_state.accepted.root.join("wake-federation.lock"),
                    )
                    .resolve_against(&refresh_state.accepted.root);
                    let federation_lock_changed = federation_lock_changed(
                        &paths,
                        rescan,
                        &federation_lock,
                        &refresh_state.accepted.root.join("wake-federation.lock"),
                        &stable_federation_lock_fingerprint,
                    );
                    if federation_lock_changed {
                        let error = restart_required_error("Federation lock changed");
                        refresh_state.candidate = CandidateState::Blocked {
                            diagnostic: error.clone(),
                        };
                        return Err(error);
                    }
                    let control_changed = rescan || changed_matches(&paths, &control_interests);
                    if control_changed {
                        let probe = match probe_build_candidate(&options) {
                            Ok(probe) => probe,
                            Err(error) => {
                                let recovery = recovery_watch_interests(
                                    build_context_watch_interests_with_floor(
                                        &refresh_state.accepted,
                                        &options,
                                        &discovery_floor,
                                    ),
                                    &refresh_state.accepted.root,
                                    &error,
                                );
                                union_build_watch_plan(
                                    &watch_plan,
                                    refresh_state.accepted.root.clone(),
                                    &recovery,
                                );
                                refresh_state.candidate = CandidateState::Blocked {
                                    diagnostic: error.clone(),
                                };
                                return Err(error);
                            }
                        };
                        if let Some(reason) =
                            build_topology_change(&stable_topology, &build_probe_topology(&probe))
                        {
                            let error = restart_required_error(reason);
                            union_build_watch_plan(
                                &watch_plan,
                                refresh_state.accepted.root.clone(),
                                &build_context_probe_watch_interests_with_floor(
                                    &probe,
                                    &options,
                                    &discovery_floor,
                                ),
                            );
                            refresh_state.candidate = CandidateState::Blocked {
                                diagnostic: error.clone(),
                            };
                            return Err(error);
                        }
                        let identity = build_probe_identity(&probe);
                        if rescan
                            && matches!(&refresh_state.candidate, CandidateState::Stable)
                            && refresh_state.accepted.config.component_scan.is_empty()
                            && identity == accepted_identity
                            && let Some(accepted_session) = session.as_mut()
                        {
                            return execute_context_session_build(
                                &refresh_state.accepted,
                                &options,
                                accepted_session,
                                &[],
                                true,
                                &cancellation,
                            );
                        }
                        let same_pending = matches!(
                            &refresh_state.candidate,
                            CandidateState::Pending { draft, .. }
                                if draft.identity == identity
                        );
                        if !same_pending {
                            let preliminary = build_context_probe_watch_interests_with_floor(
                                &probe,
                                &options,
                                &discovery_floor,
                            );
                            union_build_watch_plan(
                                &watch_plan,
                                refresh_state.accepted.root.clone(),
                                &preliminary,
                            );
                            let id = refresh_state.next_id;
                            refresh_state.next_id = refresh_state.next_id.wrapping_add(1).max(1);
                            refresh_state.candidate = CandidateState::Pending {
                                id,
                                draft: BuildContextCandidate {
                                    identity,
                                    probe,
                                    materialized: None,
                                },
                                last_error: None,
                            };
                            let after = watch_plan
                                .read()
                                .unwrap_or_else(|poisoned| poisoned.into_inner())
                                .revision;
                            if covered_revision.is_some_and(|covered| covered != after) {
                                return Err(watch_coverage_pending_error());
                            }
                        }
                    } else if let CandidateState::Blocked { diagnostic } = &refresh_state.candidate
                    {
                        return Err(diagnostic.clone());
                    } else if matches!(&refresh_state.candidate, CandidateState::Stable)
                        && refresh_state.accepted.config.component_scan.is_empty()
                    {
                        let mut invalidated = paths;
                        invalidated.sort();
                        invalidated.dedup();
                        return execute_context_session_build(
                            &refresh_state.accepted,
                            &options,
                            session.as_mut().expect("accepted build session"),
                            &invalidated,
                            true,
                            &cancellation,
                        );
                    } else if matches!(&refresh_state.candidate, CandidateState::Stable) {
                        let probe = build_probe_from_prepared(&refresh_state.accepted);
                        let id = refresh_state.next_id;
                        refresh_state.next_id = refresh_state.next_id.wrapping_add(1).max(1);
                        refresh_state.candidate = CandidateState::Pending {
                            id,
                            draft: BuildContextCandidate {
                                identity: build_probe_identity(&probe),
                                probe,
                                materialized: None,
                            },
                            last_error: None,
                        };
                    }

                    if matches!(&refresh_state.candidate, CandidateState::Pending { .. })
                        && covered_revision.is_some_and(|covered| {
                            covered
                                != watch_plan
                                    .read()
                                    .unwrap_or_else(|poisoned| poisoned.into_inner())
                                    .revision
                        })
                    {
                        return Err(watch_coverage_pending_error());
                    }

                    let pending =
                        std::mem::replace(&mut refresh_state.candidate, CandidateState::Stable);
                    let CandidateState::Pending {
                        id,
                        mut draft,
                        mut last_error,
                    } = pending
                    else {
                        return Err(WakeError::new(
                            "WAKE_INTERNAL",
                            "build refresh candidate state was lost",
                        ));
                    };

                    if draft.materialized.is_none() {
                        let candidate = match materialize_build_probe(draft.probe.clone()) {
                            Ok(candidate) => candidate,
                            Err(error) => {
                                last_error = Some(error.clone());
                                refresh_state.candidate = CandidateState::Pending {
                                    id,
                                    draft,
                                    last_error,
                                };
                                return Err(error);
                            }
                        };
                        // This first materialization exists only to discover the complete watch
                        // surface. Creating a retained bundler session here would let it escape
                        // before the frontend proves coverage for the refined plan.
                        draft.materialized = Some((candidate, None));
                    }

                    let refined = {
                        let (candidate, _) = draft
                            .materialized
                            .as_ref()
                            .expect("candidate was materialized");
                        build_context_watch_interests_with_floor(
                            candidate,
                            &options,
                            &discovery_floor,
                        )
                    };
                    union_build_watch_plan(
                        &watch_plan,
                        refresh_state.accepted.root.clone(),
                        &refined,
                    );
                    let after = watch_plan
                        .read()
                        .unwrap_or_else(|poisoned| poisoned.into_inner())
                        .revision;
                    if covered_revision.is_some_and(|covered| covered != after) {
                        refresh_state.candidate = CandidateState::Pending {
                            id,
                            draft,
                            last_error,
                        };
                        return Err(watch_coverage_pending_error());
                    }

                    let (mut candidate, candidate_session) = draft
                        .materialized
                        .take()
                        .expect("candidate was materialized");
                    let candidate_identity = draft.identity.clone();
                    let generation_changed = match refresh_application_generation(&mut candidate) {
                        Ok(changed) => changed,
                        Err(error) => {
                            last_error = Some(error.clone());
                            draft.materialized = Some((candidate, candidate_session));
                            refresh_state.candidate = CandidateState::Pending {
                                id,
                                draft,
                                last_error,
                            };
                            return Err(error);
                        }
                    };
                    let candidate_session =
                        (!generation_changed).then_some(candidate_session).flatten();
                    let reused_session = candidate_session.is_some();
                    let mut candidate_session = match candidate_session {
                        Some(session) => session,
                        None => match create_session(&mut candidate, &options, true) {
                            Ok(session) => session,
                            Err(error) => {
                                last_error = Some(error.clone());
                                draft.materialized = Some((candidate, None));
                                refresh_state.candidate = CandidateState::Pending {
                                    id,
                                    draft,
                                    last_error,
                                };
                                return Err(error);
                            }
                        },
                    };
                    let mut invalidated = paths;
                    invalidated.extend(generation_changed_paths(
                        &refresh_state.accepted.generation,
                        &candidate.generation,
                    ));
                    invalidated.sort();
                    invalidated.dedup();
                    progress.set_target(|| candidate.entry.display().to_string());
                    let result = execute_context_session_build(
                        &candidate,
                        &options,
                        &mut candidate_session,
                        &invalidated,
                        reused_session,
                        &cancellation,
                    );
                    if result.is_ok() {
                        let candidate_interests = build_context_watch_interests_with_floor(
                            &candidate,
                            &options,
                            &discovery_floor,
                        );
                        refresh_state.accepted = candidate;
                        accepted_identity = candidate_identity;
                        session = Some(candidate_session);
                        replace_build_watch_plan(
                            &watch_plan,
                            refresh_state.accepted.root.clone(),
                            candidate_interests,
                        );
                        refresh_state.candidate = CandidateState::Stable;
                    } else {
                        last_error = result.as_ref().err().cloned();
                        draft.materialized = Some((candidate, Some(candidate_session)));
                        refresh_state.candidate = CandidateState::Pending {
                            id,
                            draft,
                            last_error,
                        };
                    }
                    result
                });
                drop(progress);
                response.complete(result);
            }
            ContextCommand::Close { response } => {
                let _ = response.send(());
                break;
            }
        }
    }
}

fn context_change_paths(root: &Path, reported: &[PathBuf]) -> Vec<PathBuf> {
    let mut paths = Vec::with_capacity(reported.len());
    for path in reported {
        // Resolve relative paths against the accepted project, never the process cwd.
        // Keep both keys on a link retarget. The loader may retain the declared
        // spelling even though the watch interest observes the physical target.
        let absolute = root.join(path);
        let declared = wake_common::fs::normalize(&absolute);
        let resolved = wake_common::fs::resolve_existing_prefix(&absolute);
        if declared != resolved {
            paths.push(declared);
        }
        paths.push(resolved);
    }
    paths
}

fn is_ordinary_project_file(prepared: &PreparedBuild, path: &Path) -> bool {
    path.starts_with(&prepared.root)
        && !prepared.generation.owns_logical_file(path)
        && std::fs::symlink_metadata(path)
            .is_ok_and(|meta| meta.is_file() && !metadata_is_link_or_reparse_point(&meta))
}

fn execute_context_session_build(
    prepared: &PreparedBuild,
    options: &BuildOptions,
    session: &mut ProjectBuildSession,
    invalidated: &[PathBuf],
    invalidate: bool,
    cancellation: &CancellationToken,
) -> Result<BuildResult, WakeError> {
    let _progress =
        wake_common::progress::phase("compile-publish", || prepared.entry.display().to_string());
    let started = Instant::now();
    session.generation.advance_generation();
    let federation_generation = federation::bind_production_generation(
        prepared,
        options,
        &session.federation_inputs,
        session.generation.file_system_view(),
    )?;
    cancellation.check()?;
    if invalidate {
        if invalidated.is_empty() {
            session.application.invalidate_filesystem();
        } else if prepared.config.component_scan.is_empty()
            && !prepared.config.federation.enabled
            && (invalidated.len() > 1 || is_ordinary_project_file(prepared, &invalidated[0]))
        {
            session.application.invalidate_reported_paths(invalidated);
        } else {
            session.application.invalidate_paths(invalidated, true);
        }
    }
    let request = BuildRequest::new(&prepared.entry);
    let output = session.application.build_files(request);
    cancellation.check()?;
    finish_output(
        prepared,
        options,
        output,
        started,
        federation_generation,
        &mut session.generation,
        cancellation,
    )
}
#[derive(Debug, Clone, Default)]
pub struct DevServerOptions {
    /// JavaScript expression overrides, merged over TOML defines.
    pub define: std::collections::BTreeMap<String, String>,
    pub project: ProjectOptions,
    pub entry: Option<PathBuf>,
    pub host: Option<String>,
    pub port: Option<u16>,
    pub open: Option<bool>,
    /// Persist native Worker module compilation results across application dev server restarts.
    pub worker_cache: bool,
    /// Programmatic federation override. `None` uses `wake.config.toml`.
    pub federation: Option<FederationOptions>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(
    tag = "type",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum DevServerEvent {
    RebuildStart {
        changed_paths: Vec<String>,
        #[serde(skip_serializing_if = "Option::is_none")]
        workspace: Option<String>,
        #[serde(skip_serializing_if = "Option::is_none")]
        base_path: Option<String>,
    },
    Rebuilt {
        initial: bool,
        modules: usize,
        updated_modules: usize,
        cached_modules: usize,
        chunks: usize,
        assets: usize,
        duration_ms: f64,
        #[serde(skip_serializing_if = "Option::is_none")]
        workspace: Option<String>,
        #[serde(skip_serializing_if = "Option::is_none")]
        base_path: Option<String>,
    },
    Diagnostic {
        diagnostic: DiagnosticInfo,
    },
    WorkspaceState {
        total: usize,
        loaded: usize,
        failed: usize,
        #[serde(skip_serializing_if = "Option::is_none")]
        current: Option<String>,
        failed_names: Vec<String>,
    },
    FederationUpdated {
        remote: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        old_build_id: Option<String>,
        new_build_id: String,
        changed_exposes: Vec<String>,
        #[serde(skip_serializing_if = "Option::is_none")]
        types_hash: Option<String>,
        action: wake_dev_server::DevUpdateAction,
    },
    Closed,
}

#[derive(Clone)]
pub struct DevServer {
    handle: wake_dev_server::ServerHandle,
    events: Arc<Mutex<mpsc::Receiver<DevServerEvent>>>,
    federation_type_monitor: Option<federation_type_watch::FederationTypeMonitor>,
}

impl DevServer {
    pub fn url(&self) -> &str {
        self.handle.url()
    }

    pub fn request_close(&self) {
        if let Some(monitor) = &self.federation_type_monitor {
            monitor.request_stop();
        }
        self.handle.request_close();
    }

    pub fn close(&self) -> Result<(), WakeError> {
        if let Some(monitor) = &self.federation_type_monitor {
            monitor.request_stop();
        }
        let result = self
            .handle
            .close()
            .map_err(|error| WakeError::new("WAKE_IO", error.to_string()));
        if let Some(monitor) = &self.federation_type_monitor {
            monitor.stop_and_join();
        }
        result
    }

    pub fn wait_until_closed(&self) -> Result<(), WakeError> {
        let result = self
            .handle
            .wait()
            .map_err(|error| WakeError::new("WAKE_IO", error.to_string()));
        if let Some(monitor) = &self.federation_type_monitor {
            monitor.stop_and_join();
        }
        result
    }
    pub fn drain_events(&self) -> Vec<DevServerEvent> {
        let receiver = self
            .events
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        receiver.try_iter().collect()
    }
}

fn forward_dev_server_event(
    sender: &mpsc::Sender<DevServerEvent>,
    event: wake_dev_server::ServerEvent,
) {
    match event {
        wake_dev_server::ServerEvent::RebuildStart {
            changed_paths,
            workspace,
            base_path,
        } => {
            let _ = sender.send(DevServerEvent::RebuildStart {
                changed_paths: changed_paths
                    .into_iter()
                    .map(|path| path.to_string_lossy().into_owned())
                    .collect(),
                workspace,
                base_path,
            });
        }
        wake_dev_server::ServerEvent::Rebuilt {
            initial,
            modules,
            updated_modules,
            cached_modules,
            chunks,
            assets,
            duration_ms,
            workspace,
            base_path,
        } => {
            let _ = sender.send(DevServerEvent::Rebuilt {
                initial,
                modules,
                updated_modules,
                cached_modules,
                chunks,
                assets,
                duration_ms,
                workspace,
                base_path,
            });
        }
        wake_dev_server::ServerEvent::Diagnostics {
            diagnostics,
            sources,
        } => {
            for diagnostic in diagnostic_infos_from_captured_sources(&diagnostics, sources) {
                let _ = sender.send(DevServerEvent::Diagnostic { diagnostic });
            }
        }
        wake_dev_server::ServerEvent::WorkspaceState {
            total,
            loaded,
            failed,
            current,
            failed_names,
        } => {
            let _ = sender.send(DevServerEvent::WorkspaceState {
                total,
                loaded,
                failed,
                current,
                failed_names,
            });
        }
        wake_dev_server::ServerEvent::FederationUpdated {
            remote,
            old_build_id,
            new_build_id,
            changed_exposes,
            types_hash,
            action,
        } => {
            let _ = sender.send(DevServerEvent::FederationUpdated {
                remote,
                old_build_id,
                new_build_id,
                changed_exposes,
                types_hash,
                action,
            });
        }
        wake_dev_server::ServerEvent::Closed => {
            let _ = sender.send(DevServerEvent::Closed);
        }
    }
}

#[allow(clippy::result_large_err)]
pub fn start_dev_server(options: DevServerOptions) -> Result<DevServer, WakeError> {
    let _progress = wake_common::progress::build("dev-start", || {
        options
            .entry
            .as_deref()
            .or(options.project.cwd.as_deref())
            .unwrap_or_else(|| Path::new("."))
            .display()
            .to_string()
    });
    let dev_options = options.clone();
    let build_options = BuildOptions {
        define: options.define.clone(),
        project: options.project.clone(),
        entry: options.entry.clone(),
        write: false,
        federation: options.federation.clone(),
        ..BuildOptions::default()
    };
    let mut prepared = prepare_build(&build_options)?;
    let development_type_lock = if prepared.config.federation.enabled
        && prepared
            .config
            .federation
            .remotes
            .values()
            .any(|remote| !remote.dev_follow)
    {
        federation::load_production_lock(&prepared)?.map(Arc::new)
    } else {
        None
    };
    let initial_type_sync =
        if prepared.config.federation.enabled && !prepared.config.federation.remotes.is_empty() {
            // Development must never pair a newly followed remote build with stale declarations.
            // The synchronizer validates every remote first and only then atomically swaps the stable
            // editor index, so a partial network failure cannot publish a mixed build set.
            Some(federation_type_sync::sync_federation_types_for_development(
                &prepared.root,
                &prepared.config.federation,
                development_type_lock.as_deref(),
            )?)
        } else {
            None
        };
    let dev_federation = federation::prepare_dev(
        &prepared,
        &build_options,
        prepared.generation.file_system(),
        development_type_lock.clone(),
    )?;
    prepared.install_product_inputs(&dev_federation.generated_inputs)?;
    let mut dev_aliases = prepared.aliases.clone();
    dev_aliases.extend(dev_federation.aliases.clone());
    let config = &prepared.config;
    let server = &config.dev_server;
    let port = options.port.or(server.port).unwrap_or(5173);
    let host = options
        .host
        .or_else(|| server.host.clone())
        .unwrap_or_else(|| "127.0.0.1".to_string());
    let proxies = server
        .proxy
        .iter()
        .map(|proxy| wake_dev_server::ProxyRule {
            connect_timeout_ms: proxy.connect_timeout_ms,
            request_timeout_ms: proxy.request_timeout_ms,
            ws: proxy.ws,
            context: proxy.context.clone(),
            target: proxy.target.clone(),
            path_rewrite: proxy
                .path_rewrite
                .iter()
                .map(|(pattern, replacement)| (pattern.clone(), replacement.clone()))
                .collect(),
            change_origin: proxy.change_origin,
        })
        .collect();
    let initial_target_env = resolve_target_env(config, &prepared.root)?;
    let initial_topology = dev_topology(&prepared, &dev_options, 5173, &initial_target_env);
    let mut initial_watch_interests = project_watch_interests(&prepared);
    extend_runtime_source_interests(
        &prepared,
        &mut initial_watch_interests,
        &dev_federation.aliases,
    );
    let control_interests = project_control_interests(&prepared);
    let federation_lock_interest =
        WatchInterest::exact_file(prepared.root.join("wake-federation.lock"))
            .resolve_against(&prepared.root);
    let initial_federation_lock_fingerprint =
        prepared_control_fingerprint(&prepared, &prepared.root.join("wake-federation.lock"));
    let refresh_state: Arc<Mutex<RefreshState<PreparedBuild, PreparedBuildProbe>>> =
        Arc::new(Mutex::new(RefreshState {
            accepted: prepared.clone(),
            next_id: 1,
            candidate: CandidateState::Stable,
        }));
    let refresh_build_options = build_options.clone();
    let refresh_dev_options = dev_options.clone();
    let refresh: wake_dev_server::RefreshMount = Arc::new(move |_current, invalidation| {
        let changed = invalidation.paths();
        let rescan = invalidation.is_rescan();
        let accepted_root = refresh_state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .accepted
            .root
            .clone();
        let current_controls = control_interests
            .iter()
            .map(|interest| interest.resolve_against(&accepted_root))
            .collect::<Vec<_>>();
        let current_federation_lock = federation_lock_interest.resolve_against(&accepted_root);
        let federation_lock_changed = federation_lock_changed(
            changed,
            rescan,
            &current_federation_lock,
            &accepted_root.join("wake-federation.lock"),
            &initial_federation_lock_fingerprint,
        );
        if federation_lock_changed {
            let diagnostic =
                wake_error_diagnostic(restart_required_error("Federation lock changed"));
            let mut state = refresh_state
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            state.candidate = CandidateState::Blocked { diagnostic };
            return Ok(wake_dev_server::DevMountRefresh::RestartRequired {
                reason: "Federation lock changed".to_owned(),
            });
        }
        let control_changed = rescan || changed_matches(changed, &current_controls);
        if !control_changed {
            let state = refresh_state
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            match &state.candidate {
                CandidateState::Blocked { diagnostic } => {
                    return Ok(wake_dev_server::DevMountRefresh::RejectedCandidate {
                        watch_interests: project_watch_interests(&state.accepted),
                        diagnostic: diagnostic.clone(),
                    });
                }
                CandidateState::Pending { id, draft, .. } => {
                    let id = *id;
                    let draft = draft.clone();
                    drop(state);
                    return Ok(wake_dev_server::DevMountRefresh::Candidate(
                        make_dev_refresh_candidate(
                            Arc::clone(&refresh_state),
                            id,
                            draft,
                            refresh_build_options.clone(),
                        ),
                    ));
                }
                CandidateState::Stable => {}
            }
            let accepted = state.accepted.clone();
            drop(state);
            if accepted.config.component_scan.is_empty() {
                return Ok(wake_dev_server::DevMountRefresh::Invalidate {
                    generated_paths: Vec::new(),
                });
            }
            let draft = build_probe_from_prepared(&accepted);
            let id = {
                let mut state = refresh_state
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner());
                let id = state.next_id;
                state.next_id = state.next_id.wrapping_add(1).max(1);
                state.candidate = CandidateState::Pending {
                    id,
                    draft: draft.clone(),
                    last_error: None,
                };
                id
            };
            return Ok(wake_dev_server::DevMountRefresh::Candidate(
                make_dev_refresh_candidate(
                    Arc::clone(&refresh_state),
                    id,
                    draft,
                    refresh_build_options.clone(),
                ),
            ));
        }
        let refreshed = match probe_build_candidate(&refresh_build_options) {
            Ok(refreshed) => refreshed,
            Err(error) => {
                let mut state = refresh_state
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner());
                let watch_interests = recovery_watch_interests(
                    project_watch_interests(&state.accepted),
                    &state.accepted.root,
                    &error,
                );
                let diagnostic = wake_error_diagnostic(error);
                state.candidate = CandidateState::Blocked {
                    diagnostic: diagnostic.clone(),
                };
                return Ok(wake_dev_server::DevMountRefresh::RejectedCandidate {
                    watch_interests,
                    diagnostic,
                });
            }
        };
        let refreshed_target = match resolve_target_env(&refreshed.config, &refreshed.root) {
            Ok(target) => target,
            Err(error) => {
                let diagnostic = wake_error_diagnostic(error);
                let mut state = refresh_state
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner());
                let watch_interests = probe_watch_interests(&refreshed);
                state.candidate = CandidateState::Blocked {
                    diagnostic: diagnostic.clone(),
                };
                return Ok(wake_dev_server::DevMountRefresh::RejectedCandidate {
                    watch_interests,
                    diagnostic,
                });
            }
        };
        let refreshed_topology =
            dev_probe_topology(&refreshed, &refresh_dev_options, 5173, &refreshed_target);
        if let Some(reason) = dev_topology_change(&initial_topology, &refreshed_topology) {
            let diagnostic = wake_error_diagnostic(restart_required_error(reason));
            let watch_interests = probe_watch_interests(&refreshed);
            refresh_state
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .candidate = CandidateState::Blocked {
                diagnostic: diagnostic.clone(),
            };
            return Ok(wake_dev_server::DevMountRefresh::RejectedCandidate {
                watch_interests,
                diagnostic,
            });
        }
        let id = {
            let mut state = refresh_state
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            let id = state.next_id;
            state.next_id = state.next_id.wrapping_add(1).max(1);
            state.candidate = CandidateState::Pending {
                id,
                draft: refreshed.clone(),
                last_error: None,
            };
            id
        };
        Ok(wake_dev_server::DevMountRefresh::Candidate(
            make_dev_refresh_candidate(
                Arc::clone(&refresh_state),
                id,
                refreshed,
                refresh_build_options.clone(),
            ),
        ))
    });
    let (event_tx, event_rx) = mpsc::channel();
    let federation_type_event_tx = event_tx.clone();
    let federation_type_monitor_slot: Arc<
        Mutex<Option<federation_type_watch::FederationTypeMonitor>>,
    > = Arc::new(Mutex::new(None));
    let event_monitor_slot = Arc::clone(&federation_type_monitor_slot);
    let event_handler: wake_dev_server::EventHandler = Arc::new(move |event| {
        if matches!(&event, wake_dev_server::ServerEvent::Closed)
            && let Some(monitor) = event_monitor_slot
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .as_ref()
        {
            monitor.request_stop();
        }
        forward_dev_server_event(&event_tx, event);
    });
    let serve_options = wake_dev_server::ServeOptions {
        html_template: config.html.template.as_ref().map(PathBuf::from),
        entry: dev_federation.entry,
        worker_cache_dir: options
            .worker_cache
            .then(|| prepared.root.join(".wake").join("worker-cache")),
        base_path: config.public_path().to_string(),
        resolve_options: ResolveOptions {
            alias: dev_aliases,
            conditions: ["browser", "development", "import", "module", "default"]
                .iter()
                .map(|value| value.to_string())
                .collect(),
            ..ResolveOptions::default()
        },
        define: build_defines(config, true),
        host,
        open: options.open.unwrap_or(server.open),
        proxy: proxies,
        target_env: initial_target_env,
        typescript_files: typescript::roots(&config.typescript)?,
        script: config.typescript.script.clone(),
        auto_import_style: config.transform.auto_import_style.clone(),
        jsx_import_source: config.typescript.jsx_import_source.clone(),
        file_system: Some(prepared.generation.file_system()),
        watch_interests: initial_watch_interests,
        refresh: Some(refresh),
        quiet: true,
        event_handler: Some(event_handler),
        mounts: Vec::new(),
        deferred_mounts: Vec::new(),
        federation: dev_federation.build,
    };
    let handle = wake_dev_server::start(&prepared.root, port, serve_options)
        .map_err(|error| WakeError::new("WAKE_IO", error.to_string()))?;
    let federation_type_monitor = if let Some(initial_type_sync) = &initial_type_sync {
        let report_error = Arc::new(move |error: WakeError| {
            let WakeError {
                code,
                message,
                path,
                diagnostics: _,
            } = error;
            let mut diagnostic = Diagnostic::error(format!(
                "Federation type refresh failed; keeping the previous editor declarations: {message}"
            ))
            .with_code(code)
            .with_note("Wake will retry while the development server remains open");
            if let Some(path) = path {
                diagnostic = diagnostic.with_path(path);
            }
            let _ = federation_type_event_tx.send(DevServerEvent::Diagnostic {
                diagnostic: DiagnosticInfo::from_diagnostic(&diagnostic, None),
            });
        });
        match federation_type_watch::start_federation_type_monitor(
            &prepared.root,
            &prepared.config.federation,
            development_type_lock.as_deref(),
            initial_type_sync,
            report_error,
        ) {
            Ok(monitor) => monitor,
            Err(error) => {
                let _ = handle.close();
                return Err(error);
            }
        }
    } else {
        None
    };
    *federation_type_monitor_slot
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner()) = federation_type_monitor.clone();
    Ok(DevServer {
        handle,
        events: Arc::new(Mutex::new(event_rx)),
        federation_type_monitor,
    })
}

#[derive(Debug, Clone, Default)]
pub struct DocsBuildOptions {
    pub project: ProjectOptions,
    pub outdir: Option<PathBuf>,
    pub base_path: Option<String>,
    pub presentation: Option<DocsPresentation>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DocsWorkspaceBuildInfo {
    pub name: String,
    pub root: String,
    pub base_path: String,
    pub mode: DocsMode,
    pub presentation: String,
    pub demos: usize,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DocsBuildResult {
    #[serde(flatten)]
    pub build: BuildResult,
    pub routes: Vec<wake_docs::RouteInfo>,
    pub mode: DocsMode,
    pub demos: Vec<wake_docs::DemoDescriptor>,
    pub workspaces: Vec<DocsWorkspaceBuildInfo>,
}

pub fn build_docs(
    options: DocsBuildOptions,
    cancellation: &CancellationToken,
) -> Result<DocsBuildResult, WakeError> {
    build_docs_with_mode(options, DocsMode::Site, cancellation)
}
pub fn build_docs_with_mode(
    options: DocsBuildOptions,
    docs_mode: DocsMode,
    cancellation: &CancellationToken,
) -> Result<DocsBuildResult, WakeError> {
    let _progress = wake_common::progress::build("docs-build", || {
        options
            .project
            .cwd
            .as_deref()
            .unwrap_or_else(|| Path::new("."))
            .display()
            .to_string()
    });
    if docs_mode == DocsMode::Site {
        let workspaces = discover_docs_workspaces(&options)?;
        if !workspaces.is_empty() {
            return build_aggregated_docs(options, workspaces, cancellation);
        }
    }
    build_docs_leaf(options, docs_mode, cancellation)
}

fn build_docs_leaf(
    options: DocsBuildOptions,
    docs_mode: DocsMode,
    cancellation: &CancellationToken,
) -> Result<DocsBuildResult, WakeError> {
    let _progress = wake_common::progress::phase("docs-build", String::new);
    cancellation.check()?;
    let prepared_docs = prepare_docs(&options, wake_docs::BuildMode::Production, docs_mode)?;
    let requested = absolute_from(
        &prepared_docs.0.root,
        options
            .outdir
            .as_deref()
            .unwrap_or_else(|| Path::new("docs-dist")),
    );
    let project_root = prepared_docs.0.root.clone();
    let protected_entry = prepared_docs.0.entry.clone();
    let (mut result, target) = publish_staged_output(
        &project_root,
        &[protected_entry.as_path()],
        &requested,
        OutputProduct::Documentation,
        cancellation,
        |stage| materialize_docs_leaf(prepared_docs, options, docs_mode, cancellation, stage),
    )?;
    result.build.output_dir = Some(target.to_string_lossy().into_owned());
    Ok(result)
}

fn build_docs_leaf_into(
    options: DocsBuildOptions,
    docs_mode: DocsMode,
    cancellation: &CancellationToken,
    outdir: &Path,
) -> Result<DocsBuildResult, WakeError> {
    let prepared_docs = prepare_docs(&options, wake_docs::BuildMode::Production, docs_mode)?;
    materialize_docs_leaf(prepared_docs, options, docs_mode, cancellation, outdir)
}

// Walk static imports only. A dynamic edge belongs to a later user interaction.
fn docs_route_assets<'a>(
    output: &BuildOutput,
    routes: &[wake_docs::RouteInfo],
    modules: impl Iterator<Item = (&'a str, &'a str)>,
    base: &str,
) -> std::collections::BTreeMap<String, Vec<String>> {
    let pages = modules.collect::<HashMap<_, _>>();
    if pages.is_empty() {
        return Default::default();
    }
    // Use the final bytes, including injected route hints, and hash shared files once.
    let mut urls = HashMap::new();
    if output.entry().file_name.starts_with("assets/startup/") {
        for (name, bytes) in output
            .chunks
            .iter()
            .filter(|c| !c.is_entry)
            .map(|c| (c.file_name.as_str(), c.code.as_bytes()))
            .chain(
                output
                    .assets
                    .iter()
                    .filter(|a| a.is_css)
                    .map(|a| (a.file_name.as_str(), a.bytes.as_slice())),
            )
        {
            urls.insert(
                name,
                format!("{base}{name}?wake={}", asset_delivery::version(bytes)),
            );
        }
    }
    let url = |name: &str| {
        urls.get(name)
            .cloned()
            .unwrap_or_else(|| format!("{base}{name}"))
    };
    let chunks = output
        .chunks
        .iter()
        .filter(|chunk| !chunk.is_entry)
        .map(|chunk| (chunk.file_name.as_str(), chunk))
        .collect::<HashMap<_, _>>();
    routes
        .iter()
        .filter_map(|route| {
            let source = format!(".wake/docs/generated/{}", wake_docs::page_module(&route.id));
            let mut stack = vec![*pages.get(source.as_str())?];
            let mut seen = BTreeSet::new();
            let mut assets = Vec::new();
            while let Some(name) = stack.pop() {
                if let Some(chunk) = chunks.get(name)
                    && seen.insert(name)
                {
                    assets.push(url(name));
                    for style in &chunk.styles {
                        if seen.insert(style.as_str()) {
                            assets.push(url(style));
                        }
                    }
                    stack.extend(chunk.imports.iter().map(String::as_str));
                }
            }
            Some((route.slug.clone(), assets))
        })
        .collect()
}

fn materialize_docs_leaf(
    prepared_docs: PreparedDocs,
    options: DocsBuildOptions,
    docs_mode: DocsMode,
    cancellation: &CancellationToken,
    outdir: &Path,
) -> Result<DocsBuildResult, WakeError> {
    cancellation.check()?;
    let started = Instant::now();
    let (mut prepared, docs, routes, demos, warnings, _changed_files) = prepared_docs;
    prepared.outdir = outdir.to_path_buf();
    prepared.config.public_path = Some(normalize_public_path(&docs.base_path));
    let build_options = BuildOptions {
        project: options.project,
        entry: Some(prepared.entry.clone()),
        outdir: Some(prepared.outdir.clone()),
        write: true,
        ..BuildOptions::default()
    };
    let mut bundler_options = create_bundler_options(&prepared, &build_options, true)?;
    bundler_options.entry_chunk_name = Some("entry".to_owned());
    // Only an explicit site opt-in may register a worker on a Docs host.
    let sharded = docs_mode == DocsMode::Site
        && prepared.config.html.service_worker == Some(true)
        && use_asset_delivery(&prepared, &build_options)?;
    bundler_options.browser_delivery.sharded = sharded;
    let request = BuildRequest::new(&prepared.entry);
    let federation_inputs = federation::render_production_inputs(&prepared, &build_options)?;
    prepared.install_product_inputs(federation_inputs.files())?;
    let mut generation = BuildGeneration::new(prepared.generation.file_system());
    let federation_generation = federation::bind_production_generation(
        &prepared,
        &build_options,
        &federation_inputs,
        generation.file_system_view(),
    )?;
    cancellation.check()?;
    let (mut output, mut linked) = if docs_mode == DocsMode::Site && !routes.is_empty() {
        generation.build_once_with_linked_modules(bundler_options, request)
    } else {
        (generation.build_once(bundler_options, request), Vec::new())
    };
    cancellation.check()?;
    if output.has_errors() {
        return Err(
            WakeError::new("WAKE_BUILD", "Wake documentation build failed").with_diagnostic_infos(
                diagnostic_infos(
                    &output.diagnostics,
                    &prepared.root,
                    generation.file_system_view().as_ref(),
                ),
            ),
        );
    }
    let federation = federation::build_artifacts(
        &prepared,
        Some(&output),
        federation_generation,
        &mut generation,
        cancellation,
    )?;
    let embedded = if sharded {
        asset_delivery::link(
            &mut output,
            false,
            true,
            prepared.config.browser_cache.max_size,
            &mut linked,
        )?
    } else {
        String::new()
    };
    let route_assets = docs_route_assets(
        &output,
        &routes,
        linked
            .iter()
            .map(|module| (module.source.as_str(), module.file.as_str())),
        prepared.config.public_path(),
    );
    let mut application = prepare_application_output(
        &prepared,
        &build_options,
        Arc::new(output),
        started.elapsed().as_secs_f64() * 1000.0,
        federation,
        generation.file_system_view().as_ref(),
        false,
    )?;
    if !embedded.is_empty() {
        wake_html::inject_head(&mut application.html, &embedded);
    }
    write_application_output(&prepared, &application, outdir)?;
    application
        .result
        .diagnostics
        .extend(warnings.into_iter().map(|message| DiagnosticInfo {
            severity: "warning".to_string(),
            code: Some("WAKE_DOCS".to_string()),
            message,
            path: None,
            start: None,
            end: None,
            location: None,
            notes: Vec::new(),
        }));

    if docs_mode == DocsMode::Site && !demos.is_empty() {
        atomic_write(
            &outdir.join(wake_docs::DEMO_SHELL),
            application.html.as_bytes(),
        )?;
    }
    wake_docs::write_route_shells_with_preloads(
        outdir,
        &routes,
        &application.html,
        &docs.title,
        &docs.description,
        &docs.locale,
        &route_assets,
    )
    .map_err(|error| WakeError::new("WAKE_BUILD", error.to_string()))?;
    let public = wake_docs::copy_public_assets_with_inventory(&prepared.root, outdir)
        .map_err(|error| WakeError::new("WAKE_IO", error.to_string()))?;
    if sharded && prepared.config.browser_cache.max_size > 0 {
        let files = public
            .into_iter()
            .map(|(path, bytes)| OutputFile {
                path: path.to_string_lossy().replace('\\', "/"),
                kind: OutputFileKind::Asset,
                bytes: bytes as usize,
            })
            .collect::<Vec<_>>();
        asset_delivery::public::publish(outdir, &files, prepared.config.browser_cache.max_size)?;
    }
    application.result.files = docs_output_inventory(outdir)?;
    application.result.duration_ms = started.elapsed().as_secs_f64() * 1000.0;
    Ok(DocsBuildResult {
        build: application.result,
        routes,
        mode: docs_mode,
        demos,
        workspaces: Vec::new(),
    })
}

fn build_aggregated_docs(
    options: DocsBuildOptions,
    workspaces: Vec<ResolvedDocsWorkspace>,
    cancellation: &CancellationToken,
) -> Result<DocsBuildResult, WakeError> {
    cancellation.check()?;
    let started = Instant::now();
    let config_dir = options.project.config_dir()?;
    let config = wake_config::load(&config_dir)
        .map_err(|error| WakeError::new("WAKE_CONFIG", error.to_string()).at(&config_dir))?;
    let configured_root = normalize_path(&config.resolved_root(&config_dir));
    let site_root = canonical_project_root(&configured_root)?;
    let site_base = normalize_public_path(
        options
            .base_path
            .as_deref()
            .unwrap_or(&config.docs.base_path),
    );
    let requested_outdir = absolute_from_project_root(
        &configured_root,
        &site_root,
        options
            .outdir
            .as_deref()
            .unwrap_or_else(|| Path::new("docs-dist")),
    );
    let (mut result, final_outdir) = publish_staged_output(
        &site_root,
        &[],
        &requested_outdir,
        OutputProduct::Documentation,
        cancellation,
        |stage_root| {
            let mut site_options = options.clone();
            site_options.outdir = Some(stage_root.to_path_buf());
            site_options.presentation = Some(DocsPresentation::Standalone);
            let mut result =
                build_docs_leaf_into(site_options, DocsMode::Site, cancellation, stage_root)?;
            validate_workspace_route_mounts(&site_base, &result.routes, &workspaces)?;

            let mut workspace_infos = Vec::new();
            for workspace in workspaces {
                cancellation.check()?;
                let relative = workspace_output_relative(&site_base, &workspace.base_path)?;
                let workspace_outdir = stage_root.join(&relative);
                if workspace_outdir.exists() {
                    return Err(WakeError::new(
                        "WAKE_BUILD",
                        format!(
                            "Docs workspace `{}` output collides with the parent site at `{}`",
                            workspace.name, workspace.base_path
                        ),
                    )
                    .at(&workspace_outdir));
                }
                let presentation = match workspace.presentation {
                    wake_config::DocsWorkspacePresentation::Embedded => DocsPresentation::Embedded,
                    wake_config::DocsWorkspacePresentation::Standalone => {
                        DocsPresentation::Standalone
                    }
                };
                let workspace_options = DocsBuildOptions {
                    project: ProjectOptions {
                        cwd: Some(workspace.config_dir.clone()),
                        config_path: None,
                    },
                    outdir: Some(workspace_outdir.clone()),
                    base_path: Some(workspace.base_path.clone()),
                    presentation: Some(presentation),
                };
                let mut workspace_result = build_docs_leaf_into(
                    workspace_options,
                    DocsMode::Components,
                    cancellation,
                    &workspace_outdir,
                )
                .map_err(|error| scope_workspace_error(error, &workspace.name, &workspace.root))?;
                result.build.module_count += workspace_result.build.module_count;
                result.build.updated_module_count += workspace_result.build.updated_module_count;
                result.build.cached_module_count += workspace_result.build.cached_module_count;
                for file in &mut workspace_result.build.files {
                    file.path = relative
                        .join(&file.path)
                        .to_string_lossy()
                        .replace('\\', "/");
                }
                for diagnostic in &mut workspace_result.build.diagnostics {
                    diagnostic
                        .notes
                        .push(format!("Docs workspace: {}", workspace.name));
                }
                result.build.files.extend(workspace_result.build.files);
                result
                    .build
                    .diagnostics
                    .extend(workspace_result.build.diagnostics);
                workspace_infos.push(DocsWorkspaceBuildInfo {
                    name: workspace.name,
                    root: workspace.root.to_string_lossy().into_owned(),
                    base_path: workspace.base_path,
                    mode: DocsMode::Components,
                    presentation: presentation.as_str().to_string(),
                    demos: workspace_result.demos.len(),
                });
            }

            if stage_root.join("manifest.json").is_file() {
                write_aggregate_docs_manifest(stage_root, &site_base, &workspace_infos)?;
            }
            result.build.files = docs_output_inventory(stage_root)?;
            result.workspaces = workspace_infos;
            Ok(result)
        },
    )?;
    result.build.output_dir = Some(final_outdir.to_string_lossy().into_owned());
    result.build.duration_ms = started.elapsed().as_secs_f64() * 1000.0;
    Ok(result)
}

fn docs_output_inventory(root: &Path) -> Result<Vec<OutputFile>, WakeError> {
    collect_output_tree_files(root, "documentation", false)?
        .into_iter()
        .map(|relative| {
            let path = root.join(&relative);
            let bytes = std::fs::metadata(&path)
                .map_err(|error| WakeError::new("WAKE_IO", error.to_string()).at(&path))?
                .len() as usize;
            let file_name = relative
                .file_name()
                .and_then(|name| name.to_str())
                .unwrap_or_default();
            let extension = relative
                .extension()
                .and_then(|extension| extension.to_str())
                .unwrap_or_default();
            let kind = if file_name == "manifest.json" {
                OutputFileKind::Manifest
            } else {
                match extension {
                    "html" => OutputFileKind::Html,
                    "js" | "mjs" | "cjs" => OutputFileKind::Chunk,
                    "map" => OutputFileKind::SourceMap,
                    _ => OutputFileKind::Asset,
                }
            };
            Ok(OutputFile {
                path: relative.to_string_lossy().replace('\\', "/"),
                kind,
                bytes,
            })
        })
        .collect()
}

fn write_aggregate_docs_manifest(
    stage_root: &Path,
    site_base: &str,
    workspaces: &[DocsWorkspaceBuildInfo],
) -> Result<(), WakeError> {
    let path = stage_root.join("manifest.json");
    let bytes = std::fs::read(&path)
        .map_err(|error| WakeError::new("WAKE_IO", error.to_string()).at(&path))?;
    let mut manifest: serde_json::Value = serde_json::from_slice(&bytes).map_err(|error| {
        WakeError::new(
            "WAKE_INTERNAL",
            format!("Wake generated an invalid Docs manifest: {error}"),
        )
        .at(&path)
    })?;
    let object = manifest.as_object_mut().ok_or_else(|| {
        WakeError::new("WAKE_INTERNAL", "Wake generated a non-object Docs manifest").at(&path)
    })?;
    let values = workspaces
        .iter()
        .map(|workspace| {
            let relative = workspace_output_relative(site_base, &workspace.base_path)?;
            Ok(serde_json::json!({
                "name": workspace.name,
                "basePath": workspace.base_path,
                "manifest": relative.join("manifest.json").to_string_lossy().replace('\\', "/"),
            }))
        })
        .collect::<Result<Vec<_>, WakeError>>()?;
    object.insert("workspaces".to_string(), serde_json::Value::Array(values));
    std::fs::write(
        &path,
        serde_json::to_vec_pretty(&manifest).expect("serializable Docs manifest"),
    )
    .map_err(|error| WakeError::new("WAKE_IO", error.to_string()).at(&path))?;
    Ok(())
}

pub fn start_docs_dev_server(options: DevServerOptions) -> Result<DevServer, WakeError> {
    start_docs_dev_server_with_mode(options, DocsMode::Site)
}
pub fn start_docs_dev_server_with_mode(
    options: DevServerOptions,
    docs_mode: DocsMode,
) -> Result<DevServer, WakeError> {
    if docs_mode == DocsMode::Site {
        let docs_options = DocsBuildOptions {
            project: options.project.clone(),
            outdir: None,
            base_path: None,
            presentation: None,
        };
        let workspaces = discover_docs_workspaces(&docs_options)?;
        if !workspaces.is_empty() {
            return start_aggregated_docs_dev_server(options, docs_options, workspaces);
        }
    }
    start_docs_dev_server_leaf(options, docs_mode)
}

// The primary shell owns HTML. Deferred page and demo scripts must keep
// injecting their own styles, and share the host's full AOT DOM namespace.
const DOCS_ENTRY_OPTIONS: wake_dev_server::EntryOptions = wake_dev_server::EntryOptions {
    extract_css: true,
    tree_shaking: true,
};

fn start_docs_dev_server_leaf(
    options: DevServerOptions,
    docs_mode: DocsMode,
) -> Result<DevServer, WakeError> {
    let _progress = wake_common::progress::build("docs-dev-start", || {
        options
            .project
            .cwd
            .as_deref()
            .unwrap_or_else(|| Path::new("."))
            .display()
            .to_string()
    });
    let dev_options = options.clone();
    let docs_options = DocsBuildOptions {
        project: options.project.clone(),
        outdir: None,
        base_path: None,
        presentation: None,
    };
    let mut probe = probe_docs_candidate(&docs_options, docs_mode)?;
    if docs_mode == DocsMode::Site
        && probe.docs.preview.is_none()
        && probe.docs.ui.is_none()
        && probe.prepared.config.typescript.jsx_import_source == "@crab-dev/aot-dom"
    {
        probe.demand = Some(DocsDemand::default());
    }
    let (prepared, docs, _routes, _demos, warnings, _changed_files) =
        materialize_docs_probe(probe, wake_docs::BuildMode::Development, docs_mode)?;
    let config = &prepared.config;
    let port = options.port.or(config.dev_server.port).unwrap_or(5173);
    let host = options
        .host
        .or_else(|| config.dev_server.host.clone())
        .unwrap_or_else(|| "127.0.0.1".to_string());
    let (event_tx, event_rx) = mpsc::channel();
    for warning in warnings {
        let diagnostic = Diagnostic::warning(warning).with_code("WAKE_DOCS");
        let _ = event_tx.send(DevServerEvent::Diagnostic {
            diagnostic: DiagnosticInfo::from_diagnostic(&diagnostic, None),
        });
    }
    let forwarded_tx = event_tx.clone();
    let event_handler: wake_dev_server::EventHandler = Arc::new(move |event| {
        forward_dev_server_event(&forwarded_tx, event);
    });
    let docs_base_path = docs.base_path.clone();
    let watch_interests = docs_watch_interests(&prepared, &docs);
    let deferred_mounts =
        docs_demand_mounts(&docs_options, &dev_options, &prepared, &docs, &event_tx);
    let refresh = docs_refresh(
        docs_options,
        dev_options,
        &prepared,
        &docs,
        docs_mode,
        true,
        None,
        event_tx.clone(),
        None,
    );
    let serve_options = wake_dev_server::ServeOptions {
        html_template: config.html.template.as_ref().map(PathBuf::from),
        entry: prepared.entry,
        base_path: docs_base_path,
        worker_cache_dir: None,
        resolve_options: ResolveOptions {
            alias: prepared.aliases,
            conditions: ["browser", "development", "import", "module", "default"]
                .iter()
                .map(|value| value.to_string())
                .collect(),
            ..ResolveOptions::default()
        },
        define: build_defines(config, true),
        host,
        open: options.open.unwrap_or(config.dev_server.open),
        proxy: config
            .dev_server
            .proxy
            .iter()
            .map(|proxy| wake_dev_server::ProxyRule {
                connect_timeout_ms: proxy.connect_timeout_ms,
                request_timeout_ms: proxy.request_timeout_ms,
                ws: proxy.ws,
                context: proxy.context.clone(),
                target: proxy.target.clone(),
                path_rewrite: proxy
                    .path_rewrite
                    .iter()
                    .map(|(pattern, replacement)| (pattern.clone(), replacement.clone()))
                    .collect(),
                change_origin: proxy.change_origin,
            })
            .collect(),
        target_env: resolve_target_env(config, &prepared.root)?,
        typescript_files: typescript::roots(&config.typescript)?,
        script: config.typescript.script.clone(),
        auto_import_style: config.transform.auto_import_style.clone(),
        jsx_import_source: config.typescript.jsx_import_source.clone(),
        file_system: Some(prepared.generation.file_system()),
        watch_interests,
        refresh: Some(refresh),
        quiet: true,
        event_handler: Some(event_handler),
        mounts: Vec::new(),
        deferred_mounts,
        federation: wake_dev_server::FederationBuildOptions::default(),
    };
    let handle = wake_dev_server::start_with_entry_options(
        &prepared.root,
        port,
        serve_options,
        DOCS_ENTRY_OPTIONS,
    )
    .map_err(|error| WakeError::new("WAKE_IO", error.to_string()))?;
    Ok(DevServer {
        handle,
        events: Arc::new(Mutex::new(event_rx)),
        federation_type_monitor: None,
    })
}

fn docs_demand_mounts(
    options: &DocsBuildOptions,
    dev_options: &DevServerOptions,
    prepared: &PreparedBuild,
    docs: &wake_docs::DocsOptions,
    event_tx: &mpsc::Sender<DevServerEvent>,
) -> Vec<wake_dev_server::DeferredMountedServeOptions> {
    let Some(demand) = &prepared.docs_demand else {
        return Vec::new();
    };
    let Some(modules) = &demand.modules else {
        return Vec::new();
    };
    modules
        .iter()
        .map(|module| {
            let mut probe = docs_probe_from_refresh(&PreparedDocsRefresh {
                prepared: prepared.clone(),
                docs: docs.clone(),
                warnings: Vec::new(),
            });
            probe.demand.as_mut().expect("demand enabled").target = Some(module.clone());
            let name = format!("docs:{}", module.key);
            wake_dev_server::DeferredMountedServeOptions {
                name: name.clone(),
                root: prepared.root.clone(),
                base_path: module.base_path.clone(),
                watch_interests: docs_probe_watch_interests(&probe),
                refresh: deferred_docs_refresh(
                    options.clone(),
                    dev_options.clone(),
                    probe,
                    DocsMode::Site,
                    event_tx.clone(),
                    Some(name),
                ),
                validation: wake_dev_server::DeferredValidation::OnRequest,
                federation: wake_dev_server::FederationBuildOptions::default(),
            }
        })
        .collect()
}

fn start_aggregated_docs_dev_server(
    options: DevServerOptions,
    docs_options: DocsBuildOptions,
    workspaces: Vec<ResolvedDocsWorkspace>,
) -> Result<DevServer, WakeError> {
    let dev_options = options.clone();
    let (prepared, site_docs, _routes, _demos, warnings, _changed_files) = prepare_docs(
        &docs_options,
        wake_docs::BuildMode::Development,
        DocsMode::Site,
    )?;
    let config = prepared.config.clone();
    let port = options.port.or(config.dev_server.port).unwrap_or(5173);
    let host = options
        .host
        .or_else(|| config.dev_server.host.clone())
        .unwrap_or_else(|| "127.0.0.1".to_string());
    let (event_tx, event_rx) = mpsc::channel();
    send_docs_warnings(&event_tx, warnings, None);
    let forwarded_tx = event_tx.clone();
    let event_handler: wake_dev_server::EventHandler = Arc::new(move |event| {
        forward_dev_server_event(&forwarded_tx, event);
    });

    let topology = docs_workspace_topology(&workspaces);
    let site_refresh = docs_refresh(
        docs_options.clone(),
        dev_options.clone(),
        &prepared,
        &site_docs,
        DocsMode::Site,
        true,
        Some(topology),
        event_tx.clone(),
        None,
    );

    let mut mounts = Vec::new();
    let mut deferred_mounts = Vec::new();
    for workspace in workspaces {
        let presentation = match workspace.presentation {
            wake_config::DocsWorkspacePresentation::Embedded => DocsPresentation::Embedded,
            wake_config::DocsWorkspacePresentation::Standalone => DocsPresentation::Standalone,
        };
        let workspace_options = DocsBuildOptions {
            project: ProjectOptions {
                cwd: Some(workspace.config_dir.clone()),
                config_path: None,
            },
            outdir: None,
            base_path: Some(workspace.base_path.clone()),
            presentation: Some(presentation),
        };
        if workspace.dev_loading == wake_config::DocsWorkspaceDevLoading::Lazy {
            let probe = probe_docs_candidate(&workspace_options, DocsMode::Components)
                .map_err(|error| scope_workspace_error(error, &workspace.name, &workspace.root))?;
            let watch_interests = pending_docs_watch_interests(&probe);
            let refresh = deferred_docs_refresh(
                workspace_options,
                dev_options.clone(),
                probe.clone(),
                DocsMode::Components,
                event_tx.clone(),
                Some(workspace.name.clone()),
            );
            deferred_mounts.push(wake_dev_server::DeferredMountedServeOptions {
                name: workspace.name,
                root: probe.prepared.root,
                base_path: workspace.base_path,
                watch_interests,
                refresh,
                validation: wake_dev_server::DeferredValidation::OnChange,
                federation: wake_dev_server::FederationBuildOptions::default(),
            });
            continue;
        }
        let (workspace_prepared, workspace_docs, _routes, _demos, warnings, _changed_files) =
            prepare_docs(
                &workspace_options,
                wake_docs::BuildMode::Development,
                DocsMode::Components,
            )
            .map_err(|error| scope_workspace_error(error, &workspace.name, &workspace.root))?;
        send_docs_warnings(&event_tx, warnings, Some(&workspace.name));
        let workspace_config = workspace_prepared.config.clone();
        let watch_interests = docs_watch_interests(&workspace_prepared, &workspace_docs);
        let refresh = docs_refresh(
            workspace_options,
            dev_options.clone(),
            &workspace_prepared,
            &workspace_docs,
            DocsMode::Components,
            false,
            None,
            event_tx.clone(),
            Some(workspace.name.clone()),
        );
        let resolve_options = ResolveOptions {
            alias: workspace_prepared.aliases,
            conditions: ["browser", "development", "import", "module", "default"]
                .iter()
                .map(|value| value.to_string())
                .collect(),
            ..ResolveOptions::default()
        };
        let target_env = resolve_target_env(&workspace_config, &workspace_prepared.root)?;
        mounts.push(wake_dev_server::MountedServeOptions {
            html_template: workspace_config.html.template.as_ref().map(PathBuf::from),
            name: workspace.name,
            root: workspace_prepared.root.clone(),
            base_path: workspace.base_path,
            loading: wake_dev_server::DevLoading::Eager,
            entry: workspace_prepared.entry,
            resolve_options,
            define: build_defines(&workspace_config, true),
            target_env,
            typescript_files: typescript::roots(&workspace_config.typescript)?,
            script: workspace_config.typescript.script.clone(),
            auto_import_style: workspace_config.transform.auto_import_style.clone(),
            jsx_import_source: workspace_config.typescript.jsx_import_source.clone(),
            file_system: Some(workspace_prepared.generation.file_system()),
            watch_interests,
            refresh: Some(refresh),
            federation: wake_dev_server::FederationBuildOptions::default(),
        });
    }

    let site_watch_interests = docs_watch_interests(&prepared, &site_docs);
    let serve_options = wake_dev_server::ServeOptions {
        html_template: config.html.template.as_ref().map(PathBuf::from),
        entry: prepared.entry,
        base_path: site_docs.base_path,
        worker_cache_dir: None,
        resolve_options: ResolveOptions {
            alias: prepared.aliases,
            conditions: ["browser", "development", "import", "module", "default"]
                .iter()
                .map(|value| value.to_string())
                .collect(),
            ..ResolveOptions::default()
        },
        define: build_defines(&config, true),
        host,
        open: options.open.unwrap_or(config.dev_server.open),
        proxy: config
            .dev_server
            .proxy
            .iter()
            .map(|proxy| wake_dev_server::ProxyRule {
                connect_timeout_ms: proxy.connect_timeout_ms,
                request_timeout_ms: proxy.request_timeout_ms,
                ws: proxy.ws,
                context: proxy.context.clone(),
                target: proxy.target.clone(),
                path_rewrite: proxy
                    .path_rewrite
                    .iter()
                    .map(|(pattern, replacement)| (pattern.clone(), replacement.clone()))
                    .collect(),
                change_origin: proxy.change_origin,
            })
            .collect(),
        target_env: resolve_target_env(&config, &prepared.root)?,
        typescript_files: typescript::roots(&config.typescript)?,
        script: config.typescript.script.clone(),
        auto_import_style: config.transform.auto_import_style.clone(),
        jsx_import_source: config.typescript.jsx_import_source.clone(),
        file_system: Some(prepared.generation.file_system()),
        watch_interests: site_watch_interests,
        refresh: Some(site_refresh),
        quiet: true,
        event_handler: Some(event_handler),
        mounts,
        deferred_mounts,
        federation: wake_dev_server::FederationBuildOptions::default(),
    };
    let handle = wake_dev_server::start_with_entry_options(
        &prepared.root,
        port,
        serve_options,
        DOCS_ENTRY_OPTIONS,
    )
    .map_err(|error| WakeError::new("WAKE_IO", error.to_string()))?;
    Ok(DevServer {
        handle,
        events: Arc::new(Mutex::new(event_rx)),
        federation_type_monitor: None,
    })
}

#[allow(clippy::result_large_err)]
fn make_docs_refresh_candidate(
    state: Arc<Mutex<RefreshState<Option<PreparedDocsRefresh>, PreparedDocsProbe>>>,
    id: u64,
    draft: PreparedDocsProbe,
    docs_mode: DocsMode,
    event_tx: mpsc::Sender<DevServerEvent>,
    workspace: Option<String>,
) -> wake_dev_server::DevMountCandidate {
    let preliminary_interests = pending_docs_watch_interests(&draft);
    let package_root = draft.prepared.root.clone();
    let accepted_slot = Arc::new(Mutex::new(None::<PreparedDocsRefresh>));
    let materialize_slot = Arc::clone(&accepted_slot);
    let materialize_state = Arc::clone(&state);
    let materialize_draft = draft.clone();
    wake_dev_server::DevMountCandidate::new(
        preliminary_interests,
        move || {
            let result = materialize_docs_probe(
                materialize_draft,
                wake_docs::BuildMode::Development,
                docs_mode,
            )
            .and_then(
                |(prepared, docs, _routes, _demos, warnings, _changed_files)| {
                    let changed_files = {
                        let state = materialize_state
                            .lock()
                            .unwrap_or_else(|poisoned| poisoned.into_inner());
                        state.accepted.as_ref().map_or_else(
                            || prepared.generation.logical_inventory(),
                            |accepted| {
                                generation_changed_paths(
                                    &accepted.prepared.generation,
                                    &prepared.generation,
                                )
                            },
                        )
                    };
                    let plan =
                        app_dev_plan(&prepared, prepared.entry.clone(), prepared.aliases.clone())?;
                    let watch_interests = docs_watch_interests(&prepared, &docs);
                    Ok((
                        PreparedDocsRefresh {
                            prepared,
                            docs,
                            warnings,
                        },
                        plan,
                        watch_interests,
                        changed_files,
                    ))
                },
            );
            match result {
                Ok((prepared, plan, watch_interests, generated_paths)) => {
                    *materialize_slot
                        .lock()
                        .unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(prepared);
                    Ok(wake_dev_server::DevMountMaterialization {
                        plan,
                        watch_interests,
                        generated_paths,
                    })
                }
                Err(error) => {
                    let diagnostic = wake_error_diagnostic(error);
                    let mut state = materialize_state
                        .lock()
                        .unwrap_or_else(|poisoned| poisoned.into_inner());
                    if let CandidateState::Pending {
                        id: current_id,
                        last_error,
                        ..
                    } = &mut state.candidate
                        && *current_id == id
                    {
                        *last_error = Some(diagnostic.clone());
                    }
                    Err(diagnostic)
                }
            }
        },
        move |outcome| {
            let mut state = state
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            let current = matches!(
                &state.candidate,
                CandidateState::Pending { id: current_id, .. } if *current_id == id
            );
            if !current {
                return;
            }
            match outcome {
                wake_dev_server::RefreshOutcome::Committed => {
                    if let Some(accepted) = accepted_slot
                        .lock()
                        .unwrap_or_else(|poisoned| poisoned.into_inner())
                        .take()
                    {
                        send_docs_warnings(
                            &event_tx,
                            accepted.warnings.clone(),
                            workspace.as_deref(),
                        );
                        state.accepted = Some(accepted);
                        state.candidate = CandidateState::Stable;
                    }
                }
                wake_dev_server::RefreshOutcome::Superseded => {
                    state.candidate = CandidateState::Stable;
                }
                wake_dev_server::RefreshOutcome::RetryableFailure
                | wake_dev_server::RefreshOutcome::Aborted => {}
            }
        },
    )
    .with_materialization_watches(move || package_resource_watch_interests(&package_root))
}

#[allow(clippy::result_large_err)]
fn docs_refresh(
    options: DocsBuildOptions,
    dev_options: DevServerOptions,
    prepared: &PreparedBuild,
    docs: &wake_docs::DocsOptions,
    docs_mode: DocsMode,
    owns_server: bool,
    expected_workspaces: Option<DocsWorkspaceTopology>,
    event_tx: mpsc::Sender<DevServerEvent>,
    workspace: Option<String>,
) -> wake_dev_server::RefreshMount {
    let initial_topology = docs_dev_topology(prepared, docs, &dev_options, owns_server);
    let initial_demand = prepared.docs_demand.clone();
    let config_interest =
        WatchInterest::exact_file(prepared.config_dir.join(wake_config::CONFIG_FILE))
            .resolve_against(&prepared.root);
    let federation_lock_interest =
        WatchInterest::exact_file(prepared.root.join("wake-federation.lock"))
            .resolve_against(&prepared.root);
    let initial_federation_lock_fingerprint =
        prepared_control_fingerprint(prepared, &prepared.root.join("wake-federation.lock"));
    let control_interests = project_control_interests(prepared);
    let state: Arc<Mutex<RefreshState<Option<PreparedDocsRefresh>, PreparedDocsProbe>>> =
        Arc::new(Mutex::new(RefreshState {
            accepted: Some(PreparedDocsRefresh {
                prepared: prepared.clone(),
                docs: docs.clone(),
                warnings: Vec::new(),
            }),
            next_id: 1,
            candidate: CandidateState::Stable,
        }));
    Arc::new(move |_current, invalidation| {
        let changed = invalidation.paths();
        let rescan = invalidation.is_rescan();
        let accepted_root = state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .accepted
            .as_ref()
            .expect("ready Docs refresh owns an accepted generation")
            .prepared
            .root
            .clone();
        let current_controls = control_interests
            .iter()
            .map(|interest| interest.resolve_against(&accepted_root))
            .collect::<Vec<_>>();
        let current_config_interest = config_interest.resolve_against(&accepted_root);
        let current_federation_lock = federation_lock_interest.resolve_against(&accepted_root);
        let federation_lock_changed = federation_lock_changed(
            changed,
            rescan,
            &current_federation_lock,
            &accepted_root.join("wake-federation.lock"),
            &initial_federation_lock_fingerprint,
        );
        if federation_lock_changed {
            let diagnostic =
                wake_error_diagnostic(restart_required_error("Federation lock changed"));
            let mut refresh_state = state
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            refresh_state.candidate = CandidateState::Blocked { diagnostic };
            return Ok(wake_dev_server::DevMountRefresh::RestartRequired {
                reason: "Federation lock changed".to_owned(),
            });
        }
        let control_changed = rescan || changed_matches(changed, &current_controls);
        if !control_changed {
            let state_guard = state
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            match &state_guard.candidate {
                CandidateState::Blocked { diagnostic } => {
                    let accepted = state_guard
                        .accepted
                        .as_ref()
                        .expect("ready Docs refresh owns an accepted generation");
                    return Ok(wake_dev_server::DevMountRefresh::RejectedCandidate {
                        watch_interests: docs_watch_interests(&accepted.prepared, &accepted.docs),
                        diagnostic: diagnostic.clone(),
                    });
                }
                CandidateState::Pending { id, draft, .. } => {
                    let id = *id;
                    let draft = draft.clone();
                    drop(state_guard);
                    return Ok(wake_dev_server::DevMountRefresh::Candidate(
                        make_docs_refresh_candidate(
                            Arc::clone(&state),
                            id,
                            draft,
                            docs_mode,
                            event_tx.clone(),
                            workspace.clone(),
                        ),
                    ));
                }
                CandidateState::Stable => {}
            }
            let draft = docs_probe_from_refresh(
                state_guard
                    .accepted
                    .as_ref()
                    .expect("ready Docs refresh owns an accepted generation"),
            );
            drop(state_guard);
            let id = {
                let mut state = state
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner());
                let id = state.next_id;
                state.next_id = state.next_id.wrapping_add(1).max(1);
                state.candidate = CandidateState::Pending {
                    id,
                    draft: draft.clone(),
                    last_error: None,
                };
                id
            };
            return Ok(wake_dev_server::DevMountRefresh::Candidate(
                make_docs_refresh_candidate(
                    Arc::clone(&state),
                    id,
                    draft,
                    docs_mode,
                    event_tx.clone(),
                    workspace.clone(),
                ),
            ));
        }
        if (rescan || changed_matches(changed, std::slice::from_ref(&current_config_interest)))
            && let Some(expected) = &expected_workspaces
        {
            let discovered = match discover_docs_workspaces(&options) {
                Ok(discovered) => discovered,
                Err(error) => {
                    let mut state = state
                        .lock()
                        .unwrap_or_else(|poisoned| poisoned.into_inner());
                    let accepted = state
                        .accepted
                        .as_ref()
                        .expect("ready Docs refresh owns an accepted generation");
                    let watch_interests = recovery_watch_interests(
                        docs_watch_interests(&accepted.prepared, &accepted.docs),
                        &accepted.prepared.root,
                        &error,
                    );
                    let diagnostic = wake_error_diagnostic(error);
                    state.candidate = CandidateState::Blocked {
                        diagnostic: diagnostic.clone(),
                    };
                    return Ok(wake_dev_server::DevMountRefresh::RejectedCandidate {
                        watch_interests,
                        diagnostic,
                    });
                }
            };
            if docs_workspace_topology(&discovered) != *expected {
                let diagnostic = wake_error_diagnostic(restart_required_error(
                    "Docs workspace topology changed",
                ));
                let mut state = state
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner());
                let accepted = state
                    .accepted
                    .as_ref()
                    .expect("ready Docs refresh owns an accepted generation");
                let watch_interests = docs_watch_interests(&accepted.prepared, &accepted.docs);
                state.candidate = CandidateState::Blocked {
                    diagnostic: diagnostic.clone(),
                };
                return Ok(wake_dev_server::DevMountRefresh::RejectedCandidate {
                    watch_interests,
                    diagnostic,
                });
            }
        }
        let mut refreshed = match probe_docs_candidate(&options, docs_mode) {
            Ok(prepared) => prepared,
            Err(error) => {
                let mut state = state
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner());
                let accepted = state
                    .accepted
                    .as_ref()
                    .expect("ready Docs refresh owns an accepted generation");
                let watch_interests = recovery_watch_interests(
                    docs_watch_interests(&accepted.prepared, &accepted.docs),
                    &accepted.prepared.root,
                    &error,
                );
                let diagnostic = wake_error_diagnostic(error);
                state.candidate = CandidateState::Blocked {
                    diagnostic: diagnostic.clone(),
                };
                return Ok(wake_dev_server::DevMountRefresh::RejectedCandidate {
                    watch_interests,
                    diagnostic,
                });
            }
        };
        refreshed.demand = initial_demand.clone();
        let topology = docs_probe_topology(&refreshed, &dev_options, owns_server);
        if let Some(reason) = docs_topology_change(&initial_topology, &topology) {
            let diagnostic = wake_error_diagnostic(restart_required_error(reason));
            let watch_interests = docs_probe_watch_interests(&refreshed);
            state
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .candidate = CandidateState::Blocked {
                diagnostic: diagnostic.clone(),
            };
            return Ok(wake_dev_server::DevMountRefresh::RejectedCandidate {
                watch_interests,
                diagnostic,
            });
        }
        let id = {
            let mut refresh_state = state
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            let id = refresh_state.next_id;
            refresh_state.next_id = refresh_state.next_id.wrapping_add(1).max(1);
            refresh_state.candidate = CandidateState::Pending {
                id,
                draft: refreshed.clone(),
                last_error: None,
            };
            id
        };
        Ok(wake_dev_server::DevMountRefresh::Candidate(
            make_docs_refresh_candidate(
                Arc::clone(&state),
                id,
                refreshed,
                docs_mode,
                event_tx.clone(),
                workspace.clone(),
            ),
        ))
    })
}

#[allow(clippy::result_large_err)]
fn deferred_docs_refresh(
    options: DocsBuildOptions,
    dev_options: DevServerOptions,
    initial_probe: PreparedDocsProbe,
    docs_mode: DocsMode,
    event_tx: mpsc::Sender<DevServerEvent>,
    workspace: Option<String>,
) -> wake_dev_server::DeferredRefreshMount {
    let root = initial_probe.prepared.root.clone();
    let initial_topology = docs_probe_topology(&initial_probe, &dev_options, false);
    let federation_lock_path = root.join("wake-federation.lock");
    let federation_lock_interest =
        WatchInterest::exact_file(&federation_lock_path).resolve_against(&root);
    let initial_federation_lock_fingerprint = captured_control_fingerprint(
        &initial_probe.prepared.control_fingerprints,
        &federation_lock_path,
    );
    let state: Arc<Mutex<RefreshState<Option<PreparedDocsRefresh>, PreparedDocsProbe>>> =
        Arc::new(Mutex::new(RefreshState {
            accepted: None,
            next_id: 1,
            candidate: CandidateState::Stable,
        }));
    Arc::new(move |invalidation| {
        if federation_lock_changed(
            invalidation.paths(),
            invalidation.is_rescan(),
            &federation_lock_interest,
            &federation_lock_path,
            &initial_federation_lock_fingerprint,
        ) {
            let diagnostic =
                wake_error_diagnostic(restart_required_error("Federation lock changed"));
            state
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .candidate = CandidateState::Blocked { diagnostic };
            return Ok(wake_dev_server::DevMountRefresh::RestartRequired {
                reason: "Federation lock changed".to_owned(),
            });
        }

        let mut refreshed = match probe_docs_candidate(&options, docs_mode) {
            Ok(refreshed) => refreshed,
            Err(error) => {
                let mut state = state
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner());
                let base = state.accepted.as_ref().map_or_else(
                    || docs_probe_watch_interests(&initial_probe),
                    |accepted| docs_watch_interests(&accepted.prepared, &accepted.docs),
                );
                let watch_interests = recovery_watch_interests(base, &root, &error);
                let diagnostic = wake_error_diagnostic(error);
                state.candidate = CandidateState::Blocked {
                    diagnostic: diagnostic.clone(),
                };
                return Ok(wake_dev_server::DevMountRefresh::RejectedCandidate {
                    watch_interests,
                    diagnostic,
                });
            }
        };
        refreshed.demand = initial_probe.demand.clone();
        if let Some(reason) = docs_topology_change(
            &initial_topology,
            &docs_probe_topology(&refreshed, &dev_options, false),
        ) {
            let diagnostic = wake_error_diagnostic(restart_required_error(reason));
            let watch_interests = docs_probe_watch_interests(&refreshed);
            state
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .candidate = CandidateState::Blocked {
                diagnostic: diagnostic.clone(),
            };
            return Ok(wake_dev_server::DevMountRefresh::RejectedCandidate {
                watch_interests,
                diagnostic,
            });
        }
        let id = {
            let mut state = state
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            let id = state.next_id;
            state.next_id = state.next_id.wrapping_add(1).max(1);
            state.candidate = CandidateState::Pending {
                id,
                draft: refreshed.clone(),
                last_error: None,
            };
            id
        };
        Ok(wake_dev_server::DevMountRefresh::Candidate(
            make_docs_refresh_candidate(
                Arc::clone(&state),
                id,
                refreshed,
                docs_mode,
                event_tx.clone(),
                workspace.clone(),
            ),
        ))
    })
}

fn docs_watch_interests(
    prepared: &PreparedBuild,
    docs: &wake_docs::DocsOptions,
) -> Vec<WatchInterest> {
    docs_watch_interests_from(project_watch_interests(prepared), &prepared.root, docs)
}

fn docs_probe_watch_interests(prepared: &PreparedDocsProbe) -> Vec<WatchInterest> {
    docs_watch_interests_from(
        probe_watch_interests(&prepared.prepared),
        &prepared.prepared.root,
        &prepared.docs,
    )
}

fn pending_docs_watch_interests(prepared: &PreparedDocsProbe) -> Vec<WatchInterest> {
    docs_watch_interests_from(
        probe_local_watch_interests(&prepared.prepared),
        &prepared.prepared.root,
        &prepared.docs,
    )
}

fn docs_watch_interests_from(
    project_interests: Vec<WatchInterest>,
    root: &Path,
    docs: &wake_docs::DocsOptions,
) -> Vec<WatchInterest> {
    let mut interests = vec![
        WatchInterest::tree(root.join(&docs.source_dir)),
        WatchInterest::exact_file(root.join(&docs.source_dir).join("navigation.toml")),
    ];
    if let Some(preview) = &docs.preview {
        interests.push(WatchInterest::tree(root.join(preview)));
    }
    if let Some(ui) = &docs.ui {
        interests.push(WatchInterest::tree(root.join(ui)));
    }
    if let Some(theme_css) = &docs.theme_css {
        interests.push(WatchInterest::tree(root.join(theme_css)));
    }
    interests = interests
        .into_iter()
        .map(|interest| interest.resolve_against(root))
        .collect();
    union_watch_interests(&project_interests, &interests)
}

fn send_docs_warnings(
    sender: &mpsc::Sender<DevServerEvent>,
    warnings: Vec<String>,
    workspace: Option<&str>,
) {
    for warning in warnings {
        let message = workspace
            .map(|workspace| format!("Docs workspace `{workspace}`: {warning}"))
            .unwrap_or(warning);
        let diagnostic = Diagnostic::warning(message).with_code("WAKE_DOCS");
        let _ = sender.send(DevServerEvent::Diagnostic {
            diagnostic: DiagnosticInfo::from_diagnostic(&diagnostic, None),
        });
    }
}

fn prepare_docs(
    options: &DocsBuildOptions,
    mode: wake_docs::BuildMode,
    docs_mode: DocsMode,
) -> Result<PreparedDocs, WakeError> {
    let _progress = wake_common::progress::phase("docs-prepare", String::new);
    materialize_docs_probe(probe_docs_candidate(options, docs_mode)?, mode, docs_mode)
}

fn probe_docs_candidate(
    options: &DocsBuildOptions,
    docs_mode: DocsMode,
) -> Result<PreparedDocsProbe, WakeError> {
    let _progress = wake_common::progress::phase("docs-scan", String::new);
    retry_control_snapshot(|| probe_docs_candidate_once(options, docs_mode))
}

fn probe_docs_candidate_once(
    options: &DocsBuildOptions,
    docs_mode: DocsMode,
) -> Result<PreparedDocsProbe, WakeError> {
    let config_dir = options.project.config_dir()?;
    let config_before = config_fingerprints(&config_dir);
    let config = wake_config::load(&config_dir)
        .map_err(|error| WakeError::new("WAKE_CONFIG", error.to_string()).at(&config_dir))?;
    let configured_root = normalize_path(&config.resolved_root(&config_dir));
    let root = checked_project_root(&configured_root)?;
    let docs = docs_options(
        &config,
        options.base_path.as_deref(),
        options.presentation.unwrap_or_default(),
    );
    validate_reserved_docs_inputs(&config, &root, &docs)?;
    let entry_relative = match docs_mode {
        DocsMode::Site => "runtime/site-entry.tsx",
        DocsMode::Components => "runtime/components-entry.tsx",
    };
    let logical_entry = root.join(".wake/docs/generated").join(entry_relative);
    let control_fingerprints = stable_project_control_snapshot(
        &config_before,
        &config_dir,
        &root,
        None,
        &config.typescript.inherited_configs,
    )?;
    Ok(PreparedDocsProbe {
        prepared: PreparedBuildProbe {
            config_dir,
            root: root.clone(),
            logical_entry,
            explicit_entry: None,
            outdir: root.join("docs-dist"),
            config,
            control_fingerprints,
        },
        docs,
        demand: None,
    })
}

fn materialize_docs_probe(
    probe: PreparedDocsProbe,
    mode: wake_docs::BuildMode,
    docs_mode: DocsMode,
) -> Result<PreparedDocs, WakeError> {
    let _progress =
        wake_common::progress::phase("docs-render", || probe.prepared.root.display().to_string());
    let timing = std::env::var_os("WAKE_TIMING")
        .is_some()
        .then(std::time::Instant::now);
    let PreparedDocsProbe {
        prepared:
            PreparedBuildProbe {
                config_dir,
                root,
                logical_entry: _,
                explicit_entry: _,
                outdir,
                config,
                control_fingerprints,
            },
        docs,
        mut demand,
    } = probe;
    let mut generation = GenerationDraft::new(&root);
    let mut aliases = prepare_aliases_and_scans_in(&config, &root, &mut generation)?;
    let selected = demand
        .as_ref()
        .and_then(|demand| demand.modules.as_ref())
        .map(|modules| {
            modules
                .iter()
                .map(|module| module.key.clone())
                .collect::<BTreeSet<_>>()
        });
    let rendered = if demand.is_some() {
        wake_docs::render_for_dev_server(&root, &docs, selected.as_ref())
    } else {
        wake_docs::render_with_mode(&root, &docs, mode, docs_mode)
    }
    .map_err(|error| WakeError::new("WAKE_BUILD", error.to_string()))?;
    if let Some(demand) = &mut demand {
        demand
            .modules
            .get_or_insert_with(|| Arc::new(rendered.dev_modules.clone()));
    }
    let docs_root = root.join(".wake/docs/generated");
    let changed_files = rendered
        .files
        .inventory()
        .map(|path| docs_root.join(path.as_path()))
        .collect::<Vec<_>>();
    generation.insert_tree(Path::new("docs/generated"), &rendered.files)?;
    aliases.retain(|(name, _)| name != "@@wake/docs" && name != "@@wake/docs-project");
    aliases.extend([
        ("@@wake/docs".to_string(), docs_root.clone()),
        ("@@wake/docs-project".to_string(), root.clone()),
    ]);
    let logical_entry = docs_root.join(rendered.entry_relative.as_path());
    let entry = if let Some(target) = demand.as_ref().and_then(|demand| demand.target.as_ref()) {
        for (index, request) in wake_docs::DEV_SHARED_REQUESTS.iter().enumerate() {
            if !request.starts_with("@@wake/") {
                continue;
            }
            aliases.retain(|(name, _)| name != request);
            aliases.push((
                request.to_string(),
                docs_root.join(format!("dev/shared/{index}.js")),
            ));
        }
        docs_root.join(&target.entry_relative)
    } else {
        logical_entry.clone()
    };
    let routes = rendered.routes;
    let demos = rendered.demos;
    let warnings = rendered.warnings;
    let generation = generation.seal()?;
    if let Some(started) = timing {
        eprintln!("[wake-docs] materialize={:.1?}", started.elapsed());
    }
    Ok((
        PreparedBuild {
            config_dir,
            root: root.clone(),
            entry: entry.clone(),
            logical_entry,
            explicit_entry: None,
            outdir,
            config,
            control_fingerprints,
            aliases,
            core_generation: generation.clone(),
            generation,
            docs_demand: demand,
        },
        docs,
        routes,
        demos,
        warnings,
        changed_files,
    ))
}

fn docs_options(
    config: &wake_config::Config,
    base_path: Option<&str>,
    presentation: DocsPresentation,
) -> wake_docs::DocsOptions {
    let docs = &config.docs;
    wake_docs::DocsOptions {
        source_dir: PathBuf::from(&docs.source_dir),
        title: docs.title.clone(),
        description: docs.description.clone(),
        locale: docs.locale.clone(),
        logo: docs.logo.clone(),
        repository_url: docs.repository_url.clone(),
        base_path: base_path.unwrap_or(&docs.base_path).to_string(),
        preview: docs.preview.as_deref().map(PathBuf::from),
        required_ui_slots: docs.required_ui_slots.clone(),
        ui: docs.ui.as_deref().map(PathBuf::from),
        theme_css: docs.theme_css.as_deref().map(PathBuf::from),
        default_theme: docs.default_theme.clone(),
        accent_color: docs.accent_color.clone(),
        presentation,
    }
}

fn validate_reserved_docs_inputs(
    config: &wake_config::Config,
    root: &Path,
    docs: &wake_docs::DocsOptions,
) -> Result<(), WakeError> {
    for (kind, path) in config
        .alias
        .values()
        .map(|path| ("resolver alias", absolute_from(root, Path::new(path))))
        .chain(config.component_scan.iter().map(|rule| {
            (
                "component scan root",
                absolute_from(root, Path::new(&rule.cwd)),
            )
        }))
        .chain(config.federation.exposes.values().map(|expose| {
            (
                "Federation expose",
                absolute_from(root, Path::new(&expose.entry)),
            )
        }))
    {
        validate_not_reserved(root, kind, &path)?;
    }
    validate_not_reserved(root, "Docs source", &absolute_from(root, &docs.source_dir))?;
    if let Some(ui) = &docs.ui {
        validate_not_reserved(root, "Docs UI", &absolute_from(root, ui))?;
    }
    if let Some(preview) = &docs.preview {
        validate_not_reserved(root, "Docs Preview", &absolute_from(root, preview))?;
    }
    if let Some(theme) = &docs.theme_css {
        validate_not_reserved(root, "Docs theme", &absolute_from(root, theme))?;
    }
    Ok(())
}

fn normalize_public_path(path: &str) -> String {
    if path.trim().is_empty() || path == "/" {
        "/".to_string()
    } else {
        format!("/{}/", path.trim_matches('/'))
    }
}

#[cfg(all(test, feature = "experimental-isolated-chunks"))]
mod cache_publication_tests;

#[cfg(test)]
mod tests;
