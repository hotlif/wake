//! wake_dev_server — Dev Server + Live Reload（DESIGN §7 / PLAN Phase 5）。
//!
//! `wake dev <root>`：以 actix-web 起 HTTP 服务，从**内存**服务增量打包产物；notify 监听源码变更
//! （25–75ms 自适应静默窗口）→ retained `BuildSession` 增量重建 → 经 WebSocket 广播事件 → 浏览器 client runtime
//! 触发整页刷新 / 显示错误 overlay / 断连自动重连。SPA fallback：未知路径回退到 HTML。
//! 一批通知按路径同时保留声明和物理身份，路由时在各挂载与监听项之间共享解析结果。
//! 解析结果不跨批次复用。结构变化仍须重新检查目录、软链接和监听覆盖。
//!
//! 普通应用默认使用整页 Live Reload。可选入口 CSS 热替换与显式自接受的模块热替换独立启用。
//! Federation 的版本化 types-only / isolated-remount /
//! full-reload 更新是独立协议，不能作为普通应用 HMR 能力的证据。
//!
//! 线程模型：**监听线程独占 generation-owned retained `BuildSession`**（由 typed
//! options 创建并在该线程失效 + 重建），
//! 发布不可变产物与源码映射所需的快照，无需 session 满足 `Send`。普通挂载的入口与异步块通过
//! `SourceMap` 响应头绑定发布代次。延后的请求只可读到该代映射，过期后返回 410。

mod federation;
mod proxy;
mod static_files;
mod watch_backend;

use watch_backend::WatchBackend;

use proxy::{CompiledProxy, forward, forward_websocket};
use static_files::{
    escape_html, looks_like_file, mime_for, read_public_file, safe_request_relative,
};

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::io::IsTerminal as _;
use std::path::{Path, PathBuf};
use std::sync::{
    Arc, Mutex, RwLock,
    atomic::{AtomicBool, AtomicU64, Ordering},
    mpsc,
};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use actix_web::{App, HttpRequest, HttpResponse, HttpServer, web};
use futures_util::StreamExt as _;
use notify::{RecursiveMode, Watcher};
use serde::Serialize;
use tokio::sync::{broadcast, watch};

pub use federation::{
    FEDERATION_BUILD_ID_PLACEHOLDER, FederationBuildOptions, FederationExposeBuild,
    FederationSharedBuild, FederationTypeEmitter, FederationTypeGeneration, FederationTypeOutput,
};
use wake_bundler::{
    BuildGeneration, BuildOptions as BundlerBuildOptions, BuildRequest, BuildSession,
    FederationBuildPlan, FederationEntryExport, JsxOptions, ResolveOptions,
};
use wake_common::{Diagnostic, FileSystem, OsFileSystem};
pub use wake_federation_contract::{
    DevLeaseMessage, DevLeaseReloadReason, DevUpdate, DevUpdateAction,
    FEDERATION_DEV_LEASE_SCHEMA_VERSION, FEDERATION_DEV_MAX_BUILD_LEASES,
};
use wake_transform_ecma_env::TargetEnv;

// —— 终端着色（tty + 非 NO_COLOR 时启用）——
const RESET: &str = "\x1b[0m";
const WATCH_SETTLE_QUIET: Duration = Duration::from_millis(75);
// A write may generate both data and metadata notifications. Once a batch
// becomes ambiguous keep the full quiet window, including for atomic saves.
fn watch_quiet(events: &[(PathBuf, bool)], rescan: bool) -> Duration {
    let millis = match events {
        [(path, false)] if !rescan && is_quick_source(path) => 25,
        [(a, false), (b, false)] if !rescan && a == b && is_quick_source(a) => 35,
        _ => return WATCH_SETTLE_QUIET,
    };
    Duration::from_millis(millis)
}

fn is_quick_source(path: &Path) -> bool {
    matches!(
        path.extension().and_then(|v| v.to_str()),
        Some("js" | "jsx" | "mjs" | "cjs" | "ts" | "tsx" | "mts" | "cts" | "css")
    )
}
const LIVE_RELOAD_ENDPOINT: &str = "/__wake_live_reload";
const FEDERATION_CONTROL_HEADER: &str = "Wake-Federation-Control";
const FEDERATION_ACTION_HEADER: &str = "Wake-Federation-Action";
const FEDERATION_REMOTE_HEADER: &str = "Wake-Federation-Remote";
const FEDERATION_CURRENT_BUILD_HEADER: &str = "Wake-Federation-Current-Build-Id";
const FEDERATION_GENERATION_HEADER: &str = "Wake-Federation-Generation";
const FEDERATION_EXPIRED_BUILD_HEADER: &str = "Wake-Federation-Expired-Build-Id";
const FEDERATION_REASON_HEADER: &str = "Wake-Federation-Reason";
const FEDERATION_CONTROL_EXPOSE_HEADERS: &str = "Wake-Federation-Control, Wake-Federation-Action, Wake-Federation-Remote, Wake-Federation-Current-Build-Id, Wake-Federation-Generation, Wake-Federation-Expired-Build-Id, Wake-Federation-Reason";
const FEDERATION_LEASE_FRAME_MAX_BYTES: usize = 16 * 1024;

#[derive(Clone, Copy)]
struct Sty {
    color: bool,
    quiet: bool,
}
impl Sty {
    fn detect(quiet: bool) -> Sty {
        Sty {
            color: std::io::stderr().is_terminal() && std::env::var_os("NO_COLOR").is_none(),
            quiet,
        }
    }
    fn p(&self, code: &str, s: &str) -> String {
        if self.color {
            format!("{code}{s}{RESET}")
        } else {
            s.to_string()
        }
    }
    fn brand(&self, s: &str) -> String {
        self.p("\x1b[1;38;5;213m", s)
    }
    fn ok(&self, s: &str) -> String {
        self.p("\x1b[1;38;5;114m", s)
    }
    fn err(&self, s: &str) -> String {
        self.p("\x1b[31m", s)
    }
    fn dim(&self, s: &str) -> String {
        self.p("\x1b[2m", s)
    }
    fn accent(&self, s: &str) -> String {
        self.p("\x1b[38;5;81m", s)
    }
    fn bold(&self, s: &str) -> String {
        self.p("\x1b[1m", s)
    }
    fn warn(&self, s: &str) -> String {
        self.p("\x1b[33m", s)
    }
}

fn human_dur(d: Duration) -> String {
    let ms = d.as_secs_f64() * 1000.0;
    if ms < 1000.0 {
        format!("{:.0} ms", ms.max(1.0))
    } else {
        format!("{:.2} s", ms / 1000.0)
    }
}

#[derive(Clone)]
struct BuildSummary {
    modules: usize,
    updated_modules: usize,
    cached_modules: usize,
    chunks: usize,
    assets: usize,
    duration: String,
    duration_ms: f64,
}

/// 当前产物状态（跨线程共享）。
#[derive(Clone, Default)]
struct BundleState {
    deferred: Option<Arc<wake_bundler::DeferredChunk>>,
    hot: Option<Arc<wake_bundler::HotSnapshot>>,
    hot_files: std::collections::BTreeMap<u32, String>,
    patch: Option<(String, String)>,
    /// Exactly one eagerly linked stylesheet, or one runtime-loaded sheet.
    entry_style: Option<String>,
    runtime_style: Option<String>,
    /// 最近一次成功构建的**入口** chunk（服务于 `/bundle.js`）。
    js: web::Bytes,
    /// 非入口 chunk：`文件名 → 源码`。代码分割后由运行时以
    /// `<script src=publicPath+file>` 拉取，dev 必须能按文件名提供。
    chunks: HashMap<String, web::Bytes>,
    /// 带外资源产物：`文件名 → 字节`（超阈值的图片/字体等）。
    assets: HashMap<String, web::Bytes>,
    maps: HashMap<String, MapBody>,
    /// 若最近一次构建失败，格式化后的诊断文本；否则 `None`。
    error: Option<String>,
}

type MapHistory = Option<(u64, HashMap<String, MapBody>)>;

enum MapError {
    InvalidGeneration,
    Expired,
    Missing,
}

#[derive(Clone)]
enum MapBody {
    Ready(web::Bytes),
    Lazy(wake_bundler::DeferredSourceMaps, u32),
}

struct MapBytes(Arc<String>);

impl AsRef<[u8]> for MapBytes {
    fn as_ref(&self) -> &[u8] {
        self.0.as_bytes()
    }
}

impl MapBody {
    #[cfg(test)]
    fn ready(&self) -> &web::Bytes {
        match self {
            Self::Ready(bytes) => bytes,
            Self::Lazy(..) => panic!("expected eager map"),
        }
    }

    async fn response(self) -> HttpResponse {
        let bytes = match self {
            Self::Ready(bytes) => bytes,
            Self::Lazy(maps, id) => {
                // Do not run the merger on the Actix worker. The map snapshot
                // was selected before releasing the publication read lock.
                let value = if maps.is_materialized(id) {
                    maps.get(id)
                } else {
                    web::block(move || maps.get(id)).await.ok().flatten()
                };
                let Some(value) = value else {
                    return HttpResponse::InternalServerError().finish();
                };
                web::Bytes::from_owner(MapBytes(value))
            }
        };
        HttpResponse::Ok()
            .content_type("application/json; charset=utf-8")
            .insert_header(("Cache-Control", "no-cache"))
            .body(bytes)
    }
}

impl BundleState {
    fn entry_source(&self) -> &[u8] {
        self.deferred
            .as_deref()
            .filter(|pending| pending.id() == 0)
            .map_or(self.js.as_ref(), |pending| pending.code().as_bytes())
    }

    fn chunk_source(&self, file: &str) -> Option<&[u8]> {
        let code = self.chunks.get(file)?;
        if let Some(pending) = &self.deferred
            && self
                .hot_files
                .get(&pending.id())
                .is_some_and(|name| name == file)
        {
            return Some(pending.code().as_bytes());
        }
        Some(code)
    }

    fn same_chunks(&self, next: &Self) -> bool {
        self.chunks.len() == next.chunks.len()
            && self.chunks.keys().all(|name| {
                next.chunks.contains_key(name) && self.chunk_source(name) == next.chunk_source(name)
            })
    }
}

/// One externally observable mount generation. Bundle bytes and Federation routes must move
/// together: the bootstrap in one snapshot binds the unscoped development bundle to that
/// snapshot's build ID, so publishing them through separate locks can expose a crossed generation.
#[derive(Default)]
struct PublishedMountGeneration {
    bundle: BundleState,
    html: String,
    federation: federation::FederationSnapshotState,
    map_generation: u64,
    maps_advertised: AtomicBool,
    previous_maps: MapHistory,
}

struct PublishedMountCandidate {
    bundle: BundleState,
    html: String,
    federation: Option<(federation::FederationSnapshot, Option<DevUpdate>)>,
}

impl PublishedMountGeneration {
    fn map_url(&self, base: &str, file: &str) -> Option<String> {
        self.bundle.maps.contains_key(file).then(|| {
            self.maps_advertised.store(true, Ordering::Relaxed);
            format!("{base}{file}?wake_map={}", self.map_generation)
        })
    }

    fn resolve_map(&self, file: &str, query: &str) -> Result<Option<MapBody>, MapError> {
        let requested = query
            .split('&')
            .find_map(|part| part.strip_prefix("wake_map="));
        let maps = match requested {
            None => &self.bundle.maps,
            Some(value) => {
                let Ok(id) = value.parse::<u64>() else {
                    return Err(MapError::InvalidGeneration);
                };
                if id == self.map_generation {
                    &self.bundle.maps
                } else if let Some((previous, maps)) = &self.previous_maps
                    && *previous == id
                {
                    maps
                } else {
                    return Err(MapError::Expired);
                }
            }
        };
        match maps.get(file) {
            Some(map) => Ok(Some(map.clone())),
            None if file == "bundle.js.map" || requested.is_some() => Err(MapError::Missing),
            None => Ok(None),
        }
    }

    // Retire the old buffers outside the publication lock. A map reader may
    // hold either snapshot independently of the script that advertised it.
    fn install(
        &mut self,
        candidate: PublishedMountCandidate,
    ) -> (Option<DevUpdate>, BundleState, MapHistory) {
        let PublishedMountCandidate {
            bundle,
            html,
            federation,
        } = candidate;
        let expired = self.previous_maps.take();
        self.previous_maps = self
            .maps_advertised
            .swap(false, Ordering::Relaxed)
            .then(|| (self.map_generation, std::mem::take(&mut self.bundle.maps)));
        self.map_generation = self
            .map_generation
            .checked_add(1)
            .expect("mount generation overflow");
        let retired = std::mem::replace(&mut self.bundle, bundle);
        self.html = html;
        let update = federation.and_then(|(snapshot, update)| {
            self.federation.install(snapshot);
            update
        });
        (update, retired, expired)
    }
}

/// HTTP 处理器共享数据。
struct AppState {
    mounts: Arc<Vec<Arc<MountedAppState>>>,
    /// Browser update broadcast. Ordinary frames are encoded from [`LiveReloadMessage`];
    /// Federation isolated-remount frames use their separately versioned contract.
    tx: broadcast::Sender<String>,
    /// 代理规则（已编译）；命中前缀的请求转发到后端 target。
    proxies: Arc<Vec<CompiledProxy>>,
    stop: Arc<StopSignal>,
}

