//! Wake's authoritative JavaScript test runner.
//!
//! Test modules are preprocessed by Wake and executed in one isolated ECMAScript realm per suite.
//! The embedded JavaScript runtime is a private implementation resource; callers only exchange the
//! owned models in this module.

mod browser_network;
mod coverage;
mod coverage_collect;
mod coverage_threshold;
mod docs;
mod git_changed;
mod lifecycle;
mod selection;
mod snapshots;
mod stack;

use browser_network::BrowserNetworkInterception;
use coverage::{
    NormalizedCoverageFile, OriginalCoverageRange, aggregate_coverage, html_escape,
    normalize_coverage, write_coverage_reports,
};
use snapshots::{load_snapshots, reconcile_snapshots, snapshot_path};
use stack::GraphSourceMapper;

#[cfg(test)]
mod engineering_controls_tests;

pub use wake_test_contract::protocol;
pub use wake_test_contract::{
    BrowserEnvironmentInfo, CoverageFile, CoverageMetric, CoverageMetrics, CoverageResult,
    DiagnosticSeverity, SnapshotSummary, TestArtifact, TestCaseResult, TestCaseStatusCounts,
    TestDiagnostic, TestDiff, TestEnvironmentInfo, TestEnvironmentKind, TestFailure, TestLeak,
    TestLeakKind, TestLocation, TestOptions, TestRunCounts, TestRunResult, TestStatus,
    TestStatusCounts, TestSuiteResult, TestSuiteStatus, TestTerminationReason, WorkerOverride,
};

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use base64::Engine;
use regex::Regex;
use serde::{Deserialize, Serialize};
#[cfg(test)]
use wake_js_runtime::compile_commonjs_module_graph;
use wake_js_runtime::{
    CompiledCommonJsGraphScript, CompiledCommonJsModuleGraph, JsRuntime, RuntimeError,
    compile_commonjs_module_graph_interruptible, emit_commonjs_graph_script,
};
use wake_test_browser::{
    BrowserCancellationToken, BrowserDriver, BrowserError, BrowserKind, BrowserLaunchOptions,
    BrowserPage, CdpEventWait, FetchFulfillResponse, FetchHeader, InputModifiers, KeyboardInput,
    PointerButton, PointerEventType, PointerInput, REDUCED_MOTION, ResourceOrigin, ScreenshotClip,
    Viewport,
};

use selection::{RelatedOrigin, SuiteGraphIndex, SuiteIdentity};

const WAKE_TEST_RUNTIME: &str = include_str!("../runtime/wake-test-runtime.js");
const BROWSER_HOST_PRELUDE: &str = r#"
globalThis.__wakeHostCall = request => {
  const {op} = JSON.parse(String(request))
  const value = op === 'env' ? {}
    : op === 'cwd' ? '/'
    : op === 'execPath' ? 'wake-browser'
    : op === 'platform' ? String(navigator.platform || 'browser').toLowerCase()
    : (() => { throw Object.assign(new Error(`Browser host operation ${op} is unsupported`), {code: 'WAKE_TEST_UNSUPPORTED'}) })()
  return JSON.stringify(value)
}
"#;

#[derive(Debug, Default)]
struct TestCancellationState {
    cancelled: AtomicBool,
    gate: Mutex<()>,
    wake: Condvar,
}

/// Cross-thread cancellation seam owned by Wake Test. This is an internal Rust integration type;
/// JavaScript callers cancel through `AbortSignal` and the persistent test-host protocol.
#[derive(Debug, Clone, Default)]
pub struct TestCancellationToken(Arc<TestCancellationState>);

impl TestCancellationToken {
    pub fn cancel(&self) -> bool {
        let changed = !self.0.cancelled.swap(true, Ordering::AcqRel);
        self.0.wake.notify_all();
        changed
    }

    pub fn is_cancelled(&self) -> bool {
        self.0.cancelled.load(Ordering::Acquire)
    }

    fn wait_for_cancellation_or_completion(&self, completed: &AtomicBool) -> bool {
        let mut guard = self
            .0
            .gate
            .lock()
            .expect("test cancellation lock is not poisoned");
        while !self.is_cancelled() && !completed.load(Ordering::Acquire) {
            guard = self
                .0
                .wake
                .wait(guard)
                .expect("test cancellation lock is not poisoned");
        }
        self.is_cancelled()
    }

    fn notify_waiters(&self) {
        self.0.wake.notify_all();
    }
}

struct RuntimeCancellationGuard {
    completed: Arc<AtomicBool>,
    cancellation: TestCancellationToken,
    watcher: Option<std::thread::JoinHandle<()>>,
}

impl RuntimeCancellationGuard {
    fn arm(runtime: &mut JsRuntime, cancellation: &TestCancellationToken) -> Self {
        let completed = Arc::new(AtomicBool::new(false));
        let worker_completed = Arc::clone(&completed);
        let worker_cancellation = cancellation.clone();
        let termination = runtime.termination_handle();
        let watcher = std::thread::spawn(move || {
            if worker_cancellation.wait_for_cancellation_or_completion(&worker_completed) {
                termination.terminate();
            }
        });
        Self {
            completed,
            cancellation: cancellation.clone(),
            watcher: Some(watcher),
        }
    }
}

impl Drop for RuntimeCancellationGuard {
    fn drop(&mut self) {
        self.completed.store(true, Ordering::Release);
        self.cancellation.notify_waiters();
        if let Some(watcher) = self.watcher.take() {
            let _ = watcher.join();
        }
    }
}

struct BrowserExecutionCancellationGuard {
    completed: Arc<AtomicBool>,
    cancellation: TestCancellationToken,
    watcher: Option<std::thread::JoinHandle<()>>,
}

impl BrowserExecutionCancellationGuard {
    fn arm(page: Arc<BrowserPage>, cancellation: &TestCancellationToken) -> Self {
        let completed = Arc::new(AtomicBool::new(false));
        let worker_completed = Arc::clone(&completed);
        let worker_cancellation = cancellation.clone();
        let watcher = std::thread::spawn(move || {
            if worker_cancellation.wait_for_cancellation_or_completion(&worker_completed) {
                let _ = page.command_with_timeout(
                    "Runtime.terminateExecution",
                    serde_json::json!({}),
                    std::time::Duration::from_millis(500),
                );
                let _ = page.command_with_timeout(
                    "Page.stopLoading",
                    serde_json::json!({}),
                    std::time::Duration::from_millis(500),
                );
            }
        });
        Self {
            completed,
            cancellation: cancellation.clone(),
            watcher: Some(watcher),
        }
    }
}

impl Drop for BrowserExecutionCancellationGuard {
    fn drop(&mut self) {
        self.completed.store(true, Ordering::Release);
        self.cancellation.notify_waiters();
        if let Some(watcher) = self.watcher.take() {
            let _ = watcher.join();
        }
    }
}

#[derive(Debug)]
pub struct TestError {
    code: &'static str,
    message: String,
    path: Option<PathBuf>,
}

impl TestError {
    fn new(code: &'static str, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
            path: None,
        }
    }

    fn at(mut self, path: impl Into<PathBuf>) -> Self {
        self.path = Some(path.into());
        self
    }

    pub fn code(&self) -> &'static str {
        self.code
    }

    pub fn path(&self) -> Option<&Path> {
        self.path.as_deref()
    }
}

impl fmt::Display for TestError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        if let Some(path) = &self.path {
            write!(formatter, "{}: {}", path.display(), self.message)
        } else {
            formatter.write_str(&self.message)
        }
    }
}