struct MountedAppState {
    name: Option<String>,
    base_path: String,
    published: Arc<RwLock<PublishedMountGeneration>>,
    public_dir: PathBuf,
    /// Remote-local protocol transport. A noisy sibling remote cannot lag or refresh this mount's
    /// subscribers because each enabled container owns a distinct bounded channel.
    federation_tx: broadcast::Sender<String>,
    loading: Arc<MountLoadingState>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum MountLoadPhase {
    Pending,
    Queued(u64),
    Building(u64),
    Loaded,
    Failed(String),
    Stopped(String),
}

#[derive(Debug)]
struct MountLoadState {
    phase: MountLoadPhase,
    next_epoch: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct MountLoadTicket {
    index: usize,
    epoch: u64,
}

struct MountLoadingState {
    state: Mutex<MountLoadState>,
    changed: watch::Sender<()>,
    load_tx: mpsc::Sender<MountLoadTicket>,
    index: usize,
}

#[derive(Debug)]
enum MountIdlePhase {
    Pending,
    Loaded,
    Failed(String),
}

#[derive(Debug)]
enum MountAttemptCompletion {
    Retryable,
    Loaded,
    Failed(String),
    Stopped(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum MountReadiness {
    Ready,
    Failed(String),
    Wait,
    Enqueue(MountLoadTicket),
}

#[derive(Debug)]
struct StopSignal {
    requested: AtomicBool,
    changed: watch::Sender<bool>,
}

impl StopSignal {
    fn new() -> Self {
        let (changed, _) = watch::channel(false);
        Self {
            requested: AtomicBool::new(false),
            changed,
        }
    }

    fn request(&self) {
        if !self.requested.swap(true, Ordering::AcqRel) {
            self.changed.send_replace(true);
        }
    }

    fn is_requested(&self) -> bool {
        self.requested.load(Ordering::Acquire)
    }

    fn subscribe(&self) -> watch::Receiver<bool> {
        self.changed.subscribe()
    }
}

impl MountLoadingState {
    fn new(index: usize, phase: MountLoadPhase, load_tx: mpsc::Sender<MountLoadTicket>) -> Self {
        let (changed, _) = watch::channel(());
        Self {
            state: Mutex::new(MountLoadState {
                phase,
                next_epoch: 1,
            }),
            changed,
            load_tx,
            index,
        }
    }

    fn subscribe(&self) -> watch::Receiver<()> {
        self.changed.subscribe()
    }

    fn phase(&self) -> MountLoadPhase {
        self.state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .phase
            .clone()
    }

    fn notify_changed(&self) {
        self.changed.send_replace(());
    }

    fn poll_readiness(&self) -> MountReadiness {
        let mut state = self
            .state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        match &state.phase {
            MountLoadPhase::Loaded => MountReadiness::Ready,
            MountLoadPhase::Failed(error) | MountLoadPhase::Stopped(error) => {
                MountReadiness::Failed(error.clone())
            }
            MountLoadPhase::Queued(_) | MountLoadPhase::Building(_) => MountReadiness::Wait,
            MountLoadPhase::Pending => {
                let epoch = state.next_epoch;
                let Some(next_epoch) = state.next_epoch.checked_add(1) else {
                    let error = "Wake workspace loader exhausted its attempt epochs".to_owned();
                    state.phase = MountLoadPhase::Failed(error.clone());
                    self.notify_changed();
                    return MountReadiness::Failed(error);
                };
                state.next_epoch = next_epoch;
                state.phase = MountLoadPhase::Queued(epoch);
                self.notify_changed();
                MountReadiness::Enqueue(MountLoadTicket {
                    index: self.index,
                    epoch,
                })
            }
        }
    }

    fn enqueue(&self, ticket: MountLoadTicket) {
        if self.load_tx.send(ticket).is_err() {
            self.complete_queued_stopped(ticket.epoch, "Wake workspace loader stopped".to_owned());
        }
    }

    fn complete_queued_stopped(&self, epoch: u64, error: String) -> bool {
        let mut state = self
            .state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if state.phase != MountLoadPhase::Queued(epoch) {
            return false;
        }
        state.phase = MountLoadPhase::Stopped(error);
        self.notify_changed();
        true
    }

    fn claim(&self, ticket: MountLoadTicket) -> bool {
        if ticket.index != self.index {
            return false;
        }
        let mut state = self
            .state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if state.phase != MountLoadPhase::Queued(ticket.epoch) {
            return false;
        }
        state.phase = MountLoadPhase::Building(ticket.epoch);
        self.notify_changed();
        true
    }

    fn complete_attempt(&self, epoch: u64, completion: MountAttemptCompletion) -> bool {
        let phase = match completion {
            MountAttemptCompletion::Retryable => MountLoadPhase::Pending,
            MountAttemptCompletion::Loaded => MountLoadPhase::Loaded,
            MountAttemptCompletion::Failed(error) => MountLoadPhase::Failed(error),
            MountAttemptCompletion::Stopped(error) => MountLoadPhase::Stopped(error),
        };
        let mut state = self
            .state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if state.phase != MountLoadPhase::Building(epoch) {
            return false;
        }
        state.phase = phase;
        self.notify_changed();
        true
    }

    fn recover_backend_loss(&self) -> bool {
        let mut state = self
            .state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if !matches!(state.phase, MountLoadPhase::Building(_)) {
            return false;
        }
        state.phase = MountLoadPhase::Pending;
        self.notify_changed();
        true
    }

    fn set_idle_phase(&self, phase: MountIdlePhase) -> bool {
        let mut state = self
            .state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let owns_lazy_attempt = match state.phase {
            MountLoadPhase::Queued(_) => true,
            MountLoadPhase::Building(epoch) => epoch != 0,
            _ => false,
        };
        if owns_lazy_attempt || matches!(state.phase, MountLoadPhase::Stopped(_)) {
            return false;
        }
        state.phase = match phase {
            MountIdlePhase::Pending => MountLoadPhase::Pending,
            MountIdlePhase::Loaded => MountLoadPhase::Loaded,
            MountIdlePhase::Failed(error) => MountLoadPhase::Failed(error),
        };
        self.notify_changed();
        true
    }

    fn stop(&self, error: String) {
        let mut state = self
            .state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if matches!(
            state.phase,
            MountLoadPhase::Pending | MountLoadPhase::Queued(_) | MountLoadPhase::Building(_)
        ) {
            state.phase = MountLoadPhase::Stopped(error);
            self.notify_changed();
        }
    }
}

struct MountWaiterFinalizer {
    loading: Vec<Arc<MountLoadingState>>,
}

impl MountWaiterFinalizer {
    fn new(mounts: &[Arc<MountedAppState>]) -> Self {
        Self {
            loading: mounts
                .iter()
                .map(|mount| Arc::clone(&mount.loading))
                .collect(),
        }
    }
}

impl Drop for MountWaiterFinalizer {
    fn drop(&mut self) {
        for loading in &self.loading {
            loading
                .stop("Wake development worker stopped before the mount became ready".to_owned());
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DevLoading {
    Lazy,
    Eager,
}

/// A mount-owned filesystem interest.
///
/// Trees apply Wake's source-file filter. Exact files are control inputs and therefore bypass
/// extension filtering (`.browserslistrc` and `wake-federation.lock` intentionally have no useful
/// source extension).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum WatchTreeFilter {
    SourceFiles,
    AllFiles,
    /// All project inputs except generated/dependency/cache components at any depth.
    ProjectFiles,
}

/// Why a retained development build must refresh.
///
/// `Rescan` is deliberately distinct from an empty path batch: it means watcher coverage may
/// have been absent and every filesystem-backed cache plus authoritative configuration must be
/// reread. Callers must never silently downgrade it to `Paths(Vec::new())`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WatchInvalidation {
    Paths(Vec<PathBuf>),
    Rescan,
}

impl WatchInvalidation {
    pub fn paths(&self) -> &[PathBuf] {
        match self {
            Self::Paths(paths) => paths,
            Self::Rescan => &[],
        }
    }

    pub fn is_rescan(&self) -> bool {
        matches!(self, Self::Rescan)
    }

    /// Resolve filesystem events to the same physical identity used by watch interests and
    /// compiler caches. Missing paths retain their suffix below the nearest existing ancestor.
    pub fn normalized(self) -> Self {
        match self {
            Self::Paths(paths) => Self::Paths(
                paths
                    .into_iter()
                    .map(|path| normalize_watch_path(&path))
                    .collect(),
            ),
            Self::Rescan => Self::Rescan,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub enum WatchInterest {
    Tree {
        declared: PathBuf,
        resolved: PathBuf,
        filter: WatchTreeFilter,
        /// Declared and currently resolved trees which are owned outputs rather than inputs.
        excluded: Vec<(PathBuf, PathBuf)>,
        watch_declared_parent: bool,
    },
    ExactFile {
        declared: PathBuf,
        resolved: PathBuf,
    },
}

impl WatchInterest {
    pub fn tree(path: impl Into<PathBuf>) -> Self {
        let path = path.into();
        Self::Tree {
            declared: path.clone(),
            resolved: path,
            filter: WatchTreeFilter::SourceFiles,
            excluded: Vec::new(),
            watch_declared_parent: false,
        }
    }

    pub fn all_files_tree(path: impl Into<PathBuf>) -> Self {
        let path = path.into();
        Self::Tree {
            declared: path.clone(),
            resolved: path,
            filter: WatchTreeFilter::AllFiles,
            excluded: Vec::new(),
            watch_declared_parent: false,
        }
    }

    /// Conservative project-local resource coverage, installed before candidate compilation.
    /// Products additionally exclude their actual output directory when it is configurable.
    pub fn project_resources(root: &Path) -> Self {
        let mut interest = Self::all_files_tree(root);
        if let Self::Tree { filter, .. } = &mut interest {
            *filter = WatchTreeFilter::ProjectFiles;
        }
        for directory in [
            ".wake",
            ".git",
            ".tmp",
            ".yarn",
            "node_modules",
            "target",
            "dist",
            "docs-dist",
        ] {
            interest = interest.excluding_tree(root.join(directory));
        }
        interest
    }

    pub fn exact_file(path: impl Into<PathBuf>) -> Self {
        let path = path.into();
        Self::ExactFile {
            declared: path.clone(),
            resolved: path,
        }
    }

    /// Exclude an owned output tree from this input interest. The exclusion retains both its
    /// lexical and resolved identity so symlinked output paths cannot feed a watch build.
    pub fn excluding_tree(mut self, path: impl Into<PathBuf>) -> Self {
        if let Self::Tree { excluded, .. } = &mut self {
            let path = path.into();
            excluded.push((path.clone(), path));
            excluded.sort();
            excluded.dedup();
        }
        self
    }

    /// Resolve a declared interest against its owning root while preserving both its lexical and
    /// current canonical identity. Frontends which register watchers directly must call this
    /// before consuming [`Self::registrations`].
    pub fn resolve_against(&self, root: &Path) -> Self {
        match self {
            Self::Tree {
                declared,
                filter,
                excluded,
                ..
            } => {
                let declared = resolve_declared_watch_path(root, declared);
                let mut excluded = excluded
                    .iter()
                    .map(|(declared, _)| {
                        let declared = resolve_declared_watch_path(root, declared);
                        let resolved = normalize_watch_path(&declared);
                        (declared, resolved)
                    })
                    .collect::<Vec<_>>();
                excluded.sort();
                excluded.dedup();
                Self::Tree {
                    resolved: normalize_watch_path(&declared),
                    watch_declared_parent: watch_path_is_link_or_reparse(&declared),
                    declared,
                    filter: *filter,
                    excluded,
                }
            }
            Self::ExactFile { declared, .. } => {
                let declared = resolve_declared_watch_path(root, declared);
                Self::ExactFile {
                    resolved: normalize_watch_path(&declared),
                    declared,
                }
            }
        }
    }

    pub fn matches(&self, path: &Path) -> bool {
        self.matches_event(path, false)
    }

    pub fn matches_exact_file(&self, path: &Path) -> bool {
        matches!(self, Self::ExactFile { .. }) && self.matches(path)
    }

    pub fn matches_event(&self, path: &Path, structural: bool) -> bool {
        self.matches_paths(
            &wake_common::fs::normalize(path),
            &normalize_watch_path(path),
            structural,
        )
    }

    fn matches_paths(
        &self,
        declared_event: &Path,
        resolved_event: &Path,
        structural: bool,
    ) -> bool {
        match self {
            Self::Tree {
                declared,
                resolved,
                filter,
                excluded,
                ..
            } => {
                if watch_path_is_excluded(declared_event, resolved_event, excluded) {
                    return false;
                }
                let declared_in_tree = path_starts_with(declared_event, declared)
                    && !has_internal_generated_component(declared_event, declared, *filter);
                let resolved_in_tree = path_starts_with(resolved_event, resolved)
                    && !has_internal_generated_component(resolved_event, resolved, *filter);
                let in_tree = declared_in_tree || resolved_in_tree;
                if structural {
                    return in_tree
                        || path_starts_with(declared, declared_event)
                        || path_starts_with(resolved, resolved_event);
                }
                in_tree
                    && (paths_equal(declared_event, declared)
                        || paths_equal(resolved_event, resolved)
                        || *filter != WatchTreeFilter::SourceFiles
                        || declared_event
                            .extension()
                            .and_then(|extension| extension.to_str())
                            .is_some_and(is_watched_ext))
            }
            Self::ExactFile { declared, resolved } => {
                if structural {
                    path_starts_with(declared, declared_event)
                        || path_starts_with(resolved, resolved_event)
                } else {
                    paths_equal(declared_event, declared) || paths_equal(resolved_event, resolved)
                }
            }
        }
    }

    pub fn registrations(&self) -> Vec<(PathBuf, RecursiveMode)> {
        self.registrations_in(&mut WatchDirectories::default())
    }

    fn registrations_in<'a>(
        &'a self,
        directories: &mut WatchDirectories<'a>,
    ) -> Vec<(PathBuf, RecursiveMode)> {
        let (paths, tree) = match self {
            Self::Tree {
                declared, resolved, ..
            } => ([declared, resolved], true),
            Self::ExactFile { declared, resolved } => ([declared, resolved], false),
        };
        let mut registrations = paths
            .into_iter()
            .filter_map(|path| {
                if tree && directories.is_directory(path) {
                    Some((path.clone(), RecursiveMode::Recursive))
                } else {
                    directories
                        .nearest_existing(path)
                        .map(|ancestor| (ancestor, RecursiveMode::NonRecursive))
                }
            })
            .collect::<Vec<_>>();
        if let Self::Tree {
            declared,
            watch_declared_parent: true,
            ..
        } = self
            && let Some(parent) = declared
                .parent()
                .and_then(|path| directories.nearest_existing(path))
        {
            registrations.push((parent, RecursiveMode::NonRecursive));
        }
        registrations.sort_by(|left, right| left.0.cmp(&right.0));
        registrations.dedup();
        registrations
    }

    pub fn registration(&self) -> Option<(PathBuf, RecursiveMode)> {
        self.registrations().into_iter().next()
    }
}

fn watch_path_is_link_or_reparse(path: &Path) -> bool {
    let Ok(metadata) = std::fs::symlink_metadata(path) else {
        return false;
    };
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt as _;
        const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x0400;
        if metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
            return true;
        }
    }
    metadata.file_type().is_symlink()
}

fn watch_path_is_excluded(
    declared_event: &Path,
    resolved_event: &Path,
    excluded: &[(PathBuf, PathBuf)],
) -> bool {
    excluded.iter().any(|(declared, resolved)| {
        path_starts_with(declared_event, declared) || path_starts_with(resolved_event, resolved)
    })
}

fn has_internal_generated_component(path: &Path, root: &Path, filter: WatchTreeFilter) -> bool {
    if !path_starts_with(path, root) {
        return false;
    }
    path.components()
        .skip(root.components().count())
        .any(|component| {
            let name = component.as_os_str().to_string_lossy().to_ascii_lowercase();
            (filter == WatchTreeFilter::SourceFiles && name == ".wake")
                || (filter == WatchTreeFilter::ProjectFiles
                    && matches!(
                        name.as_str(),
                        ".wake"
                            | ".git"
                            | ".tmp"
                            | ".yarn"
                            | "node_modules"
                            | "target"
                            | "dist"
                            | "docs-dist"
                    ))
                || [
                    ".wake-output-stage-",
                    ".wake-app-backup-",
                    ".wake-docs-backup-",
                    ".wake-docs-next-",
                    ".wake-docs-previous-",
                    ".wake-exact-stage-",
                    ".wake-exact-backup-",
                    ".wake-bundle-",
                    ".wake-generated-next-",
                    ".wake-generated-previous-",
                ]
                .iter()
                .any(|prefix| name.starts_with(prefix))
        })
}

fn paths_equal(left: &Path, right: &Path) -> bool {
    #[cfg(windows)]
    {
        left.to_string_lossy()
            .eq_ignore_ascii_case(&right.to_string_lossy())
    }
    #[cfg(not(windows))]
    {
        left == right
    }
}

fn path_starts_with(path: &Path, base: &Path) -> bool {
    #[cfg(windows)]
    {
        let mut path = path.components();
        for expected in base.components() {
            let Some(actual) = path.next() else {
                return false;
            };
            if !actual
                .as_os_str()
                .to_string_lossy()
                .eq_ignore_ascii_case(&expected.as_os_str().to_string_lossy())
            {
                return false;
            }
        }
        true
    }
    #[cfg(not(windows))]
    {
        path.starts_with(base)
    }
}

fn resolve_declared_watch_path(root: &Path, path: &Path) -> PathBuf {
    if path.is_absolute() {
        wake_common::fs::normalize(path)
    } else {
        wake_common::fs::normalize(&root.join(path))
    }
}

#[cfg(test)]
thread_local! {
    static WATCH_PATH_RESOLUTIONS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

fn normalize_watch_path(path: &Path) -> PathBuf {
    #[cfg(test)]
    WATCH_PATH_RESOLUTIONS.set(WATCH_PATH_RESOLUTIONS.get() + 1);
    wake_common::fs::resolve_existing_prefix(path)
}

/// Keep both identities for invalidation, but resolve a notified path only once.
/// Physical aliases inserted into `changes` already have their final spelling.
#[derive(Default)]
struct WatchBatch {
    changes: BTreeMap<PathBuf, bool>,
    resolved: HashMap<PathBuf, PathBuf>,
}

impl WatchBatch {
    fn new(events: Vec<(PathBuf, bool)>) -> Self {
        let mut batch = Self::default();
        for (path, structural) in events {
            let declared = wake_common::fs::normalize(&path);
            let resolved = batch
                .resolved
                .entry(declared.clone())
                .or_insert_with(|| normalize_watch_path(&path));
            if *resolved != declared {
                *batch.changes.entry(resolved.clone()).or_default() |= structural;
            }
            *batch.changes.entry(declared).or_default() |= structural;
        }
        batch
    }

    fn physical<'a>(&'a self, path: &'a Path) -> &'a Path {
        self.resolved.get(path).map_or(path, PathBuf::as_path)
    }

    fn reported_paths(&self, paths: &[PathBuf]) -> Vec<PathBuf> {
        let mut reported = Vec::<PathBuf>::with_capacity(paths.len());
        for path in paths {
            let identity = self.physical(path);
            if !reported
                .iter()
                .any(|existing| paths_equal(existing, identity))
            {
                reported.push(identity.to_owned());
            }
        }
        reported.sort();
        reported
    }
}

// One physical registration plan observes shared directories once. Reconciliation creates a
// fresh plan so directory creation, removal and symlink retargeting are visible on the next pass.
#[derive(Default)]
struct WatchDirectories<'a> {
    is_directory: HashMap<&'a Path, bool>,
    physical: HashMap<&'a Path, PathBuf>,
}

impl<'a> WatchDirectories<'a> {
    fn is_directory(&mut self, path: &'a Path) -> bool {
        *self
            .is_directory
            .entry(path)
            .or_insert_with(|| path.is_dir())
    }

    fn nearest_existing(&mut self, path: &'a Path) -> Option<PathBuf> {
        let directory = path.ancestors().find(|path| self.is_directory(path))?;
        Some(
            self.physical
                .entry(directory)
                .or_insert_with(|| normalize_watch_path(directory))
                .clone(),
        )
    }
}

pub struct MountedServeOptions {
    /// Explicit HTML template, relative to the mount root. None selects root index.html.
    pub html_template: Option<PathBuf>,
    pub name: String,
    pub root: PathBuf,
    pub base_path: String,
    pub loading: DevLoading,
    pub entry: PathBuf,
    pub resolve_options: ResolveOptions,
    pub define: Vec<(String, String)>,
    pub target_env: TargetEnv,
    pub typescript_files: Vec<PathBuf>,
    pub script: wake_common::ScriptOptions,
    pub jsx_import_source: String,
    pub auto_import_style: wake_bundler::AutoImportStyle,
    /// Filesystem view for generated compile inputs. Application orchestrators may project an
    /// isolated physical generation onto stable logical module paths.
    pub file_system: Option<Arc<dyn FileSystem>>,
    pub watch_interests: Vec<WatchInterest>,
    pub refresh: Option<RefreshMount>,
    pub federation: FederationBuildOptions,
}

/// A lazy mount whose compile plan does not exist yet. Only authoritative preliminary interests
/// and immutable routing topology are present before watcher registration; the refresh callback
/// may materialize a candidate after the registration Rescan or first request.
pub struct DeferredMountedServeOptions {
    pub name: String,
    pub root: PathBuf,
    pub base_path: String,
    pub watch_interests: Vec<WatchInterest>,
    pub refresh: DeferredRefreshMount,
    pub validation: DeferredValidation,
    pub federation: FederationBuildOptions,
}

/// When a deferred mount observes its authoritative configuration. Both policies materialize and
/// publish only after a request and after candidate watch coverage is registered.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum DeferredValidation {
    #[default]
    OnChange,
    /// Keep only initial watch interests until requested; always probe fresh on the first request.
    OnRequest,
}

/// Compile inputs that may be replaced atomically while a server mount remains live. Server
/// topology, URL ownership, public files and Federation transport stay on [`MountSpec`] and require
/// a restart when they change.
#[derive(Clone)]
pub struct DevMountPlan {
    /// Explicit HTML template, relative to the mount root. None selects root index.html.
    pub html_template: Option<PathBuf>,
    pub entry: PathBuf,
    pub resolve_options: ResolveOptions,
    pub define: Vec<(String, String)>,
    pub target_env: TargetEnv,
    pub typescript_files: Vec<PathBuf>,
    pub script: wake_common::ScriptOptions,
    pub jsx_import_source: String,
    pub auto_import_style: wake_bundler::AutoImportStyle,
    pub file_system: Arc<dyn FileSystem>,
}

impl std::fmt::Debug for DevMountPlan {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("DevMountPlan")
            .field("entry", &self.entry)
            .field("resolve_options", &self.resolve_options)
            .field("define", &self.define)
            .field("target_env", &self.target_env)
            .field("jsx_import_source", &self.jsx_import_source)
            .field("file_system", &"<mount-owned>")
            .finish()
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RefreshOutcome {
    Committed,
    RetryableFailure,
    Superseded,
    Aborted,
}

pub struct DevMountMaterialization {
    pub plan: DevMountPlan,
    pub watch_interests: Vec<WatchInterest>,
    pub generated_paths: Vec<PathBuf>,
}

pub type RefreshCompletion = Box<dyn FnOnce(RefreshOutcome) + Send + 'static>;
type MaterializeMount =
    Box<dyn FnOnce() -> Result<DevMountMaterialization, Diagnostic> + Send + 'static>;
type MaterializationWatches =
    std::sync::LazyLock<Vec<WatchInterest>, Box<dyn FnOnce() -> Vec<WatchInterest> + Send + Sync>>;

/// A move-only refresh candidate. Its preliminary interests are available before any generated
/// input is materialized. Dropping an unfinished candidate is an explicit abort rather than a
/// silent lost completion.
pub struct DevMountCandidate {
    pending_interests: Vec<WatchInterest>,
    materialization_watches: Option<MaterializationWatches>,
    materialize: Option<MaterializeMount>,
    completion: Option<RefreshCompletion>,
}

impl DevMountCandidate {
    pub fn new(
        watch_interests: Vec<WatchInterest>,
        materialize: impl FnOnce() -> Result<DevMountMaterialization, Diagnostic> + Send + 'static,
        completion: impl FnOnce(RefreshOutcome) + Send + 'static,
    ) -> Self {
        Self {
            pending_interests: watch_interests,
            materialization_watches: None,
            materialize: Some(Box::new(materialize)),
            completion: Some(Box::new(completion)),
        }
    }

    /// Defer discovery of inputs used only during materialization or compilation. A pending
    /// lazy mount still watches its probe inputs. Both build paths register the full union
    /// returned by `watch_interests` before reading any of the additional inputs.
    pub fn with_materialization_watches(
        mut self,
        discover: impl FnOnce() -> Vec<WatchInterest> + Send + Sync + 'static,
    ) -> Self {
        let pending = self.pending_interests.clone();
        self.materialization_watches = Some(std::sync::LazyLock::new(Box::new(move || {
            union_watch_interests(&pending, &discover())
        })));
        self
    }

    pub fn watch_interests(&self) -> &[WatchInterest] {
        match &self.materialization_watches {
            Some(full) => full,
            None => &self.pending_interests,
        }
    }

    #[allow(clippy::result_large_err)]
    pub fn materialize(&mut self) -> Result<DevMountMaterialization, Diagnostic> {
        match self.materialize_unfinished() {
            Ok(materialized) => Ok(materialized),
            Err(diagnostic) => {
                self.complete(RefreshOutcome::RetryableFailure);
                Err(diagnostic)
            }
        }
    }

    #[allow(clippy::result_large_err)]
    fn materialize_unfinished(&mut self) -> Result<DevMountMaterialization, Diagnostic> {
        let Some(materialize) = self.materialize.take() else {
            return Err(Diagnostic::error(
                "development refresh candidate was already materialized",
            )
            .with_code("WAKE_INTERNAL"));
        };
        materialize()
    }

    pub fn finish(mut self, outcome: RefreshOutcome) {
        self.complete(outcome);
    }

    fn complete(&mut self, outcome: RefreshOutcome) {
        if let Some(completion) = self.completion.take() {
            completion(outcome);
        }
    }
}

impl Drop for DevMountCandidate {
    fn drop(&mut self) {
        self.complete(RefreshOutcome::Aborted);
    }
}

pub enum DevMountRefresh {
    Invalidate {
        generated_paths: Vec<PathBuf>,
    },
    Candidate(DevMountCandidate),
    RejectedCandidate {
        watch_interests: Vec<WatchInterest>,
        diagnostic: Diagnostic,
    },
    RestartRequired {
        reason: String,
    },
}

/// Re-derive a mount plan from its authoritative configuration source before invalidating the
/// current session. The server commits a replacement plan/session only after its candidate build
/// succeeds.
pub type RefreshMount = Arc<
    dyn Fn(&DevMountPlan, &WatchInvalidation) -> Result<DevMountRefresh, Diagnostic>
        + Send
        + Sync
        + 'static,
>;

/// Refresh policy for a mount that has no accepted compile plan yet.
pub type DeferredRefreshMount =
    Arc<dyn Fn(&WatchInvalidation) -> Result<DevMountRefresh, Diagnostic> + Send + Sync + 'static>;
#[derive(Debug, Clone)]
pub enum ServerEvent {
    RebuildStart {
        changed_paths: Vec<PathBuf>,
        workspace: Option<String>,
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
        workspace: Option<String>,
        base_path: Option<String>,
    },
    Diagnostics {
        diagnostics: Vec<Diagnostic>,
        sources: Vec<DiagnosticSource>,
    },
    WorkspaceState {
        total: usize,
        loaded: usize,
        failed: usize,
        current: Option<String>,
        failed_names: Vec<String>,
    },
    FederationUpdated {
        remote: String,
        old_build_id: Option<String>,
        new_build_id: String,
        changed_exposes: Vec<String>,
        types_hash: Option<String>,
        action: DevUpdateAction,
    },
    Closed,
}

/// Source text captured from the same generation-scoped filesystem view that produced a build
/// diagnostic. Event consumers must use these bytes instead of reopening a mutable host path.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DiagnosticSource {
    pub path: PathBuf,
    pub text: String,
}

pub type EventHandler = Arc<dyn Fn(ServerEvent) + Send + Sync + 'static>;

/// Dev server 选项（由 CLI 读 `wake.config.toml` 装配）。WAKE-COMPATIBILITY §M3。
pub struct ServeOptions {
    /// Optional project-wide directory for persistent module caches of native Workers.
    pub worker_cache_dir: Option<PathBuf>,
    /// Explicit HTML template, relative to the mount root. None selects root index.html.
    pub html_template: Option<PathBuf>,
    /// 已由调用方解析完成的入口文件。
    pub entry: PathBuf,
    /// URL base path owned by the primary application.
    pub base_path: String,
    /// 解析选项（含别名 `@`/`@@`/`@@@`）。
    pub resolve_options: ResolveOptions,
    /// 编译期 define（dev 口径：`process.env.NODE_ENV → "development"` + 用户 `[define]`）。
    pub define: Vec<(String, String)>,
    /// 监听地址（缺省 `127.0.0.1`；设 `0.0.0.0` 可局域网访问）。
    pub host: String,
    /// 启动后自动打开浏览器。
    pub open: bool,
    /// 代理规则（转发匹配前缀的请求到后端 target，保持既定行为 `devServer.proxy`）。
    pub proxy: Vec<ProxyRule>,
    /// 已由配置层解析并规范化的浏览器目标。
    pub target_env: TargetEnv,
    /// 项目解析后的类型检查与 JSX 选项。
    pub typescript_files: Vec<PathBuf>,
    pub script: wake_common::ScriptOptions,
    /// JSX automatic runtime 包名。
    pub jsx_import_source: String,
    pub auto_import_style: wake_bundler::AutoImportStyle,
    /// Filesystem view for generated compile inputs. `None` uses the host filesystem directly.
    pub file_system: Option<Arc<dyn FileSystem>>,
    /// Additional mount-owned interests. The default source tree, entry and public tree are always
    /// retained; these interests are additive.
    pub watch_interests: Vec<WatchInterest>,
    /// Application-owned refresh policy for generated inputs and configuration changes.
    pub refresh: Option<RefreshMount>,
    /// Suppress terminal presentation; library frontends should enable this.
    pub quiet: bool,
    /// Optional structured event sink used by library frontends.
    pub event_handler: Option<EventHandler>,
    /// Additional independently bundled applications mounted below this server.
    pub mounts: Vec<MountedServeOptions>,
    /// Lazy mounts whose generated inputs and compile plans are intentionally absent at startup.
    pub deferred_mounts: Vec<DeferredMountedServeOptions>,
    /// Federation linker controls; disabled by default for ordinary development builds.
    pub federation: FederationBuildOptions,
}

impl Default for ServeOptions {
    fn default() -> ServeOptions {
        ServeOptions {
            worker_cache_dir: None,
            html_template: None,
            entry: PathBuf::from("src/index.tsx"),
            base_path: "/".to_string(),
            resolve_options: ResolveOptions::default(),
            define: Vec::new(),
            host: "127.0.0.1".to_string(),
            open: false,
            proxy: Vec::new(),
            target_env: TargetEnv::default(),
            typescript_files: Vec::new(),
            script: Default::default(),
            auto_import_style: Default::default(),
            jsx_import_source: "@crab-dev/aot-dom".to_string(),
            file_system: None,
            watch_interests: Vec::new(),
            refresh: None,
            quiet: false,
            event_handler: None,
            mounts: Vec::new(),
            deferred_mounts: Vec::new(),
            federation: FederationBuildOptions::default(),
        }
    }
}

/// 一条代理规则（保持既定行为 `Proxy`）。
#[derive(Clone)]
pub struct ProxyRule {
    /// HTTP TCP/DNS connection timeout in milliseconds; absent uses 5000.
    pub connect_timeout_ms: Option<u64>,
    /// HTTP forwarding deadline through response headers; absent or zero disables it.
    pub request_timeout_ms: Option<u64>,
    /// Forward WebSocket upgrades when enabled.
    pub ws: bool,
    /// 匹配的路径前缀（如 `["/api"]`）。
    pub context: Vec<String>,
    /// 转发目标（如 `http://localhost:8080`）。
    pub target: String,
    /// 路径改写：`(正则, 替换)`（如 `("^/api", "")`）。按序应用。
    pub path_rewrite: Vec<(String, String)>,
    /// 是否把请求头 `Host` 改写为 target 的 host（跨域远端需开）。
    pub change_origin: bool,
}

/// 启动 dev server（阻塞直到进程退出）。`root` 为项目根，`port` 为监听端口，`options` 见 [`ServeOptions`]。
pub fn serve(root: &Path, port: u16, options: ServeOptions) -> std::io::Result<()> {
    start(root, port, options)?.wait()
}

/// Build choices for the primary HTML entry. Script-only mounts keep their own
/// styles since their consumer loads bundle.js without a document shell.
#[derive(Clone, Copy, Debug, Default)]
pub struct EntryOptions {
    pub extract_css: bool,
    pub tree_shaking: bool,
}

#[derive(Clone)]
struct MountSpec {
    hot_css: bool,
    entry_options: EntryOptions,
    worker_cache_dir: Option<PathBuf>,
    name: Option<String>,
    root: PathBuf,
    base_path: String,
    loading: DevLoading,
    plan: Option<DevMountPlan>,
    watch_interests: Vec<WatchInterest>,
    refresh: Option<RefreshMount>,
    deferred_refresh: Option<DeferredRefreshMount>,
    deferred_validation: DeferredValidation,
    federation: FederationBuildOptions,
    federation_updates_url: String,
}

fn normalize_mount_base(value: &str) -> std::io::Result<String> {
    if value.contains('\\') || value.contains('%') || value.contains('?') || value.contains('#') {
        return Err(std::io::Error::other(format!(
            "invalid Wake dev mount base path `{value}`"
        )));
    }
    let segments = value.trim_matches('/').split('/').collect::<Vec<_>>();
    if segments
        .iter()
        .any(|segment| matches!(*segment, "." | ".."))
    {
        return Err(std::io::Error::other(format!(
            "invalid Wake dev mount base path `{value}`"
        )));
    }
    Ok(if value.trim_matches('/').is_empty() {
        "/".to_string()
    } else {
        format!("/{}/", value.trim_matches('/'))
    })
}

fn federation_updates_url(host: &str, port: u16, container: &str) -> String {
    let host = if host == "0.0.0.0" { "localhost" } else { host };
    let host = if host.contains(':') && !host.starts_with('[') {
        format!("[{host}]")
    } else {
        host.to_owned()
    };
    format!("ws://{host}:{port}/__wake_federation_updates?remote={container}")
}

fn run_server(
    root: &Path,
    port: u16,
    options: ServeOptions,
    entry_options: EntryOptions,
    started_tx: mpsc::Sender<Result<StartedServer, String>>,
    stop: Arc<StopSignal>,
) -> std::io::Result<()> {
    let ServeOptions {
        worker_cache_dir,
        html_template,
        entry,
        base_path,
        resolve_options,
        define,
        host,
        open,
        proxy,
        target_env,
        typescript_files,
        script,
        jsx_import_source,
        auto_import_style,
        file_system,
        watch_interests,
        refresh,
        quiet,
        event_handler,
        mounts,
        deferred_mounts,
        federation,
    } = options;
    // 编译代理规则（pathRewrite 正则一次编译）。非法正则跳过并告警。
    let proxies: Vec<CompiledProxy> = proxy.into_iter().map(CompiledProxy::compile).collect();
    let root = root.canonicalize().unwrap_or_else(|_| root.to_path_buf());
    let base_path = normalize_mount_base(&base_path)?;
    let entry = if entry.is_absolute() {
        entry
    } else {
        root.join(entry)
    };
    let primary_updates_url = if federation.enabled {
        federation_updates_url(&host, port, &federation.container_name)
    } else {
        String::new()
    };
    // Docs already owns an explicit extraction profile. Script-only mounts and
    // Federation entries have separate loading contracts.
    let hot_css = !entry_options.extract_css
        && !federation.enabled
        && entry_options.tree_shaking
        && match std::env::var("WAKE_DEV_CSS_HOT").as_deref() {
            Ok(value) => value == "1",
            Err(_) => html_template.is_some() || root.join("index.html").is_file(),
        };
    let mut specs = vec![MountSpec {
        hot_css,
        entry_options: EntryOptions {
            extract_css: entry_options.extract_css || hot_css,
            ..entry_options
        },
        worker_cache_dir: worker_cache_dir.clone(),
        name: None,
        root: root.clone(),
        base_path: base_path.clone(),
        loading: DevLoading::Eager,
        plan: Some(DevMountPlan {
            html_template,
            entry,
            resolve_options,
            define,
            target_env,
            typescript_files,
            script,
            jsx_import_source,
            auto_import_style,
            file_system: file_system.unwrap_or_else(|| Arc::new(OsFileSystem)),
        }),
        watch_interests,
        refresh,
        deferred_refresh: None,
        deferred_validation: DeferredValidation::OnChange,
        federation,
        federation_updates_url: primary_updates_url,
    }];
    for mount in mounts {
        let mount_root = mount
            .root
            .canonicalize()
            .unwrap_or_else(|_| mount.root.clone());
        let mount_base = normalize_mount_base(&mount.base_path)?;
        if !mount_base.starts_with(&base_path) || mount_base == base_path {
            return Err(std::io::Error::other(format!(
                "Wake dev mount `{}` at `{mount_base}` is outside primary base `{base_path}`",
                mount.name
            )));
        }
        let mount_entry = if mount.entry.is_absolute() {
            mount.entry
        } else {
            mount_root.join(mount.entry)
        };
        let mount_updates_url = if mount.federation.enabled {
            federation_updates_url(&host, port, &mount.federation.container_name)
        } else {
            String::new()
        };
        specs.push(MountSpec {
            hot_css: false,
            entry_options: EntryOptions::default(),
            worker_cache_dir: worker_cache_dir.clone(),
            name: Some(mount.name),
            root: mount_root,
            base_path: mount_base,
            loading: mount.loading,
            plan: Some(DevMountPlan {
                html_template: mount.html_template,
                entry: mount_entry,
                resolve_options: mount.resolve_options,
                define: mount.define,
                target_env: mount.target_env,
                typescript_files: mount.typescript_files,
                script: mount.script,
                auto_import_style: mount.auto_import_style,
                jsx_import_source: mount.jsx_import_source,
                file_system: mount.file_system.unwrap_or_else(|| Arc::new(OsFileSystem)),
            }),
            watch_interests: mount.watch_interests,
            refresh: mount.refresh,
            deferred_refresh: None,
            deferred_validation: DeferredValidation::OnChange,
            federation: mount.federation,
            federation_updates_url: mount_updates_url,
        });
    }
    for mount in deferred_mounts {
        let mount_root = mount
            .root
            .canonicalize()
            .unwrap_or_else(|_| mount.root.clone());
        let mount_base = normalize_mount_base(&mount.base_path)?;
        if !mount_base.starts_with(&base_path) || mount_base == base_path {
            return Err(std::io::Error::other(format!(
                "Wake dev mount `{}` at `{mount_base}` is outside primary base `{base_path}`",
                mount.name
            )));
        }
        let mount_updates_url = if mount.federation.enabled {
            federation_updates_url(&host, port, &mount.federation.container_name)
        } else {
            String::new()
        };
        specs.push(MountSpec {
            hot_css: false,
            entry_options: EntryOptions::default(),
            worker_cache_dir: worker_cache_dir.clone(),
            name: Some(mount.name),
            root: mount_root,
            base_path: mount_base,
            loading: DevLoading::Lazy,
            plan: None,
            watch_interests: mount.watch_interests,
            refresh: None,
            deferred_refresh: Some(mount.refresh),
            deferred_validation: mount.validation,
            federation: mount.federation,
            federation_updates_url: mount_updates_url,
        });
    }
    for spec in &specs {
        let Some(plan) = spec.plan.as_ref() else {
            continue;
        };
        if !plan.file_system.is_file(&plan.entry) {
            return Err(std::io::Error::other(format!(
                "entry file does not exist for Wake dev mount `{}`: {}",
                spec.name.as_deref().unwrap_or("site"),
                plan.entry.display()
            )));
        }
    }
    for index in 1..specs.len() {
        for other in index + 1..specs.len() {
            if specs[index].base_path.starts_with(&specs[other].base_path)
                || specs[other].base_path.starts_with(&specs[index].base_path)
            {
                return Err(std::io::Error::other(format!(
                    "overlapping Wake dev mounts `{}` and `{}`",
                    specs[index].base_path, specs[other].base_path
                )));
            }
        }
    }
    let mut federation_owners = BTreeMap::<String, String>::new();
    for spec in specs.iter().filter(|spec| spec.federation.enabled) {
        let owner = spec.name.as_deref().unwrap_or("site").to_owned();
        if let Some(previous) =
            federation_owners.insert(spec.federation.container_name.clone(), owner.clone())
        {
            return Err(std::io::Error::other(format!(
                "duplicate enabled Federation container name `{}` for Wake dev mounts `{previous}` and `{owner}`",
                spec.federation.container_name
            )));
        }
    }

    let sty = Sty::detect(quiet);
    let (tx, _rx) = broadcast::channel::<String>(64);
    let (load_tx, load_rx) = mpsc::channel::<MountLoadTicket>();
    let mounted_states = Arc::new(
        specs
            .iter()
            .enumerate()
            .map(|(index, spec)| {
                let (federation_tx, _federation_rx) = broadcast::channel::<String>(64);
                Arc::new(MountedAppState {
                    name: spec.name.clone(),
                    base_path: spec.base_path.clone(),
                    published: Arc::new(RwLock::new(PublishedMountGeneration {
                        html: default_html(
                            &spec.base_path,
                            spec.name.as_deref(),
                            spec.federation.enabled && spec.federation.bootstrap.is_some(),
                        ),
                        ..PublishedMountGeneration::default()
                    })),
                    public_dir: spec.root.join("public"),
                    federation_tx,
                    loading: Arc::new(MountLoadingState::new(
                        index,
                        if spec.loading == DevLoading::Lazy {
                            MountLoadPhase::Pending
                        } else {
                            // Eager mounts use epoch zero; no queue ticket owns their startup.
                            MountLoadPhase::Building(0)
                        },
                        load_tx.clone(),
                    )),
                })
            })
            .collect::<Vec<_>>(),
    );
    let federation_senders = specs
        .iter()
        .zip(mounted_states.iter())
        .filter(|(spec, _)| spec.federation.enabled)
        .map(|(spec, mount)| {
            (
                spec.federation.container_name.clone(),
                mount.federation_tx.clone(),
            )
        })
        .collect::<BTreeMap<_, _>>();

    // 品牌行保持克制；运行状态与构建数据在首次构建结束后统一展示。
    if !sty.quiet {
        println!();
        println!(
            "  {}  {} {} {}  {}",
            sty.warn("⚡"),
            sty.brand("wake"),
            sty.dim("/"),
            sty.bold("dev"),
            sty.dim(&format!("v{}", env!("CARGO_PKG_VERSION"))),
        );
    }

    // —— 监听线程：独占 bundler，负责首次构建 + 增量重建 + 广播 ——
    let (ready_tx, ready_rx) = mpsc::channel::<Result<Option<BuildSummary>, String>>();
    let watcher_stop = Arc::clone(&stop);
    let watcher_join = {
        let tx = tx.clone();
        let watcher_mounts = Arc::clone(&mounted_states);
        let watcher_events = event_handler.clone();
        std::thread::Builder::new()
            .name("wake-dev-watch".into())
            .spawn(move || {
                watch_and_rebuild(
                    specs,
                    watcher_mounts,
                    tx,
                    ready_tx,
                    sty,
                    load_rx,
                    watcher_stop,
                    watcher_events,
                );
            })
            .expect("spawn watcher thread")
    };
    // 等首次构建及所有监听目标注册完成再开始服务。这样 `start()` 返回即表示后续文件
    // 变化不会落入 watcher 尚未就绪的窗口。
    let summary = match ready_rx.recv() {
        Ok(Ok(summary)) => summary,
        Ok(Err(error)) => {
            stop.request();
            let _ = watcher_join.join();
            return Err(std::io::Error::other(error));
        }
        Err(error) => {
            stop.request();
            let _ = watcher_join.join();
            return Err(std::io::Error::other(format!(
                "Wake file watcher exited during startup: {error}"
            )));
        }
    };

    // 浏览器展示地址：0.0.0.0 时用 localhost。
    let display_host = if host == "0.0.0.0" {
        "localhost"
    } else {
        host.as_str()
    };
    let url = format!("http://{display_host}:{port}{base_path}");

    if !sty.quiet {
        if let Some(summary) = &summary {
            println!();
            println!(
                "  {}  {}",
                sty.ok("●"),
                sty.bold(&format!("Ready in {}", summary.duration))
            );
        }

        println!();
        println!("     {}  {}", sty.dim("Local"), sty.accent(&url));

        if let Some(summary) = summary {
            println!();
            println!(
                "     {}   {}   {}",
                sty.accent(&format!("{} modules", summary.modules)),
                sty.dim(&format!("{} chunks", summary.chunks)),
                sty.dim(&format!("{} assets", summary.assets))
            );
            println!(
                "     {}",
                sty.dim("Live reload on  ·  source maps on  ·  watching for changes")
            );
        }

        if !proxies.is_empty() {
            println!();
            for p in &proxies {
                println!(
                    "     {}  {} {} {}",
                    sty.dim("Proxy"),
                    sty.dim(&p.context.join(",")),
                    sty.accent("→"),
                    sty.accent(&p.target)
                );
            }
        }
        println!();
        println!("     {}", sty.dim("Press Ctrl+C to stop"));
        println!();
    }

    // 自动打开浏览器（启动后）。
    if open {
        open_browser(&url);
    }

    let data = web::Data::new(AppState {
        mounts: mounted_states,
        tx: tx.clone(),
        proxies: Arc::new(proxies),
        stop: Arc::clone(&stop),
    });
    let server = HttpServer::new(move || {
        App::new()
            .app_data(data.clone())
            // 放宽负载上限，便于代理转发较大的 POST 请求体。
            .app_data(web::PayloadConfig::new(64 * 1024 * 1024))
            .route("/__wake/client.js", web::get().to(serve_client))
            .route(LIVE_RELOAD_ENDPOINT, web::get().to(live_reload_ws_handler))
            .route(
                "/__wake_federation_updates",
                web::get().to(federation_ws_handler),
            )
            // 默认服务：先试代理转发（任意方法），未命中且为 GET 则回退 SPA HTML。
            .default_service(web::to(serve_default))
    })
    // Browser cancellation must drop pending proxy futures and idle upstream streams.
    .h1_allow_half_closed(false)
    .bind((host.as_str(), port));
    let server = match server {
        Ok(server) => server.workers(4).run(),
        Err(error) => {
            stop.request();
            let _ = watcher_join.join();
            return Err(error);
        }
    };
    let handle = server.handle();
    if started_tx
        .send(Ok(StartedServer {
            url: url.clone(),
            handle: handle.clone(),
            federation_senders,
            event_handler: event_handler.clone(),
        }))
        .is_err()
    {
        stop.request();
        actix_web::rt::System::new().block_on(handle.stop(false));
        let _ = watcher_join.join();
        return Err(std::io::Error::other(
            "Wake dev server startup receiver was dropped",
        ));
    }
    let result = actix_web::rt::System::new().block_on(server);
    stop.request();
    let _ = watcher_join.join();
    if let Some(handler) = event_handler {
        handler(ServerEvent::Closed);
    }
    result
}

/// 跨平台打开浏览器（尽力而为，失败静默）。
fn open_browser(url: &str) {
    #[cfg(target_os = "windows")]
    let _ = std::process::Command::new("cmd")
        .args(["/C", "start", "", url])
        .spawn();
    #[cfg(target_os = "macos")]
    let _ = std::process::Command::new("open").arg(url).spawn();
    #[cfg(all(unix, not(target_os = "macos")))]
    let _ = std::process::Command::new("xdg-open").arg(url).spawn();
}

// ======================================================================
// 监听 + 重建
// ======================================================================

enum WatchBackendNotification {
    Paths {
        generation: u64,
        events: Vec<(PathBuf, bool)>,
    },
    Rescan {
        generation: u64,
    },
    Error {
        generation: u64,
        message: String,
    },
}

#[derive(Debug, Default)]
struct WatchBackendLeaseState {
    revoked: AtomicBool,
    commit_gate: RwLock<()>,
    error: Mutex<Option<String>>,
}

#[derive(Clone, Debug)]
struct WatchBackendLease {
    generation: u64,
    failed_generation: Arc<AtomicU64>,
    stop: Arc<StopSignal>,
    state: Arc<WatchBackendLeaseState>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum WatchCommitRejected {
    BackendLost,
    Stopped,
}

impl WatchBackendLease {
    fn new(generation: u64, failed_generation: Arc<AtomicU64>, stop: Arc<StopSignal>) -> Self {
        Self {
            generation,
            failed_generation,
            stop,
            state: Arc::new(WatchBackendLeaseState::default()),
        }
    }

    fn generation(&self) -> u64 {
        self.generation
    }

    fn is_revoked(&self) -> bool {
        self.failed_generation.load(Ordering::Acquire) >= self.generation
            || self.state.revoked.load(Ordering::Acquire)
    }

    fn revoke(&self) {
        // Publish revocation before waiting for an already-linearized publication. This prevents
        // a second reader from starting work while the callback waits for the commit gate.
        self.failed_generation
            .fetch_max(self.generation, Ordering::Release);
        self.state.revoked.store(true, Ordering::Release);
        let _gate = self
            .state
            .commit_gate
            .write()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
    }

    fn revoke_with_error(&self, message: String) {
        {
            let mut error = self
                .state
                .error
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            if error.is_none() {
                *error = Some(message);
            }
        }
        self.revoke();
    }

    fn take_error(&self) -> Option<String> {
        self.state
            .error
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .take()
    }

    fn commit<T>(&self, commit: impl FnOnce() -> T) -> Result<T, WatchCommitRejected> {
        let _gate = self
            .state
            .commit_gate
            .read()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if self.stop.is_requested() {
            return Err(WatchCommitRejected::Stopped);
        }
        if self.is_revoked() {
            return Err(WatchCommitRejected::BackendLost);
        }
        Ok(commit())
    }

    fn finish_candidate(&self, candidate: DevMountCandidate, outcome: RefreshOutcome) {
        let _gate = self
            .state
            .commit_gate
            .read()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        candidate.finish(if self.stop.is_requested() {
            RefreshOutcome::Aborted
        } else if self.is_revoked() {
            RefreshOutcome::RetryableFailure
        } else {
            outcome
        });
    }
}

fn commit_watch_backend_publication<T>(
    lease: &WatchBackendLease,
    mut candidate: Option<DevMountCandidate>,
    candidate_outcome: RefreshOutcome,
    publish: impl FnOnce() -> T,
) -> Result<T, WatchCommitRejected> {
    match lease.commit(|| {
        let value = publish();
        if let Some(candidate) = candidate.take() {
            candidate.finish(candidate_outcome);
        }
        value
    }) {
        Ok(value) => Ok(value),
        Err(error) => {
            if let Some(candidate) = candidate.take() {
                lease.finish_candidate(
                    candidate,
                    match error {
                        WatchCommitRejected::BackendLost => RefreshOutcome::RetryableFailure,
                        WatchCommitRejected::Stopped => RefreshOutcome::Aborted,
                    },
                );
            }
            Err(error)
        }
    }
}

fn create_dev_watcher(
    sender: mpsc::Sender<WatchBackendNotification>,
    lease: WatchBackendLease,
) -> Result<notify::RecommendedWatcher, String> {
    notify::recommended_watcher(move |result: notify::Result<notify::Event>| {
        forward_dev_watch_notification(&sender, &lease, result);
    })
    .map_err(|error| format!("cannot create Wake file watcher: {error}"))
}

fn forward_dev_watch_notification(
    sender: &mpsc::Sender<WatchBackendNotification>,
    lease: &WatchBackendLease,
    result: notify::Result<notify::Event>,
) {
    match result {
        Ok(event) if event.need_rescan() => {
            // `need_rescan` means the backend cannot prove continuity. Revoke synchronously before
            // queueing so an already-queued lazy load cannot publish under the lost capability.
            lease.revoke();
            let _ = sender.send(WatchBackendNotification::Rescan {
                generation: lease.generation(),
            });
        }
        Ok(event) if is_watch_event(&event) => {
            let structural = is_structural_event(&event);
            let _ = sender.send(WatchBackendNotification::Paths {
                generation: lease.generation(),
                events: event
                    .paths
                    .into_iter()
                    .map(|path| (path, structural))
                    .collect(),
            });
        }
        Ok(_) => {}
        Err(error) => {
            let message = format!("file watcher backend error: {error}");
            lease.revoke_with_error(message.clone());
            let _ = sender.send(WatchBackendNotification::Error {
                generation: lease.generation(),
                message,
            });
        }
    }
}

fn is_current_watch_generation(lease: &WatchBackendLease, generation: u64) -> bool {
    lease.generation() == generation
}

fn next_mount_load(
    load_rx: &mpsc::Receiver<MountLoadTicket>,
    recovery_rescan: bool,
) -> Option<MountLoadTicket> {
    if recovery_rescan {
        None
    } else {
        load_rx.try_recv().ok()
    }
}

fn is_recovering_eager_mount(recovery_batch: bool, loading: DevLoading) -> bool {
    recovery_batch && loading == DevLoading::Eager
}

fn watch_and_rebuild(
    specs: Vec<MountSpec>,
    mounts: Arc<Vec<Arc<MountedAppState>>>,
    tx: broadcast::Sender<String>,
    ready_tx: mpsc::Sender<Result<Option<BuildSummary>, String>>,
    sty: Sty,
    load_rx: mpsc::Receiver<MountLoadTicket>,
    stop: Arc<StopSignal>,
    event_handler: Option<EventHandler>,
) {
    struct Worker {
        spec: MountSpec,
        session: Option<MountBuildSession>,
        pending_candidate: Option<DevMountCandidate>,
        /// Effective accepted + every uncommitted candidate coverage. This may deliberately
        /// over-watch after a failed candidate and only shrinks after a successful commit.
        watch_interests: Vec<WatchInterest>,
        lazy_retry_on_source: bool,
        /// A failed candidate may contain source changes absent from the next event batch.
        /// Its successor must reread all sources before inheriting accepted compilation state.
        candidate_needs_rescan: bool,
    }

    fn collect_interests(workers: &[Worker]) -> Vec<WatchInterest> {
        workers
            .iter()
            .flat_map(|worker| worker.watch_interests.iter().cloned())
            .collect()
    }

    let _mount_waiter_finalizer = MountWaiterFinalizer::new(&mounts);

    let mut workers = specs
        .into_iter()
        .map(|spec| {
            let watch_interests = mount_watch_interests(&spec);
            Worker {
                candidate_needs_rescan: false,
                spec,
                session: None,
                pending_candidate: None,
                watch_interests,
                lazy_retry_on_source: false,
            }
        })
        .collect::<Vec<_>>();
    let (evt_tx, evt_rx) = mpsc::channel::<WatchBackendNotification>();
    let mut backend = match WatchBackend::start(evt_tx, &stop, &tx, event_handler.as_ref(), || {
        collect_interests(&workers)
    }) {
        Ok(backend) => backend,
        Err(message) => {
            let _ = ready_tx.send(Err(message));
            return;
        }
    };
    let mut recovery_rescan = true;

    // A standalone app has nothing to serve until the registration fence.
    // Build the authoritative plan once, after gathering any startup changes.
    let single_start = workers.len() == 1
        && !workers[0].spec.federation.enabled
        && (!workers[0].spec.entry_options.extract_css || workers[0].spec.hot_css);
    let mut primary_summary = None;
    for index in 0..workers.len() {
        if single_start {
            break;
        }
        if workers[index].spec.loading == DevLoading::Lazy {
            continue;
        }
        let spec = workers[index].spec.clone();
        let _progress = mount_progress("dev-build", &spec);
        let session = create_mount_session(&spec);
        let outcome = rebuild_mount(
            session,
            &spec,
            &mounts[index],
            &tx,
            &mounts[index].federation_tx,
            &backend.lease,
            None,
            true,
            sty,
            event_handler.as_ref(),
            |commit| match commit {
                MountRebuildCommit::Published { session, .. } => {
                    workers[index].session = Some(session);
                    set_mount_idle_phase(&mounts[index], MountIdlePhase::Loaded);
                }
                MountRebuildCommit::BuildFailed { session, error } => {
                    workers[index].session = Some(session);
                    if index == 0 {
                        set_mount_idle_phase(&mounts[index], MountIdlePhase::Loaded);
                    } else {
                        set_mount_idle_phase(&mounts[index], MountIdlePhase::Failed(error));
                    }
                }
            },
        );
        match outcome {
            MountRebuildOutcome::Published(summary) => {
                if index == 0 {
                    primary_summary = Some(summary);
                }
            }
            MountRebuildOutcome::BuildFailed => {}
            MountRebuildOutcome::BackendLost(session) => {
                workers[index].session = Some(session);
                set_mount_idle_phase(&mounts[index], MountIdlePhase::Pending);
                backend.backend_lost(&mounts);
                break;
            }
            MountRebuildOutcome::Stopped(session) => {
                workers[index].session = Some(session);
                return;
            }
        }
    }
    emit_workspace_state(&mounts, None, event_handler.as_ref());
    // Keep `start` behind the first authoritative Rescan. Registration closes future gaps; this
    // fence closes the create/register/initial-build window before callers observe readiness.
    let startup_primary_build_succeeded = primary_summary.is_some();
    let mut startup_ready = Some(primary_summary);

    'watch: while !stop.is_requested() {
        macro_rules! commit_or_recover {
            ($result:expr) => {
                if let Err(rejection) = $result {
                    match rejection {
                        WatchCommitRejected::BackendLost => backend.backend_lost(&mounts),
                        WatchCommitRejected::Stopped => return,
                    }
                    continue 'watch;
                }
            };
        }
        if backend.recover_if_revoked(&mounts) {
            continue;
        }
        if backend
            .retry_if_due(|| collect_interests(&workers), &mut recovery_rescan)
            .is_err()
        {
            continue;
        }
        // Re-registration can itself race a backend failure.
        if backend.recover_if_revoked(&mounts) {
            continue;
        }
        if !backend.is_active() {
            std::thread::sleep(Duration::from_millis(25));
            continue;
        }
        // A recovered backend has an observation gap. Keep queued lazy loads untouched until the
        // authoritative Rescan has superseded any candidate captured before that gap; otherwise a
        // request could publish stale configuration before recovery observes it.
        while let Some(ticket) = next_mount_load(&load_rx, recovery_rescan) {
            if std::env::var_os("WAKE_TIMING").is_some() {
                eprintln!(
                    "[wake-lazy] dequeue mount={} epoch={}",
                    ticket.index, ticket.epoch
                );
            }
            let index = ticket.index;
            if index == 0 || index >= workers.len() {
                continue;
            }
            // Receiving a ticket does not grant authority by itself. Only the exact queued epoch
            // can be claimed; duplicates and tickets from an earlier recovery attempt are no-ops.
            if !mounts[index].loading.claim(ticket) {
                continue;
            }
            if stop.is_requested() {
                mounts[index].loading.complete_attempt(
                    ticket.epoch,
                    MountAttemptCompletion::Stopped(
                        "Wake development server is stopping".to_owned(),
                    ),
                );
                return;
            }
            if backend.lease.is_revoked() {
                backend.recover(&mounts);
                continue 'watch;
            }
            if workers[index].session.is_some() {
                mounts[index]
                    .loading
                    .complete_attempt(ticket.epoch, MountAttemptCompletion::Loaded);
                continue;
            }
            emit_workspace_state(
                &mounts,
                workers[index].spec.name.clone(),
                event_handler.as_ref(),
            );
            let _progress = mount_progress("dev-demand", &workers[index].spec);
            let refresh = match workers[index].pending_candidate.take() {
                Some(candidate) => Ok(DevMountRefresh::Candidate(candidate)),
                None => refresh_mount(&workers[index].spec, &WatchInvalidation::Rescan),
            };
            let mut candidate_spec = workers[index].spec.clone();
            let mut candidate = None;
            match refresh {
                Ok(DevMountRefresh::Invalidate { .. }) => {}
                Ok(DevMountRefresh::Candidate(mut refresh_candidate)) => {
                    workers[index].watch_interests = union_watch_interests(
                        &workers[index].watch_interests,
                        refresh_candidate.watch_interests(),
                    );
                    let desired_interests = collect_interests(&workers);
                    if let Err(message) = backend.reconcile_runtime(&desired_interests) {
                        backend.lease.revoke();
                        backend
                            .lease
                            .finish_candidate(refresh_candidate, RefreshOutcome::RetryableFailure);
                        backend.retry_coverage(message);
                        mounts[index]
                            .loading
                            .complete_attempt(ticket.epoch, MountAttemptCompletion::Retryable);
                        emit_workspace_state(&mounts, None, event_handler.as_ref());
                        continue 'watch;
                    }
                    let materialized = match refresh_candidate.materialize_unfinished() {
                        Ok(materialized) => materialized,
                        Err(diagnostic) => {
                            commit_or_recover!(report_refresh_failure(
                                &backend.lease,
                                Some(refresh_candidate),
                                &candidate_spec,
                                &mounts[index],
                                diagnostic,
                                &tx,
                                event_handler.as_ref(),
                                |error| {
                                    workers[index].lazy_retry_on_source = true;
                                    mounts[index].loading.complete_attempt(
                                        ticket.epoch,
                                        MountAttemptCompletion::Failed(error.to_owned()),
                                    );
                                    emit_workspace_state(&mounts, None, event_handler.as_ref());
                                },
                            ));
                            continue;
                        }
                    };
                    let DevMountMaterialization {
                        plan,
                        watch_interests,
                        generated_paths: _,
                    } = materialized;
                    if let Err(diagnostic) = validate_replacement_plan(&plan) {
                        commit_or_recover!(report_refresh_failure(
                            &backend.lease,
                            Some(refresh_candidate),
                            &candidate_spec,
                            &mounts[index],
                            diagnostic,
                            &tx,
                            event_handler.as_ref(),
                            |_| {
                                mounts[index].loading.complete_attempt(
                                    ticket.epoch,
                                    MountAttemptCompletion::Failed(
                                        "development server restart required".to_owned(),
                                    ),
                                );
                                emit_workspace_state(&mounts, None, event_handler.as_ref());
                            },
                        ));
                        continue;
                    }
                    candidate_spec.plan = Some(plan);
                    candidate_spec.watch_interests = watch_interests;
                    let candidate_interests = mount_watch_interests(&candidate_spec);
                    workers[index].watch_interests = union_watch_interests(
                        &workers[index].watch_interests,
                        &candidate_interests,
                    );
                    let desired_interests = collect_interests(&workers);
                    if let Err(message) = backend.reconcile_runtime(&desired_interests) {
                        backend.lease.revoke();
                        backend
                            .lease
                            .finish_candidate(refresh_candidate, RefreshOutcome::RetryableFailure);
                        backend.retry_coverage(message);
                        mounts[index]
                            .loading
                            .complete_attempt(ticket.epoch, MountAttemptCompletion::Retryable);
                        emit_workspace_state(&mounts, None, event_handler.as_ref());
                        continue 'watch;
                    }
                    candidate = Some(refresh_candidate);
                }
                Ok(DevMountRefresh::RejectedCandidate {
                    watch_interests,
                    diagnostic,
                }) => {
                    workers[index].watch_interests =
                        union_watch_interests(&workers[index].watch_interests, &watch_interests);
                    let desired_interests = collect_interests(&workers);
                    if let Err(message) = backend.reconcile_runtime(&desired_interests) {
                        backend.lease.revoke();
                        backend.retry_coverage(message);
                        mounts[index]
                            .loading
                            .complete_attempt(ticket.epoch, MountAttemptCompletion::Retryable);
                        emit_workspace_state(&mounts, None, event_handler.as_ref());
                        continue 'watch;
                    }
                    commit_or_recover!(report_refresh_failure(
                        &backend.lease,
                        None,
                        &candidate_spec,
                        &mounts[index],
                        diagnostic,
                        &tx,
                        event_handler.as_ref(),
                        |error| {
                            workers[index].lazy_retry_on_source = true;
                            mounts[index].loading.complete_attempt(
                                ticket.epoch,
                                MountAttemptCompletion::Failed(error.to_owned()),
                            );
                            emit_workspace_state(&mounts, None, event_handler.as_ref());
                        },
                    ));
                    continue;
                }
                Ok(DevMountRefresh::RestartRequired { reason }) => {
                    let diagnostic = restart_required_diagnostic(reason);
                    commit_or_recover!(report_refresh_failure(
                        &backend.lease,
                        None,
                        &candidate_spec,
                        &mounts[index],
                        diagnostic,
                        &tx,
                        event_handler.as_ref(),
                        |error| {
                            mounts[index].loading.complete_attempt(
                                ticket.epoch,
                                MountAttemptCompletion::Failed(error.to_owned()),
                            );
                            emit_workspace_state(&mounts, None, event_handler.as_ref());
                        },
                    ));
                    continue;
                }
                Err(diagnostic) => {
                    commit_or_recover!(report_refresh_failure(
                        &backend.lease,
                        None,
                        &candidate_spec,
                        &mounts[index],
                        diagnostic,
                        &tx,
                        event_handler.as_ref(),
                        |error| {
                            mounts[index].loading.complete_attempt(
                                ticket.epoch,
                                MountAttemptCompletion::Failed(error.to_owned()),
                            );
                            emit_workspace_state(&mounts, None, event_handler.as_ref());
                        },
                    ));
                    continue;
                }
            }
            _progress.set_target(|| mount_progress_target(&candidate_spec));
            let candidate_session = create_mount_session(&candidate_spec);
            let committed_spec = candidate_spec.clone();
            let committed_interests = mount_watch_interests(&candidate_spec);
            let mut build_error = None;
            let outcome = rebuild_mount(
                candidate_session,
                &candidate_spec,
                &mounts[index],
                &tx,
                &mounts[index].federation_tx,
                &backend.lease,
                candidate,
                true,
                sty,
                event_handler.as_ref(),
                |commit| match commit {
                    MountRebuildCommit::Published { session, .. } => {
                        workers[index].watch_interests = committed_interests;
                        workers[index].spec = committed_spec;
                        workers[index].session = Some(session);
                        workers[index].lazy_retry_on_source = false;
                    }
                    MountRebuildCommit::BuildFailed { session: _, error } => {
                        workers[index].lazy_retry_on_source = true;
                        build_error = Some(error);
                    }
                },
            );
            match outcome {
                MountRebuildOutcome::Published(_) => {
                    // `rebuild_mount` has already installed the generation, swapped the worker in
                    // the commit callback, and completed the candidate. Readiness is released last.
                    mounts[index]
                        .loading
                        .complete_attempt(ticket.epoch, MountAttemptCompletion::Loaded);
                    emit_workspace_state(&mounts, None, event_handler.as_ref());
                }
                MountRebuildOutcome::BuildFailed => {
                    mounts[index].loading.complete_attempt(
                        ticket.epoch,
                        MountAttemptCompletion::Failed(
                            build_error.unwrap_or_else(|| "Wake build failed".to_owned()),
                        ),
                    );
                    emit_workspace_state(&mounts, None, event_handler.as_ref());
                }
                MountRebuildOutcome::BackendLost(_candidate_session) => {
                    workers[index].lazy_retry_on_source = true;
                    mounts[index]
                        .loading
                        .complete_attempt(ticket.epoch, MountAttemptCompletion::Retryable);
                    backend.backend_lost(&mounts);
                    continue 'watch;
                }
                MountRebuildOutcome::Stopped(_candidate_session) => {
                    mounts[index].loading.complete_attempt(
                        ticket.epoch,
                        MountAttemptCompletion::Stopped(
                            "Wake development server is stopping".to_owned(),
                        ),
                    );
                    return;
                }
            }
        }

        let mut changed_events = Vec::new();
        let recovery_batch = recovery_rescan;
        let mut batch_rescan = std::mem::take(&mut recovery_rescan);
        let mut backend_error = None;
        let first_notification = if batch_rescan {
            None
        } else {
            match evt_rx.recv_timeout(Duration::from_millis(25)) {
                Ok(notification) => Some(notification),
                Err(mpsc::RecvTimeoutError::Timeout) => continue,
                Err(mpsc::RecvTimeoutError::Disconnected) => break,
            }
        };
        {
            let mut accept_notification = |notification| {
                match notification {
                    WatchBackendNotification::Paths { generation, events }
                        if is_current_watch_generation(&backend.lease, generation) =>
                    {
                        changed_events.extend(events);
                    }
                    WatchBackendNotification::Rescan { generation }
                        if is_current_watch_generation(&backend.lease, generation) =>
                    {
                        batch_rescan = true;
                    }
                    WatchBackendNotification::Error {
                        generation,
                        message,
                    } if is_current_watch_generation(&backend.lease, generation) => {
                        backend_error = Some(message);
                    }
                    // A retired backend can still have messages buffered in the channel. Its entire
                    // event stream is stale and must not cross the successor generation's recovery
                    // fence.
                    _ => {}
                }
                watch_quiet(&changed_events, batch_rescan || backend_error.is_some())
            };
            let mut quiet = first_notification.map_or(WATCH_SETTLE_QUIET, &mut accept_notification);
            loop {
                match evt_rx.recv_timeout(quiet) {
                    Ok(notification) => quiet = accept_notification(notification),
                    Err(mpsc::RecvTimeoutError::Timeout) => break,
                    Err(mpsc::RecvTimeoutError::Disconnected) => break,
                }
            }
        }
        if backend.lease.is_revoked() {
            backend.backend_lost(&mounts);
            continue;
        }
        let completes_startup_fence = startup_ready.is_some() && batch_rescan;
        if let Some(message) = backend_error {
            backend.notification_error(message, &mounts);
            continue;
        }
        let batch = WatchBatch::new(changed_events);
        // A tree may not exist when the server starts (notably `public/`). Its parent is watched
        // non-recursively until the create event arrives; then promote the new tree to a recursive
        // registration before subsequent child events can be missed.
        let structural = batch.changes.values().any(|structural| *structural);
        let routing_interests = structural.then(|| {
            workers
                .iter_mut()
                .map(|worker| {
                    let previous = worker.watch_interests.clone();
                    let current = worker
                        .watch_interests
                        .iter()
                        .map(|interest| interest.resolve_against(&worker.spec.root))
                        .collect::<Vec<_>>();
                    worker.watch_interests = current.clone();
                    union_watch_interests(&previous, &current)
                })
                .collect::<Vec<_>>()
        });
        // Plain writes leave the active registration plan intact. Structural events and
        // rescans still establish coverage before routing. The post-build reconciliation
        // below also checks the filesystem after an ordinary write.
        if (structural || batch_rescan)
            && let Err(message) = backend.reconcile_routing(&collect_interests(&workers))
        {
            backend.lease.revoke();
            backend.retry_coverage(message);
            continue;
        }
        let affected = workers
            .iter()
            .enumerate()
            .filter_map(|(index, worker)| {
                if batch_rescan {
                    return Some((index, Vec::new()));
                }
                let interests = routing_interests
                    .as_ref()
                    .map_or(&worker.watch_interests, |all| &all[index]);
                let mount_changed = batch
                    .changes
                    .iter()
                    .filter(|(path, structural)| {
                        let resolved = batch.physical(path);
                        interests
                            .iter()
                            .any(|interest| interest.matches_paths(path, resolved, **structural))
                    })
                    .map(|(path, structural)| (path.clone(), *structural))
                    .collect::<Vec<_>>();
                (!mount_changed.is_empty()).then_some((index, mount_changed))
            })
            .collect::<Vec<_>>();
        let mut startup_primary_error = None;

        for (index, mount_events) in affected {
            let mount_changed = mount_events
                .iter()
                .map(|(path, _)| path.clone())
                .collect::<Vec<_>>();
            let mount_structural = mount_events.iter().any(|(_, structural)| *structural);
            // A structural change can retarget a symlink. The raw backend identity may then match
            // only the old resolved interest, so promote it to an authoritative Rescan instead of
            // forwarding an incomplete Paths payload.
            let mount_rescan = batch_rescan || mount_structural;
            let invalidation = if mount_rescan {
                WatchInvalidation::Rescan
            } else {
                WatchInvalidation::Paths(mount_changed.clone())
            };
            let initializing_eager = workers[index].session.is_none()
                && workers[index].spec.loading == DevLoading::Eager;
            let recovering_eager =
                is_recovering_eager_mount(recovery_batch, workers[index].spec.loading);
            if workers[index].session.is_none() && workers[index].spec.loading == DevLoading::Lazy {
                if workers[index].spec.deferred_validation == DeferredValidation::OnRequest {
                    let previous = workers[index].pending_candidate.take();
                    commit_or_recover!(commit_watch_backend_publication(
                        &backend.lease,
                        previous,
                        RefreshOutcome::Superseded,
                        || {
                            // No accepted plan can become stale. Source/control notifications
                            // invalidate failures; the load path re-probes configuration before
                            // registering candidate coverage and materializing any inputs.
                            workers[index].lazy_retry_on_source = false;
                            mounts[index]
                                .loading
                                .set_idle_phase(MountIdlePhase::Pending);
                        },
                    ));
                    continue;
                }
                // Lazy mounts defer source regeneration until first request. Exact configuration
                // inputs still refresh the pending plan so that first request cannot use stale
                // compile settings.
                let interests = routing_interests
                    .as_ref()
                    .map_or(&workers[index].watch_interests, |all| &all[index]);
                let exact_control_changed = mount_rescan
                    || mount_changed.iter().any(|path| {
                        let resolved = batch.physical(path);
                        interests.iter().any(|interest| {
                            matches!(interest, WatchInterest::ExactFile { .. })
                                && interest.matches_paths(path, resolved, false)
                        })
                    });
                if !exact_control_changed {
                    if workers[index].lazy_retry_on_source
                        || workers[index].pending_candidate.is_some()
                    {
                        mounts[index]
                            .loading
                            .set_idle_phase(MountIdlePhase::Pending);
                    }
                    continue;
                }
                let _progress = mount_progress("dev-refresh", &workers[index].spec);
                match refresh_mount(&workers[index].spec, &invalidation) {
                    Ok(DevMountRefresh::Invalidate { .. }) => {
                        let previous = workers[index].pending_candidate.take();
                        commit_or_recover!(commit_watch_backend_publication(
                            &backend.lease,
                            previous,
                            if recovery_batch {
                                RefreshOutcome::RetryableFailure
                            } else {
                                RefreshOutcome::Superseded
                            },
                            || {
                                workers[index].lazy_retry_on_source = false;
                                mounts[index]
                                    .loading
                                    .set_idle_phase(MountIdlePhase::Pending);
                                emit_workspace_state(&mounts, None, event_handler.as_ref());
                            },
                        ));
                    }
                    Ok(DevMountRefresh::Candidate(candidate)) => {
                        if let Some(previous) = workers[index].pending_candidate.take() {
                            backend.lease.finish_candidate(
                                previous,
                                if recovery_batch {
                                    RefreshOutcome::RetryableFailure
                                } else {
                                    RefreshOutcome::Superseded
                                },
                            );
                        }
                        // Batch coverage was reconciled before probing. Only a wider pending
                        // declaration needs another registration here. Demand and recovery keep
                        // their own coverage fences, including re-observation of physical paths.
                        if extend_watch_interests(
                            &mut workers[index].watch_interests,
                            &candidate.pending_interests,
                        ) {
                            let desired_interests = collect_interests(&workers);
                            if let Err(message) = backend.reconcile_runtime(&desired_interests) {
                                backend.lease.revoke();
                                backend
                                    .lease
                                    .finish_candidate(candidate, RefreshOutcome::RetryableFailure);
                                backend.retry_coverage(message);
                                mounts[index]
                                    .loading
                                    .set_idle_phase(MountIdlePhase::Pending);
                                continue 'watch;
                            }
                        }
                        // Preserve the move-only candidate until the first request. No generated
                        // input, BuildSession, or visible generation is produced here.
                        let mut candidate = Some(candidate);
                        match backend.lease.commit(|| {
                            workers[index].pending_candidate = candidate.take();
                            workers[index].lazy_retry_on_source = true;
                            mounts[index]
                                .loading
                                .set_idle_phase(MountIdlePhase::Pending);
                            emit_workspace_state(&mounts, None, event_handler.as_ref());
                        }) {
                            Ok(()) => {}
                            Err(rejection) => {
                                backend.lease.finish_candidate(
                                    candidate.take().expect("rejected pending candidate"),
                                    match rejection {
                                        WatchCommitRejected::BackendLost => {
                                            RefreshOutcome::RetryableFailure
                                        }
                                        WatchCommitRejected::Stopped => RefreshOutcome::Aborted,
                                    },
                                );
                                match rejection {
                                    WatchCommitRejected::BackendLost => {
                                        backend.backend_lost(&mounts)
                                    }
                                    WatchCommitRejected::Stopped => return,
                                }
                                continue 'watch;
                            }
                        }
                    }
                    Ok(DevMountRefresh::RejectedCandidate {
                        watch_interests,
                        diagnostic,
                    }) => {
                        if let Some(previous) = workers[index].pending_candidate.take() {
                            backend.lease.finish_candidate(
                                previous,
                                if recovery_batch {
                                    RefreshOutcome::RetryableFailure
                                } else {
                                    RefreshOutcome::Superseded
                                },
                            );
                        }
                        workers[index].watch_interests = union_watch_interests(
                            &workers[index].watch_interests,
                            &watch_interests,
                        );
                        let desired_interests = collect_interests(&workers);
                        if let Err(message) = backend.reconcile_runtime(&desired_interests) {
                            backend.lease.revoke();
                            backend.retry_coverage(message);
                            mounts[index]
                                .loading
                                .set_idle_phase(MountIdlePhase::Pending);
                            continue 'watch;
                        }
                        let spec = workers[index].spec.clone();
                        commit_or_recover!(report_refresh_failure(
                            &backend.lease,
                            None,
                            &spec,
                            &mounts[index],
                            diagnostic,
                            &tx,
                            event_handler.as_ref(),
                            |error| {
                                workers[index].lazy_retry_on_source = true;
                                mounts[index]
                                    .loading
                                    .set_idle_phase(MountIdlePhase::Failed(error.to_owned()));
                                emit_workspace_state(&mounts, None, event_handler.as_ref());
                            },
                        ));
                    }
                    Ok(DevMountRefresh::RestartRequired { reason }) => {
                        if let Some(previous) = workers[index].pending_candidate.take() {
                            backend.lease.finish_candidate(
                                previous,
                                if recovery_batch {
                                    RefreshOutcome::RetryableFailure
                                } else {
                                    RefreshOutcome::Superseded
                                },
                            );
                        }
                        let diagnostic = restart_required_diagnostic(reason);
                        let spec = workers[index].spec.clone();
                        commit_or_recover!(report_refresh_failure(
                            &backend.lease,
                            None,
                            &spec,
                            &mounts[index],
                            diagnostic,
                            &tx,
                            event_handler.as_ref(),
                            |error| {
                                mounts[index]
                                    .loading
                                    .set_idle_phase(MountIdlePhase::Failed(error.to_owned()));
                                workers[index].lazy_retry_on_source = false;
                                emit_workspace_state(&mounts, None, event_handler.as_ref());
                            },
                        ));
                    }
                    Err(diagnostic) => {
                        if let Some(previous) = workers[index].pending_candidate.take() {
                            backend.lease.finish_candidate(
                                previous,
                                if recovery_batch {
                                    RefreshOutcome::RetryableFailure
                                } else {
                                    RefreshOutcome::Superseded
                                },
                            );
                        }
                        let spec = workers[index].spec.clone();
                        commit_or_recover!(report_refresh_failure(
                            &backend.lease,
                            None,
                            &spec,
                            &mounts[index],
                            diagnostic,
                            &tx,
                            event_handler.as_ref(),
                            |error| {
                                mounts[index]
                                    .loading
                                    .set_idle_phase(MountIdlePhase::Failed(error.to_owned()));
                                workers[index].lazy_retry_on_source = false;
                                emit_workspace_state(&mounts, None, event_handler.as_ref());
                            },
                        ));
                    }
                }
                continue;
            }
            let _progress = mount_progress("dev-rebuild", &workers[index].spec);
            let initial = single_start && completes_startup_fence && initializing_eager;
            let workspace = workers[index].spec.name.clone();
            let mount_base = workers[index].spec.base_path.clone();
            if !initial && let Some(handler) = &event_handler {
                handler(ServerEvent::RebuildStart {
                    changed_paths: batch.reported_paths(&mount_changed),
                    workspace: workspace.clone(),
                    base_path: workspace.as_ref().map(|_| mount_base.clone()),
                });
            }
            let candidate_rescan = mount_rescan || workers[index].candidate_needs_rescan;
            let refresh = refresh_mount(&workers[index].spec, &invalidation);
            let mut invalidated = mount_changed.clone();
            match refresh {
                Ok(DevMountRefresh::Invalidate {
                    mut generated_paths,
                }) => {
                    let worker = &mut workers[index];
                    if initializing_eager {
                        worker.session = Some(create_mount_session(&worker.spec));
                    } else if mount_rescan {
                        worker
                            .session
                            .as_mut()
                            .expect("loaded session")
                            .invalidate_filesystem();
                    } else {
                        let structural = mount_structural || !generated_paths.is_empty();
                        invalidated.append(&mut generated_paths);
                        invalidated.sort();
                        invalidated.dedup();
                        worker
                            .session
                            .as_mut()
                            .expect("loaded session")
                            .invalidate_paths(&invalidated, structural);
                    }
                    let session = worker.session.take().expect("loaded session");
                    let spec = worker.spec.clone();
                    let outcome = rebuild_mount(
                        session,
                        &spec,
                        &mounts[index],
                        &tx,
                        &mounts[index].federation_tx,
                        &backend.lease,
                        None,
                        initial,
                        sty,
                        event_handler.as_ref(),
                        |commit| match commit {
                            MountRebuildCommit::Published { session, .. } => {
                                worker.session = Some(session);
                                mark_mount_rebuild_succeeded(
                                    &mounts,
                                    index,
                                    event_handler.as_ref(),
                                );
                            }
                            MountRebuildCommit::BuildFailed { session, error } => {
                                worker.session = Some(session);
                                if recovering_eager {
                                    if index == 0 {
                                        set_mount_idle_phase(
                                            &mounts[index],
                                            MountIdlePhase::Loaded,
                                        );
                                    } else {
                                        set_mount_idle_phase(
                                            &mounts[index],
                                            MountIdlePhase::Failed(error),
                                        );
                                    }
                                }
                            }
                        },
                    );
                    if completes_startup_fence && index == 0 {
                        match &outcome {
                            MountRebuildOutcome::Published(summary) => {
                                startup_ready = Some(Some(summary.clone()));
                            }
                            MountRebuildOutcome::BuildFailed if startup_primary_build_succeeded => {
                                startup_primary_error = Some(
                                    mounts[index]
                                        .published
                                        .read()
                                        .unwrap()
                                        .bundle
                                        .error
                                        .clone()
                                        .unwrap_or_else(|| {
                                            "post-registration Rescan build failed".to_owned()
                                        }),
                                );
                            }
                            _ => {}
                        }
                    }
                    match outcome {
                        MountRebuildOutcome::BackendLost(session) => {
                            workers[index].session = Some(session);
                            backend.backend_lost(&mounts);
                            continue 'watch;
                        }
                        MountRebuildOutcome::Stopped(session) => {
                            workers[index].session = Some(session);
                            return;
                        }
                        MountRebuildOutcome::Published(_) | MountRebuildOutcome::BuildFailed => {}
                    }
                }
                Ok(DevMountRefresh::Candidate(mut candidate)) => {
                    workers[index].candidate_needs_rescan = true;
                    // Preliminary coverage must be confirmed before a candidate is allowed to
                    // allocate/write generated inputs.
                    workers[index].watch_interests = union_watch_interests(
                        &workers[index].watch_interests,
                        candidate.watch_interests(),
                    );
                    let desired_interests = collect_interests(&workers);
                    if let Err(message) = backend.reconcile_runtime(&desired_interests) {
                        backend.lease.revoke();
                        backend
                            .lease
                            .finish_candidate(candidate, RefreshOutcome::RetryableFailure);
                        backend.retry_coverage(message);
                        continue 'watch;
                    }
                    let materialized = match candidate.materialize_unfinished() {
                        Ok(materialized) => materialized,
                        Err(diagnostic) => {
                            commit_or_recover!(report_refresh_failure(
                                &backend.lease,
                                Some(candidate),
                                &workers[index].spec,
                                &mounts[index],
                                diagnostic,
                                &tx,
                                event_handler.as_ref(),
                                |error| {
                                    if completes_startup_fence && index == 0 {
                                        startup_primary_error = Some(error.to_owned());
                                    }
                                    if recovering_eager {
                                        set_mount_idle_phase(
                                            &mounts[index],
                                            MountIdlePhase::Failed(error.to_owned()),
                                        );
                                    }
                                },
                            ));
                            continue;
                        }
                    };
                    let DevMountMaterialization {
                        plan,
                        watch_interests,
                        generated_paths,
                    } = materialized;
                    if let Err(diagnostic) = validate_replacement_plan(&plan) {
                        commit_or_recover!(report_refresh_failure(
                            &backend.lease,
                            Some(candidate),
                            &workers[index].spec,
                            &mounts[index],
                            diagnostic,
                            &tx,
                            event_handler.as_ref(),
                            |error| {
                                if completes_startup_fence && index == 0 {
                                    startup_primary_error = Some(error.to_owned());
                                }
                                if recovering_eager {
                                    set_mount_idle_phase(
                                        &mounts[index],
                                        MountIdlePhase::Failed(error.to_owned()),
                                    );
                                }
                            },
                        ));
                        continue;
                    }
                    let mut candidate_spec = workers[index].spec.clone();
                    candidate_spec.plan = Some(plan);
                    candidate_spec.watch_interests = watch_interests;
                    let candidate_interests = mount_watch_interests(&candidate_spec);
                    workers[index].watch_interests = union_watch_interests(
                        &workers[index].watch_interests,
                        &candidate_interests,
                    );
                    let desired_interests = collect_interests(&workers);
                    if let Err(message) = backend.reconcile_runtime(&desired_interests) {
                        backend.lease.revoke();
                        backend
                            .lease
                            .finish_candidate(candidate, RefreshOutcome::RetryableFailure);
                        backend.retry_coverage(message);
                        continue 'watch;
                    }
                    let generated_structural = generated_paths.iter().any(|path| {
                        workers[index]
                            .spec
                            .plan
                            .as_ref()
                            .expect("accepted plan")
                            .file_system
                            .is_file(path)
                            != candidate_spec
                                .plan
                                .as_ref()
                                .expect("candidate plan")
                                .file_system
                                .is_file(path)
                    });
                    invalidated.extend(generated_paths);
                    invalidated.sort();
                    invalidated.dedup();
                    _progress.set_target(|| mount_progress_target(&candidate_spec));
                    let candidate_session = create_candidate_mount_session(
                        &candidate_spec,
                        workers[index].session.as_mut(),
                        (!candidate_rescan).then_some((
                            invalidated.as_slice(),
                            mount_structural || generated_structural,
                        )),
                    );
                    let committed_spec = candidate_spec.clone();
                    let committed_interests = candidate_interests.clone();
                    let outcome = rebuild_mount(
                        candidate_session,
                        &candidate_spec,
                        &mounts[index],
                        &tx,
                        &mounts[index].federation_tx,
                        &backend.lease,
                        Some(candidate),
                        initial,
                        sty,
                        event_handler.as_ref(),
                        |commit| match commit {
                            MountRebuildCommit::Published { session, .. } => {
                                workers[index].watch_interests = committed_interests;
                                workers[index].spec = committed_spec;
                                workers[index].session = Some(session);
                                workers[index].candidate_needs_rescan = false;
                                mark_mount_rebuild_succeeded(
                                    &mounts,
                                    index,
                                    event_handler.as_ref(),
                                );
                            }
                            MountRebuildCommit::BuildFailed { session: _, error } => {
                                if recovering_eager {
                                    if index == 0 {
                                        set_mount_idle_phase(
                                            &mounts[index],
                                            MountIdlePhase::Loaded,
                                        );
                                    } else {
                                        set_mount_idle_phase(
                                            &mounts[index],
                                            MountIdlePhase::Failed(error),
                                        );
                                    }
                                }
                            }
                        },
                    );
                    if completes_startup_fence && index == 0 {
                        match &outcome {
                            MountRebuildOutcome::Published(summary) => {
                                startup_ready = Some(Some(summary.clone()));
                            }
                            MountRebuildOutcome::BuildFailed if startup_primary_build_succeeded => {
                                startup_primary_error = Some(
                                    mounts[index]
                                        .published
                                        .read()
                                        .unwrap()
                                        .bundle
                                        .error
                                        .clone()
                                        .unwrap_or_else(|| {
                                            "post-registration Rescan candidate build failed"
                                                .to_owned()
                                        }),
                                );
                            }
                            _ => {}
                        }
                    }
                    match outcome {
                        MountRebuildOutcome::BackendLost(_candidate_session) => {
                            backend.backend_lost(&mounts);
                            continue 'watch;
                        }
                        MountRebuildOutcome::Stopped(_candidate_session) => return,
                        MountRebuildOutcome::Published(_) | MountRebuildOutcome::BuildFailed => {}
                    }
                }
                Ok(DevMountRefresh::RejectedCandidate {
                    watch_interests,
                    diagnostic,
                }) => {
                    workers[index].watch_interests =
                        union_watch_interests(&workers[index].watch_interests, &watch_interests);
                    let desired_interests = collect_interests(&workers);
                    if let Err(message) = backend.reconcile_runtime(&desired_interests) {
                        backend.lease.revoke();
                        backend.retry_coverage(message);
                        continue 'watch;
                    }
                    commit_or_recover!(report_refresh_failure(
                        &backend.lease,
                        None,
                        &workers[index].spec,
                        &mounts[index],
                        diagnostic,
                        &tx,
                        event_handler.as_ref(),
                        |error| {
                            if completes_startup_fence && index == 0 {
                                startup_primary_error = Some(error.to_owned());
                            }
                            if recovering_eager {
                                set_mount_idle_phase(
                                    &mounts[index],
                                    MountIdlePhase::Failed(error.to_owned()),
                                );
                            }
                        },
                    ));
                }
                Ok(DevMountRefresh::RestartRequired { reason }) => {
                    commit_or_recover!(report_refresh_failure(
                        &backend.lease,
                        None,
                        &workers[index].spec,
                        &mounts[index],
                        restart_required_diagnostic(reason),
                        &tx,
                        event_handler.as_ref(),
                        |error| {
                            if completes_startup_fence && index == 0 {
                                startup_primary_error = Some(error.to_owned());
                            }
                            if recovering_eager {
                                set_mount_idle_phase(
                                    &mounts[index],
                                    MountIdlePhase::Failed(error.to_owned()),
                                );
                            }
                        },
                    ));
                }
                Err(diagnostic) => {
                    commit_or_recover!(report_refresh_failure(
                        &backend.lease,
                        None,
                        &workers[index].spec,
                        &mounts[index],
                        diagnostic,
                        &tx,
                        event_handler.as_ref(),
                        |error| {
                            if completes_startup_fence && index == 0 {
                                startup_primary_error = Some(error.to_owned());
                            }
                            if recovering_eager {
                                set_mount_idle_phase(
                                    &mounts[index],
                                    MountIdlePhase::Failed(error.to_owned()),
                                );
                            }
                        },
                    ));
                }
            }
        }
        let desired_interests = collect_interests(&workers);
        if let Err(message) = backend.reconcile_runtime(&desired_interests) {
            backend.lease.revoke();
            backend.retry_coverage(message);
            continue 'watch;
        }
        if completes_startup_fence && backend.has_coverage(&desired_interests) {
            if let Some(error) = startup_primary_error {
                let _ = ready_tx.send(Err(error));
                return;
            }
            let summary = startup_ready.take().expect("startup readiness is pending");
            if ready_tx.send(Ok(summary)).is_err() {
                return;
            }
        }
    }
}

pub const DEV_RESTART_REQUIRED_CODE: &str = "WAKE_DEV_RESTART_REQUIRED";

fn mount_progress(name: &'static str, spec: &MountSpec) -> wake_common::progress::Span {
    wake_common::progress::build(name, || mount_progress_target(spec))
}

fn mount_progress_target(spec: &MountSpec) -> String {
    format!(
        "{} {}",
        spec.plan
            .as_ref()
            .map_or(spec.root.as_path(), |plan| plan.entry.as_path())
            .display(),
        spec.base_path
    )
}

#[allow(clippy::result_large_err)]
fn refresh_mount(
    spec: &MountSpec,
    invalidation: &WatchInvalidation,
) -> Result<DevMountRefresh, Diagnostic> {
    if let Some(refresh) = &spec.deferred_refresh {
        return refresh(invalidation);
    }
    spec.refresh.as_ref().map_or_else(
        || {
            Ok(DevMountRefresh::Invalidate {
                generated_paths: Vec::new(),
            })
        },
        |refresh| {
            let plan = spec
                .plan
                .as_ref()
                .expect("a ready refresh always owns an accepted plan");
            refresh(plan, invalidation)
        },
    )
}

#[allow(clippy::result_large_err)]
fn validate_replacement_plan(candidate: &DevMountPlan) -> Result<(), Diagnostic> {
    if !candidate.file_system.is_file(&candidate.entry) {
        return Err(Diagnostic::error(format!(
            "candidate development entry does not exist: {}",
            candidate.entry.display()
        ))
        .with_code("WAKE_IO")
        .with_path(candidate.entry.to_string_lossy().into_owned()));
    }
    Ok(())
}

fn restart_required_diagnostic(reason: impl Into<String>) -> Diagnostic {
    Diagnostic::error(format!(
        "{}; restart the Wake development server",
        reason.into()
    ))
    .with_code(DEV_RESTART_REQUIRED_CODE)
}

fn report_refresh_failure(
    lease: &WatchBackendLease,
    candidate: Option<DevMountCandidate>,
    spec: &MountSpec,
    mount: &MountedAppState,
    diagnostic: Diagnostic,
    tx: &broadcast::Sender<String>,
    event_handler: Option<&EventHandler>,
    on_commit: impl FnOnce(&str),
) -> Result<(), WatchCommitRejected> {
    let error = format_diagnostics(std::slice::from_ref(&diagnostic));
    commit_watch_backend_publication(lease, candidate, RefreshOutcome::RetryableFailure, || {
        mount.published.write().unwrap().bundle.error = Some(error.clone());
        if let Some(handler) = event_handler {
            handler(ServerEvent::Diagnostics {
                diagnostics: vec![diagnostic],
                sources: Vec::new(),
            });
        }
        let _ = tx.send(msg_error(&error, spec.name.as_deref()));
        on_commit(&error);
    })
}

fn report_watch_failure(
    message: String,
    tx: &broadcast::Sender<String>,
    event_handler: Option<&EventHandler>,
) {
    let diagnostic = Diagnostic::error(message).with_code("WAKE_WATCH");
    let error = format_diagnostics(std::slice::from_ref(&diagnostic));
    if let Some(handler) = event_handler {
        handler(ServerEvent::Diagnostics {
            diagnostics: vec![diagnostic],
            sources: Vec::new(),
        });
    }
    let _ = tx.send(msg_error(&error, None));
}

fn mount_watch_interests(spec: &MountSpec) -> Vec<WatchInterest> {
    let mut interests = vec![
        WatchInterest::project_resources(&spec.root),
        WatchInterest::all_files_tree(spec.root.join("public")),
        WatchInterest::exact_file(spec.root.join("index.html")),
    ]
    .into_iter()
    .map(|interest| interest.resolve_against(&spec.root))
    .collect::<Vec<_>>();
    // Generated entries are driven by their source/control interests. Watching `.wake` outputs
    // would feed the writer back into the build loop. Direct user entries retain the convenient
    // default exact-file interest.
    if let Some(plan) = &spec.plan
        && !path_starts_with(&plan.entry, &spec.root.join(".wake"))
    {
        interests.push(WatchInterest::exact_file(plan.entry.clone()));
    }
    if let Some(plan) = &spec.plan {
        interests.push(
            WatchInterest::exact_file(wake_html::template_path(
                &spec.root,
                plan.html_template.as_deref(),
            ))
            .resolve_against(&spec.root),
        );
    }
    interests.extend(
        spec.watch_interests
            .iter()
            .map(|interest| interest.resolve_against(&spec.root)),
    );
    interests.sort();
    interests.dedup();
    interests
}

fn union_watch_interests(left: &[WatchInterest], right: &[WatchInterest]) -> Vec<WatchInterest> {
    let mut interests = left.iter().chain(right).cloned().collect::<Vec<_>>();
    interests.sort();
    interests.dedup();
    interests
}

fn extend_watch_interests(current: &mut Vec<WatchInterest>, additional: &[WatchInterest]) -> bool {
    let union = union_watch_interests(current, additional);
    if *current == union {
        return false;
    }
    *current = union;
    true
}

fn watch_targets(interests: &[WatchInterest]) -> BTreeMap<PathBuf, RecursiveMode> {
    let mut targets = BTreeMap::<PathBuf, RecursiveMode>::new();
    // Many demand entries share one source/control tree. Deduplicate declarations before the
    // filesystem observations in `registrations`, while still observing every distinct interest
    // on each reconciliation (including missing-tree promotion and retargeted symlinks).
    let unique = interests.iter().collect::<BTreeSet<_>>();
    let mut directories = WatchDirectories::default();
    for (path, mode) in unique
        .into_iter()
        .flat_map(|interest| interest.registrations_in(&mut directories))
    {
        targets
            .entry(path)
            .and_modify(|current| {
                if mode == RecursiveMode::Recursive {
                    *current = RecursiveMode::Recursive;
                }
            })
            .or_insert(mode);
    }
    let recursive_roots = targets
        .iter()
        .filter_map(|(path, mode)| (*mode == RecursiveMode::Recursive).then_some(path.clone()))
        .collect::<Vec<_>>();
    targets.retain(|path, _| {
        !recursive_roots
            .iter()
            .any(|ancestor| !paths_equal(path, ancestor) && path_starts_with(path, ancestor))
    });
    targets
}

/// Confirmed backend registrations. Entries are updated only after the corresponding watcher
/// operation succeeds; a desired plan is never recorded speculatively.
#[derive(Debug, Default)]
pub struct WatchRegistrationState {
    registered: BTreeMap<PathBuf, RecursiveMode>,
}

impl WatchRegistrationState {
    pub fn clear_after_backend_loss(&mut self) {
        self.registered.clear();
    }

    pub fn is_coverage_complete(&self, interests: &[WatchInterest]) -> bool {
        watch_targets(interests).iter().all(|(path, mode)| {
            self.registered
                .get(path)
                .is_some_and(|current| watch_mode_covers(*current, *mode))
        })
    }

    pub fn is_converged(&self, interests: &[WatchInterest]) -> bool {
        let desired = watch_targets(interests);
        desired.iter().all(|(path, mode)| {
            self.registered
                .get(path)
                .is_some_and(|current| watch_mode_covers(*current, *mode))
        }) && self
            .registered
            .keys()
            .all(|path| desired.contains_key(path))
    }
}

fn watch_mode_covers(current: RecursiveMode, desired: RecursiveMode) -> bool {
    current == desired
        || (current == RecursiveMode::Recursive && desired == RecursiveMode::NonRecursive)
}

#[derive(Debug, Default)]
pub struct WatchReconcileOutcome {
    pub coverage_changed: bool,
    pub cleanup_errors: Vec<String>,
}

#[derive(Debug)]
pub struct WatchReconcileError {
    pub message: String,
}

impl std::fmt::Display for WatchReconcileError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(&self.message)
    }
}

impl std::error::Error for WatchReconcileError {}

pub fn reconcile_watch_interests<W: Watcher>(
    watcher: &mut W,
    state: &mut WatchRegistrationState,
    interests: &[WatchInterest],
) -> Result<WatchReconcileOutcome, WatchReconcileError> {
    let desired = watch_targets(interests);
    let mut outcome = WatchReconcileOutcome::default();
    for (path, mode) in &desired {
        match state.registered.get(path).copied() {
            Some(current) if watch_mode_covers(current, *mode) => {}
            Some(current) => {
                watcher.unwatch(path).map_err(|error| WatchReconcileError {
                    message: format!("cannot update watch {}: {error}", path.display()),
                })?;
                state.registered.remove(path);
                if let Err(error) = watcher.watch(path, *mode) {
                    let rollback = watcher.watch(path, current);
                    if rollback.is_ok() {
                        state.registered.insert(path.clone(), current);
                    }
                    let rollback_note = rollback
                        .err()
                        .map(|rollback| {
                            format!("; restoring the previous watch also failed: {rollback}")
                        })
                        .unwrap_or_default();
                    return Err(WatchReconcileError {
                        message: format!(
                            "cannot update watch {}: {error}{rollback_note}",
                            path.display()
                        ),
                    });
                }
                state.registered.insert(path.clone(), *mode);
                outcome.coverage_changed = true;
            }
            None => {
                watcher
                    .watch(path, *mode)
                    .map_err(|error| WatchReconcileError {
                        message: format!("cannot watch {}: {error}", path.display()),
                    })?;
                state.registered.insert(path.clone(), *mode);
                outcome.coverage_changed = true;
            }
        }
    }
    let obsolete = state
        .registered
        .keys()
        .filter(|path| !desired.contains_key(*path))
        .cloned()
        .collect::<Vec<_>>();
    for path in obsolete {
        match watcher.unwatch(&path) {
            Ok(()) => {
                state.registered.remove(&path);
            }
            Err(error) => outcome.cleanup_errors.push(format!(
                "cannot remove obsolete watch {}: {error}",
                path.display()
            )),
        }
    }
    Ok(outcome)
}

fn reconcile_watch_targets<W: Watcher>(
    watcher: &mut W,
    state: &mut WatchRegistrationState,
    interests: &[WatchInterest],
) -> Result<(), String> {
    let outcome =
        reconcile_watch_interests(watcher, state, interests).map_err(|error| error.to_string())?;
    if outcome.cleanup_errors.is_empty() {
        Ok(())
    } else {
        Err(outcome.cleanup_errors.join("; "))
    }
}

struct MountBuildSession {
    generation: BuildGeneration,
    session: BuildSession,
}

impl MountBuildSession {
    #[cfg(test)]
    fn build_current_generation(
        &mut self,
        request: BuildRequest,
    ) -> (&wake_bundler::BuildOutput, Arc<dyn FileSystem>) {
        let file_system = self.session.file_system_view();
        let output = self.session.build_current_ref(request);
        (output, file_system)
    }

    fn invalidate_filesystem(&mut self) {
        let generation = self.generation.advance_generation();
        let session_generation = self.session.invalidate_filesystem();
        debug_assert_eq!(generation, session_generation);
    }

    fn invalidate_paths(&mut self, paths: &[PathBuf], structural: bool) {
        let generation = self.generation.advance_generation();
        let session_generation = self.session.invalidate_paths(paths, structural);
        debug_assert_eq!(generation, session_generation);
    }
}

fn capture_diagnostic_sources(
    diagnostics: &[Diagnostic],
    file_system: &dyn FileSystem,
) -> Vec<DiagnosticSource> {
    let mut seen = BTreeSet::new();
    diagnostics
        .iter()
        .filter_map(|diagnostic| diagnostic.path.as_deref())
        .map(PathBuf::from)
        .filter_map(|path| {
            if !seen.insert(path.clone()) {
                return None;
            }
            file_system
                .read_to_string(&path)
                .ok()
                .map(|text| DiagnosticSource { path, text })
        })
        .collect()
}

fn create_mount_session(spec: &MountSpec) -> MountBuildSession {
    create_candidate_mount_session(spec, None, None)
}

fn create_candidate_mount_session(
    spec: &MountSpec,
    accepted: Option<&mut MountBuildSession>,
    changes: Option<(&[PathBuf], bool)>,
) -> MountBuildSession {
    let started = Instant::now();
    let plan = spec
        .plan
        .as_ref()
        .expect("a build session requires a materialized mount plan");
    let mut federation = FederationBuildPlan::default();
    if spec.federation.enabled {
        federation.remotes = spec.federation.remotes.clone();
        federation.shared = spec.federation.shared.clone();
        federation.shared_fallback_roots = spec
            .federation
            .shared_fallback_root
            .iter()
            .cloned()
            .collect();
        // Wake-native development always compiles a synthetic container entry. A host-only
        // application can have no public exposes while still owning the standalone application
        // loader and a lazy shared fallback, so it needs the same build-scoped registry slot as a
        // remote. `entry_export` remains the legacy single-entry path when no synthetic loader is
        // configured.
        let has_synthetic_container = !spec.federation.exposes.is_empty()
            || spec.federation.application_loader_export.is_some()
            || spec.federation.shared_fallback.is_some();
        if has_synthetic_container {
            federation.entry_export = Some(FederationEntryExport::build_scoped(
                &spec.federation.container_name,
                "./__wake_container__",
            ));
            federation.expose_roots = spec
                .federation
                .exposes
                .iter()
                .map(|expose| (expose.chunk_name.clone(), expose.key.as_str().to_owned()))
                .collect();
        } else if let Some(expose) = &spec.federation.entry_export {
            federation.entry_export = Some(FederationEntryExport::page_scoped(
                &spec.federation.container_name,
                expose,
            ));
        }
    }
    let generation = BuildGeneration::new(Arc::clone(&plan.file_system));
    let options = BundlerBuildOptions {
        project_root: Some(spec.root.clone()),
        worker_cache_dir: spec.worker_cache_dir.clone(),
        // 别名（@/@@）+ define（dev 口径）须在首次 build 前固定，dev 与 build 一致。
        resolve: plan.resolve_options.clone(),
        define: plan.define.clone(),
        extract_css: spec.federation.enabled || spec.entry_options.extract_css,
        tree_shaking: spec.entry_options.tree_shaking,
        public_path: spec.base_path.clone(),
        source_map: true,
        module_hot: spec.name.is_none()
            && !spec.federation.enabled
            && spec.entry_options.tree_shaking
            // Docs owns an explicit extraction profile, even on the primary mount.
            && (!spec.entry_options.extract_css || spec.hot_css)
            && module_hot_enabled(),
        css_in_js: true,
        auto_import_style: plan.auto_import_style.clone(),
        code_splitting: true,
        typescript_files: plan.typescript_files.clone(),
        jsx: JsxOptions {
            development: true,
            script: plan.script.clone(),
            import_source: plan.jsx_import_source.clone(),
        },
        federation,
        target_env: plan.target_env.clone(),
        ..BundlerBuildOptions::default()
    };
    let session = match accepted {
        Some(accepted) => generation.candidate_session(&mut accepted.session, options, changes),
        None => generation.retained_session(options),
    };
    if std::env::var_os("WAKE_TIMING").is_some() {
        eprintln!("[wake-candidate] prepare={:.1?}", started.elapsed());
    }
    MountBuildSession {
        generation,
        session,
    }
}

fn set_mount_idle_phase(mount: &MountedAppState, phase: MountIdlePhase) {
    mount.loading.set_idle_phase(phase);
}

fn mark_mount_rebuild_succeeded(
    mounts: &[Arc<MountedAppState>],
    index: usize,
    event_handler: Option<&EventHandler>,
) {
    set_mount_idle_phase(&mounts[index], MountIdlePhase::Loaded);
    emit_workspace_state(mounts, None, event_handler);
}

fn emit_workspace_state(
    mounts: &[Arc<MountedAppState>],
    current: Option<String>,
    handler: Option<&EventHandler>,
) {
    let Some(handler) = handler else { return };
    let mut loaded = 0;
    let mut failed_names = Vec::new();
    for mount in mounts.iter().skip(1) {
        match mount.loading.phase() {
            MountLoadPhase::Loaded => loaded += 1,
            MountLoadPhase::Failed(_) | MountLoadPhase::Stopped(_) => failed_names.push(
                mount
                    .name
                    .clone()
                    .unwrap_or_else(|| mount.base_path.clone()),
            ),
            MountLoadPhase::Pending | MountLoadPhase::Queued(_) | MountLoadPhase::Building(_) => {}
        }
    }
    failed_names.sort();
    handler(ServerEvent::WorkspaceState {
        total: mounts.len().saturating_sub(1),
        loaded,
        failed: failed_names.len(),
        current,
        failed_names,
    });
}

/// Notify event kind accepted by the watcher. Per-mount [`WatchInterest`] routing decides whether
/// a path is a filtered source-tree member or an exact control input.
fn is_watch_event(ev: &notify::Event) -> bool {
    use notify::EventKind;
    matches!(
        ev.kind,
        EventKind::Create(_) | EventKind::Modify(_) | EventKind::Remove(_)
    )
}

fn is_structural_event(ev: &notify::Event) -> bool {
    use notify::EventKind;
    use notify::event::ModifyKind;
    matches!(
        ev.kind,
        EventKind::Create(_) | EventKind::Remove(_) | EventKind::Modify(ModifyKind::Name(_))
    )
}

/// 触发重建的扩展名。
///
/// 图片与字体必须在内：它们既可能被 JS `import`，也可能被 CSS 的 `url()` 引用，两条路径
/// 都会把字节内容（dev 下是 base64 内联）打进产物——换一张图不重建，页面就还是旧的。
fn is_watched_ext(e: &str) -> bool {
    matches!(
        e,
        "ts" | "tsx"
            | "md"
            | "mdx"
            | "js"
            | "jsx"
            | "mjs"
            | "cjs"
            | "mts"
            | "cts"
            | "json"
            | "toml"
            | "html"
            | "css"
            | "raw"
            // 图片
            | "png"
            | "jpg"
            | "jpeg"
            | "gif"
            | "svg"
            | "webp"
            | "avif"
            | "ico"
            | "bmp"
            // Media assets accepted by wake_bundler's asset loader.
            | "mp4"
            | "webm"
            | "mp3"
            | "wav"
            | "ogg"
            // 字体
            | "woff"
            | "woff2"
            | "ttf"
            | "otf"
            | "eot"
    )
}

// The HTTP index owns inexpensive views into one immutable compilation. A response
// can outlive the session and the next mount installation without copying its body.
enum OutputPart {
    Entry,
    Chunk(usize),
    Map(usize),
    Asset(usize),
}

struct PublishedFile(Arc<wake_bundler::BuildOutput>, OutputPart);

impl AsRef<[u8]> for PublishedFile {
    fn as_ref(&self) -> &[u8] {
        match self.1 {
            OutputPart::Entry => self.0.bundle.as_bytes(),
            OutputPart::Chunk(i) => self.0.chunks[i].code.as_bytes(),
            OutputPart::Map(i) => self.0.chunks[i]
                .source_map
                .as_deref()
                .expect("indexed source map")
                .as_bytes(),
            OutputPart::Asset(i) => &self.0.assets[i].bytes,
        }
    }
}

fn bundle_state_from_output(output: &Arc<wake_bundler::BuildOutput>) -> BundleState {
    let view = |part| web::Bytes::from_owner(PublishedFile(Arc::clone(output), part));
    let mut bundle = BundleState {
        hot: output.hot.clone(),
        js: view(OutputPart::Entry),
        ..BundleState::default()
    };
    for (i, chunk) in output.chunks.iter().enumerate() {
        if i == output.entry_chunk {
            if chunk.source_map.is_some() {
                bundle.maps.insert(
                    "bundle.js.map".into(),
                    MapBody::Ready(view(OutputPart::Map(i))),
                );
            }
            continue;
        }
        if output.hot.is_some() {
            bundle
                .hot_files
                .insert(chunk.chunk_id, chunk.file_name.clone());
        }
        bundle
            .chunks
            .insert(chunk.file_name.clone(), view(OutputPart::Chunk(i)));
        if chunk.source_map.is_some() {
            bundle.maps.insert(
                format!("{}.map", chunk.file_name),
                MapBody::Ready(view(OutputPart::Map(i))),
            );
        }
    }
    for (i, asset) in output.assets.iter().enumerate() {
        bundle
            .assets
            .insert(asset.file_name.clone(), view(OutputPart::Asset(i)));
    }
    bundle
}

enum MountRebuildOutcome {
    Published(BuildSummary),
    BuildFailed,
    BackendLost(MountBuildSession),
    Stopped(MountBuildSession),
}

enum MountRebuildCommit {
    Published {
        session: MountBuildSession,
    },
    BuildFailed {
        session: MountBuildSession,
        error: String,
    },
}

/// 执行一次（增量）构建并更新共享状态 + 广播 Live Reload 事件。
fn rebuild_mount(
    mut session: MountBuildSession,
    spec: &MountSpec,
    mount: &MountedAppState,
    tx: &broadcast::Sender<String>,
    federation_tx: &broadcast::Sender<String>,
    lease: &WatchBackendLease,
    candidate: Option<DevMountCandidate>,
    first: bool,
    sty: Sty,
    event_handler: Option<&EventHandler>,
    on_commit: impl FnOnce(MountRebuildCommit),
) -> MountRebuildOutcome {
    let t = Instant::now();
    let entry = &spec
        .plan
        .as_ref()
        .expect("a mount build requires a materialized plan")
        .entry;
    let generation_fs = session.session.file_system_view();
    let (out, deferred, maps) = if spec.federation.enabled {
        // Federation assembles immutable build-scoped artifact bytes and hashes.
        let (out, deferred) = session
            .session
            .build_for_dev_server_shared(BuildRequest::new(entry));
        (out, deferred, None)
    } else {
        let (out, deferred, maps) = session
            .session
            .build_for_dev_server_lazy(BuildRequest::new(entry));
        (out, deferred, Some(maps))
    };
    // Cache diagnostics refer to a binary snapshot, so there is no source frame to capture.
    // Publish them at the same commit point as the build that observed the problem.
    let cache_warnings: Vec<_> = out
        .diagnostics
        .iter()
        .filter(|d| d.code.as_deref() == Some("WAKE_CACHE") && !d.is_error())
        .cloned()
        .collect();
    let report_cache_warnings = || {
        if cache_warnings.is_empty() {
            return;
        }
        if !sty.quiet {
            for warning in &cache_warnings {
                eprintln!("  {}  {}", sty.warn("WAKE_CACHE"), warning.message);
                for note in &warning.notes {
                    eprintln!("    {note}");
                }
            }
        }
        if let Some(handler) = event_handler {
            handler(ServerEvent::Diagnostics {
                diagnostics: cache_warnings,
                sources: Vec::new(),
            });
        }
    };
    let styles = if spec.entry_options.extract_css && !spec.federation.enabled && !out.has_errors()
    {
        &out.entry().styles[..]
    } else {
        &[]
    };
    let (html, template_error) = match load_html_template(
        styles,
        &spec.root,
        spec.plan
            .as_ref()
            .expect("materialized plan")
            .html_template
            .as_deref(),
        &spec.base_path,
        spec.name.as_deref(),
        spec.federation.enabled && spec.federation.bootstrap.is_some(),
    ) {
        Ok(html) => (Some(html), None),
        Err(error) => (
            None,
            Some(Diagnostic::error(error.to_string()).with_code("WAKE_IO")),
        ),
    };
    let sep = sty.dim("·");
    if out.has_errors() || template_error.is_some() {
        let mut failures = out.diagnostics.clone();
        failures.extend(template_error);
        let errs = failures.iter().filter(|d| d.is_error()).count();
        let err = format_diagnostics(&failures);
        let diagnostics = failures
            .iter()
            .filter(|diagnostic| diagnostic.is_error())
            .cloned()
            .map(|mut diagnostic| {
                if let Some(path) = diagnostic.path.as_deref() {
                    let path = PathBuf::from(path);
                    if !path.is_absolute() {
                        diagnostic.path = Some(spec.root.join(path).to_string_lossy().into_owned());
                    }
                }
                if let Some(workspace) = &spec.name {
                    diagnostic
                        .notes
                        .push(format!("Docs workspace: {workspace}"));
                }
                diagnostic
            })
            .collect::<Vec<_>>();
        let sources = capture_diagnostic_sources(&diagnostics, generation_fs.as_ref());
        let mut session = Some(session);
        match commit_watch_backend_publication(
            lease,
            candidate,
            RefreshOutcome::RetryableFailure,
            || {
                mount.published.write().unwrap().bundle.error = Some(err.clone());
                report_cache_warnings();
                if !sty.quiet {
                    eprintln!(
                        "  {}  {}  {sep}  {}",
                        sty.err("✗"),
                        sty.bold("构建失败"),
                        sty.err(&format!("{errs} 个错误"))
                    );
                    for line in err.lines() {
                        eprintln!("    {}", sty.dim(line));
                    }
                }
                if let Some(handler) = event_handler {
                    handler(ServerEvent::Diagnostics {
                        diagnostics,
                        sources,
                    });
                }
                let _ = tx.send(msg_error(&err, spec.name.as_deref()));
                on_commit(MountRebuildCommit::BuildFailed {
                    session: session.take().expect("uncommitted build session"),
                    error: err,
                });
            },
        ) {
            Ok(()) => MountRebuildOutcome::BuildFailed,
            Err(WatchCommitRejected::BackendLost) => MountRebuildOutcome::BackendLost(
                session
                    .take()
                    .expect("rejected build preserves its session"),
            ),
            Err(WatchCommitRejected::Stopped) => MountRebuildOutcome::Stopped(
                session.take().expect("stopped build preserves its session"),
            ),
        }
    } else {
        let federation = if spec.federation.enabled {
            let previous = mount
                .published
                .read()
                .unwrap()
                .federation
                .current()
                .cloned();
            match federation::FederationSnapshot::assemble(
                &spec.federation,
                &out,
                generation_fs,
                &spec.base_path,
                &spec.federation_updates_url,
                previous.as_ref(),
            ) {
                Ok(artifacts) => Some(artifacts),
                Err(error) => {
                    let error = format!("[FED_MANIFEST_SCHEMA] {error}");
                    let mut session = Some(session);
                    return match commit_watch_backend_publication(
                        lease,
                        candidate,
                        RefreshOutcome::RetryableFailure,
                        || {
                            mount.published.write().unwrap().bundle.error = Some(error.clone());
                            report_cache_warnings();
                            if let Some(handler) = event_handler {
                                handler(ServerEvent::Diagnostics {
                                    diagnostics: vec![
                                        Diagnostic::error(error.clone())
                                            .with_code("FED_MANIFEST_SCHEMA"),
                                    ],
                                    sources: Vec::new(),
                                });
                            }
                            let _ = tx.send(msg_error(&error, spec.name.as_deref()));
                            on_commit(MountRebuildCommit::BuildFailed {
                                session: session.take().expect("uncommitted build session"),
                                error,
                            });
                        },
                    ) {
                        Ok(()) => MountRebuildOutcome::BuildFailed,
                        Err(WatchCommitRejected::BackendLost) => MountRebuildOutcome::BackendLost(
                            session
                                .take()
                                .expect("rejected build preserves its session"),
                        ),
                        Err(WatchCommitRejected::Stopped) => MountRebuildOutcome::Stopped(
                            session.take().expect("stopped build preserves its session"),
                        ),
                    };
                }
            }
        } else {
            None
        };
        let mut summary = BuildSummary {
            modules: out.module_count,
            updated_modules: out.updated_module_count,
            cached_modules: out.cached_module_count,
            chunks: out.chunks.len(),
            assets: out.assets.len(),
            duration: String::new(),
            duration_ms: 0.0,
        };
        let mut bundle = bundle_state_from_output(&out);
        bundle.deferred = deferred;
        if let Some(maps) = maps {
            for (index, chunk) in out.chunks.iter().enumerate() {
                if maps.contains(chunk.chunk_id) {
                    let file = if index == out.entry_chunk {
                        "bundle.js.map".into()
                    } else {
                        format!("{}.map", chunk.file_name)
                    };
                    bundle
                        .maps
                        .insert(file, MapBody::Lazy(maps.clone(), chunk.chunk_id));
                }
            }
        }
        if spec.hot_css {
            if let [style] = styles {
                bundle.entry_style = Some(style.clone());
            } else if styles.is_empty() {
                // The CLI virtual entry imports the application asynchronously.
                // Only a single unambiguous runtime stylesheet is eligible.
                let mut sheets = out.chunks.iter().flat_map(|chunk| &chunk.styles);
                if let Some(sheet) = sheets.next()
                    && sheets.next().is_none()
                {
                    bundle.runtime_style = Some(sheet.clone());
                }
            }
        }
        let html = html.expect("template errors follow the failed candidate path");
        let mut session = Some(session);
        // Assembly above owns every fallible Federation/type/manifest operation. Only a complete
        // candidate reaches this single write critical section, so HTTP readers can never pair a
        // new development bundle with the previous Federation snapshot (or vice versa).
        let prepared = std::env::var_os("WAKE_TIMING").map(|_| t.elapsed());
        match commit_watch_backend_publication(lease, candidate, RefreshOutcome::Committed, || {
            let waiting = prepared.map(|start| (start, t.elapsed()));
            let mut published = mount.published.write().unwrap();
            let acquired = waiting.map(|(start, wait)| (start, wait, t.elapsed()));
            let update = style_update(&published, &bundle, &html, &spec.base_path)
                .or_else(|| module_update(&published, &mut bundle, &html, &spec.base_path));
            let (federation_update, retired, expired) =
                published.install(PublishedMountCandidate {
                    bundle,
                    html,
                    federation,
                });
            drop(published);
            let milestones = acquired.map(|(start, wait, lock)| (start, wait, lock, t.elapsed()));
            drop((retired, expired));
            report_cache_warnings();
            if !first && !spec.federation.enabled {
                let _ = tx.send(update.unwrap_or_else(|| msg_reload(spec.name.as_deref())));
            }
            if !first && let Some(update) = federation_update {
                publish_federation_build_update(
                    &update,
                    spec.name.as_deref(),
                    federation_tx,
                    tx,
                    event_handler,
                );
            }
            // Report through installation and broadcast. Browser application
            // and external event-handler time are outside the server interval.
            let elapsed = t.elapsed();
            summary.duration = human_dur(elapsed);
            summary.duration_ms = elapsed.as_secs_f64() * 1000.0;
            if let Some((prepared, waiting, acquired, installed)) = milestones {
                eprintln!(
                    "[wake-publish] prepare_us={} commit_wait_us={} lock_us={} install_us={} notify_us={}",
                    prepared.as_micros(),
                    (waiting - prepared).as_micros(),
                    (acquired - waiting).as_micros(),
                    (installed - acquired).as_micros(),
                    (elapsed - installed).as_micros()
                );
            }
            if !first && !sty.quiet {
                eprintln!(
                    "  {}  {}  {sep}  {}  {sep}  {}  {sep}  {}",
                    sty.ok("✓"),
                    sty.bold("已更新"),
                    sty.accent(&format!("{} 模块", summary.updated_modules)),
                    sty.dim(&format!("{} 缓存命中", summary.cached_modules)),
                    sty.dim(&format!("耗时 {}", summary.duration)),
                );
            }
            if let Some(handler) = event_handler {
                handler(ServerEvent::Rebuilt {
                    initial: first,
                    modules: summary.modules,
                    updated_modules: summary.updated_modules,
                    cached_modules: summary.cached_modules,
                    chunks: summary.chunks,
                    assets: summary.assets,
                    duration_ms: summary.duration_ms,
                    workspace: spec.name.clone(),
                    base_path: spec.name.as_ref().map(|_| spec.base_path.clone()),
                });
            }
            on_commit(MountRebuildCommit::Published {
                session: session.take().expect("uncommitted build session"),
            });
        }) {
            Ok(()) => MountRebuildOutcome::Published(summary),
            Err(WatchCommitRejected::BackendLost) => MountRebuildOutcome::BackendLost(
                session
                    .take()
                    .expect("rejected build preserves its session"),
            ),
            Err(WatchCommitRejected::Stopped) => MountRebuildOutcome::Stopped(
                session.take().expect("stopped build preserves its session"),
            ),
        }
    }
}

fn format_diagnostics(diags: &[Diagnostic]) -> String {
    let mut out = String::new();
    for d in diags.iter().filter(|d| d.is_error()) {
        let code = d.code.as_deref().unwrap_or("");
        out.push_str(&format!("[{code}] {}\n", d.message));
    }
    out
}

// ======================================================================
// HTTP 处理器
// ======================================================================

async fn serve_client() -> HttpResponse {
    HttpResponse::Ok()
        .content_type("application/javascript; charset=utf-8")
        .body(client_runtime())
}

/// 服务 HTML（含 SPA fallback：任何未知 GET 路径都回退到应用外壳）。
async fn serve_html(mount: &MountedAppState) -> HttpResponse {
    let html = mount.published.read().unwrap().html.clone();
    HttpResponse::Ok()
        .content_type("text/html; charset=utf-8")
        .insert_header(("Cache-Control", "no-cache"))
        .body(html)
}

/// 默认服务，按序尝试：
/// ① 代理前缀（任意方法）→ 转发后端；
/// ② 分割产生的 async/shared **chunk**（按文件名）；
/// ③ 带外**资源产物**（超阈值图片/字体等）；
/// ④ **`public/` 静态文件**（保持既定行为 / Vite，原样映射到 URL 根）；
/// ⑤ SPA 回退 —— **仅当路径不像文件时**。
///
/// ⑤ 的限定是关键：此前任何未知 GET 都返回 HTML，于是 `/logo.png`、`/a.chunk.js` 一律拿到
/// 200 + HTML —— 浏览器把 HTML 当 JS 执行报语法错误、当图片渲染则空白，且**看不出是 404**。
/// 现在带扩展名的路径未命中即 404（对齐 webpack-dev-server 的 `disableDotRule: false`）。
async fn serve_default(
    req: HttpRequest,
    body: web::Payload,
    data: web::Data<AppState>,
) -> HttpResponse {
    if let Some(proxy) = data.proxies.iter().find(|proxy| proxy.matches(req.path())) {
        if req.headers().contains_key("upgrade") {
            if !proxy.ws {
                return HttpResponse::Forbidden().body("wake proxy: WebSocket disabled");
            }
            return forward_websocket(&req, body, proxy, &data.stop).await;
        }
        use actix_web::FromRequest as _;
        let body = match web::Bytes::from_request(&req, &mut body.into_inner()).await {
            Ok(body) => body,
            Err(error) => return error.error_response(),
        };
        return forward(&req, body, proxy).await;
    }
    if req.method() != actix_web::http::Method::GET && req.method() != actix_web::http::Method::HEAD
    {
        return HttpResponse::NotFound().finish();
    }

    let Some(mount) = select_mount(&data.mounts, req.path()) else {
        return HttpResponse::NotFound()
            .content_type("text/plain; charset=utf-8")
            .body("wake dev: request is outside every configured mount");
    };
    if req.path() != "/" && format!("{}/", req.path()) == mount.base_path {
        return HttpResponse::PermanentRedirect()
            .insert_header(("Location", mount.base_path.clone()))
            .finish();
    }
    if let Err(error) = ensure_mount_ready(&mount, &data.stop).await {
        return HttpResponse::ServiceUnavailable()
            .content_type("text/html; charset=utf-8")
            .insert_header(("Retry-After", "1"))
            .body(format!(
                "<!doctype html><meta charset=\"utf-8\"><title>Wake workspace unavailable</title><main style=\"font:14px/1.6 ui-monospace,monospace;padding:32px\"><h1>Workspace unavailable</h1><pre>{}</pre></main>",
                escape_html(&error)
            ));
    }
    let raw_rel = req
        .path()
        .strip_prefix(&mount.base_path)
        .unwrap_or_default();
    let Some(rel) = safe_request_relative(raw_rel) else {
        return HttpResponse::BadRequest()
            .content_type("text/plain; charset=utf-8")
            .body("wake dev: unsafe request path");
    };

    // Both homepage URLs belong to the published generation, never to public/ static assets.
    if rel.is_empty() || rel == "index.html" {
        return serve_html(&mount).await;
    }

    let selected_map = {
        // All in-memory routes for this request are selected from one published generation. The
        // guard spans both Federation and ordinary bundle lookups so an install cannot interleave
        // between them.
        let published = mount.published.read().unwrap();
        match published.federation.route(&rel) {
            federation::FederationRouteLookup::Found(route) => {
                return federation_route_response(
                    route,
                    rel == "wake-federation.json",
                    req.method() == actix_web::http::Method::HEAD,
                );
            }
            federation::FederationRouteLookup::Gone {
                cursor,
                expired_build_id,
            } => {
                return federation_gone_response(
                    cursor,
                    expired_build_id,
                    req.method() == actix_web::http::Method::HEAD,
                );
            }
            federation::FederationRouteLookup::Missing => {
                return HttpResponse::NotFound()
                    .content_type("text/plain; charset=utf-8")
                    .body("wake dev: Federation artifact is not published");
            }
            federation::FederationRouteLookup::NotFederation => {}
        }

        let bundle = &published.bundle;
        if let Some((file, code)) = &bundle.patch
            && &rel == file
        {
            return javascript_response(code.clone(), None);
        }
        if rel == "bundle.js" {
            let map_url = published.map_url(&mount.base_path, "bundle.js.map");
            if let Some(pending) = bundle.deferred.as_ref().filter(|p| p.id() == 0) {
                return paged_javascript_response(pending.clone(), map_url.as_deref());
            }
            return javascript_response(bundle.js.clone(), map_url.as_deref());
        }
        let map = if rel.ends_with(".map") {
            match published.resolve_map(&rel, req.query_string()) {
                Ok(map) => map,
                Err(MapError::InvalidGeneration) => return HttpResponse::BadRequest().finish(),
                Err(MapError::Expired) => return HttpResponse::Gone().body("source map expired"),
                Err(MapError::Missing) => return HttpResponse::NotFound().body("no source map"),
            }
        } else {
            None
        };
        if map.is_none() {
            // ② chunk（内存）
            if let Some(code) = bundle.chunks.get(&rel) {
                let map_file = format!("{rel}.map");
                let map_url = published.map_url(&mount.base_path, &map_file);
                if let Some(pending) = bundle
                    .deferred
                    .as_ref()
                    .filter(|p| bundle.hot_files.get(&p.id()) == Some(&rel))
                {
                    return paged_javascript_response(pending.clone(), map_url.as_deref());
                }
                return javascript_response(code.clone(), map_url.as_deref());
            }
            // ③ 资源产物（内存）
            if let Some(bytes) = bundle.assets.get(&rel).cloned() {
                return HttpResponse::Ok()
                    .content_type(mime_for(&rel))
                    .insert_header(("Cache-Control", "no-cache"))
                    .body(bytes);
            }
        }
        map
    };
    if let Some(map) = selected_map {
        return map.response().await;
    }
    // ④ public/ 静态文件
    if let Some((bytes, ct)) = read_public_file(&mount.public_dir, &rel) {
        return HttpResponse::Ok()
            .content_type(ct)
            .insert_header(("Cache-Control", "no-cache"))
            .body(bytes);
    }
    // ⑤ SPA 回退：仅无扩展名的路径（前端路由），形似文件者 404。
    if looks_like_file(&rel) {
        return HttpResponse::NotFound()
            .content_type("text/plain; charset=utf-8")
            .body(format!("wake dev: 未找到 `{}`", req.path()));
    }
    serve_html(&mount).await
}

fn select_mount(mounts: &[Arc<MountedAppState>], path: &str) -> Option<Arc<MountedAppState>> {
    mounts
        .iter()
        .filter(|mount| {
            path.starts_with(&mount.base_path)
                || (path != "/" && format!("{path}/") == mount.base_path)
        })
        .max_by_key(|mount| mount.base_path.len())
        .cloned()
}

async fn ensure_mount_ready(mount: &MountedAppState, stop: &StopSignal) -> Result<(), String> {
    ensure_loading_ready(&mount.loading, stop).await
}

async fn ensure_loading_ready(
    loading: &MountLoadingState,
    stop: &StopSignal,
) -> Result<(), String> {
    // Subscribe before the first state read. `watch::Receiver::changed` remembers a version
    // published between that read and the await, so the readiness protocol cannot lose a wakeup.
    let mut phase_changed = loading.subscribe();
    let mut stop_changed = stop.subscribe();
    loop {
        if stop.is_requested() {
            return Err("Wake development server is stopping".to_owned());
        }
        match loading.poll_readiness() {
            MountReadiness::Ready => return Ok(()),
            MountReadiness::Failed(error) => return Err(error),
            MountReadiness::Enqueue(ticket) => {
                if std::env::var_os("WAKE_TIMING").is_some() {
                    eprintln!(
                        "[wake-lazy] enqueue mount={} epoch={}",
                        ticket.index, ticket.epoch
                    );
                }
                loading.enqueue(ticket);
                continue;
            }
            MountReadiness::Wait => {}
        }
        tokio::select! {
            result = phase_changed.changed() => {
                if result.is_err() {
                    return Err("Wake workspace loader stopped".to_owned());
                }
            }
            result = stop_changed.changed() => {
                if result.is_err() || *stop_changed.borrow_and_update() {
                    return Err("Wake development server is stopping".to_owned());
                }
            }
        }
    }
}

/// WebSocket：客户端连接后先推当前状态（错误则显示 overlay），随后转发广播事件。
async fn live_reload_ws_handler(
    req: HttpRequest,
    body: web::Payload,
    data: web::Data<AppState>,
) -> Result<HttpResponse, actix_web::Error> {
    let (response, mut session, mut stream) = actix_ws::handle(&req, body)?;
    let mut rx = data.tx.subscribe();
    let requested_mount = req
        .query_string()
        .split('&')
        .find_map(|pair| pair.strip_prefix("mount="))
        .and_then(safe_request_relative)
        .unwrap_or_default();
    let init = data
        .mounts
        .iter()
        .find(|mount| mount.name.as_deref().unwrap_or("") == requested_mount)
        .and_then(|mount| mount.published.read().unwrap().bundle.error.clone());

    actix_web::rt::spawn(async move {
        // 连接即同步当前状态。
        let first = match init {
            Some(err) => msg_error(
                &err,
                (!requested_mount.is_empty()).then_some(requested_mount.as_str()),
            ),
            None => msg_ready(),
        };
        if session.text(first).await.is_err() {
            return;
        }
        loop {
            tokio::select! {
                biased;
                incoming = stream.next() => match incoming {
                    Some(Ok(actix_ws::Message::Ping(p))) => { let _ = session.pong(&p).await; }
                    Some(Ok(actix_ws::Message::Close(_))) | None => break,
                    Some(Err(_)) => break,
                    _ => {}
                },
                broadcasted = rx.recv() => match broadcasted {
                    Ok(m) => { if session.text(m).await.is_err() { break; } }
                    Err(broadcast::error::RecvError::Lagged(_)) => {}
                    Err(broadcast::error::RecvError::Closed) => break,
                },
            }
        }
        let _ = session.close(None).await;
    });

    Ok(response)
}

/// Federation update and snapshot-lease transport. Server broadcasts remain complete validated
/// `wake.federation.dev-update.v1` frames. Each browser replaces its bounded build lease set with
/// `wake.federation.dev-lease.v1`; ownership is released when this socket closes.
async fn federation_ws_handler(
    req: HttpRequest,
    body: web::Payload,
    data: web::Data<AppState>,
) -> Result<HttpResponse, actix_web::Error> {
    let requested_remote = req
        .query_string()
        .split('&')
        .find_map(|pair| pair.strip_prefix("remote="))
        .and_then(safe_request_relative)
        .unwrap_or_default();
    if requested_remote.is_empty() {
        return Ok(HttpResponse::BadRequest()
            .content_type("text/plain; charset=utf-8")
            .body("wake dev: Federation update socket requires an exact remote"));
    }
    let Some(mount) = data.mounts.iter().find_map(|mount| {
        let cursor = mount.published.read().unwrap().federation.cursor()?;
        (cursor.remote.as_str() == requested_remote).then(|| Arc::clone(mount))
    }) else {
        return Ok(HttpResponse::NotFound()
            .content_type("text/plain; charset=utf-8")
            .body("wake dev: Federation remote is not mounted"));
    };
    let (response, mut session, mut stream) = actix_ws::handle(&req, body)?;
    let mut rx = mount.federation_tx.subscribe();

    actix_web::rt::spawn(async move {
        let mut leases = BTreeSet::new();
        loop {
            tokio::select! {
                biased;
                incoming = stream.next() => match incoming {
                    Some(Ok(actix_ws::Message::Ping(payload))) => {
                        let _ = session.pong(&payload).await;
                    }
                    Some(Ok(actix_ws::Message::Text(message))) => {
                        let lease = decode_federation_lease(&message, &requested_remote);
                        let (build_ids, requested) = match lease {
                            Ok(lease) => lease,
                            Err(reason) => {
                                if let Some(cursor) = current_federation_cursor(&mount) {
                                    let _ = send_federation_reload(
                                        &mut session,
                                        cursor,
                                        None,
                                        reason,
                                    ).await;
                                }
                                break;
                            }
                        };
                        let replacement = {
                            let mut published = mount.published.write().unwrap();
                            published.federation.replace_leases(&leases, &requested)
                        };
                        match replacement {
                            Ok(cursor) => {
                                leases = requested;
                                let ack = DevLeaseMessage::lease_ack(
                                    cursor.remote,
                                    build_ids,
                                    cursor.current_build_id,
                                    cursor.generation,
                                );
                                if send_federation_control(&mut session, &ack).await.is_err() {
                                    break;
                                }
                            }
                            Err(federation::FederationLeaseError::UnknownBuild(build_id)) => {
                                if let Some(cursor) = current_federation_cursor(&mount) {
                                    let _ = send_federation_reload(
                                        &mut session,
                                        cursor,
                                        Some(build_id),
                                        DevLeaseReloadReason::BuildGone,
                                    ).await;
                                }
                                break;
                            }
                            Err(federation::FederationLeaseError::TooManyBuilds) => {
                                if let Some(cursor) = current_federation_cursor(&mount) {
                                    let _ = send_federation_reload(
                                        &mut session,
                                        cursor,
                                        None,
                                        DevLeaseReloadReason::LeaseLimit,
                                    ).await;
                                }
                                break;
                            }
                            Err(federation::FederationLeaseError::NoSnapshot) => break,
                        }
                    }
                    Some(Ok(actix_ws::Message::Close(_))) | None => break,
                    Some(Err(_)) => break,
                    Some(Ok(message)) if invalid_federation_non_text_frame(&message) => {
                        if let Some(cursor) = current_federation_cursor(&mount) {
                            let _ = send_federation_reload(
                                &mut session,
                                cursor,
                                None,
                                DevLeaseReloadReason::InvalidLease,
                            ).await;
                        }
                        break;
                    }
                    Some(Ok(actix_ws::Message::Pong(_)
                        | actix_ws::Message::Nop)) => {}
                    Some(Ok(_)) => {}
                },
                broadcasted = rx.recv() => match broadcasted {
                    Ok(message) => {
                        let accepted = accepts_federation_update(&message, &requested_remote);
                        if accepted && session.text(message).await.is_err() {
                            break;
                        }
                    }
                    Err(broadcast::error::RecvError::Lagged(_)) => {
                        if let Some(cursor) = current_federation_cursor(&mount) {
                            let _ = send_federation_reload(
                                &mut session,
                                cursor,
                                None,
                                DevLeaseReloadReason::UpdateLagged,
                            ).await;
                        }
                        break;
                    }
                    Err(broadcast::error::RecvError::Closed) => break,
                },
            }
        }
        mount
            .published
            .write()
            .unwrap()
            .federation
            .release_leases(&leases);
        let _ = session.close(None).await;
    });
    Ok(response)
}

fn invalid_federation_non_text_frame(message: &actix_ws::Message) -> bool {
    matches!(
        message,
        actix_ws::Message::Binary(_) | actix_ws::Message::Continuation(_)
    )
}

fn current_federation_cursor(
    mount: &MountedAppState,
) -> Option<federation::FederationSnapshotCursor> {
    mount.published.read().unwrap().federation.cursor()
}

fn decode_federation_lease(
    message: &str,
    requested_remote: &str,
) -> Result<
    (
        Vec<wake_federation_contract::BuildId>,
        BTreeSet<wake_federation_contract::BuildId>,
    ),
    DevLeaseReloadReason,
> {
    if message.len() > FEDERATION_LEASE_FRAME_MAX_BYTES {
        return Err(DevLeaseReloadReason::InvalidLease);
    }
    let lease = serde_json::from_str::<DevLeaseMessage>(message)
        .map_err(|_| DevLeaseReloadReason::InvalidLease)?;
    let DevLeaseMessage::Lease {
        remote, build_ids, ..
    } = &lease
    else {
        return Err(DevLeaseReloadReason::InvalidLease);
    };
    if build_ids.len() > FEDERATION_DEV_MAX_BUILD_LEASES {
        return Err(DevLeaseReloadReason::LeaseLimit);
    }
    lease
        .validate()
        .map_err(|_| DevLeaseReloadReason::InvalidLease)?;
    if remote.as_str() != requested_remote {
        return Err(DevLeaseReloadReason::InvalidLease);
    }
    let build_ids = build_ids.clone();
    let canonical = build_ids.iter().cloned().collect();
    Ok((build_ids, canonical))
}

async fn send_federation_control(
    session: &mut actix_ws::Session,
    control: &DevLeaseMessage,
) -> Result<(), actix_ws::Closed> {
    debug_assert!(control.validate().is_ok());
    let message = serde_json::to_string(control).expect("typed Federation control must serialize");
    session.text(message).await
}

async fn send_federation_reload(
    session: &mut actix_ws::Session,
    cursor: federation::FederationSnapshotCursor,
    expired_build_id: Option<wake_federation_contract::BuildId>,
    reason: DevLeaseReloadReason,
) -> Result<(), actix_ws::Closed> {
    let control = DevLeaseMessage::full_reload(
        cursor.remote,
        cursor.current_build_id,
        cursor.generation,
        expired_build_id,
        reason,
    );
    send_federation_control(session, &control).await
}

fn accepts_federation_update(message: &str, requested_remote: &str) -> bool {
    serde_json::from_str::<DevUpdate>(message)
        .ok()
        .filter(|update| update.validate().is_ok())
        .is_some_and(|update| {
            requested_remote.is_empty() || update.remote.as_str() == requested_remote
        })
}

// ======================================================================
// 入口 / HTML / 消息
// ======================================================================

/// Read the same selected shell as production, then add development-only hooks.
fn load_html_template(
    styles: &[String],
    root: &Path,
    template: Option<&Path>,
    base_path: &str,
    mount: Option<&str>,
    federation_bootstrap: bool,
) -> std::io::Result<String> {
    let template = wake_html::load_template(root, template)?;
    Ok(render_dev_html(
        styles,
        &template,
        base_path,
        mount,
        federation_bootstrap,
    ))
}

fn default_html(base_path: &str, mount: Option<&str>, federation_bootstrap: bool) -> String {
    render_dev_html(
        &[],
        &wake_html::default_shell(),
        base_path,
        mount,
        federation_bootstrap,
    )
}

fn render_dev_html(
    styles: &[String],
    template: &str,
    base_path: &str,
    mount: Option<&str>,
    federation_bootstrap: bool,
) -> String {
    let mut template = template.to_owned();
    let mount = format!("\"{}\"", json_escape(mount.unwrap_or("")));
    wake_html::inject_head(
        &mut template,
        &format!(
            "<script>window.__WAKE_MOUNT__={mount}</script><script src=\"/__wake/client.js\"></script>"
        ),
    );
    // Retain compatibility with shells that already reference the development entry.
    let scripts = if template.contains("bundle.js") {
        Vec::new()
    } else {
        vec!["bundle.js".to_string()]
    };
    let mut html = wake_html::generate(
        Some(&template),
        &wake_html::HtmlInputs {
            scripts: &scripts,
            styles,
            public_path: base_path,
        },
    );
    if base_path != "/" {
        html = html.replace(
            "src=\"/bundle.js\"",
            &format!("src=\"{base_path}bundle.js\""),
        );
    }
    if federation_bootstrap {
        inject_federation_bootstrap(&mut html, base_path);
    }
    html
}

fn inject_federation_bootstrap(html: &mut String, base_path: &str) {
    let Some(bundle_position) = html.find("bundle.js") else {
        return;
    };
    let Some(script_start) = html[..bundle_position].rfind("<script") else {
        return;
    };
    let Some(relative_tag_end) = html[script_start..].find('>') else {
        return;
    };
    let tag_end = script_start + relative_tag_end;
    let Some(relative_script_end) = html[tag_end..].find("</script>") else {
        return;
    };
    let script_end = tag_end + relative_script_end + "</script>".len();
    html.replace_range(
        script_start..script_end,
        &format!(
            "<script type=\"module\" src=\"{base_path}@wake/federation/bootstrap.mjs\"></script>"
        ),
    );
}

#[derive(Debug, Serialize)]
#[serde(tag = "type")]
enum LiveReloadMessage<'a> {
    #[serde(rename = "ready")]
    Ready,
    #[serde(rename = "reload")]
    Reload { mount: &'a str },
    #[serde(rename = "module")]
    Module {
        mount: &'a str,
        from: &'a str,
        to: &'a str,
        id: u32,
        url: &'a str,
    },
    #[serde(rename = "style")]
    Style {
        mount: &'a str,
        from: &'a str,
        to: &'a str,
    },
    #[serde(rename = "error")]
    Error { message: &'a str, mount: &'a str },
}

fn encode_live_reload(message: LiveReloadMessage<'_>) -> String {
    serde_json::to_string(&message).expect("Live Reload messages contain only serializable strings")
}

fn msg_ready() -> String {
    encode_live_reload(LiveReloadMessage::Ready)
}

fn msg_error(err: &str, mount: Option<&str>) -> String {
    encode_live_reload(LiveReloadMessage::Error {
        message: err,
        mount: mount.unwrap_or(""),
    })
}

fn msg_reload(mount: Option<&str>) -> String {
    encode_live_reload(LiveReloadMessage::Reload {
        mount: mount.unwrap_or(""),
    })
}

fn module_hot_enabled() -> bool {
    std::env::var("WAKE_DEV_MODULE_HOT").as_deref() != Ok("0")
}

// The script and its announcement are published in the same mount transaction.
// A superseded request misses its versioned URL and the client reloads.
fn module_update(
    previous: &PublishedMountGeneration,
    next: &mut BundleState,
    html: &str,
    base: &str,
) -> Option<String> {
    let current = next.hot.as_ref()?;
    let old = previous.bundle.hot.as_ref()?;
    if previous.html != html
        || previous.bundle.error.is_some()
        || next.error.is_some()
        || previous.bundle.assets != next.assets
        || !previous.bundle.hot_files.keys().eq(next.hot_files.keys())
    {
        return None;
    }
    let (id, factory) = current.replacement(old)?;
    let from = &old.token;
    let to = &current.token;
    let file = format!("__wake/patch-{from}-{to}.js");
    let files = serde_json::to_string(&next.hot_files).ok()?;
    let code =
        format!("\"use strict\";\nwindow.__wakeApply({from:?},{to:?},{id},{files},{factory});\n");
    let message = encode_live_reload(LiveReloadMessage::Module {
        mount: "",
        from,
        to,
        id,
        url: &format!("{base}{file}"),
    });
    next.patch = Some((file, code));
    Some(message)
}

fn style_update(
    previous: &PublishedMountGeneration,
    next: &BundleState,
    html: &str,
    base: &str,
) -> Option<String> {
    let old = &previous.bundle;
    let runtime = old.runtime_style.is_some();
    let from = old.entry_style.as_ref().or(old.runtime_style.as_ref())?;
    let to = next.entry_style.as_ref().or(next.runtime_style.as_ref())?;
    if from == to
        || old.error.is_some()
        || runtime != next.runtime_style.is_some()
        || !old.same_chunks(next)
        || old.assets.len() != next.assets.len()
        || !old.assets.contains_key(from)
        || !next.assets.contains_key(to)
        || old
            .assets
            .iter()
            .any(|(name, bytes)| name != from && next.assets.get(name) != Some(bytes))
    {
        return None;
    }
    // Compare every byte around one emitted reference. Do not accept a
    // changed factory or a second reference to a sheet still in use.
    let single_change = |old: &str, new: &str, before: &str, after: &str| {
        let (Some((left, right)), Some((head, tail))) =
            (old.split_once(before), new.split_once(after))
        else {
            return false;
        };
        left == head && right == tail && !right.contains(before) && !tail.contains(after)
    };
    if runtime {
        if previous.html != html
            || !single_change(
                std::str::from_utf8(old.entry_source()).ok()?,
                std::str::from_utf8(next.entry_source()).ok()?,
                &serde_json::to_string(from).ok()?,
                &serde_json::to_string(to).ok()?,
            )
        {
            return None;
        }
    } else {
        let link = |path: &str| format!(r#"<link rel="stylesheet" href="{base}{path}">"#);
        if old.entry_source() != next.entry_source()
            || !single_change(&previous.html, html, &link(from), &link(to))
        {
            return None;
        }
    }
    let from = format!("{base}{from}");
    let to = format!("{base}{to}");
    Some(encode_live_reload(LiveReloadMessage::Style {
        mount: "",
        from: &from,
        to: &to,
    }))
}

// Each Bytes view owns the immutable generation it references. No request
// holds the publication guard while waiting for the socket to become writable.
struct JsPart(Arc<wake_bundler::DeferredChunk>, usize);
impl AsRef<[u8]> for JsPart {
    fn as_ref(&self) -> &[u8] {
        self.0.part(self.1).expect("existing JS part").as_bytes()
    }
}

fn paged_javascript_response(
    chunk: Arc<wake_bundler::DeferredChunk>,
    source_map_url: Option<&str>,
) -> HttpResponse {
    let size = chunk.byte_len() as u64;
    let parts = (0..).map_while(move |i| {
        chunk.part(i)?;
        Some(Ok::<_, std::io::Error>(web::Bytes::from_owner(JsPart(
            chunk.clone(),
            i,
        ))))
    });
    javascript_response(
        actix_web::body::SizedStream::new(size, futures_util::stream::iter(parts)),
        source_map_url,
    )
}

fn javascript_response<B: actix_web::body::MessageBody + 'static>(
    code: B,
    source_map_url: Option<&str>,
) -> HttpResponse {
    let mut response = HttpResponse::Ok();
    response
        .content_type("application/javascript; charset=utf-8")
        .insert_header(("Cache-Control", "no-cache"));
    if let Some(source_map_url) = source_map_url {
        response.insert_header(("SourceMap", source_map_url));
    }
    response.body(code)
}

fn federation_route_response(
    route: federation::FederationRoute,
    manifest: bool,
    head: bool,
) -> HttpResponse {
    let mut response = HttpResponse::Ok();
    response
        .content_type(route.mime)
        .insert_header((
            "Cache-Control",
            if manifest { "no-store" } else { "no-cache" },
        ))
        .insert_header(("Access-Control-Allow-Origin", "*"))
        .insert_header(("Cross-Origin-Resource-Policy", "cross-origin"))
        .insert_header(("Content-Length", route.bytes.len().to_string()));
    if let Some(source_map_url) = route.source_map_url {
        response.insert_header(("SourceMap", source_map_url));
    }
    if head {
        // `finish()` advertises an implicit zero-length body and Actix replaces the explicit
        // resource length with `0`. A sized empty stream preserves the GET representation length
        // on the wire while still yielding no response bytes for the HEAD preflight.
        response.body(actix_web::body::SizedStream::new(
            route.bytes.len() as u64,
            futures_util::stream::empty::<Result<web::Bytes, std::convert::Infallible>>(),
        ))
    } else {
        response.body(route.bytes)
    }
}

fn federation_gone_response(
    cursor: federation::FederationSnapshotCursor,
    expired_build_id: wake_federation_contract::BuildId,
    head: bool,
) -> HttpResponse {
    let control = DevLeaseMessage::full_reload(
        cursor.remote.clone(),
        cursor.current_build_id.clone(),
        cursor.generation,
        Some(expired_build_id.clone()),
        DevLeaseReloadReason::BuildGone,
    );
    let body = serde_json::to_vec(&control).expect("typed Federation control must serialize");
    let mut response = HttpResponse::Gone();
    response
        .content_type("application/json; charset=utf-8")
        .insert_header(("Cache-Control", "no-store"))
        .insert_header(("Access-Control-Allow-Origin", "*"))
        .insert_header((
            "Access-Control-Expose-Headers",
            FEDERATION_CONTROL_EXPOSE_HEADERS,
        ))
        .insert_header(("Cross-Origin-Resource-Policy", "cross-origin"))
        .insert_header((
            FEDERATION_CONTROL_HEADER,
            FEDERATION_DEV_LEASE_SCHEMA_VERSION,
        ))
        .insert_header((FEDERATION_ACTION_HEADER, "full-reload"))
        .insert_header((FEDERATION_REMOTE_HEADER, cursor.remote.as_str()))
        .insert_header((
            FEDERATION_CURRENT_BUILD_HEADER,
            cursor.current_build_id.as_str(),
        ))
        .insert_header((FEDERATION_GENERATION_HEADER, cursor.generation.to_string()))
        .insert_header((FEDERATION_EXPIRED_BUILD_HEADER, expired_build_id.as_str()))
        .insert_header((FEDERATION_REASON_HEADER, "build-gone"))
        .insert_header(("Content-Length", body.len().to_string()));
    if head {
        response.body(actix_web::body::SizedStream::new(
            body.len() as u64,
            futures_util::stream::empty::<Result<web::Bytes, std::convert::Infallible>>(),
        ))
    } else {
        response.body(body)
    }
}

fn msg_federation_update(update: &DevUpdate) -> Result<String, serde_json::Error> {
    serde_json::to_string(update)
}

fn emit_federation_server_event(update: &DevUpdate, handler: Option<&EventHandler>) {
    let Some(handler) = handler else { return };
    handler(ServerEvent::FederationUpdated {
        remote: update.remote.as_str().to_owned(),
        old_build_id: update
            .old_build_id
            .as_ref()
            .map(|build_id| build_id.as_str().to_owned()),
        new_build_id: update.new_build_id.as_str().to_owned(),
        changed_exposes: update
            .changed_exposes
            .iter()
            .map(|expose| expose.as_str().to_owned())
            .collect(),
        types_hash: update.types_hash.clone(),
        action: update.action,
    });
}

fn publish_federation_build_update(
    update: &DevUpdate,
    mount: Option<&str>,
    federation_tx: &broadcast::Sender<String>,
    local_tx: &broadcast::Sender<String>,
    event_handler: Option<&EventHandler>,
) {
    if let Ok(message) = msg_federation_update(update) {
        let _ = federation_tx.send(message.clone());
        match update.action {
            DevUpdateAction::FullReload => {
                let _ = local_tx.send(msg_reload(mount));
            }
            DevUpdateAction::IsolatedRemount => {
                // The local preview shares the browser-update socket. Forward the same valid
                // Federation frame so its broker can remount without affecting remote consumers
                // connected to the dedicated Federation transport.
                let _ = local_tx.send(message);
            }
            DevUpdateAction::TypesOnly => {}
        }
    }
    emit_federation_server_event(update, event_handler);
}

fn json_escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 8);
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out
}