impl std::error::Error for TestError {}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct RuntimeSuiteResult {
    schema_version: String,
    status: TestSuiteStatus,
    cases: Vec<RuntimeCaseResult>,
    failures: Vec<RuntimeFailure>,
    snapshots: Vec<RuntimeSnapshot>,
    #[serde(default)]
    leaks: Vec<RuntimeLeak>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct RuntimeCaseResult {
    name: String,
    full_name: String,
    status: TestStatus,
    duration_ms: u64,
    failures: Vec<RuntimeFailure>,
    assertions: usize,
    #[serde(default = "one_attempt")]
    attempts: usize,
    #[serde(default)]
    registration_stack: Option<String>,
}

fn one_attempt() -> usize {
    1
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct RuntimeFailure {
    message: String,
    code: Option<String>,
    stack: Option<String>,
    diff: Option<TestDiff>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct RuntimeLeak {
    kind: TestLeakKind,
    description: String,
    stack: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct RuntimeSnapshot {
    key: String,
    value: String,
}

const RUNTIME_RESULT_SCHEMA: &str = "wake.test.runtime.v1";
const RUNTIME_SCHEDULER_SCHEMA: &str = "wake.test.scheduler.v1";

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct RuntimeSchedulerPlan {
    schema_version: String,
    cases: Vec<RuntimeSchedulerCase>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct RuntimeSchedulerCase {
    id: String,
    index: usize,
    name: String,
    full_name: String,
    status: String,
    registration_stack: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct RuntimeSchedulerCursor {
    schema_version: String,
    status: String,
    #[serde(default)]
    step: Option<RuntimeSchedulerStep>,
    #[serde(default)]
    partial_result: Option<RuntimeSuiteResult>,
    #[serde(default)]
    result: Option<RuntimeSuiteResult>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct RuntimeSchedulerStep {
    id: String,
    kind: String,
    suite_id: String,
    case_index: Option<usize>,
    case_name: Option<String>,
    case_full_name: Option<String>,
    timeout_ms: u64,
    registration_stack: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct RuntimeSchedulerStepAck {
    schema_version: String,
    step_id: String,
    timed_out: bool,
}

struct ExecutedSuite {
    suite: TestSuiteResult,
    coverage: Vec<NormalizedCoverageFile>,
    leaks: Vec<TestLeak>,
    diagnostics: Vec<TestDiagnostic>,
    artifacts: Vec<TestArtifact>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SnapshotUpdate {
    None,
    New,
    All,
}

/// Persistent, host-owned workspace state for one Wake Test context.
///
/// Every execution still creates a fresh JavaScript realm/browser context. Only deterministic
/// discovery records and compiled module graphs cross run boundaries.
#[doc(hidden)]
pub struct TestWorkspaceSession {
    options: TestOptions,
    seed: String,
    cache: TestRunCache,
}

#[derive(Default)]
struct TestRunCache {
    root: Option<PathBuf>,
    discovery_key: Option<String>,
    discovered: Option<Vec<DiscoveredTest>>,
    prepared: BTreeMap<SuiteIdentity, PreparedTest>,
    watch_paths: BTreeMap<PathBuf, WatchPathMetadata>,
}

#[derive(Debug, Clone, Copy)]
struct WatchPathMetadata {
    recursive: bool,
    roles: TestWatchPathRoles,
}

#[doc(hidden)]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TestWatchPath {
    pub path: PathBuf,
    pub recursive: bool,
    pub roles: TestWatchPathRoles,
}

#[doc(hidden)]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord)]
pub struct TestWatchPathRoles(u8);

impl TestWatchPathRoles {
    pub const PROJECT_TREE: Self = Self(1 << 0);
    pub const COMPILER_INPUT: Self = Self(1 << 1);
    pub const BASELINE_INPUT: Self = Self(1 << 2);

    #[must_use]
    pub const fn contains(self, roles: Self) -> bool {
        self.0 & roles.0 == roles.0
    }

    #[must_use]
    pub const fn union(self, roles: Self) -> Self {
        Self(self.0 | roles.0)
    }
}

/// The watcher keeps invalidation, topology rediscovery, and suite selection as three independent
/// decisions. This is host-internal and deliberately absent from the JavaScript API.
#[doc(hidden)]
#[derive(Debug, Clone, Default)]
pub struct TestWatchRequest {
    pub invalidated_paths: Vec<PathBuf>,
    pub selection: TestWatchSelection,
    pub rediscover: bool,
}

#[doc(hidden)]
#[derive(Debug, Clone, Default)]
pub enum TestWatchSelection {
    /// Apply the context's configured `changed`/`related` selection, if any.
    Configured,
    /// Select suites affected by `TestWatchRequest::invalidated_paths`.
    Affected,
    /// Execute every discovered suite.
    #[default]
    All,
    /// Select suites related to these explicit physical paths.
    Related(Vec<PathBuf>),
    /// Select exact project-qualified suites (used by the native failed-suite watch mode).
    Suites(Vec<TestWatchSuite>),
}

#[doc(hidden)]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TestWatchSuite {
    pub path: PathBuf,
    pub project: Option<String>,
}

impl TestWorkspaceSession {
    pub fn new(options: TestOptions) -> Self {
        let seed = options
            .seed
            .clone()
            .unwrap_or_else(|| random_seed().to_string());
        Self {
            options,
            seed,
            cache: TestRunCache::default(),
        }
    }

    fn normalize_options(&mut self, mut options: TestOptions) -> TestOptions {
        if let Some(seed) = options.seed.as_ref() {
            self.seed.clone_from(seed);
        } else {
            options.seed = Some(self.seed.clone());
        }
        options
    }

    pub fn run(
        &mut self,
        options: TestOptions,
        cancellation: TestCancellationToken,
    ) -> Result<TestRunResult, TestError> {
        self.options = self.normalize_options(options);
        // A manually requested run has no watcher-owned invalidation record. Rediscover topology
        // and recompile so creating or deleting a suite between calls is observable.
        self.cache.discovered = None;
        self.cache.prepared.clear();
        run_tests_with_selection_cached(self.options.clone(), cancellation, None, &mut self.cache)
    }

    pub fn run_watch(
        &mut self,
        options: TestOptions,
        request: TestWatchRequest,
        cancellation: TestCancellationToken,
    ) -> Result<TestRunResult, TestError> {
        self.options = self.normalize_options(options);
        run_tests_with_selection_cached(
            self.options.clone(),
            cancellation,
            Some(request),
            &mut self.cache,
        )
    }

    /// Physical compiler/discovery inputs that the host must keep subscribed while watching.
    #[doc(hidden)]
    pub fn watch_paths(&self) -> Vec<TestWatchPath> {
        self.cache
            .watch_paths
            .iter()
            .map(|(path, metadata)| TestWatchPath {
                path: path.clone(),
                recursive: metadata.recursive,
                roles: metadata.roles,
            })
            .collect()
    }
}

/// Discover and execute one Wake-native test run.
pub fn run_tests(options: TestOptions) -> Result<TestRunResult, TestError> {
    run_tests_with_cancellation(options, TestCancellationToken::default())
}

/// Discover and execute one Wake-native test run with an interruptible VM/browser seam.
#[doc(hidden)]
pub fn run_tests_with_cancellation(
    options: TestOptions,
    cancellation: TestCancellationToken,
) -> Result<TestRunResult, TestError> {
    run_tests_with_selection(options, cancellation, None)
}

/// Execute one watcher-owned invalidation round. Unknown or structural paths select all suites so
/// an incomplete graph can never cause a false-negative.
#[doc(hidden)]
pub fn run_tests_for_watch(
    options: TestOptions,
    changed_paths: Vec<PathBuf>,
    cancellation: TestCancellationToken,
) -> Result<TestRunResult, TestError> {
    let request = TestWatchRequest {
        invalidated_paths: changed_paths,
        selection: TestWatchSelection::Affected,
        rediscover: false,
    };
    run_tests_with_selection(options, cancellation, Some(request))
}

fn run_tests_with_selection(
    options: TestOptions,
    cancellation: TestCancellationToken,
    watch_request: Option<TestWatchRequest>,
) -> Result<TestRunResult, TestError> {
    run_tests_with_selection_cached(
        options,
        cancellation,
        watch_request,
        &mut TestRunCache::default(),
    )
}

fn run_tests_with_selection_cached(
    options: TestOptions,
    cancellation: TestCancellationToken,
    watch_request: Option<TestWatchRequest>,
    cache: &mut TestRunCache,
) -> Result<TestRunResult, TestError> {
    if options.docs_plan.is_some() {
        if watch_request.is_some() || options.watch {
            return Err(TestError::new(
                "WAKE_TEST_CONFIG",
                "Docs visual tests do not support watch",
            ));
        }
        return docs::run(&options, &cancellation);
    }
    let started = Instant::now();
    let root = match options.root.clone() {
        Some(path) => path,
        None => std::env::current_dir().map_err(|error| {
            TestError::new("WAKE_TEST_CONFIG", format!("could not read cwd: {error}"))
        })?,
    };
    let root = root.canonicalize().unwrap_or(root);
    let config = wake_config::load(&root)
        .map_err(|error| TestError::new("WAKE_TEST_CONFIG", error.to_string()).at(&root))?;
    if let Some(environment) = options.environment.as_deref()
        && !matches!(environment, "auto" | "dom" | "browser")
    {
        return Err(TestError::new(
            "WAKE_TEST_CONFIG",
            format!("unknown test environment {environment:?}"),
        ));
    }
    let seed = options
        .seed
        .clone()
        .unwrap_or_else(|| random_seed().to_string());
    let test_name_pattern = compile_optional_pattern(options.name_pattern.as_deref())?;
    if usize::from(options.changed)
        + usize::from(options.changed_since.is_some())
        + usize::from(!options.related.is_empty())
        > 1
    {
        return Err(TestError::new(
            "WAKE_TEST_CONFIG",
            "changed, changed_since and related test selection cannot be combined",
        ));
    }
    let config_source = fs::read_to_string(root.join("wake.config.toml")).unwrap_or_default();
    let discovery_key = serde_json::to_string(&serde_json::json!({
        "patterns": &options.patterns,
        "projects": &options.projects,
        "environment": options.environment.as_deref(),
        "config": config_source,
    }))
    .expect("test discovery key is serializable");
    if cache.root.as_ref() != Some(&root)
        || cache.discovery_key.as_deref() != Some(discovery_key.as_str())
    {
        cache.root = Some(root.clone());
        cache.discovery_key = Some(discovery_key);
        cache.discovered = None;
        cache.prepared.clear();
        cache.watch_paths.clear();
    }
    if watch_request
        .as_ref()
        .is_some_and(|request| request.rediscover)
    {
        cache.discovered = None;
        cache.prepared.clear();
    }
    if let Some(paths) = watch_request
        .as_ref()
        .map(|request| request.invalidated_paths.as_slice())
        .filter(|paths| !paths.is_empty())
    {
        if cache.prepared.is_empty() {
            // This includes a previously empty discovery result. Any filesystem notification may
            // be the first suite, so a warm empty cache is never authoritative.
            cache.discovered = None;
            cache.prepared.clear();
        } else {
            let mut previous_index = SuiteGraphIndex::default();
            for prepared in cache.prepared.values() {
                match &prepared.graph {
                    Ok(graph) => previous_index.record(
                        &root,
                        &prepared.discovered.path,
                        prepared.discovered.project.as_deref(),
                        graph.module_graph(),
                    ),
                    Err(_) => previous_index.record_opaque(
                        &root,
                        &prepared.discovered.path,
                        prepared.discovered.project.as_deref(),
                    ),
                }
            }
            let invalidation = previous_index.select(&root, paths, RelatedOrigin::Watch);
            if invalidation.conservative || paths.iter().any(|path| !path.exists()) {
                cache.discovered = None;
                cache.prepared.clear();
            } else {
                for suite in invalidation.suites {
                    cache.prepared.remove(&suite);
                }
            }
        }
    }
    let discovered = match &cache.discovered {
        Some(discovered) => discovered.clone(),
        None => {
            let discovered = discover_tests(
                &root,
                &config.test,
                &options.patterns,
                &options.projects,
                options.environment.as_deref(),
            )?;
            cache.discovered = Some(discovered.clone());
            discovered
        }
    };
    cache.watch_paths = configured_test_watch_roots(&root, &config.test, &options.projects)?
        .into_iter()
        .map(|path| {
            (
                path,
                WatchPathMetadata {
                    recursive: true,
                    roles: TestWatchPathRoles::PROJECT_TREE,
                },
            )
        })
        .collect();
    cache
        .watch_paths
        .entry(root.join("wake.config.toml"))
        .or_insert(WatchPathMetadata {
            recursive: false,
            roles: TestWatchPathRoles::COMPILER_INPUT,
        });
    let mut graph_index = SuiteGraphIndex::default();
    let mut test_paths = discovered
        .into_iter()
        .map(|suite| {
            let identity = suite.identity(&root);
            cache.prepared.get(&identity).cloned().unwrap_or_else(|| {
                let prepared = prepare_test_interruptible(&root, suite, &cancellation);
                if !cancellation.is_cancelled() {
                    cache.prepared.insert(identity, prepared.clone());
                }
                prepared
            })
        })
        .inspect(|prepared| match &prepared.graph {
            Ok(graph) => graph_index.record(
                &root,
                &prepared.discovered.path,
                prepared.discovered.project.as_deref(),
                graph.module_graph(),
            ),
            Err(_) => graph_index.record_opaque(
                &root,
                &prepared.discovered.path,
                prepared.discovered.project.as_deref(),
            ),
        })
        .collect::<Vec<_>>();
    let discovered_identities = test_paths
        .iter()
        .map(|prepared| prepared.discovered.identity(&root))
        .collect::<BTreeSet<_>>();
    cache
        .prepared
        .retain(|identity, _| discovered_identities.contains(identity));
    refresh_compiled_watch_paths(&root, &test_paths, &mut cache.watch_paths);
    let watch_selection = watch_request.as_ref().map(|request| &request.selection);
    let selection_active = match watch_selection {
        Some(TestWatchSelection::All) => false,
        Some(
            TestWatchSelection::Affected
            | TestWatchSelection::Related(_)
            | TestWatchSelection::Suites(_),
        ) => true,
        Some(TestWatchSelection::Configured) | None => {
            options.changed || options.changed_since.is_some() || !options.related.is_empty()
        }
    };
    let mut selection_diagnostics = Vec::new();
    if selection_active {
        if let Some(TestWatchSelection::Suites(suites)) = watch_selection {
            let identities = suites
                .iter()
                .map(|suite| SuiteIdentity::new(&root, &suite.path, suite.project.as_deref()))
                .collect::<BTreeSet<_>>();
            test_paths.retain(|suite| identities.contains(&suite.discovered.identity(&root)));
        } else {
            let (related, origin) = match watch_selection {
                Some(TestWatchSelection::Affected) => (
                    watch_request
                        .as_ref()
                        .map(|request| request.invalidated_paths.clone())
                        .unwrap_or_default(),
                    RelatedOrigin::Watch,
                ),
                Some(TestWatchSelection::Related(paths)) => {
                    (paths.clone(), RelatedOrigin::Explicit)
                }
                Some(TestWatchSelection::Configured) | None
                    if options.changed || options.changed_since.is_some() =>
                {
                    let paths = if options.changed_since.is_some() {
                        git_changed::changed_paths_from(&root, options.changed_since.as_deref())
                    } else {
                        git_changed::changed_paths(&root)
                    }
                    .map_err(|error| {
                        TestError::new(
                            "WAKE_TEST_DISCOVERY",
                            format!(
                                "changed-file discovery failed ({:?}): {}",
                                error.kind(),
                                error.message()
                            ),
                        )
                        .at(&root)
                    })?;
                    (paths, RelatedOrigin::Changed)
                }
                Some(TestWatchSelection::Configured) | None => {
                    (options.related.clone(), RelatedOrigin::Explicit)
                }
                Some(TestWatchSelection::All) => unreachable!("all selection is not active"),
                Some(TestWatchSelection::Suites(_)) => {
                    unreachable!("exact suite selection is handled before graph selection")
                }
            };
            let selection = graph_index.select(&root, &related, origin);
            test_paths.retain(|suite| selection.suites.contains(&suite.discovered.identity(&root)));
            for reason in selection.reasons {
                selection_diagnostics.push(TestDiagnostic {
                    severity: DiagnosticSeverity::Note,
                    code: "WAKE_TEST_DISCOVERY".to_string(),
                    message: format!("Conservative dependency selection: {reason}"),
                    path: Some(normalize_path(&root)),
                    location: None,
                    notes: Vec::new(),
                });
            }
            if test_paths.is_empty() {
                selection_diagnostics.push(TestDiagnostic {
                    severity: DiagnosticSeverity::Note,
                    code: "WAKE_TEST_DISCOVERY".to_string(),
                    message: "No tests are related to the selected paths".to_string(),
                    path: Some(normalize_path(&root)),
                    location: None,
                    notes: Vec::new(),
                });
            }
        }
    }
    if options.shuffle {
        test_paths.sort_by_key(|suite| seeded_path_key(&suite.discovered.path, &seed));
    }
    if let Some(shard) = options.shard.as_deref() {
        let (index, count) = parse_shard(shard)?;
        test_paths = test_paths
            .into_iter()
            .enumerate()
            .filter_map(|(position, suite)| (position % count == index - 1).then_some(suite))
            .collect();
    }
    let discovered_count = test_paths.len();
    let coverage_projects = if selection_active && test_paths.is_empty() {
        BTreeMap::new()
    } else if config.test.projects.is_empty() {
        BTreeMap::from([(None, (root.clone(), config.test.clone()))])
    } else {
        config
            .test
            .projects
            .iter()
            .filter(|project| {
                options.projects.is_empty() || options.projects.contains(&project.name)
            })
            .map(|project| {
                let (name, project_root, project_config) =
                    project_config(&root, &config.test, project);
                (name, (project_root, project_config))
            })
            .collect()
    };
    let browser = (!cancellation.is_cancelled()
        && test_paths
            .iter()
            .any(|suite| suite.discovered.environment == wake_config::TestEnvironment::Browser))
    .then(|| launch_browser(&config.test, &options))
    .transpose()?
    .map(Arc::new);

    let primary_kind = if test_paths
        .iter()
        .all(|suite| suite.discovered.environment == wake_config::TestEnvironment::Browser)
    {
        TestEnvironmentKind::Browser
    } else {
        TestEnvironmentKind::Dom
    };
    let mut result = TestRunResult::empty(
        format!("wake-test-{}-{}", std::process::id(), random_seed()),
        seed.clone(),
        environment_info(primary_kind, browser.as_deref()),
    );
    result.diagnostics.append(&mut selection_diagnostics);
    let bail = options.bail.unwrap_or(0);
    let mut lifecycle = lifecycle::RunLifecycle::new(&root, &config.test, !test_paths.is_empty());
    let setup_ok = lifecycle.setup(&cancellation, &mut result.diagnostics);
    let suites = if !setup_ok {
        Vec::new()
    } else if !options.serial && bail == 0 && test_paths.len() > 1 {
        execute_suites_parallel(
            &root,
            &test_paths,
            &options,
            test_name_pattern.as_ref(),
            &seed,
            browser.as_ref(),
            &cancellation,
            worker_count(
                options.workers.as_ref(),
                &config.test.workers,
                test_paths.len(),
            )?,
        )?
    } else {
        let mut suites = Vec::new();
        for prepared in test_paths {
            if cancellation.is_cancelled() {
                break;
            }
            let suite = execute_suite(
                &root,
                &prepared,
                &options,
                test_name_pattern.as_ref(),
                &seed,
                browser.as_deref(),
                &cancellation,
            )?;
            let failed = suite.suite.status == TestSuiteStatus::Failed;
            suites.push(suite);
            if failed
                && bail > 0
                && suites
                    .iter()
                    .filter(|suite| suite.suite.status == TestSuiteStatus::Failed)
                    .count()
                    >= bail as usize
            {
                break;
            }
        }
        suites
    };
    lifecycle.finish(&mut result.diagnostics);
    for path in lifecycle.watch_paths() {
        merge_watch_path(
            &mut cache.watch_paths,
            path,
            false,
            TestWatchPathRoles::COMPILER_INPUT,
        );
    }
    let mut project_coverage = BTreeMap::<Option<String>, Vec<NormalizedCoverageFile>>::new();
    for executed in suites {
        let suite = executed.suite;
        project_coverage
            .entry(suite.project.clone())
            .or_default()
            .extend(executed.coverage);
        result.leaks.extend(executed.leaks);
        result.diagnostics.extend(executed.diagnostics);
        result.artifacts.extend(executed.artifacts);
        if let Some(snapshot) = &suite.snapshot {
            merge_snapshot_summary(&mut result.snapshot, snapshot);
        }
        result.suites.push(suite);
    }
    let mut coverage_failed = false;
    if !cancellation.is_cancelled() {
        let mut all_files = Vec::new();
        let mut loaded_paths = BTreeSet::new();
        let mut artifact_ids = Vec::new();
        let mut requested = false;
        for (project, (project_root, project_config)) in coverage_projects {
            if !options.coverage && !project_config.coverage.enabled {
                continue;
            }
            requested = true;
            let mut files = project_coverage.remove(&project).unwrap_or_default();
            let loaded_count = files.len();
            coverage_collect::append_missing(&project_root, &project_config, &mut files)?;
            let aggregated = aggregate_coverage(files.clone());
            let artifacts = write_coverage_reports(
                &project_root,
                project.as_deref(),
                &project_config.coverage.reporters,
                &aggregated.result,
                &aggregated.report_files,
            )?;
            artifact_ids.extend(artifacts.iter().map(|artifact| artifact.id.clone()));
            let diagnostics = coverage_threshold::evaluate(
                &project_root,
                &project_config.coverage,
                &aggregated.result,
            )?;
            coverage_failed |= !diagnostics.is_empty();
            result.diagnostics.extend(diagnostics);
            result.artifacts.extend(artifacts);
            for (index, mut file) in files.into_iter().enumerate() {
                let absolute = project_root.join(&file.path);
                file.path = normalize_path(absolute.strip_prefix(&root).unwrap_or(&absolute));
                let loaded = index < loaded_count;
                if loaded {
                    loaded_paths.insert(file.path.clone());
                }
                all_files.push((file, loaded));
            }
        }
        if requested {
            let mut coverage = aggregate_coverage(
                all_files
                    .into_iter()
                    .filter_map(|(file, loaded)| {
                        (loaded || !loaded_paths.contains(&file.path)).then_some(file)
                    })
                    .collect(),
            )
            .result;
            coverage.report_artifact_ids = artifact_ids;
            result.coverage = Some(coverage);
        }
    }
    result.counts.suites.total = result.suites.len();
    for suite in &result.suites {
        match suite.status {
            TestSuiteStatus::Failed => result.counts.suites.failed += 1,
            TestSuiteStatus::Skipped => result.counts.suites.skipped += 1,
            TestSuiteStatus::Passed => result.counts.suites.passed += 1,
        }
        for test in &suite.tests {
            result.counts.tests.total += 1;
            match test.status {
                TestStatus::Passed => result.counts.tests.passed += 1,
                TestStatus::Failed => result.counts.tests.failed += 1,
                TestStatus::Skipped => result.counts.tests.skipped += 1,
                TestStatus::Todo => result.counts.tests.todo += 1,
            }
        }
    }
    result.success = result.counts.suites.failed == 0
        && !result
            .diagnostics
            .iter()
            .any(|item| item.code == "WAKE_TEST_LIFECYCLE")
        && !coverage_failed
        && (!result.suites.is_empty() || options.allow_no_tests || selection_active);
    if bail > 0
        && result.counts.suites.failed >= bail as usize
        && result.suites.len() < discovered_count
    {
        result.termination_reason = TestTerminationReason::Bail;
    }
    if result.suites.is_empty()
        && discovered_count == 0
        && !options.allow_no_tests
        && !selection_active
        && !cancellation.is_cancelled()
    {
        result.diagnostics.push(TestDiagnostic {
            severity: DiagnosticSeverity::Error,
            code: "WAKE_TEST_DISCOVERY".to_string(),
            message: "No tests found".to_string(),
            path: Some(normalize_path(&root)),
            location: None,
            notes: Vec::new(),
        });
    }
    if cancellation.is_cancelled() {
        result.success = false;
        result.termination_reason = TestTerminationReason::Cancelled;
    }
    result.duration_ms = duration_ms(started);
    Ok(result)
}

fn worker_count(
    override_value: Option<&WorkerOverride>,
    configured: &wake_config::WorkerCount,
    suites: usize,
) -> Result<usize, TestError> {
    let available = std::thread::available_parallelism()
        .map(usize::from)
        .unwrap_or(1);
    let requested = match override_value {
        Some(WorkerOverride::Count(0)) => {
            return Err(TestError::new(
                "WAKE_TEST_CONFIG",
                "workers must be greater than zero",
            ));
        }
        Some(WorkerOverride::Count(count)) => *count,
        Some(WorkerOverride::Text(value)) if value == "auto" => available,
        Some(WorkerOverride::Text(value)) => value
            .strip_suffix('%')
            .and_then(|value| value.parse::<usize>().ok())
            .filter(|value| (1..=100).contains(value))
            .map(|value| available.saturating_mul(value).div_ceil(100))
            .ok_or_else(|| {
                TestError::new(
                    "WAKE_TEST_CONFIG",
                    "workers must be a positive integer, auto, or 1%-100%",
                )
            })?,
        None => match configured {
            wake_config::WorkerCount::Auto => available,
            wake_config::WorkerCount::Count(count) => *count,
            wake_config::WorkerCount::Percent(percent) => available
                .saturating_mul(usize::from(*percent))
                .div_ceil(100),
        },
    };
    Ok(requested.max(1).min(suites.max(1)))
}

fn execute_suites_parallel(
    root: &Path,
    discovered: &[PreparedTest],
    options: &TestOptions,
    test_name_pattern: Option<&Regex>,
    seed: &str,
    browser: Option<&Arc<BrowserDriver>>,
    cancellation: &TestCancellationToken,
    workers: usize,
) -> Result<Vec<ExecutedSuite>, TestError> {
    let next = AtomicUsize::new(0);
    let results = Mutex::new(
        std::iter::repeat_with(|| None)
            .take(discovered.len())
            .collect::<Vec<Option<Result<ExecutedSuite, TestError>>>>(),
    );
    std::thread::scope(|scope| {
        for _ in 0..workers {
            scope.spawn(|| {
                loop {
                    if cancellation.is_cancelled() {
                        break;
                    }
                    let index = next.fetch_add(1, Ordering::Relaxed);
                    let Some(suite) = discovered.get(index) else {
                        break;
                    };
                    let value = execute_suite(
                        root,
                        suite,
                        options,
                        test_name_pattern,
                        seed,
                        browser.map(Arc::as_ref),
                        cancellation,
                    );
                    results.lock().expect("test result lock is not poisoned")[index] = Some(value);
                }
            });
        }
    });
    results
        .into_inner()
        .expect("test result lock is not poisoned")
        .into_iter()
        .flatten()
        .collect()
}

fn execute_suite(
    root: &Path,
    prepared: &PreparedTest,
    options: &TestOptions,
    test_name_pattern: Option<&Regex>,
    seed: &str,
    browser: Option<&BrowserDriver>,
    cancellation: &TestCancellationToken,
) -> Result<ExecutedSuite, TestError> {
    let path = &prepared.discovered.path;
    let config = &prepared.discovered.config;
    let coverage_enabled = options.coverage || config.coverage.enabled;
    let project = prepared.discovered.project.as_deref();
    let path_label = path
        .strip_prefix(root)
        .map_or_else(|_| normalize_path(path), normalize_path);
    let suite_identity_label = suite_identity_label(&path_label, project);
    let suite_started = Instant::now();
    let graph = match prepared.graph() {
        Ok(graph) => graph,
        Err(error) => {
            return Ok(failed_prepared_suite(
                prepared,
                path_label,
                suite_identity_label,
                browser,
                suite_started,
                error,
            ));
        }
    };
    let snapshot_path = snapshot_path(path, &config.snapshot.directory, project);
    let expected_snapshots = load_snapshots(&snapshot_path)?;
    let update_mode = match options.update_snapshots.as_deref().unwrap_or("new") {
        "none" => SnapshotUpdate::None,
        "new" => SnapshotUpdate::New,
        "all" => SnapshotUpdate::All,
        value => {
            return Err(TestError::new(
                "WAKE_TEST_CONFIG",
                format!("unknown snapshot update mode {value:?}"),
            ));
        }
    };
    let configuration = serde_json::json!({
        "seed": seed,
        "timeoutMs": config.timeout_ms,
        "retries": config.retries,
        "forbidOnly": config.forbid_only,
        "domCleanup": config.dom.cleanup,
        "testIdAttribute": config.dom.test_id_attribute,
        "environment": match config.environment {
            wake_config::TestEnvironment::Browser => "browser",
            wake_config::TestEnvironment::Auto | wake_config::TestEnvironment::Dom => "dom",
        },
        "networkAllowHosts": config.network.allow_hosts,
        "networkMode": match config.network.mode {
            wake_config::TestNetworkMode::Deny => "deny",
            wake_config::TestNetworkMode::Allow => "allow",
        },
        "namePattern": test_name_pattern.map(Regex::as_str),
        "snapshots": expected_snapshots,
        "updateSnapshots": match update_mode {
            SnapshotUpdate::All => "all",
            SnapshotUpdate::New => "new",
            SnapshotUpdate::None => "none",
        },
    });
    let host_prelude = if config.environment == wake_config::TestEnvironment::Browser {
        BROWSER_HOST_PRELUDE
    } else {
        ""
    };
    let prelude = format!(
        "{host_prelude}\n{WAKE_TEST_RUNTIME}\nglobalThis.__wakeConfigureTest({configuration});"
    );
    let completion =
        "globalThis.__wakePrepareTestRunAfterModules(globalThis.__wakeEntryModulePromise);";
    let compiled = emit_commonjs_graph_script(graph, &prepared.entry_path, &prelude, completion);
    let (runtime_result, raw_coverage, mut browser_operations) =
        if config.environment == wake_config::TestEnvironment::Browser {
            let browser = browser.ok_or_else(|| {
                TestError::new(
                    "WAKE_TEST_BROWSER",
                    "browser suite has no active browser driver",
                )
            })?;
            execute_browser_graph(
                browser,
                &compiled,
                coverage_enabled,
                config.timeout_ms,
                path,
                BrowserScreenshotPolicy::new(
                    path,
                    &suite_identity_label,
                    &config.snapshot.screenshot_directory,
                    update_mode,
                    browser,
                ),
                cancellation,
            )?
        } else {
            let (result, coverage) =
                execute_dom_graph(&compiled, coverage_enabled, config.timeout_ms, cancellation)?;
            (result, coverage, BrowserOperationOutput::default())
        };
    let source_mapper = GraphSourceMapper::new(root, path, &compiled);
    let internal: RuntimeSuiteResult = match runtime_result {
        Ok(json) => serde_json::from_str(&json).map_err(|error| {
            TestError::new(
                "WAKE_TEST_HOST",
                format!("test runtime returned invalid JSON: {error}"),
            )
            .at(path)
        })?,
        Err(error) => {
            let message = if error.to_string().contains("terminated")
                || error.to_string().contains("timeout")
            {
                format!(
                    "WAKE_TEST_TIMEOUT: test execution exceeded {} ms",
                    config.timeout_ms
                )
            } else {
                error.to_string()
            };
            let mut runtime_failure = failure(message);
            runtime_failure.location = runtime_failure
                .stack
                .as_deref()
                .and_then(|stack| source_mapper.map_stack(stack));
            let mut failures = vec![runtime_failure];
            failures.extend(browser_operations.failures.drain(..).map(failure));
            return Ok(ExecutedSuite {
                suite: TestSuiteResult {
                    id: stable_id("suite", &suite_identity_label),
                    path: path_label,
                    name: path
                        .file_stem()
                        .and_then(|value| value.to_str())
                        .map(str::to_string),
                    project: project.map(str::to_string),
                    environment: Some(environment_info(
                        match config.environment {
                            wake_config::TestEnvironment::Browser => TestEnvironmentKind::Browser,
                            wake_config::TestEnvironment::Auto
                            | wake_config::TestEnvironment::Dom => TestEnvironmentKind::Dom,
                        },
                        browser,
                    )),
                    status: TestSuiteStatus::Failed,
                    duration_ms: duration_ms(suite_started),
                    tests: Vec::new(),
                    failures,
                    snapshot: Some(browser_operations.snapshot),
                },
                coverage: normalize_coverage(
                    &prepared.discovered.project_root,
                    path,
                    &compiled,
                    raw_coverage.as_ref(),
                ),
                leaks: Vec::new(),
                diagnostics: Vec::new(),
                artifacts: browser_operations.artifacts,
            });
        }
    };
    if internal.schema_version != RUNTIME_RESULT_SCHEMA {
        return Err(TestError::new(
            "WAKE_TEST_HOST",
            format!(
                "test runtime returned unsupported result schema {:?}",
                internal.schema_version
            ),
        )
        .at(path));
    }

    let (mut snapshot, snapshot_failures) = reconcile_snapshots(
        &snapshot_path,
        expected_snapshots,
        &internal.snapshots,
        update_mode,
    )?;
    let mut failures = internal
        .failures
        .into_iter()
        .map(|failure| structured_failure(failure, &source_mapper))
        .collect::<Vec<_>>();
    failures.extend(snapshot_failures.into_iter().map(failure));
    failures.extend(browser_operations.failures.drain(..).map(failure));
    merge_snapshot_summary(&mut snapshot, &browser_operations.snapshot);
    let mut leaks = internal
        .leaks
        .into_iter()
        .map(|leak| TestLeak {
            location: leak
                .stack
                .as_deref()
                .and_then(|stack| source_mapper.map_stack(stack)),
            kind: leak.kind,
            description: leak.description,
            stack: leak.stack,
        })
        .collect::<Vec<_>>();
    let leak_severity = match config.leaks {
        wake_config::TestLeakPolicy::Off => {
            leaks.clear();
            None
        }
        wake_config::TestLeakPolicy::Warn => Some(DiagnosticSeverity::Warning),
        wake_config::TestLeakPolicy::Error => Some(DiagnosticSeverity::Error),
    };
    let diagnostics = leak_severity.map_or_else(Vec::new, |severity| {
        leaks
            .iter()
            .map(|leak| TestDiagnostic {
                severity,
                code: "WAKE_TEST_LEAK".to_string(),
                message: leak.description.clone(),
                path: Some(path_label.clone()),
                location: leak.location.clone(),
                notes: Vec::new(),
            })
            .collect::<Vec<_>>()
    });
    if config.leaks == wake_config::TestLeakPolicy::Error {
        failures.extend(leaks.iter().map(|leak| TestFailure {
            message: leak.description.clone(),
            code: Some("WAKE_TEST_LEAK".to_string()),
            stack: leak.stack.clone(),
            location: leak.location.clone(),
            diff: None,
        }));
    }
    let tests = internal
        .cases
        .into_iter()
        .map(|test| {
            let location = test
                .registration_stack
                .as_deref()
                .and_then(|stack| source_mapper.map_stack(stack));
            let failures = test
                .failures
                .into_iter()
                .map(|failure| structured_failure(failure, &source_mapper))
                .collect::<Vec<_>>();
            let location =
                location.or_else(|| failures.iter().find_map(|failure| failure.location.clone()));
            TestCaseResult {
                id: stable_id(
                    "test",
                    &format!("{}:{}", suite_identity_label, test.full_name),
                ),
                name: test.name,
                full_name: test.full_name,
                status: test.status,
                duration_ms: test.duration_ms,
                assertions: test.assertions,
                attempts: test.attempts,
                location,
                failures,
            }
        })
        .collect::<Vec<_>>();
    let failed = internal.status == TestSuiteStatus::Failed
        || tests.iter().any(|test| test.status == TestStatus::Failed)
        || !failures.is_empty();
    Ok(ExecutedSuite {
        suite: TestSuiteResult {
            id: stable_id("suite", &suite_identity_label),
            path: path_label,
            name: path
                .file_stem()
                .and_then(|value| value.to_str())
                .map(str::to_string),
            project: project.map(str::to_string),
            environment: Some(environment_info(
                match config.environment {
                    wake_config::TestEnvironment::Browser => TestEnvironmentKind::Browser,
                    wake_config::TestEnvironment::Auto | wake_config::TestEnvironment::Dom => {
                        TestEnvironmentKind::Dom
                    }
                },
                browser,
            )),
            status: if failed {
                TestSuiteStatus::Failed
            } else {
                TestSuiteStatus::Passed
            },
            duration_ms: duration_ms(suite_started),
            tests,
            failures,
            snapshot: Some(snapshot),
        },
        coverage: normalize_coverage(
            &prepared.discovered.project_root,
            path,
            &compiled,
            raw_coverage.as_ref(),
        ),
        leaks,
        diagnostics,
        artifacts: browser_operations.artifacts,
    })
}

fn failed_prepared_suite(
    prepared: &PreparedTest,
    path_label: String,
    suite_identity_label: String,
    browser: Option<&BrowserDriver>,
    suite_started: Instant,
    error: TestError,
) -> ExecutedSuite {
    let path = &prepared.discovered.path;
    let config = &prepared.discovered.config;
    ExecutedSuite {
        suite: TestSuiteResult {
            id: stable_id("suite", &suite_identity_label),
            path: path_label,
            name: path
                .file_stem()
                .and_then(|value| value.to_str())
                .map(str::to_string),
            project: prepared.discovered.project.clone(),
            environment: Some(environment_info(
                match config.environment {
                    wake_config::TestEnvironment::Browser => TestEnvironmentKind::Browser,
                    wake_config::TestEnvironment::Auto | wake_config::TestEnvironment::Dom => {
                        TestEnvironmentKind::Dom
                    }
                },
                browser,
            )),
            status: TestSuiteStatus::Failed,
            duration_ms: duration_ms(suite_started),
            tests: Vec::new(),
            failures: vec![TestFailure {
                message: error.to_string(),
                code: Some(error.code().to_string()),
                stack: None,
                location: None,
                diff: None,
            }],
            snapshot: Some(SnapshotSummary::default()),
        },
        coverage: Vec::new(),
        leaks: Vec::new(),
        diagnostics: Vec::new(),
        artifacts: Vec::new(),
    }
}

fn launch_browser(
    config: &wake_config::Test,
    options: &TestOptions,
) -> Result<BrowserDriver, TestError> {
    BrowserDriver::launch(BrowserLaunchOptions {
        executable: options.browser_path.clone(),
        headless: if options.headful {
            false
        } else {
            config.browser.headless
        },
        sandbox: config.browser.sandbox,
        viewport: Viewport {
            width: config.browser.viewport.width,
            height: config.browser.viewport.height,
            device_scale_factor: config.browser.viewport.device_scale_factor,
        },
        locale: config.browser.locale.clone(),
        timezone: config.browser.timezone.clone(),
        color_scheme: match config.browser.color_scheme {
            wake_config::TestColorScheme::Light => "light",
            wake_config::TestColorScheme::Dark => "dark",
        }
        .to_string(),
        ..BrowserLaunchOptions::default()
    })
    .map_err(|error| {
        let mut failure = TestError::new("WAKE_TEST_BROWSER", error.message);
        failure.path = error.path;
        failure
    })
}

fn parse_scheduler_plan(json: &str) -> Result<RuntimeSchedulerPlan, String> {
    let plan = serde_json::from_str::<RuntimeSchedulerPlan>(json)
        .map_err(|error| format!("Wake scheduler returned an invalid plan: {error}"))?;
    if plan.schema_version != RUNTIME_SCHEDULER_SCHEMA {
        return Err(format!(
            "Wake scheduler returned unsupported plan schema {:?}",
            plan.schema_version
        ));
    }
    for (index, case) in plan.cases.iter().enumerate() {
        if case.index != index
            || case.id.is_empty()
            || case.name.is_empty()
            || case.full_name.is_empty()
        {
            return Err(format!(
                "Wake scheduler case {index} has an invalid identity/index"
            ));
        }
        if !matches!(case.status.as_str(), "run" | "skipped" | "todo") {
            return Err(format!(
                "Wake scheduler case {} has unsupported status {:?}",
                case.id, case.status
            ));
        }
    }
    Ok(plan)
}

fn parse_scheduler_cursor(json: &str) -> Result<RuntimeSchedulerCursor, String> {
    let cursor = serde_json::from_str::<RuntimeSchedulerCursor>(json)
        .map_err(|error| format!("Wake scheduler returned an invalid cursor: {error}"))?;
    if cursor.schema_version != RUNTIME_SCHEDULER_SCHEMA {
        return Err(format!(
            "Wake scheduler returned unsupported cursor schema {:?}",
            cursor.schema_version
        ));
    }
    match cursor.status.as_str() {
        "step"
            if cursor.step.is_some()
                && cursor.partial_result.is_some()
                && cursor.result.is_none() =>
        {
            let step = cursor.step.as_ref().expect("step cursor was checked above");
            if step.id.is_empty()
                || step.suite_id.is_empty()
                || step.timeout_ms == 0
                || !matches!(
                    step.kind.as_str(),
                    "beforeAll"
                        | "beforeEach"
                        | "test"
                        | "afterEach"
                        | "cleanup"
                        | "afterAll"
                        | "finalize"
                )
                || (step.case_index.is_some()
                    != (step.case_name.is_some() && step.case_full_name.is_some()))
            {
                return Err(format!(
                    "Wake scheduler returned an invalid step descriptor {:?}",
                    step.id
                ));
            }
        }
        "complete"
            if cursor.step.is_none()
                && cursor.partial_result.is_none()
                && cursor.result.is_some() => {}
        _ => {
            return Err(format!(
                "Wake scheduler cursor has inconsistent status {:?}",
                cursor.status
            ));
        }
    }
    Ok(cursor)
}

fn parse_scheduler_ack(json: &str, expected_step_id: &str) -> Result<bool, String> {
    let ack = serde_json::from_str::<RuntimeSchedulerStepAck>(json).map_err(|error| {
        format!("Wake scheduler returned an invalid step acknowledgement: {error}")
    })?;
    if ack.schema_version != RUNTIME_SCHEDULER_SCHEMA || ack.step_id != expected_step_id {
        return Err(format!(
            "Wake scheduler acknowledged {:?} with schema {:?}, expected {expected_step_id:?}",
            ack.step_id, ack.schema_version
        ));
    }
    Ok(ack.timed_out)
}

fn scheduler_action_in_dom(
    runtime: &mut JsRuntime,
    action: &str,
    result_expression: &str,
    timeout_ms: u64,
) -> Result<String, RuntimeError> {
    runtime.set_execution_timeout(std::time::Duration::from_millis(timeout_ms.max(1)));
    runtime.execute_commonjs_and_read(
        Path::new("__wake_scheduler_action.js"),
        "",
        "",
        action,
        result_expression,
    )
}

fn next_dom_scheduler_cursor(
    runtime: &mut JsRuntime,
    timeout_ms: u64,
) -> Result<RuntimeSchedulerCursor, String> {
    let json = scheduler_action_in_dom(
        runtime,
        "globalThis.__wakeSchedulerNext();",
        "globalThis.__wakeSerializedSchedulerCursor",
        timeout_ms,
    )
    .map_err(|error| error.to_string())?;
    parse_scheduler_cursor(&json)
}

fn execute_dom_scheduler(
    runtime: &mut JsRuntime,
    plan_json: &str,
    default_timeout_ms: u64,
    cancellation: &TestCancellationToken,
) -> Result<String, String> {
    let _plan = parse_scheduler_plan(plan_json)?;
    let mut cursor = next_dom_scheduler_cursor(runtime, default_timeout_ms)?;
    loop {
        if cursor.status == "complete" {
            return serde_json::to_string(
                cursor
                    .result
                    .as_ref()
                    .expect("validated complete scheduler cursor has a result"),
            )
            .map_err(|error| format!("Wake scheduler result could not be encoded: {error}"));
        }
        let step = cursor
            .step
            .as_ref()
            .expect("validated step scheduler cursor has a step")
            .clone();
        if cancellation.is_cancelled() {
            return Err("Wake test was cancelled".to_string());
        }
        let step_id = serde_json::to_string(&step.id)
            .expect("scheduler step identifier has an infallible JSON representation");
        let action = format!(
            "globalThis.__wakeSchedulerStepPromise = globalThis.__wakeSchedulerRunStep({step_id});"
        );
        let executed = scheduler_action_in_dom(
            runtime,
            &action,
            "globalThis.__wakeSerializedSchedulerStep",
            step.timeout_ms,
        );
        match executed {
            Ok(json) => {
                parse_scheduler_ack(&json, &step.id)?;
            }
            Err(RuntimeError::Vm(error))
                if error.is_termination() && !cancellation.is_cancelled() =>
            {
                let action = format!("globalThis.__wakeSchedulerRecordTimeout({step_id});");
                let json = scheduler_action_in_dom(
                    runtime,
                    &action,
                    "globalThis.__wakeSerializedSchedulerStep",
                    default_timeout_ms,
                )
                .map_err(|error| {
                    format!(
                        "Wake scheduler could not recover after timing out {}: {error}",
                        step.kind
                    )
                })?;
                parse_scheduler_ack(&json, &step.id)?;
            }
            Err(error) => return Err(error.to_string()),
        }
        cursor = next_dom_scheduler_cursor(runtime, default_timeout_ms)?;
    }
}

fn execute_dom_graph(
    compiled: &CompiledCommonJsGraphScript,
    coverage_enabled: bool,
    timeout_ms: u64,
    cancellation: &TestCancellationToken,
) -> Result<(Result<String, String>, Option<serde_json::Value>), TestError> {
    let mut runtime = JsRuntime::new_with_coverage(coverage_enabled);
    runtime.set_execution_timeout(std::time::Duration::from_millis(timeout_ms.max(1)));
    let _cancellation_guard = RuntimeCancellationGuard::arm(&mut runtime, cancellation);
    if coverage_enabled {
        runtime.start_precise_coverage().map_err(|error| {
            TestError::new(
                "WAKE_TEST_COVERAGE",
                format!("could not start V8 precise coverage: {error}"),
            )
        })?;
    }
    let result = runtime
        .execute_compiled_commonjs_graph_and_read(
            compiled,
            "globalThis.__wakeSerializedSchedulerPlan",
        )
        .map_err(|error| error.to_string())
        .and_then(|plan| execute_dom_scheduler(&mut runtime, &plan, timeout_ms, cancellation));
    let coverage = if coverage_enabled && !cancellation.is_cancelled() {
        Some(runtime.take_precise_coverage().map_err(|error| {
            TestError::new(
                "WAKE_TEST_COVERAGE",
                format!("could not take V8 precise coverage: {error}"),
            )
        })?)
    } else {
        None
    };
    Ok((result, coverage))
}

const BROWSER_OPERATION_SCHEMA: &str = "wake.browser.operation.v1";
const BROWSER_OPERATION_BINDING: &str = "__wakeBrowserOperationBinding";

#[derive(Debug, Clone, Copy, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct BrowserInputTarget {
    x: f64,
    y: f64,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct BrowserInputFile {
    name: String,
    bytes: Vec<u8>,
}

#[derive(Debug, Deserialize)]
#[serde(tag = "action", deny_unknown_fields)]
enum BrowserOperationCommand {
    #[serde(rename = "click")]
    Click {
        #[serde(rename = "schemaVersion")]
        schema_version: String,
        id: String,
        target: BrowserInputTarget,
    },
    #[serde(rename = "doubleClick")]
    DoubleClick {
        #[serde(rename = "schemaVersion")]
        schema_version: String,
        id: String,
        target: BrowserInputTarget,
    },
    #[serde(rename = "type")]
    Type {
        #[serde(rename = "schemaVersion")]
        schema_version: String,
        id: String,
        target: BrowserInputTarget,
        text: String,
    },
    #[serde(rename = "clear")]
    Clear {
        #[serde(rename = "schemaVersion")]
        schema_version: String,
        id: String,
        target: BrowserInputTarget,
    },
    #[serde(rename = "keyboard")]
    Keyboard {
        #[serde(rename = "schemaVersion")]
        schema_version: String,
        id: String,
        text: String,
    },
    #[serde(rename = "tab")]
    Tab {
        #[serde(rename = "schemaVersion")]
        schema_version: String,
        id: String,
        shift: bool,
    },
    #[serde(rename = "hover")]
    Hover {
        #[serde(rename = "schemaVersion")]
        schema_version: String,
        id: String,
        target: BrowserInputTarget,
    },
    #[serde(rename = "unhover")]
    Unhover {
        #[serde(rename = "schemaVersion")]
        schema_version: String,
        id: String,
        target: BrowserInputTarget,
    },
    #[serde(rename = "selectOptions")]
    SelectOptions {
        #[serde(rename = "schemaVersion")]
        schema_version: String,
        id: String,
        target: BrowserInputTarget,
    },
    #[serde(rename = "upload")]
    Upload {
        #[serde(rename = "schemaVersion")]
        schema_version: String,
        id: String,
        target: BrowserInputTarget,
        selector: String,
        files: Vec<BrowserInputFile>,
    },
    #[serde(rename = "screenshot")]
    Screenshot {
        #[serde(rename = "schemaVersion")]
        schema_version: String,
        id: String,
        key: String,
        #[serde(rename = "testFullName")]
        test_full_name: String,
        clip: Option<ScreenshotClip>,
    },
}

impl BrowserOperationCommand {
    fn schema_version(&self) -> &str {
        match self {
            Self::Click { schema_version, .. }
            | Self::DoubleClick { schema_version, .. }
            | Self::Type { schema_version, .. }
            | Self::Clear { schema_version, .. }
            | Self::Keyboard { schema_version, .. }
            | Self::Tab { schema_version, .. }
            | Self::Hover { schema_version, .. }
            | Self::Unhover { schema_version, .. }
            | Self::SelectOptions { schema_version, .. }
            | Self::Upload { schema_version, .. }
            | Self::Screenshot { schema_version, .. } => schema_version,
        }
    }

    fn id(&self) -> &str {
        match self {
            Self::Click { id, .. }
            | Self::DoubleClick { id, .. }
            | Self::Type { id, .. }
            | Self::Clear { id, .. }
            | Self::Keyboard { id, .. }
            | Self::Tab { id, .. }
            | Self::Hover { id, .. }
            | Self::Unhover { id, .. }
            | Self::SelectOptions { id, .. }
            | Self::Upload { id, .. }
            | Self::Screenshot { id, .. } => id,
        }
    }
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct BrowserOperationCompletion<'a> {
    schema_version: &'static str,
    id: &'a str,
    ok: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    message: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    code: Option<&'static str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    value: Option<&'a serde_json::Value>,
}

#[derive(Debug)]
struct BrowserOperationFailure {
    code: &'static str,
    message: String,
}

impl BrowserOperationFailure {
    fn browser(message: impl Into<String>) -> Self {
        Self {
            code: "WAKE_TEST_BROWSER",
            message: message.into(),
        }
    }

    fn snapshot(message: impl Into<String>) -> Self {
        Self {
            code: "WAKE_TEST_SNAPSHOT",
            message: message.into(),
        }
    }
}

fn browser_operation_completion_expression(
    id: &str,
    result: &Result<Option<serde_json::Value>, BrowserOperationFailure>,
) -> Result<String, String> {
    let completion = BrowserOperationCompletion {
        schema_version: BROWSER_OPERATION_SCHEMA,
        id,
        ok: result.is_ok(),
        message: result.as_ref().err().map(|error| error.message.as_str()),
        code: result.as_ref().err().map(|error| error.code),
        value: result.as_ref().ok().and_then(Option::as_ref),
    };
    let json = serde_json::to_string(&completion)
        .map_err(|error| format!("could not serialize browser operation completion: {error}"))?;
    let literal = serde_json::to_string(&json)
        .map_err(|error| format!("could not quote browser operation completion: {error}"))?;
    Ok(format!(
        "globalThis.__wakeCompleteBrowserOperation(JSON.parse({literal}))"
    ))
}

fn validate_browser_input_target(target: BrowserInputTarget) -> Result<(f64, f64), String> {
    if !target.x.is_finite() || !target.y.is_finite() {
        return Err("browser input target coordinates must be finite".to_string());
    }
    Ok((target.x, target.y))
}

fn named_keyboard_input(key: &str, modifiers: InputModifiers) -> Option<KeyboardInput> {
    let (code, virtual_key) = match key {
        "Tab" => ("Tab", 9),
        "Enter" => ("Enter", 13),
        "Backspace" => ("Backspace", 8),
        "Escape" => ("Escape", 27),
        "Delete" => ("Delete", 46),
        "Home" => ("Home", 36),
        "End" => ("End", 35),
        "ArrowLeft" => ("ArrowLeft", 37),
        "ArrowUp" => ("ArrowUp", 38),
        "ArrowRight" => ("ArrowRight", 39),
        "ArrowDown" => ("ArrowDown", 40),
        _ => return None,
    };
    let mut input = KeyboardInput::new(key, code);
    input.windows_virtual_key_code = virtual_key;
    input.native_virtual_key_code = virtual_key;
    input.modifiers = modifiers;
    Some(input)
}

fn character_keyboard_input(character: char) -> Option<KeyboardInput> {
    let mut input = if character.is_ascii_alphabetic() {
        let uppercase = character.to_ascii_uppercase();
        let mut input = KeyboardInput::new(character.to_string(), format!("Key{uppercase}"));
        input.windows_virtual_key_code = uppercase as u32;
        input.native_virtual_key_code = uppercase as u32;
        if character.is_ascii_uppercase() {
            input.modifiers = InputModifiers::SHIFT;
        }
        input
    } else if character.is_ascii_digit() {
        let mut input = KeyboardInput::new(character.to_string(), format!("Digit{character}"));
        input.windows_virtual_key_code = character as u32;
        input.native_virtual_key_code = character as u32;
        input
    } else if character == ' ' {
        let mut input = KeyboardInput::new(" ", "Space");
        input.windows_virtual_key_code = 32;
        input.native_virtual_key_code = 32;
        input
    } else {
        return None;
    };
    input.text = Some(character.to_string());
    input.unmodified_text = Some(character.to_string());
    Some(input)
}

fn dispatch_keyboard_sequence(page: &BrowserPage, text: &str) -> Result<(), String> {
    let mut remaining = text;
    while !remaining.is_empty() {
        if let Some(token_end) = remaining
            .strip_prefix('{')
            .and_then(|value| value.find('}').map(|index| index + 1))
        {
            let token = &remaining[1..token_end];
            if let Some(input) = named_keyboard_input(token, InputModifiers::NONE) {
                page.press_key(&input).map_err(|error| error.to_string())?;
                remaining = &remaining[token_end + 1..];
                continue;
            }
        }
        let character = remaining
            .chars()
            .next()
            .expect("non-empty keyboard sequence has a character");
        if let Some(input) = character_keyboard_input(character) {
            page.press_key(&input).map_err(|error| error.to_string())?;
        } else {
            page.insert_text(&character.to_string())
                .map_err(|error| error.to_string())?;
        }
        remaining = &remaining[character.len_utf8()..];
    }
    Ok(())
}

fn pointer_click(page: &BrowserPage, target: BrowserInputTarget) -> Result<(), String> {
    let (x, y) = validate_browser_input_target(target)?;
    page.pointer_move(x, y)
        .and_then(|()| page.pointer_click(x, y, PointerButton::Left, InputModifiers::NONE))
        .map_err(|error| error.to_string())
}

fn pointer_double_click(page: &BrowserPage, target: BrowserInputTarget) -> Result<(), String> {
    let (x, y) = validate_browser_input_target(target)?;
    page.pointer_move(x, y).map_err(|error| error.to_string())?;
    for click_count in [1, 2] {
        let mut down = PointerInput::at(x, y);
        down.button = PointerButton::Left;
        down.buttons = 1;
        down.click_count = click_count;
        page.dispatch_pointer_event(PointerEventType::Down, &down)
            .map_err(|error| error.to_string())?;
        let mut up = PointerInput::at(x, y);
        up.button = PointerButton::Left;
        up.click_count = click_count;
        page.dispatch_pointer_event(PointerEventType::Up, &up)
            .map_err(|error| error.to_string())?;
    }
    Ok(())
}

fn write_browser_input_files(
    root: &Path,
    upload_sequence: u64,
    files: &[BrowserInputFile],
) -> Result<Vec<PathBuf>, String> {
    let mut paths = Vec::with_capacity(files.len());
    for (index, file) in files.iter().enumerate() {
        let file_name = Path::new(&file.name)
            .file_name()
            .and_then(|name| name.to_str())
            .filter(|name| !name.is_empty() && *name != "." && *name != "..")
            .ok_or_else(|| "browser upload file name is invalid".to_string())?;
        let directory = root
            .join(upload_sequence.to_string())
            .join(index.to_string());
        fs::create_dir_all(&directory)
            .map_err(|error| format!("could not create browser upload directory: {error}"))?;
        let path = directory.join(file_name);
        fs::write(&path, &file.bytes)
            .map_err(|error| format!("could not write browser upload file: {error}"))?;
        paths.push(path);
    }
    Ok(paths)
}

fn handle_browser_input_command(
    page: &BrowserPage,
    command: &BrowserOperationCommand,
    upload_root: &Path,
    upload_sequence: &mut u64,
) -> Result<(), String> {
    if command.schema_version() != BROWSER_OPERATION_SCHEMA {
        return Err(format!(
            "unsupported browser operation schema {:?}",
            command.schema_version()
        ));
    }
    match command {
        BrowserOperationCommand::Click { target, .. } => pointer_click(page, *target),
        BrowserOperationCommand::DoubleClick { target, .. } => pointer_double_click(page, *target),
        BrowserOperationCommand::Type { target, text, .. } => {
            pointer_click(page, *target)?;
            dispatch_keyboard_sequence(page, text)
        }
        BrowserOperationCommand::Clear { target, .. } => {
            pointer_click(page, *target)?;
            let mut select_all = KeyboardInput::new("a", "KeyA");
            select_all.windows_virtual_key_code = 65;
            select_all.native_virtual_key_code = 65;
            select_all.modifiers = InputModifiers::CONTROL;
            select_all.commands.push("selectAll".to_string());
            page.press_key(&select_all)
                .map_err(|error| error.to_string())?;
            let backspace = named_keyboard_input("Backspace", InputModifiers::NONE)
                .expect("Backspace is a supported named key");
            page.press_key(&backspace)
                .map_err(|error| error.to_string())
        }
        BrowserOperationCommand::Keyboard { text, .. } => dispatch_keyboard_sequence(page, text),
        BrowserOperationCommand::Tab { shift, .. } => {
            let modifiers = if *shift {
                InputModifiers::SHIFT
            } else {
                InputModifiers::NONE
            };
            let tab = named_keyboard_input("Tab", modifiers).expect("Tab is a supported named key");
            page.press_key(&tab).map_err(|error| error.to_string())
        }
        BrowserOperationCommand::Hover { target, .. } => {
            let (x, y) = validate_browser_input_target(*target)?;
            page.pointer_move(x, y).map_err(|error| error.to_string())
        }
        BrowserOperationCommand::Unhover { target, .. } => {
            validate_browser_input_target(*target)?;
            page.pointer_move(-1.0, -1.0)
                .map_err(|error| error.to_string())
        }
        BrowserOperationCommand::SelectOptions { target, .. } => {
            pointer_click(page, *target)?;
            let escape = named_keyboard_input("Escape", InputModifiers::NONE)
                .expect("Escape is a supported named key");
            page.press_key(&escape).map_err(|error| error.to_string())
        }
        BrowserOperationCommand::Upload {
            target,
            selector,
            files,
            ..
        } => {
            let (x, y) = validate_browser_input_target(*target)?;
            page.pointer_move(x, y).map_err(|error| error.to_string())?;
            *upload_sequence = upload_sequence
                .checked_add(1)
                .ok_or_else(|| "browser upload identifier space was exhausted".to_string())?;
            let paths = write_browser_input_files(upload_root, *upload_sequence, files.as_slice())?;
            page.set_file_input_files(selector, &paths)
                .map_err(|error| error.to_string())
        }
        BrowserOperationCommand::Screenshot { .. } => {
            Err("screenshot command reached the input handler".to_string())
        }
    }
}

#[derive(Debug, Default)]
struct BrowserOperationOutput {
    snapshot: SnapshotSummary,
    artifacts: Vec<TestArtifact>,
    failures: Vec<String>,
}

struct BrowserScreenshotPolicy {
    directory: PathBuf,
    difference_directory: PathBuf,
    suite_id: String,
    suite_path: String,
    baseline_prefix: String,
    profile_hash: String,
    update: SnapshotUpdate,
    seen: BTreeSet<String>,
}

fn browser_screenshot_profile(
    os: &str,
    arch: &str,
    browser: BrowserKind,
    browser_version: &str,
    options: &BrowserLaunchOptions,
) -> String {
    let browser_major = browser_version
        .split(|character: char| !character.is_ascii_digit())
        .find(|part| !part.is_empty())
        .unwrap_or("unknown");
    serde_json::json!({
        "schema": "wake.screenshot.profile.v1",
        "os": os,
        "arch": arch,
        "browser": browser,
        "browserMajor": browser_major,
        "headless": options.headless,
        "viewport": options.viewport,
        "locale": options.locale,
        "timezone": options.timezone,
        "colorScheme": options.color_scheme,
        "reducedMotion": REDUCED_MOTION,
    })
    .to_string()
}

impl BrowserScreenshotPolicy {
    fn new(
        suite_path: &Path,
        suite_identity_label: &str,
        directory: &str,
        update: SnapshotUpdate,
        browser: &BrowserDriver,
    ) -> Self {
        let directory = suite_path
            .parent()
            .unwrap_or_else(|| Path::new("."))
            .join(directory);
        let difference_directory = directory.join("__diffs__");
        let suite_id = stable_id("suite", suite_identity_label);
        let suite_hash = stable_id("screenshot-suite", suite_identity_label);
        let options = browser.launch_options();
        let profile = browser_screenshot_profile(
            std::env::consts::OS,
            std::env::consts::ARCH,
            browser.installation.kind,
            &browser.installation.version,
            options,
        );
        let profile_hash = stable_id("screenshot-profile", &profile);
        let baseline_prefix = format!("wake-v1--{suite_hash}--{profile_hash}--");
        Self {
            directory,
            difference_directory,
            suite_id,
            suite_path: suite_identity_label.to_string(),
            baseline_prefix,
            profile_hash,
            update,
            seen: BTreeSet::new(),
        }
    }

    fn baseline_file_name(&self, key: &str) -> String {
        format!(
            "{}{}--{}.png",
            self.baseline_prefix,
            screenshot_slug(key),
            stable_id("snapshot", key)
        )
    }

    fn artifact(
        &self,
        kind: &str,
        path: &Path,
        key: &str,
        test_full_name: &str,
        status: &str,
    ) -> TestArtifact {
        let mut metadata = BTreeMap::new();
        metadata.insert(
            "profileHash".to_string(),
            serde_json::Value::String(self.profile_hash.clone()),
        );
        metadata.insert(
            "reducedMotion".to_string(),
            serde_json::Value::String(REDUCED_MOTION.to_string()),
        );
        metadata.insert(
            "snapshotKey".to_string(),
            serde_json::Value::String(key.to_string()),
        );
        metadata.insert(
            "status".to_string(),
            serde_json::Value::String(status.to_string()),
        );
        let path_label = normalize_path(path);
        TestArtifact {
            id: stable_id("artifact", &format!("{kind}:{path_label}")),
            kind: kind.to_string(),
            path: path_label,
            suite_id: Some(self.suite_id.clone()),
            test_id: Some(stable_id(
                "test",
                &format!("{}:{test_full_name}", self.suite_path),
            )),
            metadata,
        }
    }

    fn difference_paths(&self, baseline_file_name: &str) -> (PathBuf, PathBuf) {
        let stem = baseline_file_name
            .strip_suffix(".png")
            .unwrap_or(baseline_file_name);
        (
            self.difference_directory
                .join(format!("{stem}.received.png")),
            self.difference_directory.join(format!("{stem}.diff.html")),
        )
    }

    fn remove_stale_difference(
        &self,
        baseline_file_name: &str,
    ) -> Result<(), BrowserOperationFailure> {
        let (received_path, diff_path) = self.difference_paths(baseline_file_name);
        for path in [received_path, diff_path] {
            match fs::remove_file(&path) {
                Ok(()) => {}
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
                Err(error) => {
                    return Err(BrowserOperationFailure::snapshot(format!(
                        "could not remove stale screenshot artifact {}: {error}",
                        path.display()
                    )));
                }
            }
        }
        Ok(())
    }

    fn write_difference(
        &self,
        baseline_file_name: &str,
        expected: Option<&[u8]>,
        received: &[u8],
        key: &str,
        test_full_name: &str,
        output: &mut BrowserOperationOutput,
    ) -> Result<(), BrowserOperationFailure> {
        let (received_path, diff_path) = self.difference_paths(baseline_file_name);
        atomic_screenshot_write(&received_path, received)?;
        let expected_data = expected.map(|png| {
            format!(
                "data:image/png;base64,{}",
                base64::engine::general_purpose::STANDARD.encode(png)
            )
        });
        let received_data = format!(
            "data:image/png;base64,{}",
            base64::engine::general_purpose::STANDARD.encode(received)
        );
        let expected_image = expected_data.as_ref().map_or_else(
            || "<p class=missing>No baseline exists for this profile.</p>".to_string(),
            |source| format!("<img alt=\"Expected screenshot\" src=\"{source}\">"),
        );
        let overlay_image = expected_data.as_ref().map_or_else(String::new, |source| {
            format!(
                "<div class=overlay><img alt=\"Expected overlay\" src=\"{source}\"><img alt=\"Received overlay\" src=\"{received_data}\"></div>"
            )
        });
        let html = format!(
            "<!doctype html><meta charset=\"utf-8\"><title>Wake screenshot diff</title><style>body{{font:14px system-ui;margin:24px;background:#111;color:#eee}}main{{display:grid;grid-template-columns:repeat(3,minmax(0,1fr));gap:16px}}section{{min-width:0}}img{{display:block;max-width:100%;background:#fff}}.overlay{{display:grid}}.overlay img{{grid-area:1/1;mix-blend-mode:difference}}.missing{{padding:24px;border:1px dashed #888}}</style><h1>{}</h1><p>Profile: {}</p><main><section><h2>Expected</h2>{}</section><section><h2>Received</h2><img alt=\"Received screenshot\" src=\"{}\"></section><section><h2>Difference overlay</h2>{}</section></main>",
            html_escape(key),
            html_escape(&self.profile_hash),
            expected_image,
            received_data,
            overlay_image,
        );
        atomic_screenshot_write(&diff_path, html.as_bytes())?;
        output.artifacts.push(self.artifact(
            "screenshot-received",
            &received_path,
            key,
            test_full_name,
            "unmatched",
        ));
        output.artifacts.push(self.artifact(
            "screenshot-diff",
            &diff_path,
            key,
            test_full_name,
            "unmatched",
        ));
        Ok(())
    }

    fn capture(
        &mut self,
        page: &BrowserPage,
        key: &str,
        test_full_name: &str,
        clip: Option<&ScreenshotClip>,
        output: &mut BrowserOperationOutput,
    ) -> Result<serde_json::Value, BrowserOperationFailure> {
        if !key.is_empty() && key.len() <= 4096 {
            self.seen.insert(self.baseline_file_name(key));
        }
        let received = page
            .screenshot_png_with_clip(clip)
            .map_err(|error| BrowserOperationFailure::browser(error.to_string()))?;
        self.compare_png(key, test_full_name, &received, output)
    }

    fn compare_png(
        &mut self,
        key: &str,
        test_full_name: &str,
        received: &[u8],
        output: &mut BrowserOperationOutput,
    ) -> Result<serde_json::Value, BrowserOperationFailure> {
        if key.is_empty()
            || key.len() > 4096
            || test_full_name.is_empty()
            || test_full_name.len() > 4096
        {
            return Err(BrowserOperationFailure::snapshot(
                "screenshot key/test name is empty or exceeds 4096 bytes",
            ));
        }
        let baseline_file_name = self.baseline_file_name(key);
        self.seen.insert(baseline_file_name.clone());
        let baseline_path = self.directory.join(&baseline_file_name);
        let expected = match fs::read(&baseline_path) {
            Ok(bytes) => Some(bytes),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => None,
            Err(error) => {
                return Err(BrowserOperationFailure::snapshot(format!(
                    "could not read screenshot baseline {}: {error}",
                    baseline_path.display()
                )));
            }
        };
        let response = match expected {
            Some(expected) if expected == received => {
                output.snapshot.matched += 1;
                self.remove_stale_difference(&baseline_file_name)?;
                output.artifacts.push(self.artifact(
                    "screenshot-baseline",
                    &baseline_path,
                    key,
                    test_full_name,
                    "matched",
                ));
                serde_json::json!({"pass": true, "message": ""})
            }
            Some(_) if self.update == SnapshotUpdate::All => {
                atomic_screenshot_write(&baseline_path, received)?;
                self.remove_stale_difference(&baseline_file_name)?;
                output.snapshot.updated += 1;
                output.artifacts.push(self.artifact(
                    "screenshot-baseline",
                    &baseline_path,
                    key,
                    test_full_name,
                    "updated",
                ));
                serde_json::json!({"pass": true, "message": ""})
            }
            Some(expected) => {
                output.snapshot.unmatched += 1;
                output.artifacts.push(self.artifact(
                    "screenshot-baseline",
                    &baseline_path,
                    key,
                    test_full_name,
                    "unmatched",
                ));
                self.write_difference(
                    &baseline_file_name,
                    Some(&expected),
                    received,
                    key,
                    test_full_name,
                    output,
                )?;
                let (received_path, diff_path) = self.difference_paths(&baseline_file_name);
                serde_json::json!({
                    "pass": false,
                    "code": "WAKE_TEST_SNAPSHOT",
                    "message": format!("Screenshot {key} did not match profile {}", self.profile_hash),
                    "diff": {
                        "expected": normalize_path(&baseline_path),
                        "received": normalize_path(&received_path),
                        "unified": format!("Visual diff: {}", normalize_path(&diff_path)),
                    },
                })
            }
            None if self.update != SnapshotUpdate::None => {
                atomic_screenshot_write(&baseline_path, received)?;
                self.remove_stale_difference(&baseline_file_name)?;
                output.snapshot.added += 1;
                output.artifacts.push(self.artifact(
                    "screenshot-baseline",
                    &baseline_path,
                    key,
                    test_full_name,
                    "added",
                ));
                serde_json::json!({"pass": true, "message": ""})
            }
            None => {
                output.snapshot.unmatched += 1;
                self.write_difference(
                    &baseline_file_name,
                    None,
                    received,
                    key,
                    test_full_name,
                    output,
                )?;
                let (received_path, diff_path) = self.difference_paths(&baseline_file_name);
                serde_json::json!({
                    "pass": false,
                    "code": "WAKE_TEST_SNAPSHOT",
                    "message": format!("Screenshot {key} has no baseline for profile {}", self.profile_hash),
                    "diff": {
                        "expected": serde_json::Value::Null,
                        "received": normalize_path(&received_path),
                        "unified": format!("Visual diff: {}", normalize_path(&diff_path)),
                    },
                })
            }
        };
        Ok(response)
    }

    fn finish(
        &mut self,
        output: &mut BrowserOperationOutput,
    ) -> Result<(), BrowserOperationFailure> {
        let entries = match fs::read_dir(&self.directory) {
            Ok(entries) => entries,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
            Err(error) => {
                return Err(BrowserOperationFailure::snapshot(format!(
                    "could not scan screenshot baselines {}: {error}",
                    self.directory.display()
                )));
            }
        };
        let mut obsolete = Vec::new();
        for entry in entries {
            let entry = entry.map_err(|error| {
                BrowserOperationFailure::snapshot(format!(
                    "could not inspect screenshot baseline directory: {error}"
                ))
            })?;
            if !entry
                .file_type()
                .map_err(|error| BrowserOperationFailure::snapshot(error.to_string()))?
                .is_file()
            {
                continue;
            }
            let name = entry.file_name().to_string_lossy().into_owned();
            if name.starts_with(&self.baseline_prefix)
                && name.ends_with(".png")
                && !self.seen.contains(&name)
            {
                obsolete.push((name, entry.path()));
            }
        }
        obsolete.sort_by(|left, right| left.0.cmp(&right.0));
        if self.update == SnapshotUpdate::All {
            for (name, path) in &obsolete {
                fs::remove_file(path).map_err(|error| {
                    BrowserOperationFailure::snapshot(format!(
                        "could not remove obsolete screenshot baseline {}: {error}",
                        path.display()
                    ))
                })?;
                self.remove_stale_difference(name)?;
            }
            output.snapshot.files_removed += obsolete.len();
        } else {
            output.snapshot.obsolete += obsolete.len();
            output.failures.extend(
                obsolete
                    .into_iter()
                    .map(|(_, path)| format!("Obsolete screenshot baseline: {}", path.display())),
            );
        }
        Ok(())
    }
}

fn screenshot_slug(key: &str) -> String {
    let mut slug = String::new();
    let mut separator = false;
    for character in key.chars() {
        if slug.len() >= 48 {
            break;
        }
        if character.is_ascii_alphanumeric() {
            slug.push(character.to_ascii_lowercase());
            separator = false;
        } else if !separator && !slug.is_empty() {
            slug.push('-');
            separator = true;
        }
    }
    while slug.ends_with('-') {
        slug.pop();
    }
    if slug.is_empty() {
        "screenshot".to_string()
    } else {
        slug
    }
}

fn atomic_screenshot_write(path: &Path, contents: &[u8]) -> Result<(), BrowserOperationFailure> {
    let parent = path.parent().unwrap_or_else(|| Path::new("."));
    fs::create_dir_all(parent).map_err(|error| {
        BrowserOperationFailure::snapshot(format!(
            "could not create screenshot directory {}: {error}",
            parent.display()
        ))
    })?;
    let mut temporary = tempfile::Builder::new()
        .prefix(".wake-screenshot-")
        .tempfile_in(parent)
        .map_err(|error| BrowserOperationFailure::snapshot(error.to_string()))?;
    temporary
        .write_all(contents)
        .and_then(|()| temporary.flush())
        .and_then(|()| temporary.as_file().sync_all())
        .map_err(|error| BrowserOperationFailure::snapshot(error.to_string()))?;
    temporary.persist(path).map_err(|error| {
        BrowserOperationFailure::snapshot(format!(
            "could not replace screenshot file {}: {}",
            path.display(),
            error.error
        ))
    })?;
    Ok(())
}

fn parse_browser_operation_binding(event: &serde_json::Value) -> Result<Option<&str>, String> {
    let params = event
        .get("params")
        .and_then(serde_json::Value::as_object)
        .ok_or_else(|| "Runtime.bindingCalled omitted params".to_string())?;
    let name = params
        .get("name")
        .and_then(serde_json::Value::as_str)
        .ok_or_else(|| "Runtime.bindingCalled omitted params.name".to_string())?;
    if name != BROWSER_OPERATION_BINDING {
        return Ok(None);
    }
    params
        .get("payload")
        .and_then(serde_json::Value::as_str)
        .map(Some)
        .ok_or_else(|| "Runtime.bindingCalled omitted params.payload".to_string())
}

fn handle_browser_operation(
    page: &BrowserPage,
    command: &BrowserOperationCommand,
    upload_root: &Path,
    upload_sequence: &mut u64,
    screenshot_policy: &mut BrowserScreenshotPolicy,
    output: &mut BrowserOperationOutput,
) -> Result<Option<serde_json::Value>, BrowserOperationFailure> {
    if command.schema_version() != BROWSER_OPERATION_SCHEMA {
        return Err(BrowserOperationFailure::browser(format!(
            "unsupported browser operation schema {:?}",
            command.schema_version()
        )));
    }
    if let BrowserOperationCommand::Screenshot {
        key,
        test_full_name,
        clip,
        ..
    } = command
    {
        return screenshot_policy
            .capture(page, key, test_full_name, clip.as_ref(), output)
            .map(Some);
    }
    handle_browser_input_command(page, command, upload_root, upload_sequence)
        .map(|()| None)
        .map_err(BrowserOperationFailure::browser)
}

fn service_browser_operations(
    page: Arc<BrowserPage>,
    cancellation: BrowserCancellationToken,
    timeout_ms: u64,
    upload_directory: tempfile::TempDir,
    mut screenshot_policy: BrowserScreenshotPolicy,
    finalize_screenshots: Arc<AtomicBool>,
) -> Result<BrowserOperationOutput, String> {
    let mut upload_sequence = 0;
    let mut output = BrowserOperationOutput::default();
    loop {
        match page
            .wait_for_event(
                "Runtime.bindingCalled",
                std::time::Duration::from_millis(50),
                &cancellation,
            )
            .map_err(|error| error.to_string())?
        {
            CdpEventWait::Event(event) => {
                if cancellation.is_cancelled() {
                    if finalize_screenshots.load(Ordering::Acquire) {
                        screenshot_policy
                            .finish(&mut output)
                            .map_err(|error| format!("{}: {}", error.code, error.message))?;
                    }
                    return Ok(output);
                }
                let Some(payload) = parse_browser_operation_binding(&event)? else {
                    continue;
                };
                let command =
                    serde_json::from_str::<BrowserOperationCommand>(payload).map_err(|error| {
                        format!("browser operation binding payload is invalid: {error}")
                    })?;
                if command.id().is_empty() {
                    return Err("browser operation command id must not be empty".to_string());
                }
                let result = handle_browser_operation(
                    &page,
                    &command,
                    upload_directory.path(),
                    &mut upload_sequence,
                    &mut screenshot_policy,
                    &mut output,
                );
                let expression = browser_operation_completion_expression(command.id(), &result)?;
                page.evaluate_with_timeout(&expression, Some(timeout_ms.max(1)))
                    .map_err(|error| {
                        format!("browser operation completion evaluation failed: {error}")
                    })?;
            }
            CdpEventWait::TimedOut => {}
            CdpEventWait::Cancelled => {
                if finalize_screenshots.load(Ordering::Acquire) {
                    screenshot_policy
                        .finish(&mut output)
                        .map_err(|error| format!("{}: {}", error.code, error.message))?;
                }
                return Ok(output);
            }
        }
    }
}

struct BrowserOperationDispatcher {
    page: Arc<BrowserPage>,
    cancellation: BrowserCancellationToken,
    worker: Option<std::thread::JoinHandle<Result<BrowserOperationOutput, String>>>,
    binding_added: bool,
    output: Option<BrowserOperationOutput>,
    finalize_screenshots: Arc<AtomicBool>,
}

impl BrowserOperationDispatcher {
    fn start(
        page: Arc<BrowserPage>,
        timeout_ms: u64,
        screenshot_policy: BrowserScreenshotPolicy,
    ) -> Result<Self, String> {
        page.command(
            "Runtime.addBinding",
            serde_json::json!({"name": BROWSER_OPERATION_BINDING}),
        )
        .map_err(|error| format!("could not install browser operation binding: {error}"))?;
        let upload_directory = tempfile::Builder::new()
            .prefix("wake-browser-upload-")
            .tempdir()
            .map_err(|error| format!("could not create browser upload directory: {error}"));
        let upload_directory = match upload_directory {
            Ok(directory) => directory,
            Err(error) => {
                let _ = page.command(
                    "Runtime.removeBinding",
                    serde_json::json!({"name": BROWSER_OPERATION_BINDING}),
                );
                return Err(error);
            }
        };
        let cancellation = BrowserCancellationToken::new();
        let worker_page = Arc::clone(&page);
        let worker_cancellation = cancellation.clone();
        let finalize_screenshots = Arc::new(AtomicBool::new(false));
        let worker_finalize_screenshots = Arc::clone(&finalize_screenshots);
        let worker = match std::thread::Builder::new()
            .name("wake-test-browser-operations".to_string())
            .spawn(move || {
                service_browser_operations(
                    worker_page,
                    worker_cancellation,
                    timeout_ms,
                    upload_directory,
                    screenshot_policy,
                    worker_finalize_screenshots,
                )
            }) {
            Ok(worker) => worker,
            Err(error) => {
                let _ = page.command(
                    "Runtime.removeBinding",
                    serde_json::json!({"name": BROWSER_OPERATION_BINDING}),
                );
                return Err(format!("could not start browser operation worker: {error}"));
            }
        };
        Ok(Self {
            page,
            cancellation,
            worker: Some(worker),
            binding_added: true,
            output: None,
            finalize_screenshots,
        })
    }

    fn finish(mut self, reconcile_screenshots: bool) -> Result<BrowserOperationOutput, String> {
        self.finalize_screenshots
            .store(reconcile_screenshots, Ordering::Release);
        self.stop()?;
        Ok(self.output.take().unwrap_or_default())
    }

    fn stop(&mut self) -> Result<(), String> {
        if self.worker.is_none() && !self.binding_added {
            return Ok(());
        }
        self.cancellation.cancel();
        let worker_result = self.worker.take().map_or(Ok(None), |worker| {
            worker
                .join()
                .map_err(|_| "browser operation worker panicked".to_string())?
                .map(Some)
        });
        let remove_result = if self.binding_added {
            self.binding_added = false;
            self.page
                .command(
                    "Runtime.removeBinding",
                    serde_json::json!({"name": BROWSER_OPERATION_BINDING}),
                )
                .map(|_| ())
                .map_err(|error| format!("could not remove browser operation binding: {error}"))
        } else {
            Ok(())
        };
        match worker_result {
            Ok(Some(output)) => self.output = Some(output),
            Ok(None) => {}
            Err(error) => return Err(error),
        }
        remove_result
    }
}

impl Drop for BrowserOperationDispatcher {
    fn drop(&mut self) {
        let _ = self.stop();
    }
}

type BrowserGraphExecution = (
    Result<String, String>,
    Option<serde_json::Value>,
    BrowserOperationOutput,
);

const BROWSER_STEP_TRANSPORT_GRACE_MS: u64 = 1_000;

#[derive(Debug)]
enum BrowserSchedulerError {
    Browser(BrowserError),
    Protocol(String),
    Watchdog(String),
}

impl fmt::Display for BrowserSchedulerError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Browser(error) => error.fmt(formatter),
            Self::Protocol(message) | Self::Watchdog(message) => formatter.write_str(message),
        }
    }
}

impl From<BrowserError> for BrowserSchedulerError {
    fn from(error: BrowserError) -> Self {
        Self::Browser(error)
    }
}

#[derive(Debug)]
enum BrowserGraphError {
    Cancelled,
    Infrastructure(BrowserSchedulerError),
    Runtime(String),
}

impl From<BrowserSchedulerError> for BrowserGraphError {
    fn from(error: BrowserSchedulerError) -> Self {
        Self::Infrastructure(error)
    }
}

fn browser_infrastructure_error(error: BrowserSchedulerError, path: &Path) -> TestError {
    TestError::new("WAKE_TEST_BROWSER", error.to_string()).at(path)
}

enum BrowserStepEvaluation {
    Completed(String),
    DeadlineExceeded,
}

fn browser_evaluate_string(
    page: &BrowserPage,
    expression: &str,
    timeout_ms: u64,
) -> Result<String, BrowserSchedulerError> {
    page.evaluate_with_timeout(expression, Some(timeout_ms.max(1)))
        .map_err(BrowserSchedulerError::Browser)?
        .as_str()
        .map(str::to_string)
        .ok_or_else(|| {
            BrowserSchedulerError::Protocol("browser scheduler result was not a string".to_string())
        })
}

fn browser_evaluate_scheduler_step(
    page: &Arc<BrowserPage>,
    expression: &str,
    timeout_ms: u64,
) -> Result<BrowserStepEvaluation, BrowserSchedulerError> {
    let timeout_ms = timeout_ms.max(1);
    let (completion, deadline) = std::sync::mpsc::sync_channel(1);
    let watchdog_page = Arc::clone(page);
    let watchdog = std::thread::Builder::new()
        .name("wake-test-browser-step-deadline".to_string())
        .spawn(
            move || match deadline.recv_timeout(std::time::Duration::from_millis(timeout_ms)) {
                Ok(()) | Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => Ok(false),
                Err(std::sync::mpsc::RecvTimeoutError::Timeout) => watchdog_page
                    .terminate_execution_with_transport_timeout(BROWSER_STEP_TRANSPORT_GRACE_MS)
                    .map(|()| true),
            },
        )
        .map_err(|error| {
            BrowserSchedulerError::Watchdog(format!(
                "could not start the browser step deadline watchdog: {error}"
            ))
        })?;
    let evaluated = page.evaluate_with_transport_timeout(
        expression,
        timeout_ms.saturating_add(BROWSER_STEP_TRANSPORT_GRACE_MS),
    );
    let _ = completion.send(());
    let deadline_exceeded = watchdog
        .join()
        .map_err(|_| {
            BrowserSchedulerError::Watchdog("browser step deadline watchdog panicked".to_string())
        })?
        .map_err(BrowserSchedulerError::Browser)?;
    if deadline_exceeded {
        return Ok(BrowserStepEvaluation::DeadlineExceeded);
    }
    let value = evaluated.map_err(BrowserSchedulerError::Browser)?;
    let json = value.as_str().map(str::to_string).ok_or_else(|| {
        BrowserSchedulerError::Protocol(
            "browser scheduler step acknowledgement was not a string".to_string(),
        )
    })?;
    Ok(BrowserStepEvaluation::Completed(json))
}

fn next_browser_scheduler_cursor(
    page: &BrowserPage,
    timeout_ms: u64,
) -> Result<RuntimeSchedulerCursor, BrowserSchedulerError> {
    let json = browser_evaluate_string(page, "globalThis.__wakeSchedulerNext()", timeout_ms)?;
    parse_scheduler_cursor(&json).map_err(BrowserSchedulerError::Protocol)
}

fn browser_timeout_failure(step: &RuntimeSchedulerStep) -> RuntimeFailure {
    let label = if step.kind == "test" {
        "Test callback".to_string()
    } else {
        format!("{} phase", step.kind)
    };
    RuntimeFailure {
        message: format!("{label} exceeded {} ms", step.timeout_ms),
        code: Some("WAKE_TEST_TIMEOUT".to_string()),
        stack: step.registration_stack.clone(),
        diff: None,
    }
}

fn browser_timeout_result(
    plan: &RuntimeSchedulerPlan,
    cursor: &RuntimeSchedulerCursor,
    step: &RuntimeSchedulerStep,
) -> Result<RuntimeSuiteResult, String> {
    let mut result = cursor
        .partial_result
        .clone()
        .ok_or_else(|| "browser timeout cursor omitted its partial result".to_string())?;
    let failure = browser_timeout_failure(step);
    if let Some(case_index) = step.case_index {
        let planned = plan
            .cases
            .get(case_index)
            .ok_or_else(|| format!("browser timeout referenced unknown case index {case_index}"))?;
        if result.cases.len() <= case_index {
            result.cases.push(RuntimeCaseResult {
                name: planned.name.clone(),
                full_name: planned.full_name.clone(),
                status: TestStatus::Failed,
                duration_ms: step.timeout_ms,
                failures: vec![failure.clone()],
                assertions: 0,
                attempts: 1,
                registration_stack: planned.registration_stack.clone(),
            });
        } else {
            let case = &mut result.cases[case_index];
            case.status = TestStatus::Failed;
            case.duration_ms = case.duration_ms.saturating_add(step.timeout_ms);
            case.failures.push(failure.clone());
        }
    } else {
        result.failures.push(failure);
    }
    for planned in plan.cases.iter().skip(result.cases.len()) {
        result.cases.push(RuntimeCaseResult {
            name: planned.name.clone(),
            full_name: planned.full_name.clone(),
            status: if planned.status == "todo" {
                TestStatus::Todo
            } else {
                TestStatus::Skipped
            },
            duration_ms: 0,
            failures: Vec::new(),
            assertions: 0,
            attempts: 0,
            registration_stack: planned.registration_stack.clone(),
        });
    }
    result.status = TestSuiteStatus::Failed;
    Ok(result)
}

fn execute_browser_graph(
    browser: &BrowserDriver,
    compiled: &CompiledCommonJsGraphScript,
    coverage_enabled: bool,
    timeout_ms: u64,
    path: &Path,
    screenshot_policy: BrowserScreenshotPolicy,
    cancellation: &TestCancellationToken,
) -> Result<BrowserGraphExecution, TestError> {
    if cancellation.is_cancelled() {
        return Ok((
            Err("Wake browser test was cancelled".to_string()),
            None,
            BrowserOperationOutput::default(),
        ));
    }
    let context = browser
        .create_context()
        .map_err(|error| TestError::new("WAKE_TEST_BROWSER", error.to_string()).at(path))?;
    let mut page_token = [0_u8; 24];
    getrandom::fill(&mut page_token).map_err(|error| {
        TestError::new(
            "WAKE_TEST_BROWSER",
            format!("could not authenticate browser resource origin: {error}"),
        )
        .at(path)
    })?;
    let entry_path = format!(
        "wake-test-{}.html",
        base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(page_token)
    );
    let page_origin = ResourceOrigin::start(BTreeMap::from([(
        entry_path.clone(),
        b"<!doctype html><meta charset=\"utf-8\"><title>Wake Test</title>".to_vec(),
    )]))
    .map_err(|error| TestError::new("WAKE_TEST_BROWSER", error.to_string()).at(path))?;
    let page = Arc::new(
        context
            .new_page(&page_origin.url(&entry_path))
            .map_err(|error| TestError::new("WAKE_TEST_BROWSER", error.to_string()).at(path))?,
    );
    page.wait_until_loaded(
        &page_origin.url(&entry_path),
        Duration::from_millis(timeout_ms.max(1)),
    )
    .map_err(|error| TestError::new("WAKE_TEST_BROWSER", error.to_string()).at(path))?;
    let _cancellation_guard =
        BrowserExecutionCancellationGuard::arm(Arc::clone(&page), cancellation);
    let network_interception = BrowserNetworkInterception::start(Arc::clone(&page), timeout_ms)
        .map_err(|error| TestError::new("WAKE_TEST_NETWORK", error).at(path))?;
    let operation_dispatcher =
        BrowserOperationDispatcher::start(Arc::clone(&page), timeout_ms, screenshot_policy)
            .map_err(|error| TestError::new("WAKE_TEST_BROWSER", error).at(path))?;
    if coverage_enabled {
        page.start_precise_coverage()
            .map_err(|error| TestError::new("WAKE_TEST_COVERAGE", error.to_string()).at(path))?;
    }
    let mut browser_context_fatal = false;
    let graph_result = (|| -> Result<String, BrowserGraphError> {
        page.evaluate_with_timeout(compiled.script(), Some(timeout_ms.max(1)))
            .map_err(|error| BrowserGraphError::Runtime(error.to_string()))?;
        let plan_json = browser_evaluate_string(
            &page,
            "(async () => { if (globalThis.__wakeEntryModulePromise) await globalThis.__wakeEntryModulePromise; if (globalThis.__wakeSchedulerPreparationPromise) await globalThis.__wakeSchedulerPreparationPromise; return globalThis.__wakeSerializedSchedulerPlan })()",
            timeout_ms,
        )?;
        let plan = parse_scheduler_plan(&plan_json).map_err(BrowserSchedulerError::Protocol)?;
        let mut cursor = next_browser_scheduler_cursor(&page, timeout_ms)?;
        loop {
            if cursor.status == "complete" {
                return serde_json::to_string(
                    cursor
                        .result
                        .as_ref()
                        .expect("validated complete scheduler cursor has a result"),
                )
                .map_err(|error| {
                    BrowserSchedulerError::Protocol(format!(
                        "Wake scheduler result could not be encoded: {error}"
                    ))
                    .into()
                });
            }
            let step = cursor
                .step
                .as_ref()
                .expect("validated step scheduler cursor has a step")
                .clone();
            if cancellation.is_cancelled() {
                return Err(BrowserGraphError::Cancelled);
            }
            let step_id = serde_json::to_string(&step.id)
                .expect("scheduler step identifier has an infallible JSON representation");
            let expression = format!("globalThis.__wakeSchedulerRunStep({step_id})");
            let step_evaluation =
                match browser_evaluate_scheduler_step(&page, &expression, step.timeout_ms) {
                    Ok(evaluation) => evaluation,
                    Err(_) if cancellation.is_cancelled() => {
                        return Err(BrowserGraphError::Cancelled);
                    }
                    Err(error) => return Err(error.into()),
                };
            match step_evaluation {
                BrowserStepEvaluation::Completed(json) => {
                    if parse_scheduler_ack(&json, &step.id)
                        .map_err(BrowserSchedulerError::Protocol)?
                    {
                        browser_context_fatal = true;
                        page.terminate_execution_with_transport_timeout(
                            BROWSER_STEP_TRANSPORT_GRACE_MS,
                        )
                        .map_err(BrowserSchedulerError::Browser)?;
                        let partial = browser_timeout_result(&plan, &cursor, &step)
                            .map_err(BrowserSchedulerError::Protocol)?;
                        return serde_json::to_string(&partial).map_err(|encoding| {
                            BrowserSchedulerError::Protocol(format!(
                                "Wake scheduler could not encode a browser timeout result: {encoding}"
                            ))
                            .into()
                        });
                    }
                }
                BrowserStepEvaluation::DeadlineExceeded if cancellation.is_cancelled() => {
                    return Err(BrowserGraphError::Cancelled);
                }
                BrowserStepEvaluation::DeadlineExceeded => {
                    browser_context_fatal = true;
                    let partial = browser_timeout_result(&plan, &cursor, &step)
                        .map_err(BrowserSchedulerError::Protocol)?;
                    return serde_json::to_string(&partial).map_err(|encoding| {
                        BrowserSchedulerError::Protocol(format!(
                            "Wake scheduler could not encode a browser timeout result: {encoding}"
                        ))
                        .into()
                    });
                }
            }
            cursor = next_browser_scheduler_cursor(&page, timeout_ms)?;
        }
    })();
    let (result, infrastructure_error) = match graph_result {
        Ok(result) => (Ok(result), None),
        Err(BrowserGraphError::Cancelled) => {
            browser_context_fatal = true;
            (Err("Wake browser test was cancelled".to_string()), None)
        }
        Err(BrowserGraphError::Infrastructure(error)) => {
            browser_context_fatal = true;
            (Err(error.to_string()), Some(error))
        }
        Err(BrowserGraphError::Runtime(error)) => {
            browser_context_fatal = true;
            (Err(error), None)
        }
    };
    let reconcile_screenshots =
        result.is_ok() && !browser_context_fatal && !cancellation.is_cancelled();
    let operation_output = operation_dispatcher
        .finish(reconcile_screenshots)
        .map_err(|error| {
            let (code, message) = error
                .strip_prefix("WAKE_TEST_SNAPSHOT: ")
                .map_or(("WAKE_TEST_BROWSER", error.as_str()), |message| {
                    ("WAKE_TEST_SNAPSHOT", message)
                });
            TestError::new(code, message).at(path)
        })?;
    network_interception
        .finish()
        .map_err(|error| TestError::new("WAKE_TEST_NETWORK", error).at(path))?;
    let coverage =
        if coverage_enabled && !browser_context_fatal && !cancellation.is_cancelled() {
            Some(page.take_precise_coverage().map_err(|error| {
                TestError::new("WAKE_TEST_COVERAGE", error.to_string()).at(path)
            })?)
        } else {
            None
        };
    if let Some(error) = infrastructure_error {
        return Err(browser_infrastructure_error(error, path));
    }
    Ok((result, coverage, operation_output))
}

fn suite_wrapper_source(root: &Path, suite_path: &Path, config: &wake_config::Test) -> String {
    let mut output = String::new();
    if config.environment != wake_config::TestEnvironment::Browser {
        output.push_str("import '@wake-internal/happy-dom';\n");
    }
    for setup in &config.setup {
        let setup = setup.replace("<rootDir>", &root.to_string_lossy());
        let setup = PathBuf::from(setup);
        let setup = if setup.is_absolute() {
            setup
        } else {
            root.join(setup)
        };
        let specifier = normalize_path(&setup);
        output.push_str("import ");
        output.push_str(&serde_json::to_string(&specifier).expect("setup path is a string"));
        output.push_str(";\n");
    }
    output.push_str("import ");
    output.push_str(
        &serde_json::to_string(&normalize_path(suite_path)).expect("suite path is a string"),
    );
    output.push_str(";\n");
    output
}

fn compile_optional_pattern(pattern: Option<&str>) -> Result<Option<Regex>, TestError> {
    pattern
        .map(|pattern| {
            Regex::new(pattern).map_err(|error| {
                TestError::new(
                    "WAKE_TEST_CONFIG",
                    format!("invalid test name pattern {pattern:?}: {error}"),
                )
            })
        })
        .transpose()
}

fn parse_shard(shard: &str) -> Result<(usize, usize), TestError> {
    let Some((index, count)) = shard.split_once('/') else {
        return Err(TestError::new(
            "WAKE_TEST_CONFIG",
            "shard must use the form <index>/<count>",
        ));
    };
    let index = index.parse::<usize>().map_err(|_| {
        TestError::new("WAKE_TEST_CONFIG", "shard index must be a positive integer")
    })?;
    let count = count.parse::<usize>().map_err(|_| {
        TestError::new("WAKE_TEST_CONFIG", "shard count must be a positive integer")
    })?;
    if index == 0 || count == 0 || index > count {
        return Err(TestError::new(
            "WAKE_TEST_CONFIG",
            "shard index must be between 1 and shard count",
        ));
    }
    Ok((index, count))
}

fn seeded_path_key(path: &Path, seed: &str) -> u64 {
    let mut hash = 0xcbf2_9ce4_8422_2325_u64;
    for byte in seed.bytes() {
        hash ^= u64::from(byte);
        hash = hash.wrapping_mul(0x100_0000_01b3);
    }
    for byte in normalize_path(path).bytes() {
        hash ^= u64::from(byte);
        hash = hash.wrapping_mul(0x100_0000_01b3);
    }
    hash
}

fn discover_tests(
    root: &Path,
    config: &wake_config::Test,
    patterns: &[String],
    selected_projects: &[String],
    environment_override: Option<&str>,
) -> Result<Vec<DiscoveredTest>, TestError> {
    let patterns = patterns
        .iter()
        .map(|pattern| {
            Regex::new(pattern).map_err(|error| {
                TestError::new(
                    "WAKE_TEST_CONFIG",
                    format!("invalid test path pattern {pattern:?}: {error}"),
                )
            })
        })
        .collect::<Result<Vec<_>, _>>()?;
    let mut discovered = Vec::new();
    let projects = if config.projects.is_empty() {
        vec![(None, root.to_path_buf(), config.clone())]
    } else {
        let projects = config
            .projects
            .iter()
            .filter(|project| {
                selected_projects.is_empty() || selected_projects.contains(&project.name)
            })
            .map(|project| project_config(root, config, project))
            .collect::<Vec<_>>();
        for requested in selected_projects {
            if !config
                .projects
                .iter()
                .any(|project| &project.name == requested)
            {
                return Err(TestError::new(
                    "WAKE_TEST_CONFIG",
                    format!("unknown test project {requested:?}"),
                ));
            }
        }
        projects
    };
    for (project_name, project_root, project_config) in projects {
        let file_matcher = TestFileMatcher::compile(&project_root, &project_config)?;
        let mut paths = Vec::new();
        collect_test_files(
            &project_root,
            &project_root,
            &patterns,
            &file_matcher,
            &mut paths,
        )?;
        paths.sort();
        paths.dedup();
        for path in paths {
            let environment = match environment_override {
                Some("dom") => wake_config::TestEnvironment::Dom,
                Some("browser") => wake_config::TestEnvironment::Browser,
                Some("auto") | None => match project_config.environment {
                    wake_config::TestEnvironment::Auto => {
                        file_matcher.environment(&path, &project_root)
                    }
                    environment => environment,
                },
                Some(_) => unreachable!("environment override is validated before discovery"),
            };
            let mut test_config = project_config.clone();
            test_config.environment = environment;
            discovered.push(DiscoveredTest {
                path,
                project_root: project_root.clone(),
                config: test_config,
                project: project_name.clone(),
                environment,
            });
        }
    }
    discovered.sort_by(|left, right| left.path.cmp(&right.path));
    Ok(discovered)
}

#[derive(Clone)]
struct DiscoveredTest {
    path: PathBuf,
    project_root: PathBuf,
    config: wake_config::Test,
    project: Option<String>,
    environment: wake_config::TestEnvironment,
}

impl DiscoveredTest {
    fn identity(&self, root: &Path) -> SuiteIdentity {
        SuiteIdentity::new(root, &self.path, self.project.as_deref())
    }
}

#[derive(Clone)]
struct PreparedTest {
    discovered: DiscoveredTest,
    entry_path: PathBuf,
    graph: Result<Arc<CompiledCommonJsModuleGraph>, PreparedGraphError>,
}

#[derive(Debug, Clone)]
struct PreparedGraphError {
    code: &'static str,
    message: String,
    path: PathBuf,
    recovery_watch_paths: Vec<PathBuf>,
}

impl PreparedTest {
    fn graph(&self) -> Result<&CompiledCommonJsModuleGraph, TestError> {
        self.graph
            .as_deref()
            .map_err(|error| TestError::new(error.code, error.message.clone()).at(&error.path))
    }
}

#[cfg(test)]
fn prepare_test(root: &Path, discovered: DiscoveredTest) -> PreparedTest {
    prepare_test_interruptible(root, discovered, &TestCancellationToken::default())
}

fn prepare_test_interruptible(
    root: &Path,
    discovered: DiscoveredTest,
    cancellation: &TestCancellationToken,
) -> PreparedTest {
    let path = discovered.path.clone();
    let identity_label =
        suite_identity_label(&normalize_path(&path), discovered.project.as_deref());
    let entry_path = path.parent().unwrap_or(root).join(format!(
        ".wake-test-entry-{}.ts",
        stable_id("suite", &identity_label)
    ));
    let source = suite_wrapper_source(&discovered.project_root, &path, &discovered.config);
    let graph = match compile_commonjs_module_graph_interruptible(&entry_path, &source, &|| {
        cancellation.is_cancelled()
    }) {
        Ok(Some(graph)) => Ok(Arc::new(graph)),
        Ok(None) => Err(PreparedGraphError {
            code: "WAKE_TEST_CANCELLED",
            message: "Wake test was cancelled while compiling its module graph".to_string(),
            path: path.clone(),
            recovery_watch_paths: Vec::new(),
        }),
        Err(error) => {
            let recovery_watch_paths = error.recovery_watch_paths().to_vec();
            Err(PreparedGraphError {
                code: "WAKE_TEST_RUNTIME",
                message: error.to_string(),
                path: path.clone(),
                recovery_watch_paths,
            })
        }
    };
    PreparedTest {
        discovered,
        entry_path,
        graph,
    }
}

struct TestFileMatcher {
    patterns: Vec<Regex>,
    browser_patterns: Vec<Regex>,
    exclude_patterns: Vec<Regex>,
}

impl TestFileMatcher {
    fn compile(root: &Path, config: &wake_config::Test) -> Result<Self, TestError> {
        let compile = |values: &[String]| {
            values
                .iter()
                .map(|pattern| {
                    wake_glob_regex(&pattern.replace("<rootDir>", &normalize_path(root)))
                })
                .collect::<Result<Vec<_>, _>>()?
                .into_iter()
                .map(|pattern| {
                    Regex::new(&pattern).map_err(|error| {
                        TestError::new(
                            "WAKE_TEST_CONFIG",
                            format!("invalid test discovery pattern {pattern:?}: {error}"),
                        )
                    })
                })
                .collect::<Result<Vec<_>, _>>()
        };
        Ok(Self {
            patterns: compile(&config.include)?,
            browser_patterns: compile(&config.browser_include)?,
            exclude_patterns: compile(&config.exclude)?,
        })
    }

    fn is_match(&self, path: &Path, root: &Path) -> bool {
        let relative = path.strip_prefix(root).unwrap_or(path);
        let normalized = normalize_path(relative);
        let absolute = normalize_path(path);
        self.patterns
            .iter()
            .any(|pattern| pattern.is_match(&normalized) || pattern.is_match(&absolute))
    }

    fn environment(&self, path: &Path, root: &Path) -> wake_config::TestEnvironment {
        let relative = normalize_path(path.strip_prefix(root).unwrap_or(path));
        let absolute = normalize_path(path);
        if self
            .browser_patterns
            .iter()
            .any(|pattern| pattern.is_match(&relative) || pattern.is_match(&absolute))
        {
            wake_config::TestEnvironment::Browser
        } else {
            wake_config::TestEnvironment::Dom
        }
    }

    fn is_excluded(&self, path: &Path, root: &Path) -> bool {
        let relative = normalize_path(path.strip_prefix(root).unwrap_or(path));
        let absolute = normalize_path(path);
        let relative_directory = format!("{relative}/");
        let absolute_directory = format!("{absolute}/");
        self.exclude_patterns.iter().any(|pattern| {
            pattern.is_match(&relative)
                || pattern.is_match(&absolute)
                || pattern.is_match(&relative_directory)
                || pattern.is_match(&absolute_directory)
        })
    }
}

fn wake_glob_regex(pattern: &str) -> Result<String, TestError> {
    fn translate(
        pattern: &str,
        chars: &[char],
        index: &mut usize,
        nested: bool,
    ) -> Result<String, TestError> {
        let mut output = String::new();
        while *index < chars.len() {
            let character = chars[*index];
            if nested && character == ')' {
                *index += 1;
                return Ok(output);
            }
            if matches!(character, '?' | '+' | '*' | '@' | '!')
                && chars.get(*index + 1) == Some(&'(')
            {
                *index += 2;
                let inner = translate(pattern, chars, index, true)?;
                let suffix = match character {
                    '?' => "?",
                    '+' => "+",
                    '*' => "*",
                    '@' => "",
                    '!' => "",
                    _ => unreachable!(),
                };
                output.push_str("(?:");
                output.push_str(&inner);
                output.push(')');
                output.push_str(suffix);
                continue;
            }
            match character {
                '*' if chars.get(*index + 1) == Some(&'*') => {
                    *index += 2;
                    if chars.get(*index) == Some(&'/') {
                        *index += 1;
                        output.push_str("(?:.*/)?");
                    } else {
                        output.push_str(".*");
                    }
                    continue;
                }
                '*' => output.push_str("[^/]*"),
                '?' => output.push_str("[^/]"),
                '[' => {
                    let start = *index;
                    *index += 1;
                    while *index < chars.len() && chars[*index] != ']' {
                        *index += 1;
                    }
                    if *index == chars.len() {
                        return Err(TestError::new(
                            "WAKE_TEST_CONFIG",
                            format!("unclosed character class in test include pattern {pattern:?}"),
                        ));
                    }
                    output.extend(chars[start..=*index].iter());
                }
                '{' => output.push_str("(?:"),
                '}' => output.push(')'),
                ',' => output.push('|'),
                '(' => output.push_str("(?:"),
                ')' => output.push(')'),
                '|' | '/' => output.push(character),
                '\\' => output.push('/'),
                _ => {
                    if ".^$+{}[]".contains(character) {
                        output.push('\\');
                    }
                    output.push(character);
                }
            }
            *index += 1;
        }
        if nested {
            return Err(TestError::new(
                "WAKE_TEST_CONFIG",
                format!("unclosed extglob in test include pattern {pattern:?}"),
            ));
        }
        Ok(output)
    }

    let characters = pattern.replace('\\', "/").chars().collect::<Vec<_>>();
    let mut index = 0;
    translate(pattern, &characters, &mut index, false).map(|expression| format!("^{expression}$"))
}

fn project_config(
    root: &Path,
    parent: &wake_config::Test,
    project: &wake_config::TestProject,
) -> (Option<String>, PathBuf, wake_config::Test) {
    let configured_root = project.root.replace("<rootDir>", &root.to_string_lossy());
    let configured_root = PathBuf::from(configured_root);
    let project_root = if configured_root.is_absolute() {
        configured_root
    } else {
        root.join(configured_root)
    };
    let mut config = parent.clone();
    config.projects.clear();
    config.environment = project.environment.unwrap_or(parent.environment);
    if let Some(value) = &project.include {
        config.include = value.clone();
    }
    if let Some(value) = &project.browser_include {
        config.browser_include = value.clone();
    }
    if let Some(value) = &project.exclude {
        config.exclude = value.clone();
    }
    if let Some(value) = &project.setup {
        config.setup = value.clone();
    }
    if let Some(value) = project.timeout_ms {
        config.timeout_ms = value;
    }
    if let Some(value) = project.retries {
        config.retries = value;
    }
    if let Some(value) = &project.coverage {
        config.coverage = value.clone();
    }
    (Some(project.name.clone()), project_root, config)
}

fn configured_test_watch_roots(
    root: &Path,
    config: &wake_config::Test,
    selected_projects: &[String],
) -> Result<BTreeSet<PathBuf>, TestError> {
    if config.projects.is_empty() {
        return Ok(BTreeSet::from([normalize_watch_input(root, root)]));
    }
    for requested in selected_projects {
        if !config
            .projects
            .iter()
            .any(|project| &project.name == requested)
        {
            return Err(TestError::new(
                "WAKE_TEST_CONFIG",
                format!("unknown test project {requested:?}"),
            ));
        }
    }
    Ok(config
        .projects
        .iter()
        .filter(|project| selected_projects.is_empty() || selected_projects.contains(&project.name))
        .map(|project| project_config(root, config, project).1)
        .map(|path| normalize_watch_input(root, &path))
        .collect())
}

fn refresh_compiled_watch_paths(
    root: &Path,
    prepared: &[PreparedTest],
    watch_paths: &mut BTreeMap<PathBuf, WatchPathMetadata>,
) {
    for suite in prepared {
        let path = &suite.discovered.path;
        merge_watch_path(
            watch_paths,
            normalize_watch_input(root, path),
            false,
            TestWatchPathRoles::COMPILER_INPUT,
        );
        merge_watch_path(
            watch_paths,
            normalize_watch_input(
                root,
                &snapshot_path(
                    path,
                    &suite.discovered.config.snapshot.directory,
                    suite.discovered.project.as_deref(),
                ),
            ),
            false,
            TestWatchPathRoles::BASELINE_INPUT,
        );
        merge_watch_path(
            watch_paths,
            normalize_watch_input(
                root,
                &path
                    .parent()
                    .unwrap_or(root)
                    .join(&suite.discovered.config.snapshot.screenshot_directory),
            ),
            true,
            TestWatchPathRoles::BASELINE_INPUT,
        );
        match &suite.graph {
            Ok(graph) => {
                let manifest = graph.module_graph();
                for path in manifest
                    .modules
                    .iter()
                    .flat_map(|module| module.watch_paths.iter())
                    .chain(manifest.resolver_inputs.iter())
                {
                    merge_watch_path(
                        watch_paths,
                        normalize_watch_input(root, path),
                        false,
                        TestWatchPathRoles::COMPILER_INPUT,
                    );
                }
            }
            Err(error) => {
                for path in &error.recovery_watch_paths {
                    merge_watch_path(
                        watch_paths,
                        normalize_watch_input(root, path),
                        false,
                        TestWatchPathRoles::COMPILER_INPUT,
                    );
                }
            }
        }
    }
}

fn merge_watch_path(
    watch_paths: &mut BTreeMap<PathBuf, WatchPathMetadata>,
    path: PathBuf,
    recursive: bool,
    roles: TestWatchPathRoles,
) {
    watch_paths
        .entry(path)
        .and_modify(|metadata| {
            metadata.recursive |= recursive;
            metadata.roles = metadata.roles.union(roles);
        })
        .or_insert(WatchPathMetadata { recursive, roles });
}

fn normalize_watch_input(root: &Path, path: &Path) -> PathBuf {
    let path = if path.is_absolute() {
        path.to_path_buf()
    } else {
        root.join(path)
    };
    path.canonicalize().unwrap_or(path)
}

fn collect_test_files(
    directory: &Path,
    root: &Path,
    patterns: &[Regex],
    file_matcher: &TestFileMatcher,
    paths: &mut Vec<PathBuf>,
) -> Result<(), TestError> {
    let entries = match fs::read_dir(directory) {
        Ok(entries) => entries,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(error) => {
            return Err(TestError::new(
                "WAKE_TEST_DISCOVERY",
                format!("could not scan tests: {error}"),
            )
            .at(directory));
        }
    };
    for entry in entries {
        let entry = entry.map_err(|error| {
            TestError::new(
                "WAKE_TEST_DISCOVERY",
                format!("could not read test directory entry: {error}"),
            )
            .at(directory)
        })?;
        let path = entry.path();
        let relative = path.strip_prefix(root).unwrap_or(&path);
        if file_matcher.is_excluded(&path, root) {
            continue;
        }
        let file_type = entry.file_type().map_err(|error| {
            TestError::new(
                "WAKE_TEST_DISCOVERY",
                format!("could not inspect test path: {error}"),
            )
            .at(&path)
        })?;
        if file_type.is_dir() {
            if matches!(
                entry.file_name().to_str(),
                Some("node_modules" | ".git" | ".wake" | "target")
            ) {
                continue;
            }
            collect_test_files(&path, root, patterns, file_matcher, paths)?;
        } else if file_type.is_file()
            && is_supported_test_module(&path)
            && if patterns.is_empty() {
                file_matcher.is_match(&path, root)
            } else {
                patterns
                    .iter()
                    .any(|pattern| pattern.is_match(&normalize_path(relative)))
            }
        {
            paths.push(path);
        }
    }
    Ok(())
}

fn is_supported_test_module(path: &Path) -> bool {
    path.extension()
        .and_then(|extension| extension.to_str())
        .map(|extension| {
            matches!(
                extension.to_ascii_lowercase().as_str(),
                "js" | "mjs" | "cjs" | "jsx" | "ts" | "mts" | "cts" | "tsx"
            )
        })
        .unwrap_or(false)
}

fn failure(message: String) -> TestFailure {
    let code = message
        .split(|character: char| character == ':' || character.is_whitespace())
        .find(|value| value.starts_with("WAKE_TEST_"))
        .map(str::to_string);
    TestFailure {
        stack: Some(message.clone()),
        message,
        code,
        location: None,
        diff: None,
    }
}

fn structured_failure(
    failure: RuntimeFailure,
    source_mapper: &GraphSourceMapper<'_>,
) -> TestFailure {
    let location = failure.stack.as_deref().and_then(|stack| {
        // Assertion failures are the sole diagnostics whose blame target is the received value
        // rather than the exact callee token. All other failures keep ordinary active-map lookup.
        if failure.code.as_deref() == Some("WAKE_TEST_ASSERTION") {
            source_mapper.map_stack_before_current_anchor(stack)
        } else {
            source_mapper.map_stack(stack)
        }
    });
    TestFailure {
        message: failure.message,
        code: failure.code,
        stack: failure.stack,
        location,
        diff: failure.diff,
    }
}

fn environment_info(
    kind: TestEnvironmentKind,
    browser: Option<&BrowserDriver>,
) -> TestEnvironmentInfo {
    TestEnvironmentInfo {
        kind,
        v8: JsRuntime::engine_version().to_string(),
        browser: browser.map(|driver| BrowserEnvironmentInfo {
            name: match driver.installation.kind {
                BrowserKind::Chrome => "chrome",
                BrowserKind::Edge => "edge",
                BrowserKind::Chromium => "chromium",
                BrowserKind::Unknown => "unknown",
            }
            .to_string(),
            version: driver.installation.version.clone(),
            headless: driver.is_headless(),
        }),
    }
}

fn stable_id(kind: &str, value: &str) -> String {
    let mut hash = 0xcbf2_9ce4_8422_2325_u64;
    for byte in value.bytes() {
        hash ^= u64::from(byte);
        hash = hash.wrapping_mul(0x100_0000_01b3);
    }
    format!("{kind}-{hash:016x}")
}

fn suite_identity_label(path: &str, project: Option<&str>) -> String {
    match project {
        Some(project) => format!("project:{project}:{path}"),
        None => format!("root:{path}"),
    }
}

fn merge_snapshot_summary(target: &mut SnapshotSummary, source: &SnapshotSummary) {
    target.added += source.added;
    target.matched += source.matched;
    target.unmatched += source.unmatched;
    target.updated += source.updated;
    target.obsolete += source.obsolete;
    target.files_removed += source.files_removed;
}

fn random_seed() -> u64 {
    let timestamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos() as u64;
    timestamp ^ u64::from(std::process::id())
}

fn duration_ms(started: Instant) -> u64 {
    u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX)
}

fn normalize_path(path: &Path) -> String {
    path.to_string_lossy().replace('\\', "/")
}

#[cfg(test)]
mod tests;