/// Live Reload 浏览器端运行时：连接 WS，处理整页刷新 / error overlay / 断连重连。
const CLIENT_RUNTIME_TEMPLATE: &str = r#"(function () {
  var overlay;
  function ensureOverlay() {
    if (!overlay) {
      overlay = document.createElement("div");
      overlay.id = "__wake_overlay";
      overlay.style.cssText =
        "position:fixed;inset:0;background:rgba(20,0,0,.93);color:#ffd9d9;" +
        "font:13px/1.6 ui-monospace,Menlo,Consolas,monospace;padding:28px;" +
        "white-space:pre-wrap;overflow:auto;z-index:2147483647";
      document.body.appendChild(overlay);
    }
    return overlay;
  }
  function showError(msg) {
    var o = ensureOverlay();
    o.textContent = "⚠ wake 构建错误\n\n" + msg;
    o.style.display = "block";
  }
  function clearError() { if (overlay) overlay.style.display = "none"; }
  var pendingStyle;
  function discardStyle() {
    if (!pendingStyle) return;
    var link = pendingStyle.link;
    pendingStyle = null;
    link.onload = link.onerror = null;
    link.remove();
  }
  function styleFallback() {
    discardStyle();
    location.reload();
  }
  function replaceStyle(message) {
    var from = new URL(message.from, location.href);
    var to = new URL(message.to, location.href);
    if (from.origin !== location.origin || to.origin !== location.origin) return styleFallback();
    // A -> B -> C while B is loading: keep A active and replace only B.
    var prior = pendingStyle;
    if (prior) {
      if (prior.to !== from.href) return styleFallback();
      discardStyle();
    }
    var current = prior ? prior.from : from.href;
    function matchingLinks() {
      return Array.from(document.querySelectorAll('link[rel="stylesheet"]'))
        .filter(function (link) { return link.href === current || link.href === to.href; });
    }
    var links = matchingLinks();
    var old = links[0];
    if (links.length !== 1 || old.href !== current || old.disabled || old.integrity ||
        (prior && prior.old !== old)) return styleFallback();
    if (current === to.href) return;
    var next = old.cloneNode(false);
    pendingStyle = { old: old, link: next, from: current, to: to.href };
    // A downloaded candidate cannot participate in the cascade until it wins.
    next.media = "not all";
    next.onload = function () {
      if (!pendingStyle || pendingStyle.link !== next) return;
      // Application code can move, replace or duplicate either link during the download.
      var pair = matchingLinks();
      if (pair.length !== 2 || pair[0] !== old || pair[1] !== next ||
          next.previousElementSibling !== old || old.href !== current || next.href !== to.href ||
          old.disabled || old.integrity || next.disabled || next.integrity) return styleFallback();
      pendingStyle = null;
      next.onload = next.onerror = null;
      if (old.hasAttribute("media")) next.media = old.media;
      else next.removeAttribute("media");
      old.remove();
    };
    next.onerror = function () {
      if (pendingStyle && pendingStyle.link === next) styleFallback();
    };
    next.href = to.href;
    old.after(next);
  }
  function handleFederationUpdate(message) {
    var broker = window[Symbol.for("wake.federation.v1")];
    if (!broker || typeof broker.applyDevUpdate !== "function") {
      if (message.action === "types-only") { clearError(); return; }
      location.reload();
      return;
    }
    var update;
    try {
      update = broker.applyDevUpdate(message);
    } catch (error) {
      console.error("[Wake Federation] rejected development update", error);
      location.reload();
      return;
    }
    clearError();
    if (update.action === "types-only") return;
    if (update.action === "full-reload") { location.reload(); return; }
    if (update.action === "isolated-remount" && typeof CustomEvent === "function" &&
        typeof window.dispatchEvent === "function") {
      window.dispatchEvent(new CustomEvent("wake:federation:isolated-remount", { detail: update }));
      return;
    }
    location.reload();
  }
  function connect() {
    var proto = location.protocol === "https:" ? "wss" : "ws";
    var mount = window.__WAKE_MOUNT__ || "";
    var ws = new WebSocket(proto + "://" + location.host + "__WAKE_LIVE_RELOAD_ENDPOINT__?mount=" + encodeURIComponent(mount));
    ws.onmessage = function (e) {
      var m;
      try { m = JSON.parse(e.data); } catch (_) { return; }
      if (m.mount != null && m.mount !== mount) return;
      if (m.type === "reload") discardStyle();
      if (m.schemaVersion === "wake.federation.dev-update.v1") { handleFederationUpdate(m); }
      else if (m.type === "reload") { clearError(); location.reload(); }
      else if (m.type === "module") {
        clearError();
        if (window.__wakeUpdate) window.__wakeUpdate(m); else location.reload();
      }
      else if (m.type === "style") { clearError(); replaceStyle(m); }
      else if (m.type === "error") { showError(m.message); }
      else if (m.type === "ready") { clearError(); }
    };
    ws.onclose = function () { setTimeout(connect, 1000); };
    ws.onerror = function () { try { ws.close(); } catch (_) {} };
  }
  connect();
})();
"#;

fn client_runtime() -> String {
    let mut client = String::new();
    if module_hot_enabled() {
        client.push_str(include_str!("module_hot.js"));
    }
    client.push_str(
        &CLIENT_RUNTIME_TEMPLATE.replace("__WAKE_LIVE_RELOAD_ENDPOINT__", LIVE_RELOAD_ENDPOINT),
    );
    client
}

#[cfg(test)]
mod tests;

#[cfg(test)]
mod static_serving_tests {
    use super::*;

    #[test]
    fn spa_fallback_only_for_extensionless_paths() {
        // 带扩展名 → 视为文件请求，未命中应 404（而非返回 HTML）
        assert!(looks_like_file("a.page.1234.js"));
        assert!(looks_like_file("assets/logo.png"));
        assert!(looks_like_file("styles.css"));
        // 前端路由 → 回退 SPA
        assert!(!looks_like_file("users/1"));
        assert!(!looks_like_file("about"));
        assert!(!looks_like_file(""));
        // 目录形式的路径也按路由处理
        assert!(!looks_like_file("docs/getting-started"));
    }

    #[test]
    fn mime_covers_dev_common_types() {
        assert!(mime_for("a.js").contains("javascript"));
        assert!(mime_for("a.mjs").contains("javascript"));
        assert_eq!(mime_for("a.css"), "text/css; charset=utf-8");
        assert_eq!(mime_for("a.png"), "image/png");
        assert_eq!(mime_for("a.svg"), "image/svg+xml");
        assert_eq!(mime_for("a.woff2"), "font/woff2");
        assert!(mime_for("a.json").contains("json"));
        // 未知扩展名不猜测
        assert_eq!(mime_for("a.xyz"), "application/octet-stream");
    }

    #[test]
    fn public_file_is_served_and_traversal_is_blocked() {
        let dir = std::env::temp_dir().join("wake_dev_public_test");
        let pubdir = dir.join("public");
        std::fs::create_dir_all(pubdir.join("sub")).unwrap();
        std::fs::write(pubdir.join("note.txt"), b"HELLO").unwrap();
        std::fs::write(pubdir.join("sub").join("a.css"), b".x{}").unwrap();
        // 目录外的敏感文件
        std::fs::write(dir.join("secret.txt"), b"SECRET").unwrap();

        let (bytes, ct) = read_public_file(&pubdir, "note.txt").expect("应能读到 public 文件");
        assert_eq!(bytes, b"HELLO");
        assert_eq!(
            read_public_file(&pubdir, "assets/public/note.txt")
                .unwrap()
                .0,
            b"HELLO"
        );
        assert!(read_public_file(&pubdir, "assets/public/../secret.txt").is_none());
        assert!(ct.contains("text/plain"));

        let (_, ct2) = read_public_file(&pubdir, "sub/a.css").expect("子目录也应可读");
        assert!(ct2.contains("text/css"));

        // 目录穿越必须被拒（否则 dev server 可读到项目任意文件）
        assert!(
            read_public_file(&pubdir, "../secret.txt").is_none(),
            "目录穿越应被拒绝"
        );
        assert!(read_public_file(&pubdir, "nope.txt").is_none());
        // 目录本身不是文件
        assert!(read_public_file(&pubdir, "sub").is_none());

        let _ = std::fs::remove_dir_all(&dir);
    }
}
struct StartedServer {
    url: String,
    handle: actix_web::dev::ServerHandle,
    federation_senders: BTreeMap<String, broadcast::Sender<String>>,
    event_handler: Option<EventHandler>,
}

struct ServerInner {
    url: String,
    handle: actix_web::dev::ServerHandle,
    stop: Arc<StopSignal>,
    join: Mutex<Option<JoinHandle<std::io::Result<()>>>>,
    closed: AtomicBool,
    federation_senders: BTreeMap<String, broadcast::Sender<String>>,
    event_handler: Option<EventHandler>,
}

#[derive(Clone)]
pub struct ServerHandle {
    inner: Arc<ServerInner>,
}

impl ServerHandle {
    pub fn url(&self) -> &str {
        &self.inner.url
    }

    /// Publish a validated, versioned federation update to connected WebSocket clients.
    ///
    /// Classification is intentionally supplied by the artifact coordinator. The dev server does
    /// not infer whether a declaration-only sync, isolated remount, or page reload is safe from a
    /// filesystem event alone.
    pub fn publish_federation_update(&self, update: DevUpdate) -> std::io::Result<()> {
        let update = update.normalized();
        update
            .validate()
            .map_err(|error| std::io::Error::new(std::io::ErrorKind::InvalidInput, error))?;
        let message = msg_federation_update(&update)
            .map_err(|error| std::io::Error::new(std::io::ErrorKind::InvalidData, error))?;
        let sender = self
            .inner
            .federation_senders
            .get(update.remote.as_str())
            .ok_or_else(|| {
                std::io::Error::new(
                    std::io::ErrorKind::InvalidInput,
                    format!(
                        "Federation remote `{}` is not mounted by this Wake dev server",
                        update.remote
                    ),
                )
            })?;
        emit_federation_server_event(&update, self.inner.event_handler.as_ref());
        // A publisher remains successful when no browser is connected yet; future subscribers
        // receive subsequent generations and the caller still gets its structured server event.
        let _ = sender.send(message);
        Ok(())
    }

    /// Request shutdown without joining worker threads. Safe for language-runtime finalizers.
    pub fn request_close(&self) {
        self.inner.stop.request();
        if !self.inner.closed.swap(true, Ordering::AcqRel) {
            let handle = self.inner.handle.clone();
            if std::thread::Builder::new()
                .name("wake-dev-shutdown".to_string())
                .spawn(move || {
                    actix_web::rt::System::new().block_on(handle.stop(false));
                })
                .is_err()
            {
                self.inner.closed.store(false, Ordering::Release);
            }
        }
    }

    pub fn close(&self) -> std::io::Result<()> {
        if !self.inner.closed.swap(true, Ordering::AcqRel) {
            self.inner.stop.request();
            actix_web::rt::System::new().block_on(self.inner.handle.stop(false));
        }
        self.join()
    }

    pub fn wait(&self) -> std::io::Result<()> {
        self.join()
    }

    fn join(&self) -> std::io::Result<()> {
        let mut join = self
            .inner
            .join
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        match join.take() {
            Some(join) => join
                .join()
                .map_err(|_| std::io::Error::other("Wake dev server thread panicked"))?,
            None => Ok(()),
        }
    }
}

impl Drop for ServerInner {
    fn drop(&mut self) {
        self.stop.request();
        if !self.closed.swap(true, Ordering::AcqRel) {
            let handle = self.handle.clone();
            let _ = std::thread::Builder::new()
                .name("wake-dev-shutdown".to_string())
                .spawn(move || {
                    actix_web::rt::System::new().block_on(handle.stop(false));
                });
        }
    }
}

/// Standalone entries prune unused ESM exports while retaining side effects and
/// live bindings. Mounted applications and federation keep their own profiles.
pub fn start(root: &Path, port: u16, options: ServeOptions) -> std::io::Result<ServerHandle> {
    let entry_options = EntryOptions {
        tree_shaking: !options.federation.enabled
            && options.mounts.is_empty()
            && options.deferred_mounts.is_empty(),
        ..EntryOptions::default()
    };
    start_with_entry_options(root, port, options, entry_options)
}

/// Start a server with an explicit build profile for its primary entry.
pub fn start_with_entry_options(
    root: &Path,
    port: u16,
    options: ServeOptions,
    entry_options: EntryOptions,
) -> std::io::Result<ServerHandle> {
    let root = root.to_path_buf();
    let stop = Arc::new(StopSignal::new());
    let thread_stop = Arc::clone(&stop);
    let (started_tx, started_rx) = mpsc::channel();
    let error_tx = started_tx.clone();
    let join = std::thread::Builder::new()
        .name("wake-dev-server".to_string())
        .spawn(move || {
            let result = run_server(&root, port, options, entry_options, started_tx, thread_stop);
            if let Err(error) = &result {
                let _ = error_tx.send(Err(error.to_string()));
            }
            result
        })?;
    let started = started_rx
        .recv()
        .map_err(|_| std::io::Error::other("Wake dev server exited during startup"))?
        .map_err(std::io::Error::other)?;
    Ok(ServerHandle {
        inner: Arc::new(ServerInner {
            url: started.url,
            handle: started.handle,
            stop,
            join: Mutex::new(Some(join)),
            closed: AtomicBool::new(false),
            federation_senders: started.federation_senders,
            event_handler: started.event_handler,
        }),
    })
}

#[cfg(test)]
mod proxy_timeout_tests;
