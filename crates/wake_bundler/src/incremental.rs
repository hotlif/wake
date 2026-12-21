//! # 增量 + 并行打包（引擎接入，PLAN §3.2 / DESIGN §10.3、§10.6）
//!
//! 把 `parse`、`optimize`、`emit_body` 与 `source_map_facts` 接入 wake_turbo 引擎，实现：
//! - **第二遍构建全管线缓存命中**（内容/依赖未变 → 各阶段浅绿命中，零重执行）；
//! - **Scan 全并行**（DESIGN §10.6）：**分层 BFS**，每层用工作窃取执行器 `par_request` 并行 parse；
//!   optimize/body 阶段同样并行。
//! - 单次构建仅在关闭 Source Map 且没有持久缓存时省略映射采集。保留会话和持久缓存始终
//!   保有完整映射事实。两种发射路径的代码、请求字节范围与运行时绑定必须一致。
//!
//! ## cycle-safe 说明
//!
//! 任务按 parse → optimize → body → optional map 单向依赖，**无环**。模块*依赖*图的循环由
//! 驱动层 BFS 的逻辑模块身份去重集合处理，
//! 不会造成任务图环 / single-flight 死锁。故并行 scan **不需要 SCC 成组**（那是「full scan-as-tasks」
//! 递归请求路线才需要的，此处务实绕开）。
//!
//! ## 缓存与并行的确定性
//!
//! id 分配走确定性 BFS（层序 + 依赖序），`par_request` 保序返回 → 两遍相同构建 id 相同 →
//! linker cell 稳定 → 缓存命中不受并行影响。

mod analysis;
mod aot_imports;
mod assets;
mod cache_conversion;
mod components;
mod federation_factories;
mod federation_runtime;
mod isolated_chunks;
mod jobs;
mod packing;
mod portable;
mod source_map;
mod styles;

use assets::finish_assets;
use cache_conversion::{
    cached_dep_to_parsed, cached_liveness_to_runtime, cached_mappings_from_module,
    cached_request_kind, generated_module_requests_are_valid, import_use_to_cached,
    module_metadata_from_cache, module_request_kind, parsed_dep_to_cached,
    runtime_liveness_to_cached,
};
use federation_runtime::{
    RuntimeLayout, append_federation_asset_context, append_federation_expose_export,
    append_federation_runtime_bridge, append_federation_shared_bridge,
    append_typed_runtime_services, scope_federation_async_runtime, scope_federation_entry_runtime,
};
pub(crate) use jobs::PublicationStore;
use jobs::update_input;
use source_map::MapPass;
pub(crate) use source_map::map_source_name;
use styles::{build_style_artifacts, sort_styles};

use std::borrow::Cow;
use std::collections::{BTreeMap, BTreeSet};
use std::hash::{Hash, Hasher};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use crossbeam_utils::CachePadded;
use wake_cache::{
    BuildCache, CacheLoadOutcome, CachedModuleMappings, CachedRetainedRequest, ModuleSummary,
};
use wake_common::{
    Diagnostic, FileSystem, FxHashMap, FxHashSet, Interner, Label, Severity, Span, fs::normalize,
};
use wake_compiler_core::{
    CompilerBackend, CompilerDiagnostic, CompilerMappings, CompilerStage as CoreCompilerStage,
    GeneratedModuleRequest as CoreGeneratedModuleRequest,
    GeneratedModuleRequestRole as CoreGeneratedModuleRequestRole, LifetimeMode,
    MapMode as CompilerMapMode, ModuleFinalizeFacts, ModuleRequestKind as CoreModuleRequestKind,
    OptimizeLinkFacts, OptimizeOptions as CompilerOptimizeOptions,
    OptimizedModule as CompilerOptimizedModule, ParseInput as CompilerParseInput,
    ParsedDependencyKind as CoreParsedDependencyKind, ParsedModule as CompilerParsedModule,
    PreparedDefines, RuntimeNames as CompilerRuntimeNames, TransformEdits,
};
use wake_ecma_ast::{DependencyKind, ModuleAst, Program, SourceType};
use wake_ecma_codegen::{
    GeneratedModuleRequest, GeneratedModuleRequestRole, GeneratedModuleRuntimeCapabilities,
    GeneratedModuleRuntimeNames, Mapping, ModuleMappings, ModuleRequestKind,
};
use wake_ecma_minify::LinkerExportStar;
use wake_ecma_transform::TargetEnv;
use wake_federation_contract::ErrorCode as FederationErrorCode;
use wake_graph::{
    ExportStarResolution, ImportUse, LiveResult, ModuleLiveness, collect_module_liveness,
    collect_static_uses, compute_export_star_plans, compute_live_keep,
};
use wake_resolver::{
    ModuleIdentity, ResolutionEnvironment, ResolutionProfile, ResolveError, ResolveOptions,
    Resolver,
};
use wake_turbo::{Engine, Executor, TaskArg, TaskId, Vc, global_executor, query};
use xxhash_rust::xxh3::xxh3_64_with_seed;

use crate::chunk::{ChunkGraph, ModuleEdges, compute_chunk_graph};
use crate::concat::{ConcatBlockInfo, scan_concat_block_info};
use crate::loader::{
    LoadOptions, Loaded, crab_component_package_dir, is_asset_path, load_source, push_js_string,
};
use crate::{
    BuildOutput, BuildPlatform, ChunkKind, ModuleFormat, ModuleRequestKey, OutputAsset,
    OutputChunk, POSTLUDE, POSTLUDE_COMMONJS, PRELUDE, PRELUDE_ASYNC, ResolvedModuleRequest,
    path_to_slash,
};

/// 内容输入 cell 的类型：文件源码文本（`Arc<str>`，指纹 = 内容 hash）。
type Content = Arc<str>;

type WorkerArtifacts = FxHashMap<PathBuf, Arc<CachedWorker>>;

enum CacheDestination {
    Build(PathBuf),
    Worker(PathBuf),
}

impl CacheDestination {
    fn path(&self) -> &Path {
        match self {
            Self::Build(path) | Self::Worker(path) => path,
        }
    }

    fn load(&self) -> CacheLoadOutcome {
        match self {
            Self::Build(path) => BuildCache::load(path),
            Self::Worker(path) => BuildCache::load_worker(path),
        }
    }

    fn store(
        &self,
        cache: &mut BuildCache,
    ) -> Result<wake_cache::CacheStoreReport, wake_cache::CacheStoreError> {
        match self {
            Self::Build(path) => cache.store(path),
            Self::Worker(path) => cache.store_worker(path),
        }
    }

    fn record_store(
        &self,
        stored: Result<wake_cache::CacheStoreReport, wake_cache::CacheStoreError>,
        cache_warnings: &mut Vec<String>,
    ) {
        match stored {
            Ok(report) => {
                if report.repaired_corrupt_latest {
                    cache_warnings.push("已原子替换损坏的持久化缓存文件".to_string());
                }
                if report.dropped_conflicts > 0 {
                    cache_warnings.push(format!(
                        "并发写入存在冲突，已丢弃 {} 组不一致缓存事实",
                        report.dropped_conflicts
                    ));
                }
            }
            Err(error) => {
                cache_warnings.push(match self {
                    CacheDestination::Build(_) => {
                        format!("写入持久化缓存失败：{error}；内存缓存保持待写，后续构建将重试")
                    }
                    CacheDestination::Worker(_) => format!("写入 Worker 模块缓存失败：{error}"),
                });
            }
        }
    }

    fn warning(&self, warnings: Vec<String>) -> Option<Diagnostic> {
        if warnings.is_empty() {
            return None;
        }
        let mut diagnostic = Diagnostic::warning("持久化构建缓存出现问题；本次构建已继续")
            .with_code("WAKE_CACHE")
            .with_path(self.path().to_string_lossy().into_owned());
        for warning in warnings {
            diagnostic = diagnostic.with_note(warning);
        }
        Some(diagnostic)
    }
}

struct CachedWorker {
    target_identity: PathBuf,
    options: crate::BuildOptions,
    inputs: crate::worker_inputs::WorkerInputs,
    name: String,
    // Owner IDs are assigned by the current parent graph on every use.
    files: Vec<(String, Vec<u8>)>,
    diagnostics: Vec<Diagnostic>,
}

fn push_cache_warning(diagnostics: &mut Vec<Diagnostic>, warning: Diagnostic) {
    if let Some(existing) = diagnostics
        .iter_mut()
        .find(|d| d.code.as_deref() == Some("WAKE_CACHE"))
    {
        if let Some(path) = warning.path {
            existing.notes.push(path);
        }
        existing.notes.extend(warning.notes);
    } else {
        diagnostics.push(warning);
    }
}

/// 「说明符 → 内部模块 id」映射（dep 顺序确定，指纹稳定）。
type DepIds = Vec<ResolvedModuleRequest>;
type LoadedResult = (
    u32,
    PathBuf,
    std::io::Result<Arc<Loaded>>,
    FederationResolutionContext,
);

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum FederationResolutionContext {
    Broker,
    SharedFallback,
}

enum ResolutionTarget {
    Unassigned(ModuleIdentity),
    Assigned(u32),
    /// First edge to an ID allocated by the ordered read collector.
    First(u32),
}

enum ResolveResult {
    /// A previous successful load with no federation context to reconcile.
    Loaded(u32),
    Internal {
        path: PathBuf,
        target: ResolutionTarget,
        /// One-shot cold builds may prove an exact relative file while reading it. Carry that
        /// immutable loader result into the next BFS layer instead of reopening the same file.
        prefetched: Option<Arc<Loaded>>,
    },
    External(String),
    Federation(String),
    Shared {
        specifier: String,
        share_key: String,
        scope: String,
    },
    ForbiddenFederation(String),
    Error(ResolveError),
}
type CodegenExecCounts = Arc<[CachePadded<AtomicU64>]>;

/// I/O 小任务的目标批次数：既给工作窃取留出余量，又避免为数千个小文件逐个分配
/// `Job`、逐个经 channel 回传。最终顺序仍由调用方的索引槽位恢复。
const IO_BATCHES_PER_WORKER: usize = 4;
const CPU_BATCHES_PER_WORKER: usize = 32;
const CODEGEN_COUNTER_SHARDS: usize = 64;

fn new_codegen_exec_counts() -> CodegenExecCounts {
    (0..CODEGEN_COUNTER_SHARDS)
        .map(|_| CachePadded::new(AtomicU64::new(0)))
        .collect::<Vec<_>>()
        .into()
}

fn codegen_exec_count(counts: &[CachePadded<AtomicU64>]) -> u64 {
    counts
        .iter()
        .map(|count| count.load(Ordering::Relaxed))
        .sum()
}

fn io_batch_limit(workers: usize, exact_files: usize) -> usize {
    if cfg!(windows) {
        // Opening a large frontier of distinct files can leave most workers waiting on I/O.
        // Count actual reads after deduplication, not edges or ordinary resolver probes.
        let batches = (exact_files / 32).clamp(8, 24);
        workers.min(batches)
    } else {
        workers.saturating_mul(IO_BATCHES_PER_WORKER)
    }
}

fn into_bounded_batches<T>(items: Vec<T>, max_batches: usize) -> Vec<Vec<T>> {
    if items.is_empty() {
        return Vec::new();
    }
    let batch_count = items.len().min(max_batches.max(1));
    let batch_size = items.len().div_ceil(batch_count);
    let mut items = items.into_iter();
    std::iter::from_fn(|| {
        let batch: Vec<T> = items.by_ref().take(batch_size).collect();
        (!batch.is_empty()).then_some(batch)
    })
    .collect()
}

#[cfg(test)]
thread_local! {
    static EXACT_CANDIDATES: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    #[cfg(windows)]
    static EXACT_GENERAL_JOINS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    static EXACT_DUPLICATE_PAYLOADS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// Return the literal candidate for the narrow resolve+load fusion fast path.
/// Within one frontier, a successfully loaded file needs only one candidate
/// computation per exact (issuer directory, relative specifier) spelling.
///
/// Relative specifiers are resolved before aliases in `wake_resolver`; requiring an explicit,
/// non-empty extension excludes extension completion and directory entry selection. A failed
/// read is never authoritative: the caller must fall back to the regular resolver so TS twins,
/// directory indexes and canonical diagnostics retain their existing behavior.
fn exact_relative_file_candidate(specifier: &str, from_dir: &Path) -> Option<PathBuf> {
    #[cfg(test)]
    EXACT_CANDIDATES.set(EXACT_CANDIDATES.get() + 1);
    let path = Path::new(specifier);
    let explicit_relative = specifier.starts_with("./") || specifier.starts_with("../");
    (explicit_relative
        && path
            .extension()
            .is_some_and(|extension| !extension.is_empty()))
    .then(|| {
        #[cfg(windows)]
        if let Some(candidate) = join_drive_candidate(from_dir, specifier) {
            return candidate;
        }
        #[cfg(all(test, windows))]
        EXACT_GENERAL_JOINS.set(EXACT_GENERAL_JOINS.get() + 1);
        normalize(&from_dir.join(path))
    })
}

/// A normalized drive directory is already the prefix of the result. Trim
/// leading parents on the borrowed string and allocate only the final path.
/// Other prefixes, mixed separators and traversal past the root use normalize.
#[cfg(windows)]
fn join_drive_candidate(from_dir: &Path, specifier: &str) -> Option<PathBuf> {
    let mut base = from_dir.to_str()?;
    let &[drive, b':', b'\\', ..] = base.as_bytes() else {
        return None;
    };
    if !drive.is_ascii_uppercase()
        || base[3..].contains(['/', ':'])
        || base[3..]
            .split('\\')
            .any(|part| matches!(part, "" | "." | ".."))
    {
        return None;
    }
    let mut tail = specifier.strip_prefix("./").unwrap_or(specifier);
    while let Some(child) = tail.strip_prefix("../") {
        base = base.rsplit_once('\\')?.0;
        tail = child;
    }
    if tail.contains(['\\', ':']) {
        return None;
    }
    let mut joined = String::with_capacity(base.len() + 1 + tail.len());
    joined.push_str(base);
    for part in tail.split('/') {
        if matches!(part, "" | "." | "..") {
            return None;
        }
        joined.push('\\');
        joined.push_str(part);
    }
    Some(joined.into())
}

/// 小模块的 parse/codegen 本身很快，逐模块穿过 `Executor` 的 boxed job + mpsc 会放大固定开销。
/// 外层每个任务处理一个连续小批次；`Engine::enter` 仍覆盖批内全部 query，结果按批次与批内顺序展平。
fn par_request_batched<T, F>(engine: &Arc<Engine>, exec: &Executor, requests: Vec<F>) -> Vec<T>
where
    T: Send + 'static,
    F: FnOnce() -> T + Send + 'static,
{
    let max_batches = exec.num_threads().saturating_mul(CPU_BATCHES_PER_WORKER);
    let batches: Vec<_> = into_bounded_batches(requests, max_batches)
        .into_iter()
        .map(|batch| {
            move || {
                batch
                    .into_iter()
                    .map(|request| request())
                    .collect::<Vec<_>>()
            }
        })
        .collect();
    engine
        .par_request(exec, batches)
        .into_iter()
        .flatten()
        .collect()
}

/// Only independent one-shot calls can run while the driver is
/// preparing inputs. Tracked jobs still require the complete input snapshot.
fn independent_batched<T, F>(
    engine: &Arc<Engine>,
    exec: &Executor,
    mut requests: impl Iterator<Item = F>,
    stream: bool,
) -> Vec<T>
where
    T: Send + 'static,
    F: FnOnce() -> T + Send + 'static,
{
    let workers = exec.num_threads();
    // A scan layer gives an upper bound. Cache hits and failed loads never submit work.
    let upper = requests.size_hint().1.unwrap_or(0);
    if !stream || workers <= 1 || upper < workers * 8 {
        return par_request_batched(engine, exec, requests.collect());
    }
    let width = upper.div_ceil(workers * 8);
    exec.parallel_produced(|submit| {
        loop {
            let batch = requests.by_ref().take(width).collect::<Vec<_>>();
            if batch.is_empty() {
                break;
            }
            let engine = Arc::clone(engine);
            submit(move || engine.enter(|| batch.into_iter().map(|run| run()).collect::<Vec<_>>()));
        }
    })
    .into_iter()
    .flatten()
    .collect()
}

// A confirmed run can be much longer than the memory window. Each job
// consumes its optimized arena during emission. Limit the number of pending
// jobs and commit their small results on the driver in original plan order.
// No worker waits for another worker or for the consumer to receive.
fn optimize_batches<S, T, F>(
    engine: &Arc<Engine>,
    exec: &Executor,
    indices: &[usize],
    stream: bool,
    state: &mut S,
    mut prepare: impl FnMut(&mut S, usize) -> F,
    mut merge: impl FnMut(&mut S, usize, T),
) where
    T: Send + 'static,
    F: FnOnce() -> T + Send + 'static,
{
    const WIDTH: usize = 16;
    let max_batches = exec.num_threads() * 8;
    if !stream || exec.num_threads() <= 1 || indices.len() <= WIDTH * max_batches {
        let requests = indices.iter().map(|&index| prepare(state, index));
        let results = independent_batched(engine, exec, requests, stream);
        for (&index, result) in indices.iter().zip(results) {
            merge(state, index, result);
        }
        return;
    }
    exec.parallel_produced(|submit| {
        let mut pending = std::collections::VecDeque::with_capacity(max_batches);
        let mut batches = indices.chunks(WIDTH);
        loop {
            while pending.len() < max_batches {
                let Some(batch) = batches.next() else { break };
                let jobs: Vec<_> = batch.iter().map(|&index| prepare(state, index)).collect();
                let engine = Arc::clone(engine);
                let (send, receive) = std::sync::mpsc::sync_channel(1);
                pending.push_back((batch, receive));
                submit(move || {
                    let results =
                        engine.enter(|| jobs.into_iter().map(|job| job()).collect::<Vec<_>>());
                    let _ = send.send(results);
                });
            }
            let Some((batch, receive)) = pending.pop_front() else {
                break;
            };
            for (&index, result) in batch.iter().zip(receive.recv().expect("optimizer batch")) {
                merge(state, index, result);
            }
        }
    });
}

// Untracked one-shot modules can be the last owners of the entire parsed tree.
// Move batches directly out of the table, and join all drops before engine drain.
fn release_modules<T: Send + 'static>(exec: &Executor, modules: FxHashMap<u32, T>) {
    let workers = exec.num_threads();
    if workers <= 1 || modules.len() < 4096 {
        return;
    }
    let width = modules.len().div_ceil(workers * 8);
    let mut records = modules.into_values();
    exec.parallel_produced(|submit| {
        while records.len() > 0 {
            let batch: Vec<_> = records.by_ref().take(width).collect();
            submit(move || drop(batch));
        }
    });
}

#[cfg(test)]
mod batching_tests {
    use super::*;

    #[test]
    #[cfg(not(target_arch = "wasm32"))]
    fn confirmed_run_drains_in_order_without_growing_the_pending_window() {
        let engine = Arc::new(Engine::new_one_shot());
        let exec = Executor::new(2);
        let indices = (0..1057).rev().collect::<Vec<_>>();
        let mut state = (0_usize, Vec::new());
        optimize_batches(
            &engine,
            &exec,
            &indices,
            true,
            &mut state,
            |(pending, results), index| {
                *pending += 1;
                assert!(*pending <= 256);
                assert_eq!(indices[results.len() + *pending - 1], index);
                move || index * 3
            },
            |(pending, results), index, value| {
                *pending -= 1;
                assert_eq!(index, indices[results.len()]);
                assert_eq!(value, index * 3);
                results.push(value);
            },
        );
        assert_eq!(state.0, 0);
        assert_eq!(state.1.len(), indices.len());
    }

    #[test]
    #[cfg(not(target_arch = "wasm32"))]
    fn one_shot_releases_every_owned_record_before_returning() {
        struct Owned(Arc<AtomicU64>, std::thread::ThreadId);
        impl Drop for Owned {
            fn drop(&mut self) {
                assert_ne!(self.1, std::thread::current().id());
                self.0.fetch_add(1, Ordering::Relaxed);
            }
        }
        let count = Arc::new(AtomicU64::new(0));
        let owner = std::thread::current().id();
        let modules: FxHashMap<_, _> = (0..8193_u32)
            .map(|id| (id, Owned(count.clone(), owner)))
            .collect();
        release_modules(&Executor::new(2), modules);
        assert_eq!(count.load(Ordering::Relaxed), 8193);
    }

    #[test]
    fn optimizer_batch_starts_before_last_request_is_prepared() {
        let engine = Arc::new(Engine::new_one_shot());
        let exec = Executor::new(2);
        let (tx, rx) = std::sync::mpsc::channel();
        let requests = (0..256).map(|index| {
            if index == 255 {
                rx.recv_timeout(std::time::Duration::from_secs(5)).unwrap();
            }
            let tx = tx.clone();
            move || {
                if index == 0 {
                    tx.send(()).unwrap();
                }
                index
            }
        });
        let results = independent_batched(&engine, &exec, requests, true);
        assert!(results.into_iter().eq(0..256));
    }

    #[test]
    fn filtered_parse_batches_overlap_preparation_and_preserve_miss_order() {
        let engine = Arc::new(Engine::new_one_shot());
        let exec = Executor::new(2);
        let (tx, rx) = std::sync::mpsc::channel();
        let requests = (0..256).filter_map(|index| {
            if index == 255 {
                rx.recv_timeout(std::time::Duration::from_secs(5)).unwrap();
            }
            if index % 3 != 1 {
                return None;
            }
            let tx = tx.clone();
            Some(move || {
                if index == 1 {
                    tx.send(()).unwrap();
                }
                index
            })
        });
        let results = independent_batched(&engine, &exec, requests, true);
        assert!(results.into_iter().eq((1..256).step_by(3)));
    }

    #[test]
    fn wide_exact_prefetch_uses_the_existing_pool_with_bounded_fanout() {
        if cfg!(windows) {
            assert_eq!(io_batch_limit(20, 0), 8);
            assert_eq!(io_batch_limit(20, 128), 8);
            assert_eq!(io_batch_limit(4, 4096), 4);
            assert_eq!(io_batch_limit(20, 4096), 20);
            assert_eq!(io_batch_limit(128, 4096), 24);
        } else {
            assert_eq!(io_batch_limit(20, 4096), 20 * IO_BATCHES_PER_WORKER);
        }
    }

    #[test]
    fn bounded_batches_preserve_order_and_limit_task_count() {
        for (len, max_batches) in [(0, 0), (1, 0), (7, 3), (257, 16)] {
            let batches = into_bounded_batches((0..len).collect::<Vec<_>>(), max_batches);
            assert!(batches.len() <= len.min(max_batches.max(1)));
            assert_eq!(
                batches.into_iter().flatten().collect::<Vec<_>>(),
                (0..len).collect::<Vec<_>>()
            );
        }
    }

    #[test]
    fn batched_engine_requests_preserve_order() {
        let engine = Arc::new(Engine::new());
        let exec = Executor::new(2);
        let requests: Vec<_> = (0..257usize).map(|value| move || value).collect();
        assert_eq!(
            par_request_batched(&engine, &exec, requests),
            (0..257).collect::<Vec<_>>()
        );
    }
}

#[cfg(test)]
mod exact_relative_prefetch_tests {
    use std::io;

    use wake_common::MemoryFileSystem;

    use super::*;

    #[derive(Default)]
    struct CountingFileSystem {
        inner: MemoryFileSystem,
        reads: Mutex<FxHashMap<PathBuf, usize>>,
        file_probes: Mutex<FxHashMap<PathBuf, usize>>,
    }

    impl CountingFileSystem {
        fn insert(&self, path: impl AsRef<Path>, contents: impl Into<Vec<u8>>) {
            self.inner.insert(path, contents);
        }

        fn reads(&self, path: &str) -> usize {
            self.reads
                .lock()
                .unwrap()
                .get(&normalize(Path::new(path)))
                .copied()
                .unwrap_or(0)
        }

        fn file_probes(&self, path: &str) -> usize {
            self.file_probes
                .lock()
                .unwrap()
                .get(&normalize(Path::new(path)))
                .copied()
                .unwrap_or(0)
        }

        fn record(counter: &Mutex<FxHashMap<PathBuf, usize>>, path: &Path) {
            *counter.lock().unwrap().entry(normalize(path)).or_default() += 1;
        }
    }

    impl FileSystem for CountingFileSystem {
        fn canonicalize(&self, path: &Path) -> io::Result<PathBuf> {
            self.inner.canonicalize(path)
        }

        fn read_to_string(&self, path: &Path) -> io::Result<String> {
            Self::record(&self.reads, path);
            self.inner.read_to_string(path)
        }

        fn read(&self, path: &Path) -> io::Result<Vec<u8>> {
            Self::record(&self.reads, path);
            self.inner.read(path)
        }

        fn exists(&self, path: &Path) -> bool {
            self.inner.exists(path)
        }

        fn is_file(&self, path: &Path) -> bool {
            Self::record(&self.file_probes, path);
            self.inner.is_file(path)
        }

        fn is_dir(&self, path: &Path) -> bool {
            self.inner.is_dir(path)
        }

        fn read_dir(&self, path: &Path) -> io::Result<Vec<PathBuf>> {
            self.inner.read_dir(path)
        }
    }

    fn exact_fixture() -> Arc<CountingFileSystem> {
        let fs = Arc::new(CountingFileSystem::default());
        fs.insert(
            "src/index.js",
            "import { value } from './dep.js'; export { value };",
        );
        fs.insert("src/dep.js", "export const value = 1;");
        fs
    }

    #[test]
    fn exact_relative_candidate_has_the_proven_narrow_shape() {
        assert_eq!(
            exact_relative_file_candidate("./dep.js", Path::new("src/nested")),
            Some(PathBuf::from("src/nested/dep.js"))
        );
        assert_eq!(
            exact_relative_file_candidate("../dep.ts", Path::new("src/nested")),
            Some(PathBuf::from("src/dep.ts"))
        );
        for specifier in ["dep.js", "./dep", "../dep", "/dep.js", "./.js"] {
            assert_eq!(
                exact_relative_file_candidate(specifier, Path::new("src")),
                None,
                "{specifier} must use the canonical resolver"
            );
        }
    }

    #[test]
    #[cfg(windows)]
    fn normalized_drive_issuers_join_relative_candidates_without_rebuilding_the_prefix() {
        EXACT_GENERAL_JOINS.set(0);
        let dir = Path::new(r"C:\project\src\目录");
        for specifier in ["./a.js", "../b.js", "../../src/café.ts", "./d/e/f.jsx"] {
            assert_eq!(
                exact_relative_file_candidate(specifier, dir)
                    .unwrap()
                    .as_os_str(),
                normalize(&dir.join(specifier)).as_os_str()
            );
        }
        assert_eq!(EXACT_GENERAL_JOINS.get(), 0);
    }

    #[test]
    #[cfg(windows)]
    fn exact_joins_preserve_the_normalizers_spelling_including_special_prefixes() {
        use std::os::windows::ffi::OsStringExt;
        let wide = std::ffi::OsString::from_wide(&[67, 58, 92, 0xd800]);
        for dir in [
            r"C:\",
            r"C:\项目",
            r"C:\..\src",
            r"C:\.\x",
            r"C:\\x",
            r"C:\a\..\b",
            r"C:/src",
            r"C:\src\",
            r"c:\lowercase",
            r"C:relative",
            r"\\host\share\app",
            r"\\?\C:\pkg",
            r"\\?\UNC\host\share\x",
            r".\src",
        ]
        .into_iter()
        .map(Path::new)
        .chain([Path::new(&wide)])
        {
            for specifier in [
                "./a.js",
                "../b.js",
                "../../../c.ts",
                "./a//b.mjs",
                "./dir/./main.js",
                "./dir/../a.ts",
                "./.name.js",
                r"./a\b.js",
                "./D:/x.js",
                "./a.js/",
                "./a..b",
                "./🚀.js",
            ] {
                let joined = exact_relative_file_candidate(specifier, dir).unwrap();
                assert_eq!(
                    joined.as_os_str(),
                    normalize(&dir.join(specifier)).as_os_str(),
                    "issuer {dir:?}, request {specifier:?}"
                );
            }
        }
    }

    #[test]
    fn one_shot_exact_relative_prefetch_reads_the_dependency_once_without_stat() {
        let fs = exact_fixture();
        let mut bundler = IncrementalBundler::new_one_shot(fs.clone());
        let output = bundler.build(Path::new("src/index.js"));

        assert!(!output.has_errors(), "{:?}", output.diagnostics);
        assert_eq!(output.module_count, 2);
        assert_eq!(fs.reads("src/dep.js"), 1);
        assert_eq!(fs.file_probes("src/dep.js"), 0);
        assert_eq!(bundler.load_exec_count(), 2);
    }

    #[test]
    fn unmapped_one_shot_tracks_only_parse_and_reuses_disk_bodies() {
        let directory = tempfile::tempdir().unwrap();
        let cache = directory.path().join("cache.bin");
        let fs = exact_fixture();
        let build = |expected| {
            let mut bundler = IncrementalBundler::new_one_shot(fs.clone());
            bundler.enable_persistent_cache(cache.clone());
            let output = bundler.build(Path::new("src/index.js"));
            assert!(!output.has_errors(), "{:?}", output.diagnostics);
            assert_eq!(bundler.load_exec_count(), 2);
            assert_eq!(output.updated_module_count, expected);
            // Direct optimization and emission have no later query consumer.
            assert_eq!(bundler.task_exec_count(), expected as u64);
            // A scan miss has its own parsed owner until the direct optimizer
            // consumes it. No memo or task lock should survive for that parse.
            assert_eq!(bundler.released_task_exec_count, 0);
            // Summary hits may still need a late parse. Only these inputs
            // should have a content cell after a direct one-shot scan.
            assert_eq!(bundler.released_inputs, 2 - expected);
            output.bundle
        };
        let first = build(2);
        assert_eq!(build(0), first);
        fs.insert("src/dep.js", "export const value = 2;");
        let edited = build(1);
        assert_ne!(edited, first);
        assert_eq!(build(0), edited);
    }

    #[test]
    fn cold_one_shot_streams_only_confirmed_live_bodies_and_preserves_cache_bytes() {
        let dir = tempfile::tempdir().unwrap();
        let fs = Arc::new(MemoryFileSystem::default());
        // A later module reaches a target whose first, earlier edge was eliminated.
        // Another module is never reached. Neither can be emitted on that first edge.
        let mut entry = String::from(
            "if (process.env.NODE_ENV !== 'production') { require('./back.js'); require('./dead.js'); }",
        );
        fs.insert("back.js", "console.log('late-live');");
        fs.insert("dead.js", "console.log('must-disappear');");
        for index in 0..300 {
            let name = format!("mod-{index}.js");
            entry.push_str(&format!("require('./{name}');"));
            fs.insert(name, format!("console.log({index});"));
        }
        fs.insert("last.js", "require('./back.js');");
        entry.push_str("require('./last.js');");
        fs.insert("index.js", entry);
        let build = |mut bundler: IncrementalBundler, cache: &str| {
            bundler
                .set_test_thread_count(1)
                .enable_minify()
                .enable_dead_module_elimination()
                .enable_persistent_cache(dir.path().join(cache));
            let output = bundler.build(Path::new("index.js"));
            assert!(!output.has_errors(), "{:?}", output.diagnostics);
            assert!(output.bundle.contains("late-live"));
            assert!(!output.bundle.contains("must-disappear"));
            if bundler.one_shot {
                // Only the deferred back edge should need the driver to
                // materialize the persistent mapping on a cold build.
                assert_eq!(
                    bundler.driver_mappings,
                    usize::from(output.updated_module_count != 0)
                );
            }
            (output, bundler.streamed_bodies)
        };
        let (reference, _) = build(IncrementalBundler::new(fs.clone()), "reference.bin");
        let (cold, streamed) = build(IncrementalBundler::new_one_shot(fs.clone()), "cold.bin");
        assert_eq!(cold.bundle, reference.bundle);
        assert_eq!(cold.updated_module_count, reference.updated_module_count);
        assert_eq!(cold.updated_module_count, 303);
        assert_eq!(
            std::fs::read(dir.path().join("cold.bin")).unwrap(),
            std::fs::read(dir.path().join("reference.bin")).unwrap(),
        );
        let (warm, reused) = build(IncrementalBundler::new_one_shot(fs), "cold.bin");
        assert_eq!(warm.bundle, reference.bundle);
        assert_eq!((warm.updated_module_count, reused), (0, 0));
        assert_eq!(streamed, 302);
    }

    #[test]
    fn parallel_first_store_matches_serial_bytes_and_reopens_for_reuse() {
        let dir = tempfile::tempdir().unwrap();
        let fs = Arc::new(MemoryFileSystem::default());
        let mut entry = String::new();
        for id in 0..1024 {
            let name = format!("file-{id}.js");
            entry.push_str(&format!("import './{name}';"));
            fs.insert(name, format!("console.log({id});"));
        }
        fs.insert("index.js", entry);
        let build = |workers, file: &str| {
            let mut bundler = IncrementalBundler::new_one_shot(fs.clone());
            bundler
                .set_test_thread_count(workers)
                .enable_minify()
                .enable_persistent_cache(dir.path().join(file));
            let output = bundler.build(Path::new("index.js"));
            assert!(!output.has_errors(), "{:?}", output.diagnostics);
            assert_eq!(output.module_count, 1025);
            assert!(!bundler.cache.as_ref().unwrap().is_dirty());
            assert_eq!(bundler.driver_mappings, 0);
            assert_eq!(bundler.early_ids, if workers > 1 { 1024 } else { 0 });
            assert_eq!(
                bundler.parallel_plans,
                if workers > 1 && output.updated_module_count != 0 {
                    1025
                } else {
                    0
                }
            );
            assert_eq!(
                bundler.background_emissions,
                if workers > 1 && output.updated_module_count != 0 {
                    1025
                } else {
                    0
                }
            );
            output
        };
        let serial = build(1, "serial.bin");
        let parallel = build(4, "parallel.bin");
        assert_eq!(parallel.bundle, serial.bundle);
        assert_eq!(
            std::fs::read(dir.path().join("parallel.bin")).unwrap(),
            std::fs::read(dir.path().join("serial.bin")).unwrap(),
        );
        let warm = build(4, "parallel.bin");
        assert_eq!(warm.bundle, serial.bundle);
        assert_eq!(warm.updated_module_count, 0);

        // A downstream source map may be requested only after an unmapped
        // build. Every original segment must still be available on disk.
        let mapped = |reuse| {
            let mut bundler = IncrementalBundler::new_one_shot(fs.clone());
            bundler
                .set_test_thread_count(4)
                .enable_minify()
                .enable_sourcemap();
            if reuse {
                bundler.enable_persistent_cache(dir.path().join("parallel.bin"));
            }
            let output = bundler.build(Path::new("index.js"));
            assert!(!output.has_errors(), "{:?}", output.diagnostics);
            assert_eq!(output.updated_module_count, if reuse { 0 } else { 1025 });
            let map = output.chunks[output.entry_chunk]
                .source_map
                .as_ref()
                .expect("entry map");
            assert!(!map.is_empty());
            (output.bundle, map.clone())
        };
        assert_eq!(mapped(true), mapped(false));
    }

    #[test]
    fn one_shot_publication_joins_first_store_and_returns_one_lock_warning() {
        let dir = tempfile::tempdir().unwrap();
        let fs = Arc::new(MemoryFileSystem::default());
        let mut entry = String::new();
        for id in 0..1024 {
            let file = format!("module-{id}.js");
            entry.push_str(&format!("import './{file}';"));
            fs.insert(file, format!("console.log({id});"));
        }
        fs.insert("index.js", entry);
        std::fs::create_dir(dir.path().join("blocked.bin.lock")).unwrap();
        let run = |name: &str, fail: bool| {
            let path = dir.path().join(name);
            let mut bundler = IncrementalBundler::new_one_shot(fs.clone());
            bundler
                .set_test_thread_count(4)
                .enable_persistent_cache(path.clone());
            let mut pending = PublicationStore::default();
            let mut output =
                bundler.build_with_store(Path::new("index.js"), None, Some(&mut pending));
            assert!(!output.has_errors(), "{:?}", output.diagnostics);
            assert_eq!(pending.is_pending(), output.updated_module_count != 0);
            assert!(output.diagnostics.is_empty());
            pending.finish(&mut output);
            assert_eq!(output.diagnostics.len(), usize::from(fail));
            if fail {
                assert_eq!(output.diagnostics[0].code.as_deref(), Some("WAKE_CACHE"));
                assert!(!output.has_errors());
            }
            assert_eq!(path.is_file(), !fail);
            output
        };
        let first = run("first.bin", false);
        let warm = run("first.bin", false);
        assert_eq!(warm.updated_module_count, 0);
        assert_eq!(first.bundle, warm.bundle);
        assert_eq!(first.bundle, run("blocked.bin", true).bundle);
    }

    #[test]
    fn terminal_summary_hits_across_layers_need_no_generation_index() {
        let fs = Arc::new(CountingFileSystem::default());
        let dir = tempfile::tempdir().unwrap();
        fs.insert(
            "src/index.js",
            "import {x} from './a.js';import {y} from './sub/b.js';console.log(x,y);",
        );
        fs.insert("src/sub/b.js", "export {x as y} from './a.js';");
        for path in ["src/a.js", "src/sub/a.js"] {
            fs.insert(path, "import {v} from './v.js';export const x=v+1;");
        }
        fs.insert("src/v.js", "export const v=12;");
        fs.insert("src/sub/v.js", "export const v=34;");
        let build = |mut bundler: IncrementalBundler, file: &str| {
            bundler
                .enable_minify()
                .enable_persistent_cache(dir.path().join(file));
            let output = bundler.build(Path::new("src/index.js"));
            assert!(!output.has_errors(), "{:?}", output.diagnostics);
            assert_eq!(output.module_count, 6);
            if bundler.one_shot {
                assert_eq!(bundler.memory_summaries.capacity(), 0);
            }
            (output.bundle, output.updated_module_count)
        };
        let retained = build(IncrementalBundler::new(fs.clone()), "reference.bin");
        let cold = build(IncrementalBundler::new_one_shot(fs.clone()), "terminal.bin");
        assert_eq!(cold, retained);
        assert_eq!(
            std::fs::read(dir.path().join("reference.bin")).unwrap(),
            std::fs::read(dir.path().join("terminal.bin")).unwrap()
        );
        let warm = build(IncrementalBundler::new_one_shot(fs), "terminal.bin");
        assert_eq!(warm, (cold.0, 0));
    }

    #[test]
    fn one_shot_can_optimize_identical_sources_from_different_scan_layers() {
        let fs = Arc::new(CountingFileSystem::default());
        fs.insert(
            "src/index.js",
            "import { a } from './a.js'; import { b } from './middle.js'; console.log(a,b);",
        );
        fs.insert("src/middle.js", "export { a as b } from './other.js';");
        for path in ["src/a.js", "src/other.js"] {
            fs.insert(path, "export const a = 123;");
        }
        let build = |cached| {
            let mut bundler = IncrementalBundler::new_one_shot(fs.clone());
            if cached {
                bundler.enable_load_cache();
            }
            let output = bundler.build(Path::new("src/index.js"));
            assert!(!output.has_errors(), "{:?}", output.diagnostics);
            assert_eq!(output.module_count, 4);
            output.bundle
        };
        assert_eq!(build(false), build(true));
    }

    #[test]
    fn late_exact_duplicates_and_failed_reads_keep_issuer_order_across_batches() {
        let fs = Arc::new(CountingFileSystem::default());
        let mut entry = String::from("import './dep.js'; import './fallback.js';");
        for i in 0..1153 {
            entry.push_str(&format!("import './m{i}.js';"));
            fs.insert(format!("src/m{i}.js"), format!("log({i});"));
        }
        entry.push_str("import './nested/../dep.js'; import './nested/../fallback.js';");
        fs.insert("src/index.js", entry);
        fs.insert("src/dep.js", "log('first');");
        fs.insert("src/fallback.ts", "log('fallback');");
        let run = |workers| {
            let mut bundler = IncrementalBundler::new_one_shot(fs.clone());
            bundler.set_test_thread_count(workers);
            let output = bundler.build(Path::new("src/index.js"));
            assert!(!output.has_errors(), "{:?}", output.diagnostics);
            assert_eq!(output.module_count, 1156);
            // The second distinct path needs a TS fallback. Every ID
            // starting there must wait, including the later successes.
            assert_eq!(bundler.early_ids, usize::from(workers > 1));
            output.bundle
        };
        let expected = run(1);
        EXACT_DUPLICATE_PAYLOADS.set(0);
        assert_eq!(run(4), expected);
        assert_eq!(
            EXACT_DUPLICATE_PAYLOADS.get(),
            0,
            "first ID already assigned"
        );
        assert_eq!(fs.reads("src/dep.js"), 2);
        assert_eq!(fs.reads("src/fallback.js"), 2);
        assert_eq!(fs.reads("src/fallback.ts"), 2);
    }

    #[test]
    fn duplicate_exact_edges_share_one_normalized_candidate_load() {
        let fs = Arc::new(CountingFileSystem::default());
        fs.insert(
            "src/index.js",
            "import { value as first } from './dep.js';\
             import { value as second } from './nested/../dep.js';\
             export const total = first + second;",
        );
        fs.insert("src/dep.js", "export const value = 1;");
        let mut bundler = IncrementalBundler::new_one_shot(fs.clone());
        let output = bundler.build(Path::new("src/index.js"));

        assert!(!output.has_errors(), "{:?}", output.diagnostics);
        assert_eq!(output.module_count, 2);
        assert_eq!(fs.reads("src/dep.js"), 1);
        assert_eq!(fs.file_probes("src/dep.js"), 0);
        assert_eq!(bundler.load_exec_count(), 2);
        assert_eq!(bundler.resolve_exec_count(), 2);
    }

    #[test]
    fn diamond_and_back_edge_share_successful_exact_loads_across_bfs_layers() {
        let mut baseline = None;
        for workers in [1, 4] {
            let fs = Arc::new(CountingFileSystem::default());
            fs.insert(
                "src/index.js",
                "import { left } from './left.js';\
                 import { right } from './right.js';\
                 export const total = left + right;",
            );
            fs.insert(
                "src/left.js",
                "import { shared } from './shared.js'; export const left = shared + 1;",
            );
            fs.insert(
                "src/right.js",
                "import { shared } from './shared.js'; export const right = shared + 2;",
            );
            fs.insert(
                "src/shared.js",
                "import './index.js'; export const shared = 10;",
            );
            let mut bundler = IncrementalBundler::new_one_shot(fs.clone());
            bundler.set_test_thread_count(workers);
            let output = bundler.build(Path::new("src/index.js"));

            assert!(!output.has_errors(), "{:?}", output.diagnostics);
            assert_eq!(output.module_count, 4);
            assert_eq!(fs.reads("src/index.js"), 1, "workers={workers}");
            assert_eq!(fs.reads("src/left.js"), 1, "workers={workers}");
            assert_eq!(fs.reads("src/right.js"), 1, "workers={workers}");
            assert_eq!(fs.reads("src/shared.js"), 1, "workers={workers}");
            assert_eq!(bundler.load_exec_count(), 4, "workers={workers}");
            assert_eq!(bundler.resolve_exec_count(), 5, "workers={workers}");
            if let Some(expected) = &baseline {
                assert_eq!(&output.bundle, expected, "workers={workers}");
            } else {
                baseline = Some(output.bundle);
            }
        }
    }

    #[test]
    fn sibling_exact_reuse_stays_within_each_issuer_directory() {
        let fs = Arc::new(CountingFileSystem::default());
        fs.insert(
            "src/index.js",
            "import './a/local.js'; import './b/local.js'; import './a/one.js'; import './b/one.js'; import './a/two.js';",
        );
        fs.insert("src/a/local.js", "export const x = 41;");
        fs.insert("src/b/local.js", "export const x = 42;");
        for source in ["src/a/one.js", "src/a/two.js", "src/b/one.js"] {
            fs.insert(source, "import { x } from './local.js'; console.log(x);");
        }
        let mut once = IncrementalBundler::new_one_shot(fs.clone());
        EXACT_CANDIDATES.set(0);
        let result = once.build(Path::new("src/index.js"));
        assert!(!result.has_errors(), "{:?}", result.diagnostics);
        assert_eq!(result.module_count, 6);
        assert_eq!(once.resolve_exec_count(), 8);
        // Five requests at the root, then two distinct issuers for ./local.js.
        assert_eq!(EXACT_CANDIDATES.get(), 7);
        assert_eq!(fs.reads("src/a/local.js"), 1);
        assert_eq!(fs.reads("src/b/local.js"), 1);
        let mut retained = IncrementalBundler::new(fs);
        assert_eq!(
            result.bundle,
            retained.build(Path::new("src/index.js")).bundle
        );
    }

    #[test]
    fn only_retained_generation_loading_disables_one_shot_exact_prefetch() {
        let regular_fs = exact_fixture();
        let mut regular = IncrementalBundler::new(regular_fs.clone());
        let regular_output = regular.build(Path::new("src/index.js"));
        assert!(
            !regular_output.has_errors(),
            "{:?}",
            regular_output.diagnostics
        );
        assert!(regular_fs.file_probes("src/dep.js") > 0);

        let cached_fs = exact_fixture();
        let mut cached = IncrementalBundler::new_one_shot(cached_fs.clone());
        cached.enable_load_cache();
        let cached_output = cached.build(Path::new("src/index.js"));
        assert!(
            !cached_output.has_errors(),
            "{:?}",
            cached_output.diagnostics
        );
        assert!(cached_fs.file_probes("src/dep.js") > 0);

        let directory = tempfile::tempdir().unwrap();
        let persistent_fs = exact_fixture();
        let mut persistent = IncrementalBundler::new_one_shot(persistent_fs.clone());
        persistent.enable_persistent_cache(directory.path().join("cache.bin"));
        let persistent_output = persistent.build(Path::new("src/index.js"));
        assert!(
            !persistent_output.has_errors(),
            "{:?}",
            persistent_output.diagnostics
        );
        assert_eq!(persistent_fs.reads("src/dep.js"), 1);
        assert_eq!(persistent_fs.file_probes("src/dep.js"), 0);
    }

    #[test]
    fn failed_exact_prefetch_falls_back_to_the_typescript_twin() {
        let fs = Arc::new(CountingFileSystem::default());
        fs.insert(
            "src/index.js",
            "import { value } from './dep.js'; export { value };",
        );
        fs.insert("src/dep.ts", "export const value: number = 1;");
        let mut bundler = IncrementalBundler::new_one_shot(fs.clone());
        let output = bundler.build(Path::new("src/index.js"));

        assert!(!output.has_errors(), "{:?}", output.diagnostics);
        assert_eq!(output.module_count, 2);
        assert_eq!(
            fs.reads("src/dep.js"),
            1,
            "the failed probe is attempted once"
        );
        assert_eq!(
            fs.reads("src/dep.ts"),
            1,
            "the resolved twin is loaded once"
        );
        assert!(fs.file_probes("src/dep.js") > 0);
    }

    #[test]
    fn failed_exact_prefetch_falls_back_to_directory_resolution() {
        let fs = Arc::new(CountingFileSystem::default());
        fs.insert("src/index.js", "export { value } from './dir.js';");
        fs.insert("src/dir.js/index.js", "export const value = 1;");
        let mut bundler = IncrementalBundler::new_one_shot(fs.clone());
        let output = bundler.build(Path::new("src/index.js"));

        assert!(!output.has_errors(), "{:?}", output.diagnostics);
        assert_eq!(output.module_count, 2);
        assert_eq!(fs.reads("src/dir.js"), 1);
        assert_eq!(fs.reads("src/dir.js/index.js"), 1);
    }

    #[test]
    fn explicit_external_is_classified_before_prefetch() {
        let fs = exact_fixture();
        let mut bundler = IncrementalBundler::new_one_shot(fs.clone());
        bundler.set_external_packages(vec!["./dep.js".into()]);
        let output = bundler.build(Path::new("src/index.js"));

        assert!(!output.has_errors(), "{:?}", output.diagnostics);
        assert_eq!(output.module_count, 1);
        assert_eq!(fs.reads("src/dep.js"), 0);
        assert_eq!(fs.file_probes("src/dep.js"), 0);
    }

    #[test]
    fn node_browser_resource_is_not_read_before_its_canonical_diagnostic() {
        let fs = Arc::new(CountingFileSystem::default());
        fs.insert("src/index.js", "import './style.css';");
        fs.insert("src/style.css", "body { color: red; }");
        let mut bundler = IncrementalBundler::new_one_shot(fs.clone());
        bundler
            .set_platform(BuildPlatform::Node)
            .set_module_format(ModuleFormat::CommonJs);
        let output = bundler.build(Path::new("src/index.js"));

        assert!(output.has_errors());
        assert!(
            output
                .diagnostics
                .iter()
                .any(|diagnostic| diagnostic.code.as_deref() == Some("WAKE0303"))
        );
        assert_eq!(fs.reads("src/style.css"), 0);
        assert!(fs.file_probes("src/style.css") > 0);
    }
}

#[cfg(test)]
mod persistent_cache_warning_tests {
    use wake_common::{MemoryFileSystem, Severity};

    use super::*;

    #[test]
    fn stale_writer_conflict_is_one_non_fatal_build_warning() {
        let directory = tempfile::tempdir().unwrap();
        let cache_path = directory.path().join("cache.bin");
        let mut bundler = IncrementalBundler::new(Arc::new(MemoryFileSystem::from_files([(
            "src/index.js",
            "export const value = 1;",
        )])));
        bundler.enable_persistent_cache(cache_path.clone());
        bundler
            .cache
            .as_mut()
            .expect("enabled cache")
            .put_summary(7, ModuleSummary::default());

        let mut competing = BuildCache::new();
        competing.put_summary(
            7,
            ModuleSummary {
                has_top_level_await: true,
                ..ModuleSummary::default()
            },
        );
        competing.store(&cache_path).unwrap();

        let output = bundler.build(Path::new("src/index.js"));
        let warnings: Vec<_> = output
            .diagnostics
            .iter()
            .filter(|diagnostic| diagnostic.code.as_deref() == Some("WAKE_CACHE"))
            .collect();
        assert!(!output.has_errors(), "{:?}", output.diagnostics);
        assert_eq!(warnings.len(), 1, "{:?}", output.diagnostics);
        assert_eq!(warnings[0].severity, Severity::Warning);
        assert!(
            warnings[0]
                .notes
                .iter()
                .any(|note| note.contains("冲突") && note.contains('1'))
        );
    }
}

#[derive(Clone)]
struct MemoryScanSummary {
    persisted: Arc<ModuleSummary>,
    deps: Vec<ParsedDep>,
    liveness: Arc<ModuleLiveness>,
    block_info: ConcatBlockInfo,
}

#[derive(Clone)]
struct StableModuleGraph {
    // Reuse the exact read made while checking a repeated notification.
    prefetched: Option<(PathBuf, Arc<Loaded>)>,
    has_resources: bool,
    link_hash: Option<u64>,
    entry: PathBuf,
    next_id: u32,
    modules: FxHashMap<u32, ModuleRec>,
}

#[derive(Clone, Default)]
struct LoadCache {
    entries: FxHashMap<PathBuf, Arc<Loaded>>,
    aliases: FxHashMap<PathBuf, FxHashSet<PathBuf>>,
}

impl LoadCache {
    fn insert(&mut self, env: &ResolutionEnvironment, path: PathBuf, loaded: Arc<Loaded>) {
        if let Some(watch) = env.watch_alias(&path) {
            self.aliases.entry(watch).or_default().insert(path.clone());
        }
        self.entries.insert(path, loaded);
    }

    fn clear(&mut self) {
        self.entries.clear();
        self.aliases.clear();
    }

    fn invalidate(
        &mut self,
        env: &ResolutionEnvironment,
        paths: &FxHashSet<PathBuf>,
        assets: bool,
    ) -> Option<Recheck> {
        let mut check = Some(Recheck::Unaffected);
        for path in paths {
            let aliases = self.aliases.remove(path).unwrap_or_default();
            if !self.aliases.is_empty()
                && let Some(physical) = env.watch_alias(path)
                && let Some(logical) = self.aliases.get_mut(&physical)
            {
                logical.remove(path);
                if logical.is_empty() {
                    self.aliases.remove(&physical);
                }
            }
            for target in std::iter::once(path).chain(&aliases) {
                if let Some((target, previous)) = self.entries.remove_entry(target) {
                    check = match check {
                        Some(Recheck::Unaffected) => Some(Recheck::Source(target, previous)),
                        _ => None,
                    };
                }
            }
        }
        if assets {
            self.entries.retain(|path, _| {
                !path
                    .extension()
                    .is_some_and(|e| e.eq_ignore_ascii_case("css"))
            });
            self.aliases.retain(|_, logical| {
                logical.retain(|p| self.entries.contains_key(p));
                !logical.is_empty()
            });
            return None;
        }
        check
    }
}

pub(super) enum Recheck {
    Unaffected,
    Source(PathBuf, Arc<Loaded>),
}

pub(super) enum ReportedFile {
    CurrentScript,
    Structural,
    Ambiguous,
}

fn is_script_path(path: &Path) -> bool {
    matches!(
        path.extension().and_then(|s| s.to_str()),
        Some("js" | "jsx" | "ts" | "tsx" | "mjs" | "cjs" | "mts" | "cts")
    )
}

#[cfg(test)]
thread_local! {
    pub(super) static MAP_ALIGNMENTS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    pub(super) static FULL_LINK_HASHES: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    pub(super) static NEW_LINK_INPUTS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

#[derive(Clone)]
struct LinkPlan {
    fingerprint: (u64, u64),
    // Ordered by stable module id. A session fork inherits these input ids
    // through Engine::fork; no engine handles enter persistent cache keys.
    inputs: Arc<Vec<(Vc<OptimizeLinkerData>, u64)>>,
}

/// Stable linker facts crossing into one optimizer task. Declaration retention and public-name
/// observation are deliberately separate: a locally used export binding need not expose a getter.
#[derive(Clone, Hash, PartialEq, Eq, Default)]
struct ExportKeep {
    retained_export_names: Vec<String>,
    observed_export_names: Vec<String>,
}

impl ExportKeep {
    // Missing analysis and All both keep the complete surface. A proven
    // empty set must still be passed to the optimizer as Some(empty).
    fn resolve(result: LiveResult, interner: &Interner) -> Option<Self> {
        let LiveResult::Names { retained, observed } = result else {
            return None;
        };
        let resolve_names = |atoms: FxHashSet<_>| {
            let mut names: Vec<_> = atoms
                .into_iter()
                .map(|atom| interner.resolve(atom))
                .collect();
            names.sort_unstable();
            names
        };
        Some(Self {
            retained_export_names: resolve_names(retained),
            observed_export_names: resolve_names(observed),
        })
    }
}

/// scan 阶段单模块的解析结果：(依赖, 顶层 await 标志, 已 parse 的 AST 持有者, parse 任务句柄)。
/// 摘要命中时后两者为 `None`（不 parse）；未命中时携带新 parse 的 AST 与句柄。
type ScanParsed = (
    Vec<ParsedDep>,
    bool,
    Option<Arc<ParsedModule>>,
    Option<Vc<ParsedModule>>,
    Option<Arc<ModuleLiveness>>,
    Option<ConcatBlockInfo>,
);

/// parse miss 的工作线程结果。解析后的只读 AST 分析与 parse 同批并行完成，驱动层只做
/// 确定性的缓存/图记账，不再逐模块串行扫描 AST。
struct ParsedLayerResult {
    parse_vc: Option<Vc<ParsedModule>>,
    parsed: Arc<ParsedModule>,
    summary: Option<ScanSummary>,
    liveness: Arc<ModuleLiveness>,
    block_info: ConcatBlockInfo,
}

enum ScanSummary {
    Ready(Arc<ModuleSummary>),
    Deferred {
        deps: Vec<wake_cache::CachedDep>,
        uses: Vec<(String, ImportUse)>,
    },
}

fn scan_summary(
    parsed: &ParsedModule,
    uses: Vec<(String, ImportUse)>,
    live: &ModuleLiveness,
    block: ConcatBlockInfo,
    interner: &Interner,
) -> Arc<ModuleSummary> {
    portable_summary(
        parsed.deps.iter().map(parsed_dep_to_cached).collect(),
        uses,
        parsed.has_top_level_await,
        live,
        block,
        interner,
    )
}

fn portable_summary(
    deps: Vec<wake_cache::CachedDep>,
    uses: Vec<(String, ImportUse)>,
    has_top_level_await: bool,
    live: &ModuleLiveness,
    block: ConcatBlockInfo,
    interner: &Interner,
) -> Arc<ModuleSummary> {
    Arc::new(ModuleSummary {
        deps,
        uses: uses.into_iter().map(import_use_to_cached).collect(),
        has_top_level_await,
        liveness: runtime_liveness_to_cached(live, interner),
        concat_is_esm: block.is_esm,
        concat_block_safe: block.block_safe,
        concat_observes_commonjs_bindings: block.observes_commonjs_bindings,
    })
}

/// Optimizer-owned link facts. Final chunk ids are deliberately absent: retained dependency
/// convergence can therefore re-plan chunks without invalidating semantic optimization.
#[derive(Clone, Hash, PartialEq, Eq, Default)]
struct OptimizeLinkerData {
    /// Deterministic BFS module identity. Combined with parser-local `SymbolId` values only inside
    /// the codegen task; it is never persisted as a semantic identifier.
    module_id: u32,
    deps: DepIds,
    /// Source specifiers whose resolved internal target contains ESM syntax. The optimizer turns
    /// these stable link facts into parser-generation SymbolId replacements; SymbolIds themselves
    /// never enter this persisted/hashable boundary.
    internal_esm_deps: Vec<ModuleRequestKey>,
    // Import-local names, never parser-generation symbols. Changing only a
    // barrel's target must invalidate the consumer's optimized body.
    aot_imports: Vec<aot_imports::Import>,
    export_keep: Option<ExportKeep>,
    export_stars: Vec<LinkerExportStar>,
}

/// Final body-emission link facts, created only after optimizer-retained edges have converged and
/// the chunk graph has been recomputed from that converged graph.
#[derive(Clone, Hash, PartialEq, Eq, Default)]
struct EmitLinkerData {
    resource_urls: Vec<(Span, String, String)>,
    deps: DepIds,
    dyn_chunks: DepIds,
    /// Literal dynamic imports owned by the page-level federation broker.
    runtime_imports: Vec<String>,
    /// Immutable expose identity of the final chunk containing this module. When present, typed
    /// codegen emits it as the second runtime-import argument; it is part of the body identity.
    runtime_import_expose: Option<String>,
    shared_imports: Vec<(ModuleRequestKey, String, String)>,
    /// 本模块依赖里属于 **async 子图**（顶层 await 传染）的模块 id（升序去重）。
    /// codegen 据此把静态导入点写成 `(await __wake_require__(id))`。进指纹 → async 归属变化精确重跑。
    async_deps: Vec<u32>,
    /// 单包 minify 可省略 ESM marker；代码分割 runtime 必须保留 marker，才能可靠区分
    /// 转译 ESM 与含 `default` 自有字段的纯 CJS。字段进入 linker/body 缓存身份。
    no_esmodule: bool,
}

#[derive(Clone, Debug, Default)]
struct CssCodegenInput {
    /// Imported static values in stable key order. Empty with `seed=None` means that this
    /// module has no compiler marker and should skip the CSS transform entirely.
    scope: Vec<(String, wake_css_in_js::StaticValue)>,
    seed: Option<String>,
    cyclic_tokens: bool,
    token_paths: Option<Vec<Vec<String>>>,
    inject_style: bool,
}

impl PartialEq for CssCodegenInput {
    fn eq(&self, other: &Self) -> bool {
        self.scope == other.scope
            && self.cyclic_tokens == other.cyclic_tokens
            && self.token_paths == other.token_paths
            && self.seed == other.seed
            && self.inject_style == other.inject_style
    }
}

impl Eq for CssCodegenInput {}

impl std::hash::Hash for CssCodegenInput {
    fn hash<H: std::hash::Hasher>(&self, state: &mut H) {
        self.scope.hash(state);
        self.cyclic_tokens.hash(state);
        self.token_paths.hash(state);
        self.seed.hash(state);
        self.inject_style.hash(state);
    }
}

/// Every non-Vc semantic option captured by optimization. Source-map enablement is intentionally
/// absent because mapping collection is a downstream consumer of body mapping facts.
#[derive(Clone, Debug)]
struct OptimizeOptionsInput {
    define: Vec<(String, String)>,
    /// Compiler-owned prepared form of `define`. Custom equality/hash deliberately use only the
    /// raw strings as the stable Turbo identity; this backend-bound value never enters a cache key.
    prepared_defines: Result<PreparedDefines, String>,
    minify: bool,
    drop_console: bool,
    drop_debugger: bool,
    module_name: String,
    one_shot: bool,
}

impl PartialEq for OptimizeOptionsInput {
    fn eq(&self, other: &Self) -> bool {
        self.define == other.define
            && self.minify == other.minify
            && self.drop_console == other.drop_console
            && self.drop_debugger == other.drop_debugger
            && self.module_name == other.module_name
            && self.one_shot == other.one_shot
    }
}

impl Eq for OptimizeOptionsInput {}

impl Hash for OptimizeOptionsInput {
    fn hash<H: Hasher>(&self, state: &mut H) {
        self.define.hash(state);
        self.minify.hash(state);
        self.drop_console.hash(state);
        self.drop_debugger.hash(state);
        self.module_name.hash(state);
        self.one_shot.hash(state);
    }
}

/// `parse` 任务的输出：AST 持有者 + 源文本 + 依赖（说明符已解为 `String`）+ 诊断。
/// 作为引擎 cell 值，须 `Send + Sync + 'static`（`ModuleAst` 已具备）+ 指纹。
pub struct ParsedModule {
    /// Opaque compiler-owned parse result. The surrounding fields are the existing bundler view
    /// used by graph, CSS and semantic analysis; both views originate from this single parse.
    compiler: CompilerParsedModule,
    pub ast: Arc<ModuleAst>,
    /// 原始源文本（minify 简化器需要读取 span 对应的源码文本）。
    pub source: Arc<str>,
    pub deps: Vec<ParsedDep>,
    pub diagnostics: Vec<Diagnostic>,
    /// 模块顶层含 `await` / `for await` → 该模块须包成 `async function`（见 [`async_module_ids`]）。
    pub has_top_level_await: bool,
}

/// 一条依赖：说明符文本 + 种类 + 源码位置。
#[derive(Clone, Hash)]
pub struct ParsedDep {
    pub specifier: String,
    pub kind: DependencyKind,
    pub span: Span,
}

/// Return the resolver-owned target for one parser-owned dependency edge.
///
/// Some immutable, already-published Crab component entrypoints still request Linaria's small
/// class-name runtime. The compatibility boundary is deliberately narrower than source text:
/// only a parser-proven static ESM or CommonJS dependency of a verified public component entry is
/// resolved to Crab CSS. The [`ParsedDep`] itself remains unchanged, so linker/codegen identity,
/// diagnostics, cache summaries, and source maps continue to use the exact source specifier.
fn crab_component_dependency_resolution_target(
    public_component_entry: bool,
    dependency: &ParsedDep,
) -> &str {
    if public_component_entry
        && dependency.specifier == "@linaria/core"
        && matches!(
            dependency.kind,
            DependencyKind::Import | DependencyKind::ExportFrom | DependencyKind::Require
        )
    {
        "@crab-dev/css"
    } else {
        &dependency.specifier
    }
}

#[cfg(test)]
mod crab_component_resolution_target_tests {
    use super::{ParsedDep, crab_component_dependency_resolution_target};
    use wake_common::Span;
    use wake_ecma_ast::DependencyKind;

    fn dependency(specifier: &str, kind: DependencyKind) -> ParsedDep {
        ParsedDep {
            specifier: specifier.to_owned(),
            kind,
            span: Span::new(0, 0),
        }
    }

    #[test]
    fn maps_only_parser_owned_static_edges_of_verified_public_entries() {
        for kind in [
            DependencyKind::Import,
            DependencyKind::ExportFrom,
            DependencyKind::Require,
        ] {
            let dependency = dependency("@linaria/core", kind);
            assert_eq!(
                crab_component_dependency_resolution_target(true, &dependency),
                "@crab-dev/css"
            );
            assert_eq!(
                crab_component_dependency_resolution_target(false, &dependency),
                "@linaria/core"
            );
        }

        let dynamic = dependency("@linaria/core", DependencyKind::DynamicImport);
        assert_eq!(
            crab_component_dependency_resolution_target(true, &dynamic),
            "@linaria/core"
        );
        let subpath = dependency("@linaria/core/runtime", DependencyKind::Import);
        assert_eq!(
            crab_component_dependency_resolution_target(true, &subpath),
            "@linaria/core/runtime"
        );
    }
}

fn same_dependency_shape(old: &[ParsedDep], new: &[ParsedDep]) -> bool {
    old.len() == new.len()
        && old
            .iter()
            .zip(new)
            .all(|(a, b)| a.specifier == b.specifier && a.kind == b.kind)
}

// 指纹只取 AST 结构 hash + 依赖（诊断是内容的函数，内容变则 AST 变、指纹变，无需入指纹）。
impl std::hash::Hash for ParsedModule {
    fn hash<H: std::hash::Hasher>(&self, state: &mut H) {
        self.ast.hash(state);
        self.deps.hash(state);
    }
}

/// 增量 + 并行打包器。持有引擎、工作窃取执行器与跨构建保留的输入 cell 表。
pub struct IncrementalBundler {
    worker_artifacts: WorkerArtifacts,
    worker_cache_dir: Option<PathBuf>,
    fs: Arc<dyn FileSystem>,
    resolution_environment: Arc<ResolutionEnvironment>,
    compiler: CompilerBackend,
    interner: Arc<Interner>,
    engine: Arc<Engine>,
    /// CLI/library one-shot builds never advance the in-memory task graph to a second generation.
    /// The transient engine therefore stores cross-stage values without red/green fingerprints.
    one_shot: bool,
    one_shot_built: bool,
    #[cfg(test)]
    streamed_bodies: usize,
    #[cfg(test)]
    fused_bodies: usize,
    #[cfg(test)]
    longest_fused_run: usize,
    #[cfg(test)]
    released_inputs: usize,
    #[cfg(test)]
    driver_mappings: usize,
    #[cfg(test)]
    background_emissions: usize,
    #[cfg(test)]
    parallel_plans: usize,
    #[cfg(test)]
    early_ids: usize,
    /// Task executions retained as an observable counter after a one-shot engine is consumed.
    released_task_exec_count: u64,
    direct_parse_count: u64,
    exec: Arc<Executor>,
    /// `Arc` 包裹：每层依赖 resolve 经工作窃取执行器**并行**（`Resolver` 现为 `Sync`，见其 `cache` 注释）。
    resolver: Arc<Resolver>,
    /// 解析选项（含别名）。跨构建保留——PnP 检测切换解析器时用它重建，避免丢别名。
    resolve_options: ResolveOptions,
    /// 宿主平台、入口格式与显式 external 都属于稳定构建身份。
    platform: BuildPlatform,
    module_format: ModuleFormat,
    external_packages: Arc<[String]>,
    /// Explicit remote container names. Only `name/expose` literal dynamic imports are captured.
    federation_remotes: Arc<[String]>,
    /// Exact source request → public share key/scope. Sharing is never inferred from all packages.
    federation_shared: Arc<[(String, String, String)]>,
    /// Explicit synthetic SharedFallback entry roots. Their static closure resolves allowlisted
    /// shared requests locally so one coherence group can initialize atomically before a broker
    /// share context exists.
    federation_shared_fallback_roots: Arc<[PathBuf]>,
    /// Optional remote-expose identity for the entry namespace emitted by this container build.
    federation_entry_export: Option<(String, String)>,
    /// Build-scoped federation entries derive their immutable identity from the broker-installed
    /// execution context for `import.meta.url`. Development/application entries keep the legacy
    /// page-scoped registry shape.
    federation_entry_export_build_scoped: bool,
    component_factories: bool,
    component_discovery: bool,
    /// Synthetic expose wrapper chunk name → canonical expose key. Used only to bind emitted
    /// runtime requests to an immutable manifest closure; parsing/linking remain policy-free.
    federation_expose_roots: Arc<[(String, String)]>,
    /// 规范化路径 → 内容输入 cell（跨构建保留）。
    content_cells: FxHashMap<PathBuf, Vc<Content>>,
    /// 规范化路径 → linker 输入 cell（跨构建保留）。
    optimize_linker_cells: FxHashMap<PathBuf, Vc<OptimizeLinkerData>>,
    /// Final-layout linker facts are isolated from optimizer inputs so retained-edge re-planning
    /// invalidates only body emission.
    emit_linker_cells: FxHashMap<PathBuf, Vc<EmitLinkerData>>,
    /// 规范化路径 → CSS codegen 输入。跨模块 token、名称 seed 或 dev/prod 注入模式变化时，
    /// 即使本模块源码/linker 数据不变，也必须让 codegen 任务失效。
    css_codegen_cells: FxHashMap<PathBuf, Vc<CssCodegenInput>>,
    /// 规范化路径 → define/minify/DCE 优化输入。sourceMap 不属于此 cell。
    optimize_options_cells: FxHashMap<PathBuf, Vc<OptimizeOptionsInput>>,
    /// codegen 任务体真正执行的累计次数。按构建前后差值形成准确的更新模块数。
    /// 计数器由已注册的重算闭包长期持有，因此跨 generation 仍能正确归属到同一 bundler。
    codegen_exec_counts: CodegenExecCounts,
    /// watch generation 间复用的 loader 结果。文件事件按路径精确移除，未变模块不再触碰磁盘。
    load_cache: Arc<Mutex<LoadCache>>,
    load_exec_count: Arc<AtomicU64>,
    load_cache_enabled: bool,
    resolve_exec_count: Arc<AtomicU64>,
    /// generation-aware session 的拥有型 scan 摘要。未变模块无需再次请求 parse 或重算活跃性。
    memory_summaries: FxHashMap<u64, MemoryScanSummary>,
    memory_parse_vcs: FxHashMap<u64, Vc<ParsedModule>>,
    /// 上一成功 generation 的完整模块图。普通内容编辑在依赖形状不变时直接复用稳定 id/边。
    stable_graph: Option<StableModuleGraph>,
    /// Export liveness is a pure function of semantic scan summaries and link options. Chunk
    /// planning is intentionally not cached here: it is recomputed from optimizer-retained edges.
    link_plan: Option<LinkPlan>,
    map_fragments: Option<Arc<source_map::Fragments>>,
    link_plan_reuse_count: AtomicU64,
    topology_invalidated: AtomicBool,
    topology_reuse_count: AtomicU64,
    last_module_count: usize,
    /// 是否启用 Tree Shaking（默认关闭；prod build 开启）。DESIGN §5.3 / PLAN §6.6。
    tree_shaking: bool,
    /// 是否启用代码分割（默认关闭；prod build 开启）。DESIGN §6.3 / PLAN §6.5。
    code_splitting: bool,
    /// Entry-local classic-script loader. Only affects final wrappers, never module tasks.
    isolated_chunks: bool,
    /// Paired P3/P4 measurements bypass only the final grouping pass.
    #[cfg(test)]
    pub(crate) p3_reference: bool,
    browser_delivery: crate::BrowserDelivery,
    /// 单 chunk 路径是否使用 `entry.<content-hash>.js`（默认关闭，保留历史 `bundle.js`）。
    /// 供主动关闭代码分割、但仍需生产缓存失效语义的宿主使用。
    hash_single_chunk_entry: bool,
    /// 宿主指定的入口 chunk 逻辑名。Docs 用它让单包和分包都稳定产出 `entry.<hash>.js`。
    entry_chunk_name: Option<Arc<str>>,
    /// 产物文件名是否带内容 hash（默认开；dev 关以稳定 URL）。
    content_hash: bool,
    /// 共享 chunk 抽取阈值（模块被 ≥N 个 async root 共享则抽取，默认 2）。
    share_threshold: usize,
    /// 持久化构建缓存（opt-in，PLAN §7.1）。命中摘要跳 parse；retained facts、body 与 mapping
    /// facts 各自按阶段命中。
    /// 落盘目标见 `cache_destination`。默认关闭。
    cache: Option<BuildCache>,
    cache_destination: Option<CacheDestination>,
    /// Cache loading happens when the option is enabled, before a build output exists. Carry its
    /// non-fatal issue into exactly the next build so all cache problems can be rendered as one
    /// build-scoped `WAKE_CACHE` warning.
    pending_cache_warning: Option<String>,
    /// Yarn PnP 检测状态：`None` = 首次 build 前未检测；`Some(b)` = 已检测（`b`=是否为 PnP 项目）。
    /// 首次 build 时按入口向上探 `.pnp.cjs`，命中则包裹 zip 感知 fs + 切 PnP 解析器。
    pnp_detected: Option<bool>,
    /// 编译期常量替换表（`静态成员链 → 字面量源码`）。默认 `process.env.NODE_ENV → "production"`
    /// （对齐既有 codegen 默认，prod 口径）；dev/prod + 用户 `[define]` 由 CLI/dev-server 经
    /// [`set_define`](Self::set_define) 覆盖（WAKE-COMPATIBILITY §M3）。
    define: Arc<[(String, String)]>,
    /// `define` 的稳定指纹，混入产物缓存键——define 变（如 dev↔prod）→ 精确失效产物缓存。
    define_hash: u64,
    /// prod CSS 抽取（默认关；prod build 开）。开启后 CSS 不注入 `<style>`，聚合为独立 `.css` 产物。
    extract_css: bool,
    /// 资源内联字节上限（默认 `usize::MAX` = 全内联）。prod 设 4096：超阈值资源写独立产物。
    asset_inline_limit: usize,
    /// 资源 URL 的 `publicPath` 前缀（默认 `/`）。
    public_path: String,
    /// 紧凑（minify）codegen（默认关；prod build 开）。省换行/缩进（WAKE-COMPATIBILITY §M4a）。
    minify: bool,
    /// 死模块消除（默认关；prod build 开）：codegen DCE 剥离死 `require` 后，从 entry 重算可达模块、
    /// 丢弃不可达者（如 `if(false)` 里 `require('…development')` 拉进图但已不可达的 dev 包）。§M4b 后续。
    dead_module_elimination: bool,
    /// 移除 `console.*` 调用（默认关；prod build 可选开）。
    drop_console: bool,
    /// 移除 `debugger` 语句（默认关；prod build 可选开）。
    drop_debugger: bool,
    /// 产出 Source Map（WAKE-COMPATIBILITY §M4d），支持普通及 minify、单包及代码分割路径。
    sourcemap: bool,
    /// `@crab-dev/css` 零运行时编译：构建期把 `` css`...` `` 抽取为静态 CSS
    /// （WAKE-COMPATIBILITY §M5）。见 [`IncrementalBundler::enable_css_in_js`]。
    css_in_js: bool,
    /// CSS 生成名使用的项目根。设置后模块 identity 取 project-relative 路径，避免 checkout
    /// 绝对路径、Windows 盘符与路径分隔符进入产物身份。
    project_root: Option<PathBuf>,
    /// JSX 运行时口径（dev runtime / jsxImportSource）。见 [`IncrementalBundler::set_jsx_runtime`]。
    jsx: JsxRuntimeOptions,
    /// 目标环境指纹。即使 pass 尚未覆盖某语法，目标变化也不能复用旧转换缓存。
    target_fingerprint: u64,
    target: TargetEnv,
}

/// 扫描完成的一个模块记录。
#[derive(Clone)]
struct ModuleRec {
    path: PathBuf,
    federation_resolution_context: FederationResolutionContext,
    /// 内容键 `hash(源类型 ‖ 源文本)`——跨进程稳定，作缓存主键。
    content_key: u64,
    source_type: SourceType,
    /// A direct scan miss already owns the parser source. Summary hits
    /// and tracked consumers retain the input cell for a possible late parse.
    content_vc: Option<Vc<Content>>,
    /// 依赖（来自 parse 或缓存摘要）。
    deps: Vec<ParsedDep>,
    dep_ids: DepIds,
    /// 已明确外置的宿主依赖。它们不进入模块图，但属于 link 与缓存身份。
    external_deps: Vec<String>,
    /// 已由 federation broker 接管的字面量动态请求。
    runtime_imports: Vec<String>,
    /// Original request → (share key, scope) for runtime-owned shared dependencies.
    shared_imports: Vec<(ModuleRequestKey, String, String)>,
    /// 绑定级活跃性（Tree Shaking 用；仅 prod + 新 parse 的模块有；缓存摘要命中 → `None` → 保守全保留）。
    liveness: Option<Arc<ModuleLiveness>>,
    /// 单包 concat 块安全信息（`{}` vs IIFE；缓存摘要命中 → `None` → 保守走 IIFE + 不加 strict）。
    block_info: Option<ConcatBlockInfo>,
    /// 模块顶层含 `await`（来自 parse 或缓存摘要）。async 子图的种子。
    has_top_level_await: bool,
    /// A tracked parse has a query handle. Direct one-shot parses have only
    /// the owned result. On a summary hit both may be absent until a body miss.
    parse_vc: Option<Vc<ParsedModule>>,
    parsed: Option<Arc<ParsedModule>>,
}

impl ModuleRec {
    fn tracked_content(&self) -> Vc<Content> {
        self.content_vc
            .expect("late source consumers require a tracked input")
    }

    fn needs_parse(&self) -> bool {
        self.parsed.is_none() && self.parse_vc.is_none()
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
struct TokenReader {
    module: u32,
    local: wake_common::Atom,
    default_observed: Option<bool>,
    unobserved: bool,
}

/// CSS transforms consume static values from imports and re-exports. A provider needs
/// its AST for evaluation, but its own JS can still be a persistent cache hit.
#[derive(Default)]
struct CssEvaluationPlan {
    transforms: FxHashSet<u32>,
    static_inputs: FxHashSet<u32>,
    // An opaque use vetoes specialization, even if it came from a cached module.
    token_readers: FxHashMap<u32, Option<FxHashSet<TokenReader>>>,
}

impl CssEvaluationPlan {
    fn from_modules(modules: &FxHashMap<u32, ModuleRec>, it: &Interner) -> Self {
        let marker = it.intern("defineTokens");
        let mut plan = Self::default();
        let mut pending = Vec::new();
        for (&id, module) in modules {
            if module
                .deps
                .iter()
                .any(|dep| wake_css_in_js::is_css_in_js_source(&dep.specifier))
            {
                plan.transforms.insert(id);
                if module.liveness.as_ref().is_some_and(|live| {
                    live.named_imports.iter().any(|i| {
                        i.imported == marker && wake_css_in_js::is_css_in_js_source(&i.spec)
                    })
                }) {
                    plan.token_readers.insert(id, Some(FxHashSet::default()));
                }
                plan.static_inputs.insert(id);
                pending.push(id);
            }
        }
        while let Some(id) = pending.pop() {
            let Some(module) = modules.get(&id) else {
                continue;
            };
            for dependency in &module.dep_ids {
                if dependency.request.kind == ModuleRequestKind::StaticImport
                    && plan.static_inputs.insert(dependency.module_id)
                {
                    pending.push(dependency.module_id);
                }
            }
        }
        // Index potential forwarding chains before recording consumers, independent
        // of graph iteration order. The AST must still prove the exact binding.
        if !plan.token_readers.is_empty() {
            let default = it.intern("default");
            let mut forwards = FxHashMap::<u32, Vec<u32>>::default();
            for (&id, module) in modules {
                let Some(live) = &module.liveness else {
                    continue;
                };
                if !live.exports.iter().any(|(name, _)| *name == default) {
                    continue;
                }
                for dep in &module.dep_ids {
                    if dep.request.kind == ModuleRequestKind::StaticImport
                        && live
                            .named_imports
                            .iter()
                            .any(|i| i.imported == default && i.spec == dep.request.specifier)
                    {
                        forwards.entry(dep.module_id).or_default().push(id);
                    }
                }
            }
            pending.extend(plan.token_readers.keys().copied());
            while let Some(id) = pending.pop() {
                for &next in forwards.get(&id).into_iter().flatten() {
                    if let std::collections::hash_map::Entry::Vacant(entry) =
                        plan.token_readers.entry(next)
                    {
                        entry.insert(Some(FxHashSet::default()));
                        pending.push(next);
                    }
                }
            }
        }
        plan
    }

    fn record_reader(
        &mut self,
        data: &OptimizeLinkerData,
        module: &ModuleRec,
        default: wake_common::Atom,
    ) {
        if self.token_readers.is_empty() {
            return;
        }
        for dep in &module.dep_ids {
            let Some(readers) = self.token_readers.get_mut(&dep.module_id) else {
                continue;
            };
            let spec = &dep.request.specifier;
            let Some(live) = module.liveness.as_ref() else {
                *readers = None;
                continue;
            };
            if dep.request.kind != ModuleRequestKind::StaticImport
                || live.namespace_imports.iter().any(|(_, s)| s == spec)
                || live.ns_reexports.iter().any(|(_, s)| s == spec)
                || live
                    .reexport_named
                    .iter()
                    .any(|(_, s, name)| s == spec && *name == default)
            {
                *readers = None;
                continue;
            }
            let Some(readers) = readers else { continue };
            let default_observed = data.export_keep.as_ref().map(|keep| {
                keep.observed_export_names
                    .iter()
                    .any(|name| name == "default")
            });
            for import in &live.named_imports {
                if &import.spec == spec && import.imported == default {
                    if live
                        .exports
                        .iter()
                        .any(|(_, local)| *local == Some(import.local))
                    {
                        self.token_readers.insert(dep.module_id, None);
                        break;
                    }
                    self.static_inputs.insert(data.module_id);
                    readers.insert(TokenReader {
                        module: data.module_id,
                        local: import.local,
                        default_observed,
                        unobserved: data
                            .export_keep
                            .as_ref()
                            .is_some_and(|keep| keep.observed_export_names.is_empty()),
                    });
                }
            }
        }
    }

    fn token_paths(
        &self,
        modules: &FxHashMap<u32, ModuleRec>,
        it: &Interner,
        scopes: &FxHashMap<u32, Arc<wake_css_in_js::value::Scope>>,
        cyclic: &FxHashSet<u32>,
    ) -> FxHashMap<u32, Vec<Vec<String>>> {
        self.transforms
            .iter()
            .filter_map(|&id| {
                self.token_readers.get(&id)?.as_ref()?;
                let mut pending = vec![id];
                let mut visited = FxHashSet::default();
                let mut paths = Vec::new();
                while let Some(source) = pending.pop() {
                    if !visited.insert(source) {
                        return None;
                    }
                    let readers = self.token_readers.get(&source)?.as_ref()?;
                    if readers.is_empty() {
                        return None;
                    }
                    for &TokenReader {
                        module: reader,
                        local,
                        default_observed,
                        unobserved,
                    } in readers
                    {
                        let parsed = modules[&reader].parsed.as_ref()?;
                        if unobserved
                            && !cyclic.contains(&reader)
                            && let Some(imported) = scopes.get(&reader)
                            && parsed.ast.with_ast(|program| {
                                wake_css_in_js::can_omit_token_contracts(program, it, imported)
                            })
                        {
                            continue;
                        }
                        let (reads, forwards) = parsed.ast.with_ast(|program| {
                            wake_css_in_js::token_read_paths(program, it, local)
                        })?;
                        paths.extend(reads);
                        if forwards && default_observed? {
                            pending.push(reader);
                        }
                    }
                }
                paths.sort_unstable();
                paths.dedup();
                Some((id, paths))
            })
            .collect()
    }
}

#[derive(Clone)]
enum ScanInput {
    Loaded(Arc<Loaded>),
    Tracked(Vc<Content>),
}

/// BFS 一层内的一个待处理模块（读文件后、resolve 前）。
struct LayerItem {
    id: u32,
    path: PathBuf,
    federation_resolution_context: FederationResolutionContext,
    input: ScanInput,
    source_type: SourceType,
    content_key: u64,
    /// 缓存摘要命中则为 `Some`（该模块跳过 parse）。
    cached: Option<Arc<ModuleSummary>>,
    memory_liveness: Option<Arc<ModuleLiveness>>,
    memory_block_info: Option<ConcatBlockInfo>,
    memory_deps: Option<Vec<ParsedDep>>,
}

/// 驱动层两遍处理的中转态：Pass 1（串行）算好 deps/liveness/block_info 并收集 resolve 请求，
/// Pass P（并行）resolve 全部请求，Pass 2（串行）按序消费结果填 `dep_ids` + assign_id + 建 `ModuleRec`。
/// 拆两遍是为把昂贵的 resolve（FS 探测）从串行的 id 分配/建图记账中剥出来并行——而 id 分配顺序
/// （= 模块序 × 依赖序）在 Pass 2 严格复刻原单层循环，故产物逐字节不变。
struct PendingModule {
    id: u32,
    public_component_entry: bool,
    path: PathBuf,
    federation_resolution_context: FederationResolutionContext,
    content_key: u64,
    source_type: SourceType,
    content_vc: Option<Vc<Content>>,
    deps: Vec<ParsedDep>,
    liveness: Option<Arc<ModuleLiveness>>,
    block_info: Option<ConcatBlockInfo>,
    has_top_level_await: bool,
    parse_vc_opt: Option<Vc<ParsedModule>>,
    parsed_opt: Option<Arc<ParsedModule>>,
}

// This private runtime marker follows the JSX mode, independently of NODE_ENV,
// which can also be "development" for a standalone browser bundle.
const DEBUG_STATE: &str = "globalThis.__WAKE_DEBUG_STATE__";

impl IncrementalBundler {
    /// Options are checked by BuildSession before entering this boundary. Resolver/FS state
    /// stays fresh; the copied tasks capture compiler values and Vc handles, never filesystem I/O.
    pub(crate) fn inherit_compilation(&mut self, accepted: &mut Self) -> bool {
        let Some(engine) = Arc::get_mut(&mut accepted.engine) else {
            return false;
        };
        self.engine = Arc::new(engine.fork());
        self.compiler = accepted.compiler.clone();
        self.interner = Arc::clone(&accepted.interner);
        self.content_cells = accepted.content_cells.clone();
        self.optimize_linker_cells = accepted.optimize_linker_cells.clone();
        self.emit_linker_cells = accepted.emit_linker_cells.clone();
        self.css_codegen_cells = accepted.css_codegen_cells.clone();
        self.optimize_options_cells = accepted.optimize_options_cells.clone();
        self.codegen_exec_counts = accepted.codegen_exec_counts.clone();
        *self.load_cache.lock().unwrap() = accepted.load_cache.lock().unwrap().clone();
        self.memory_summaries = accepted.memory_summaries.clone();
        self.memory_parse_vcs = accepted.memory_parse_vcs.clone();
        self.stable_graph = accepted.stable_graph.clone();
        self.link_plan = accepted.link_plan.clone();
        self.map_fragments = accepted.map_fragments.clone();
        self.worker_artifacts = accepted.worker_artifacts.clone();
        self.topology_invalidated.store(
            accepted.topology_invalidated.load(Ordering::Acquire),
            Ordering::Release,
        );
        self.last_module_count = accepted.last_module_count;
        true
    }

    pub fn new(fs: Arc<dyn FileSystem>) -> IncrementalBundler {
        Self::new_with_lifetime(fs, false)
    }

    /// Construct a bundler for exactly one build invocation.
    ///
    /// Without source maps the optimizer and emitter pass their results directly
    /// to the next stage. Watch/dev sessions must use [`IncrementalBundler::new`].
    #[doc(hidden)]
    pub fn new_one_shot(fs: Arc<dyn FileSystem>) -> IncrementalBundler {
        Self::new_with_lifetime(fs, true)
    }

    fn new_with_lifetime(fs: Arc<dyn FileSystem>, one_shot: bool) -> IncrementalBundler {
        // 默认 define：`process.env.NODE_ENV → "production"`（与旧 codegen 硬编码默认逐字节一致）。
        let default_define: Arc<[(String, String)]> = Arc::from(vec![
            (DEBUG_STATE.to_owned(), "false".to_owned()),
            (
                "process.env.NODE_ENV".to_string(),
                "\"production\"".to_string(),
            ),
            ("import.meta.hot".to_string(), "false".to_string()),
            (
                "import.meta.url".to_string(),
                "__wake_require__.metaUrl()".to_string(),
            ),
        ]);
        let define_hash = hash_define(&default_define);
        let default_target = TargetEnv::default();
        let resolution_environment = Arc::new(ResolutionEnvironment::new(fs));
        let compiler = CompilerBackend::new();
        let interner = compiler.interner_owner();
        IncrementalBundler {
            worker_artifacts: WorkerArtifacts::default(),
            worker_cache_dir: None,
            resolver: resolution_environment.resolver(),
            resolve_options: ResolveOptions::default(),
            platform: BuildPlatform::Browser,
            module_format: ModuleFormat::Iife,
            external_packages: Arc::from(Vec::<String>::new()),
            federation_remotes: Arc::from(Vec::<String>::new()),
            federation_shared: Arc::from(Vec::<(String, String, String)>::new()),
            federation_shared_fallback_roots: Arc::from(Vec::<PathBuf>::new()),
            federation_entry_export: None,
            federation_entry_export_build_scoped: false,
            component_factories: false,
            component_discovery: false,
            federation_expose_roots: Arc::from(Vec::<(String, String)>::new()),
            fs: resolution_environment.file_system(),
            resolution_environment,
            compiler,
            interner,
            engine: Arc::new(if one_shot {
                Engine::new_one_shot()
            } else {
                Engine::new()
            }),
            one_shot,
            one_shot_built: false,
            #[cfg(test)]
            streamed_bodies: 0,
            #[cfg(test)]
            fused_bodies: 0,
            #[cfg(test)]
            longest_fused_run: 0,
            #[cfg(test)]
            released_inputs: 0,
            #[cfg(test)]
            driver_mappings: 0,
            #[cfg(test)]
            background_emissions: 0,
            #[cfg(test)]
            parallel_plans: 0,
            #[cfg(test)]
            early_ids: 0,
            released_task_exec_count: 0,
            direct_parse_count: 0,
            exec: global_executor(),
            define: default_define,
            define_hash,
            content_cells: FxHashMap::default(),
            optimize_linker_cells: FxHashMap::default(),
            emit_linker_cells: FxHashMap::default(),
            css_codegen_cells: FxHashMap::default(),
            optimize_options_cells: FxHashMap::default(),
            codegen_exec_counts: new_codegen_exec_counts(),
            load_cache: Arc::new(Mutex::new(LoadCache::default())),
            load_exec_count: Arc::new(AtomicU64::new(0)),
            load_cache_enabled: false,
            resolve_exec_count: Arc::new(AtomicU64::new(0)),
            memory_summaries: FxHashMap::default(),
            memory_parse_vcs: FxHashMap::default(),
            stable_graph: None,
            link_plan: None,
            map_fragments: None,
            link_plan_reuse_count: AtomicU64::new(0),
            topology_invalidated: AtomicBool::new(true),
            topology_reuse_count: AtomicU64::new(0),
            last_module_count: 0,
            tree_shaking: false,
            code_splitting: false,
            isolated_chunks: false,
            #[cfg(test)]
            p3_reference: false,
            browser_delivery: crate::BrowserDelivery::default(),
            hash_single_chunk_entry: false,
            entry_chunk_name: None,
            content_hash: true,
            share_threshold: 2,
            cache: None,
            cache_destination: None,
            pending_cache_warning: None,
            pnp_detected: None,
            extract_css: false,
            asset_inline_limit: usize::MAX,
            public_path: "/".to_string(),
            minify: false,
            dead_module_elimination: false,
            drop_console: false,
            drop_debugger: false,
            sourcemap: false,
            css_in_js: false,
            project_root: None,
            jsx: JsxRuntimeOptions::default(),
            target_fingerprint: default_target.fingerprint(),
            target: default_target,
        }
    }

    /// Replace the shared production executor before a test build so determinism can be checked
    /// across different worker counts. This intentionally stays test-only: production contexts
    /// share one process-wide pool to bound total thread ownership.
    #[cfg(test)]
    pub(crate) fn set_test_thread_count(&mut self, threads: usize) -> &mut Self {
        self.exec = Arc::new(Executor::new(threads));
        self
    }

    /// 设置已规范化目标环境，并将其稳定指纹混入 parse/transform 内容键。
    pub fn set_target_env(&mut self, target: TargetEnv) -> &mut Self {
        let fingerprint = target.fingerprint();
        if fingerprint != self.target_fingerprint {
            // Parse tasks close over the selected transform set. A target change on a long-lived
            // bundler must not reuse task nodes created under the old target. Configuration
            // changes are rare, so rebuilding this in-memory graph is simpler and safer than
            // keeping a second configuration input on every parse edge.
            self.reset_parse_graph();
        }
        self.target_fingerprint = fingerprint;
        self.target = target;
        self
    }

    /// 设置 bundle 宿主平台。平台改变条件导出与 Node builtin 的处理。
    pub fn set_platform(&mut self, platform: BuildPlatform) -> &mut Self {
        if self.platform != platform {
            self.platform = platform;
            self.reset_parse_graph();
        }
        self
    }

    /// 设置入口模块输出格式。
    pub fn set_module_format(&mut self, format: ModuleFormat) -> &mut Self {
        if self.module_format != format {
            self.module_format = format;
            self.link_plan = None;
        }
        self
    }

    /// 设置由宿主运行时提供的裸 npm 包。包名同时匹配其子路径。
    pub fn set_external_packages(&mut self, mut packages: Vec<String>) -> &mut Self {
        packages.sort();
        packages.dedup();
        if self.external_packages.as_ref() != packages.as_slice() {
            self.external_packages = packages.into();
            self.reset_parse_graph();
        }
        self
    }

    /// Configure the explicit remote container names recognized by the linker.
    ///
    /// This is an internal build view of the public federation contract: manifests, origin policy,
    /// and shared dependency policy stay outside the resolver hot path. Changing the set rebuilds
    /// the retained graph because the same source edge changes from a filesystem dependency to a
    /// runtime-owned target.
    pub fn set_federation_remotes(&mut self, mut remotes: Vec<String>) -> &mut Self {
        remotes.sort();
        remotes.dedup();
        if self.federation_remotes.as_ref() != remotes.as_slice() {
            self.federation_remotes = remotes.into();
            self.reset_parse_graph();
        }
        self
    }

    pub(crate) fn enable_component_factories(&mut self) {
        self.component_factories = true;
        self.enable_code_splitting();
        self.enable_css_extraction();
    }

    /// Publish this build's entry namespace under a container/expose identity instead of the
    /// legacy page-global application entry slot. Numeric module IDs remain private to this
    /// bundle's closure.
    pub fn set_federation_entry_export(
        &mut self,
        container: impl Into<String>,
        expose: impl Into<String>,
    ) -> &mut Self {
        self.federation_entry_export = Some((container.into(), expose.into()));
        self.federation_entry_export_build_scoped = false;
        self
    }

    /// Publish an immutable remote build's entry under `[container][buildId][expose]`.
    ///
    /// The emitted module must execute through the federation broker. The broker installs an
    /// execution context keyed by the exact asset URL before evaluating it; this prevents two
    /// builds of the same container from sharing factories or namespaces.
    pub fn set_federation_build_scoped_entry_export(
        &mut self,
        container: impl Into<String>,
        expose: impl Into<String>,
    ) -> &mut Self {
        self.federation_entry_export = Some((container.into(), expose.into()));
        self.federation_entry_export_build_scoped = true;
        self
    }

    /// Bind synthetic dynamic-root chunk names to canonical expose keys.
    pub fn set_federation_expose_roots(&mut self, mut exposes: Vec<(String, String)>) -> &mut Self {
        exposes.sort();
        exposes.dedup();
        self.federation_expose_roots = exposes.into();
        self
    }

    /// Configure the explicit shared dependency allowlist for a remote container build.
    pub fn set_federation_shared(
        &mut self,
        mut shared: Vec<(String, String, String)>,
    ) -> &mut Self {
        shared.sort();
        shared.dedup();
        if self.federation_shared.as_ref() != shared.as_slice() {
            self.federation_shared = shared.into();
            self.reset_parse_graph();
        }
        self
    }

    /// Mark synthetic SharedFallback entry modules whose complete static closure must resolve
    /// allowlisted shared requests locally. Ordinary Application/Expose modules retain the
    /// broker-owned shared lowering. A physical module reached through both contexts is rejected
    /// during graph construction because its dependency semantics would otherwise be ambiguous.
    pub fn set_federation_shared_fallback_roots(&mut self, roots: Vec<PathBuf>) -> &mut Self {
        let mut roots = roots
            .into_iter()
            .map(|root| normalize(&root))
            .collect::<Vec<_>>();
        roots.sort();
        roots.dedup();
        if self.federation_shared_fallback_roots.as_ref() != roots.as_slice() {
            self.federation_shared_fallback_roots = roots.into();
            self.reset_parse_graph();
        }
        self
    }

    fn reset_parse_graph(&mut self) {
        self.engine = Arc::new(if self.one_shot {
            Engine::new_one_shot()
        } else {
            Engine::new()
        });
        self.released_task_exec_count = 0;
        self.direct_parse_count = 0;
        self.content_cells.clear();
        self.optimize_linker_cells.clear();
        self.emit_linker_cells.clear();
        self.css_codegen_cells.clear();
        self.optimize_options_cells.clear();
        self.memory_summaries.clear();
        self.memory_parse_vcs.clear();
        self.stable_graph = None;
        self.link_plan = None;
        self.map_fragments = None;
        self.topology_invalidated.store(true, Ordering::Release);
    }

    /// 若入口所在项目根（含祖先）存在 `.pnp.cjs`，由统一解析环境启用 Yarn PnP。
    ///
    /// 幂等 + 惰性：`build()` 首次调用会自动触发；显式调用可提前决定日志/行为。
    pub fn enable_pnp(&mut self, start_dir: &Path) -> bool {
        if let Some(detected) = self.pnp_detected {
            return detected;
        }
        let enabled = self.resolution_environment.has_pnp_root(start_dir);
        self.pnp_detected = Some(enabled);
        enabled
    }

    /// 设置解析选项（含路径别名 `@`/`@@`/`@@@`）。须在首次 `build()` 前调用（CLI 读配置后）。
    /// 重建解析器；跨构建保留选项，供 PnP 检测切换解析器时复用（不丢别名）。
    /// 保持既定行为 `resolve.alias`（WAKE-COMPATIBILITY §M1/§H）。
    pub fn set_resolve_options(&mut self, options: ResolveOptions) -> &mut Self {
        self.resolution_environment = Arc::new(ResolutionEnvironment::with_options(
            self.resolution_environment.base_file_system(),
            options.clone(),
        ));
        self.fs = self.resolution_environment.file_system();
        self.resolver = self.resolution_environment.resolver();
        self.pnp_detected = None;
        self.resolve_options = options;
        self
    }

    /// 设置编译期 define 表（`静态成员链 → 字面量源码`），如
    /// `[("process.env.NODE_ENV", "\"development\"")]`。指纹混入产物缓存键，
    /// dev↔prod 切换自动失效旧产物。WAKE-COMPATIBILITY §M3。
    pub fn set_define(&mut self, mut define: Vec<(String, String)>) -> &mut Self {
        define.retain(|(key, _)| key != DEBUG_STATE);
        define.push((DEBUG_STATE.to_owned(), self.jsx.dev.to_string()));
        self.define = Arc::from(define);
        self.define_hash = hash_define(&self.define);
        self
    }

    /// 启用 prod CSS 抽取（WAKE-COMPATIBILITY §M3）：CSS 不注入 `<style>`，聚合为独立 `.css` 产物
    /// （见 [`BuildOutput::assets`]）。dev 保持关闭，让整页 Live Reload 后由运行时重新注入样式。
    pub fn enable_css_extraction(&mut self) -> &mut Self {
        self.extract_css = true;
        self
    }

    /// 资源内联字节上限（超阈值写独立产物）。prod 设 4096；dev/默认 `usize::MAX`（全内联）。
    pub fn set_asset_inline_limit(&mut self, limit: usize) -> &mut Self {
        self.asset_inline_limit = limit;
        self
    }

    /// 资源 URL / chunk 加载的 `publicPath` 前缀（如 `/app/`）。前者由 loader 拼进模块导出的 URL，
    /// 后者由 entry chunk 注入运行时 `__wake__.publicPath`（`loadFile` 拼 async chunk 的 `script.src`）。
    pub fn set_public_path(&mut self, public_path: impl Into<String>) -> &mut Self {
        self.public_path = public_path.into();
        self
    }

    /// 设置 CSS 编译产物的路径身份根。应用层应传已规范化的项目根；测试或虚拟文件系统使用
    /// 相对模块路径时可省略。
    pub fn set_project_root(&mut self, root: impl Into<PathBuf>) -> &mut Self {
        self.project_root = Some(root.into());
        self
    }

    fn css_module_seed(&self, path: &Path) -> String {
        map_source_name(path, self.project_root.as_deref())
    }

    /// 启用完整生产优化管线：语义优化、紧凑 codegen 与作用域安全的标识符改名。
    ///
    /// `minify` 是压缩行为的唯一开关；调用方不应再额外启用 name mangling。
    pub fn enable_minify(&mut self) -> &mut Self {
        self.minify = true;
        self
    }

    /// 启用死模块消除：emit 前从 entry 按优化器报告的结构化保留依赖边重算可达集，
    /// 丢弃不可达模块。发射后 JavaScript 字符串不再参与该判定。
    pub fn enable_dead_module_elimination(&mut self) -> &mut Self {
        self.dead_module_elimination = true;
        self
    }

    /// 启用 **Source Map** 产出（WAKE-COMPATIBILITY §M4d）。
    ///
    /// 产物 chunk 的 [`OutputChunk::source_map`](crate::OutputChunk::source_map) 将带上 V3 JSON，
    /// 由调用方决定写盘（`<chunk>.js.map`）或经 dev server 提供。
    ///
    /// mapped 与 unmapped 构建共用同一发射器，开启映射不会改变 JavaScript 主体字节。
    pub fn enable_sourcemap(&mut self) -> &mut Self {
        self.sourcemap = true;
        self
    }

    /// 为每个模块解析 CSS-in-JS 插值可见的 import 绑定静态值。
    ///
    /// 按**依赖拓扑序**推进，实现跨模块**多层**常量传播：处理某模块前，其依赖的导出已算好，
    /// 于是该模块的导出常量可以引用依赖的常量，再供下游引用——`a → b → c` 的链可完整传播。
    ///
    /// 环的处理：DFS 后序遍历，遇到正在访问中的节点直接跳过（该边不参与传播）。环内模块仍会
    /// 用「当时已算出的部分」求值——可能少解析出几个值，但绝不会产出错误值。
    fn resolve_css_in_js_scopes(
        &self,
        modules: &FxHashMap<u32, ModuleRec>,
        ordered: &[u32],
        plan: &CssEvaluationPlan,
    ) -> FxHashMap<u32, Arc<wake_css_in_js::value::Scope>> {
        let _progress = wake_common::progress::step("css-scopes", String::new);
        use wake_css_in_js::value::{Scope, collect_imports, collect_static_reexports};

        // 依赖后序：保证每个模块被处理时，其依赖（若非环）已处理完。
        let mut order: Vec<u32> = Vec::with_capacity(ordered.len());
        let mut state: FxHashMap<u32, u8> = FxHashMap::default(); // 0=访问中 1=已完成
        for &root in ordered {
            let mut stack = vec![(root, false)];
            while let Some((id, expanded)) = stack.pop() {
                if expanded {
                    if state.insert(id, 1) != Some(1) {
                        order.push(id);
                    }
                    continue;
                }
                match state.get(&id) {
                    Some(_) => continue, // 已完成 或 访问中（成环）→ 跳过该边
                    None => {
                        state.insert(id, 0);
                        stack.push((id, true));
                        if let Some(rec) = modules.get(&id) {
                            for dependency in &rec.dep_ids {
                                if !state.contains_key(&dependency.module_id) {
                                    stack.push((dependency.module_id, false));
                                }
                            }
                        }
                    }
                }
            }
        }

        let mut exports_of: FxHashMap<u32, wake_css_in_js::StaticExports> = FxHashMap::default();
        let mut scopes = FxHashMap::default();

        for &id in &order {
            // Preserve the original DFS order (including cycles), but evaluate only static inputs.
            if !plan.static_inputs.contains(&id) {
                continue;
            }
            let Some(rec) = modules.get(&id) else {
                continue;
            };
            let parsed = rec
                .parsed
                .as_ref()
                .expect("CSS evaluation input must be parsed");
            let _progress =
                wake_common::progress::task("css-module-scope", || rec.path.display().to_string());

            // ① 用**已算好的依赖导出**装配本模块的 import 作用域。
            let imports = parsed.ast.with_ast(|p| collect_imports(p, &self.interner));
            let mut scope = Scope::default();
            for (local, specifier, imported_name) in imports {
                // 说明符 → 依赖模块 id（linker 已解析过的同一张表）。
                let Some(dep_id) = rec
                    .dep_ids
                    .iter()
                    .find(|dependency| {
                        dependency.request.specifier == specifier
                            && dependency.request.kind == ModuleRequestKind::StaticImport
                    })
                    .map(|dependency| dependency.module_id)
                else {
                    continue;
                };
                let Some(ex) = exports_of.get(&dep_id) else {
                    continue;
                };
                if imported_name == "*" {
                    // `import * as ns` → 命名空间对象（按名排序保证产物确定性）
                    let mut v: Vec<_> =
                        ex.iter().map(|(k, val)| (k.clone(), val.clone())).collect();
                    v.sort_by(|a, b| a.0.cmp(&b.0));
                    scope.insert(local, wake_css_in_js::StaticValue::Obj(v));
                } else if let Some(v) = ex.get(&imported_name) {
                    scope.insert(local, v.clone());
                }
            }

            // ② 带着该作用域算本模块的导出，供下游模块引用（多层传播的关键）。
            // seed 须与 codegen 期 `transform` 用的完全一致，否则跨模块引用到的类名会对不上。
            let seed = self.css_module_seed(&rec.path);
            let mut ex = parsed.ast.with_ast(|p| {
                wake_css_in_js::collect_static_exports_with(p, &self.interner, &seed, &scope)
            });
            let reexports = parsed
                .ast
                .with_ast(|p| collect_static_reexports(p, &self.interner));
            for reexport in reexports {
                let Some(dep_id) = rec
                    .dep_ids
                    .iter()
                    .find(|dependency| {
                        dependency.request.specifier == reexport.specifier
                            && dependency.request.kind == ModuleRequestKind::StaticImport
                    })
                    .map(|dependency| dependency.module_id)
                else {
                    continue;
                };
                let Some(dependency_exports) = exports_of.get(&dep_id) else {
                    continue;
                };
                match (reexport.imported, reexport.exported) {
                    (Some(imported), Some(exported)) => {
                        if let Some(value) = dependency_exports.get(&imported) {
                            ex.insert(exported, value.clone());
                        }
                    }
                    (None, Some(exported)) => {
                        let mut namespace: Vec<_> = dependency_exports
                            .iter()
                            .map(|(name, value)| (name.clone(), value.clone()))
                            .collect();
                        namespace.sort_by(|left, right| left.0.cmp(&right.0));
                        ex.insert(exported, wake_css_in_js::StaticValue::Obj(namespace));
                    }
                    (None, None) => {
                        for (name, value) in dependency_exports {
                            if name != "default" {
                                ex.entry(name.clone()).or_insert_with(|| value.clone());
                            }
                        }
                    }
                    (Some(_), None) => unreachable!("named re-export always has an export name"),
                }
            }
            if !ex.is_empty() {
                exports_of.insert(id, ex);
            }
            if plan.transforms.contains(&id) {
                scopes.insert(id, Arc::new(scope));
            }
        }
        scopes
    }

    /// 设置 JSX 运行时口径。
    ///
    /// - `dev = true` → 用 **dev runtime**（`jsxDEV` + `{fileName,lineNumber,columnNumber}`），
    ///   开发工具 借此显示组件栈；`wake dev` 应开启。
    /// - `import_source` → `jsxImportSource`（默认 `"@crab-dev/aot-dom"`，可指向 `@example/jsx` 等）。
    ///
    /// 该口径会**改变解析出的依赖说明符**，故已混入 `content_key`（见 [`content_key_of`]）——
    /// dev 与 prod 的模块摘要缓存彼此隔离，不会交叉复用。
    pub fn set_jsx_runtime(&mut self, dev: bool, import_source: impl Into<Arc<str>>) -> &mut Self {
        let next = JsxRuntimeOptions {
            dev,
            import_source: import_source.into(),
        };
        if self.jsx != next {
            self.reset_parse_graph();
            // JSX 转换选项参与增量身份。
            // 长生命周期 bundler 切换 dev/prod 后不能复用另一口径的已加载源码。
            self.load_cache.lock().unwrap().clear();
        }
        let mode_changed = self.jsx.dev != next.dev;
        self.jsx = next;
        if mode_changed {
            self.set_define(self.define.to_vec());
        }
        self
    }

    /// 启用 `@crab-dev/css` 的**零运行时 CSS-in-JS** 编译（WAKE-COMPATIBILITY §M5）。
    ///
    /// 从 `@crab-dev/css` import 的 `` css`...` `` 标签模板在构建期求值并抽取为静态 CSS，
    /// 表达式替换为类名字符串——运行时零样式计算。插值支持字面量/模板/对象/数组/成员访问，
    /// 以及它们引用的顶层 `const`（含跨模块 import 的静态导出）；无法求值者报警并跳过该条声明。
    ///
    /// prod（配合 [`enable_css_extraction`](Self::enable_css_extraction)）汇入
    /// `styles.<hash>.css`；dev 则随模块体 `<style>` 注入。
    pub fn enable_css_in_js(&mut self) -> &mut Self {
        self.css_in_js = true;
        self
    }

    /// 启用 `console.*` 调用移除（prod build 可选）。
    pub fn enable_drop_console(&mut self) -> &mut Self {
        self.drop_console = true;
        self
    }

    /// 启用 `debugger` 语句移除（prod build 可选）。
    pub fn enable_drop_debugger(&mut self) -> &mut Self {
        self.drop_debugger = true;
        self
    }

    /// 是否已启用 Yarn PnP（须在 `build()`/`enable_pnp` 之后查询）。
    #[cfg(test)]
    pub fn is_pnp(&self) -> bool {
        self.pnp_detected == Some(true)
    }

    /// 启用持久化构建缓存（PLAN §7.1）：从 `path` 载入既有缓存；构建结束 `store` 回盘。
    /// 让全新进程的冷构建跳过未变模块的 parse + codegen（「冷启动首跑毫秒级」）。opt-in。
    pub fn enable_persistent_cache(&mut self, path: PathBuf) -> &mut Self {
        self.open_cache(CacheDestination::Build(path));
        self
    }

    pub(super) fn set_worker_cache_dir(&mut self, dir: Option<PathBuf>) {
        self.worker_cache_dir = dir;
    }

    pub(super) fn enable_worker_cache(&mut self, path: PathBuf) {
        self.open_cache(CacheDestination::Worker(path));
    }

    fn open_cache(&mut self, destination: CacheDestination) {
        let _progress =
            wake_common::progress::phase("cache-load", || destination.path().display().to_string());
        let (cache, warning) = match destination.load() {
            CacheLoadOutcome::Loaded(cache) => (*cache, None),
            CacheLoadOutcome::Missing | CacheLoadOutcome::Incompatible { .. } => {
                (BuildCache::new(), None)
            }
            CacheLoadOutcome::Corrupt(error) => (
                BuildCache::new(),
                Some(format!("载入持久化缓存时发现损坏：{error}")),
            ),
            CacheLoadOutcome::Io(error) => (
                BuildCache::new(),
                Some(format!("载入持久化缓存时发生 I/O 错误：{error}")),
            ),
        };
        self.cache = Some(cache);
        self.cache_destination = Some(destination);
        self.pending_cache_warning = warning;
    }

    /// 启用 Tree Shaking（移除未用导出，PLAN §6.6）。prod build 用；dev 保持关闭以缩短增量重建。
    pub fn enable_tree_shaking(&mut self) -> &mut Self {
        self.tree_shaking = true;
        self
    }

    /// 启用代码分割（动态 import 切 async chunk，PLAN §6.5）。
    pub fn enable_code_splitting(&mut self) -> &mut Self {
        self.code_splitting = true;
        self
    }

    pub(crate) fn enable_isolated_chunks(&mut self) {
        self.isolated_chunks = true;
    }

    pub(crate) fn set_browser_delivery(&mut self, policy: crate::BrowserDelivery) {
        self.browser_delivery = policy;
    }

    /// 让未分割的生产入口使用 `entry.<content-hash>.js`。
    ///
    /// 默认关闭，因此普通单包构建仍输出历史文件名 `bundle.js`。该选项仍服从
    /// [`set_content_hash`](Self::set_content_hash)：全局关闭内容 hash 时输出 `entry.js`。
    pub fn enable_single_chunk_content_hash(&mut self) -> &mut Self {
        self.hash_single_chunk_entry = true;
        self
    }

    /// 设置入口 chunk 的逻辑文件名（不含扩展名与 hash），同时适用于单包和代码分割。
    pub fn set_entry_chunk_name(&mut self, name: impl Into<String>) -> &mut Self {
        let name: Arc<str> = Arc::from(name.into());
        if self.entry_chunk_name.as_deref() != Some(name.as_ref()) {
            self.entry_chunk_name = Some(name);
            self.reset_parse_graph();
        }
        self
    }

    /// 设置产物文件名是否带内容 hash（默认开）。dev 若开分割宜关（稳定 URL）。
    pub fn set_content_hash(&mut self, on: bool) -> &mut Self {
        self.content_hash = on;
        self
    }

    /// 累计任务执行次数，包含不保留查询结果的单次解析。整个管线命中时不增加。
    pub fn task_exec_count(&self) -> u64 {
        self.released_task_exec_count
            .saturating_add(self.engine.exec_count())
            .saturating_add(self.direct_parse_count)
    }

    /// 实际执行 loader/文件读取的累计次数；generation 内存加载缓存命中不增加。
    pub fn load_exec_count(&self) -> u64 {
        self.load_exec_count.load(Ordering::Relaxed)
    }

    pub fn resolve_exec_count(&self) -> u64 {
        self.resolve_exec_count.load(Ordering::Relaxed)
    }

    pub fn topology_reuse_count(&self) -> u64 {
        self.topology_reuse_count.load(Ordering::Relaxed)
    }

    /// Number of generations that reused the previous semantic link/chunk plan.
    pub fn link_plan_reuse_count(&self) -> u64 {
        self.link_plan_reuse_count.load(Ordering::Relaxed)
    }

    /// 由 generation-aware `BuildSession` 启用。直接打包器保持每次读取文件的兼容语义。
    pub(crate) fn enable_load_cache(&mut self) {
        self.load_cache_enabled = true;
    }

    #[cfg(test)]
    pub(crate) fn load_cache_enabled_for_test(&self) -> bool {
        self.load_cache_enabled
    }

    /// 通知文件系统 generation 已变化。内容 cell 会在下一次扫描时按文本精确更新；
    /// resolver 的成功/失败路径缓存必须立即清空，以识别新增、删除和重命名文件。
    pub fn invalidate_filesystem(&self) {
        self.resolution_environment.invalidate_all();
        self.load_cache.lock().unwrap().clear();
        self.topology_invalidated.store(true, Ordering::Release);
    }

    /// 精确失效 watcher 报告的路径。创建/删除/重命名还会使路径解析结果失效；
    /// 普通内容修改保留 resolver cache。
    pub fn invalidate_paths(&self, paths: &[PathBuf], structural: bool) {
        self.invalidate_and_check(paths, structural);
    }

    pub(super) fn classify_reported_files(&self, paths: &[PathBuf]) -> ReportedFile {
        let cache = self.load_cache.lock().unwrap();
        // An ordinary script can be imported under another spelling (links,
        // junctions or case). Missing or identical prior text cannot rule this
        // out. Drop all snapshots in that case, including ones outside the live
        // graph. Independent files with identical text may also take this path.
        let mut reported = FxHashSet::default();
        let mut lengths = FxHashSet::default();
        let mut sources = FxHashSet::default();
        for path in paths {
            if !is_script_path(path)
                || path.file_name().is_some_and(|name| name == ".pnp.cjs")
                || self.resolution_environment.watch_alias(path).is_some()
                || cache.aliases.contains_key(path)
            {
                continue;
            }
            let Some((key, previous)) = cache.entries.get_key_value(&normalize(path)) else {
                return ReportedFile::Ambiguous;
            };
            reported.insert(key.as_os_str());
            lengths.insert(previous.source.len());
            sources.insert(previous.source.as_str());
        }
        let Some(&name) = reported.iter().next() else {
            return ReportedFile::Structural;
        };
        // One pass per batch. Only hash source text in matching length buckets.
        if cache.entries.iter().any(|(key, loaded)| {
            lengths.contains(&loaded.source.len())
                && !reported.contains(key.as_os_str())
                && sources.contains(loaded.source.as_str())
        }) {
            return ReportedFile::Ambiguous;
        }
        // The loader may still know a script after its import was removed.
        if paths.len() == 1
            && !self.topology_invalidated.load(Ordering::Acquire)
            && self.stable_graph.as_ref().is_some_and(|graph| {
                !graph.has_resources
                    && graph
                        .modules
                        .values()
                        .any(|module| module.path.as_os_str() == name)
            })
        {
            ReportedFile::CurrentScript
        } else {
            ReportedFile::Structural
        }
    }

    pub(super) fn invalidate_and_check(
        &self,
        paths: &[PathBuf],
        structural: bool,
    ) -> Option<Recheck> {
        let normalized: FxHashSet<PathBuf> = paths.iter().map(|p| normalize(p)).collect();
        let archive_changed = normalized.iter().any(|path| {
            path.extension()
                .is_some_and(|extension| extension.eq_ignore_ascii_case("zip"))
        });
        let resolution_metadata_changed = normalized.iter().any(|p| {
            p.file_name()
                .and_then(|name| name.to_str())
                .is_some_and(|name| {
                    matches!(
                        name,
                        "package.json"
                            | "wake.toml"
                            | ".pnp.cjs"
                            | ".pnp.data.json"
                            | "yarn.lock"
                            | "package-lock.json"
                            | "pnpm-lock.yaml"
                    )
                })
        });
        let asset_changed = normalized.iter().any(|p| {
            p.extension().and_then(|e| e.to_str()).is_some_and(|e| {
                matches!(
                    e,
                    "png"
                        | "jpg"
                        | "jpeg"
                        | "gif"
                        | "svg"
                        | "webp"
                        | "avif"
                        | "ico"
                        | "bmp"
                        | "woff"
                        | "woff2"
                        | "ttf"
                        | "otf"
                        | "eot"
                )
            })
        });
        let check = self.load_cache.lock().unwrap().invalidate(
            &self.resolution_environment,
            &normalized,
            asset_changed,
        );
        if structural || resolution_metadata_changed || archive_changed {
            self.resolution_environment
                .invalidate_paths(normalized.iter().map(PathBuf::as_path));
            self.topology_invalidated.store(true, Ordering::Release);
            return None;
        }
        // Resources (including worker inputs) can depend on files outside the
        // main graph. Unknown extensions may also carry loader-specific inputs.
        if asset_changed
            || self.topology_invalidated.load(Ordering::Acquire)
            || self.stable_graph.as_ref()?.has_resources
            || !normalized.iter().all(|path| is_script_path(path))
        {
            return None;
        }
        check
    }

    fn load_options(&self) -> LoadOptions {
        LoadOptions {
            stable_assets: self.isolated_chunks,
            project_root: self.project_root.clone().filter(|_| self.isolated_chunks),
            extract_css: self.extract_css,
            asset_inline_limit: self.asset_inline_limit,
            public_path: self.public_path.clone(),
        }
    }

    pub(super) fn confirm_unchanged(&mut self, check: Recheck) -> bool {
        let Recheck::Source(path, previous) = check else {
            return true;
        };
        // Read at build time, never when the watcher enqueues the event.
        self.load_exec_count.fetch_add(1, Ordering::Relaxed);
        let Ok(loaded) = load_source(self.fs.as_ref(), &path, &self.load_options()) else {
            return false;
        };
        if loaded.source == previous.source
            && loaded.source_type == previous.source_type
            && loaded.css == previous.css
            && loaded.assets == previous.assets
        {
            self.load_cache
                .lock()
                .unwrap()
                .insert(&self.resolution_environment, path, previous);
            return true;
        }
        if let Some(graph) = &mut self.stable_graph {
            graph.prefetched = Some((path, Arc::new(loaded)));
        }
        false
    }

    pub(crate) fn file_system_view(&self) -> Arc<dyn FileSystem> {
        Arc::clone(&self.fs)
    }

    /// 刷新上一 generation 中 loader snapshot 已失效的模块。
    ///
    /// 只有依赖的说明符、种类及顺序都保持不变时才提交更新；任一模块改变依赖形状便返回
    /// `None`，调用方回退确定性的全量 BFS。这样普通实现编辑可复用稳定 id/解析边，而新增、
    /// 删除、重命名及 import 图变化仍走完整发现流程。
    fn refresh_stable_graph(
        &mut self,
        graph: &mut StableModuleGraph,
        load_opts: Arc<LoadOptions>,
        need_uses: bool,
        timing: bool,
        read_time: &mut std::time::Duration,
    ) -> Option<()> {
        let dirty: Vec<(u32, PathBuf)> = {
            let cache = self.load_cache.lock().unwrap();
            (0..graph.next_id)
                .filter_map(|id| {
                    let rec = graph.modules.get(&id)?;
                    (!cache.entries.contains_key(&rec.path)).then(|| (id, rec.path.clone()))
                })
                .collect()
        };
        if dirty.is_empty() {
            self.topology_reuse_count.fetch_add(1, Ordering::Relaxed);
            return Some(());
        }

        let prefetched = graph.prefetched.take();
        let jobs: Vec<_> = dirty
            .into_iter()
            .map(|(id, path)| {
                let fs = self.fs.clone();
                let opts = load_opts.clone();
                let load_cache = self.load_cache.clone();
                let env = Arc::clone(&self.resolution_environment);
                let load_exec_count = self.load_exec_count.clone();
                let ready = prefetched
                    .as_ref()
                    .filter(|(p, _)| p == &path)
                    .map(|(_, data)| Arc::clone(data));
                move || {
                    let loaded = ready
                        .map_or_else(
                            || {
                                load_exec_count.fetch_add(1, Ordering::Relaxed);
                                load_source(fs.as_ref(), &path, opts.as_ref()).map(Arc::new)
                            },
                            Ok,
                        )
                        .inspect(|loaded| {
                            load_cache.lock().unwrap().insert(
                                &env,
                                path.clone(),
                                Arc::clone(loaded),
                            );
                        });
                    (id, path, loaded)
                }
            })
            .collect();
        let tr = timing.then(crate::timer::BuildTimer::now);
        let loaded_results = self.exec.parallel(jobs);
        if let Some(t) = tr {
            *read_time += t.elapsed();
        }
        if loaded_results.iter().any(|(_, _, loaded)| loaded.is_err()) {
            return None;
        }

        struct RefreshItem {
            id: u32,
            path: PathBuf,
            loaded: Arc<Loaded>,
            content_key: u64,
            content_vc: Vc<Content>,
        }

        let mut items = Vec::with_capacity(loaded_results.len());
        for (id, path, loaded) in loaded_results {
            let loaded = loaded.ok()?;
            let content_key = content_key_of(
                &loaded.source,
                loaded.source_type,
                &self.jsx,
                self.target_fingerprint,
                self.css_in_js,
                &path,
            );
            let content_vc = update_input(
                &self.engine,
                &mut self.content_cells,
                &path,
                Arc::from(loaded.source.as_str()),
            );
            items.push(RefreshItem {
                id,
                path,
                loaded,
                content_key,
                content_vc,
            });
        }

        let requests: Vec<_> = items
            .iter()
            .map(|item| {
                let cell = item.content_vc;
                let st = item.loaded.source_type;
                let compiler = self.compiler.clone();
                let jsx = self.jsx.clone();
                let target = self.target.clone();
                let file_name = jsx.dev.then(|| Arc::<str>::from(path_to_slash(&item.path)));
                let progress_path =
                    wake_common::progress::enabled().then(|| path_to_slash(&item.path));
                move || {
                    let _progress =
                        wake_common::progress::task("parse", || progress_path.unwrap_or_default());
                    parse_request(cell, compiler, st, jsx, target, file_name)
                }
            })
            .collect();
        let engine = Arc::clone(&self.engine);
        let parsed_results = par_request_batched(&engine, &self.exec, requests);

        // 先验证全部依赖形状，再修改持久图。失败时整个候选图被调用方丢弃并走全量扫描。
        for (item, (_, parsed)) in items.iter().zip(&parsed_results) {
            let old = graph.modules.get(&item.id)?;
            if old.source_type != item.loaded.source_type
                || !same_dependency_shape(&old.deps, &parsed.deps)
            {
                return None;
            }
        }

        for (item, (parse_vc, parsed)) in items.into_iter().zip(parsed_results) {
            let deps = parsed.deps.clone();
            let uses = if need_uses {
                parsed
                    .ast
                    .with_ast(|p| collect_static_uses(p, self.interner.as_ref()))
            } else {
                Vec::new()
            };
            let liveness = Some(Arc::new(parsed.ast.with_ast(|p| {
                collect_module_liveness_with_transforms(p, self.interner.as_ref(), self.css_in_js)
            })));
            // Target-kind facts are required by linked import semantics in readable and minified
            // builds alike, not just by minified scope concatenation.
            let block_info = parsed
                .ast
                .with_ast(|program| scan_concat_block_info(program, &self.interner));

            let rec = graph.modules.get_mut(&item.id)?;
            self.memory_parse_vcs.insert(item.content_key, parse_vc);
            if parsed.diagnostics.is_empty() && (self.cache.is_some() || self.load_cache_enabled) {
                let live = liveness
                    .as_ref()
                    .expect("cache summary always includes liveness");
                let summary = scan_summary(&parsed, uses, live, block_info, &self.interner);
                // Dependency targets and path identities survived the shape check.
                // A summary covers the remaining link facts, including ESM kind,
                // top-level await and export liveness. Compare before overwriting.
                if self
                    .memory_summaries
                    .get(&rec.content_key)
                    .is_none_or(|old| old.persisted != summary)
                {
                    graph.link_hash = None;
                }
                self.memory_summaries.insert(
                    item.content_key,
                    MemoryScanSummary {
                        persisted: summary.clone(),
                        deps: deps.clone(),
                        liveness: live.clone(),
                        block_info,
                    },
                );
                if let Some(cache) = self.cache.as_mut() {
                    cache.put_shared_summary(item.content_key, summary);
                }
            } else {
                graph.link_hash = None;
            }

            rec.content_key = item.content_key;
            rec.source_type = item.loaded.source_type;
            rec.content_vc = Some(item.content_vc);
            rec.deps = deps;
            // Minified scope concatenation also consumes namespace-identity facts from this
            // parser generation. Retain an analysis already paid for by the generation cache even
            // during a readable build, so switching that stable graph to minify cannot lose it.
            rec.liveness = liveness;
            rec.block_info = Some(block_info);
            rec.has_top_level_await = parsed.has_top_level_await;
            rec.parse_vc = Some(parse_vc);
            rec.parsed = Some(parsed);
        }

        self.topology_reuse_count.fetch_add(1, Ordering::Relaxed);
        Some(())
    }

    /// 从 `entry` 增量 + 并行打包。
    pub fn build(&mut self, entry: &Path) -> BuildOutput {
        self.build_recorded(entry, None)
    }

    pub(crate) fn build_recorded(
        &mut self,
        entry: &Path,
        linked: Option<&mut Vec<crate::LinkedModule>>,
    ) -> BuildOutput {
        self.build_with_store(entry, linked, None)
    }

    pub(crate) fn build_with_store(
        &mut self,
        entry: &Path,
        linked: Option<&mut Vec<crate::LinkedModule>>,
        publication: Option<&mut PublicationStore>,
    ) -> BuildOutput {
        let _progress = wake_common::progress::phase("bundle", || entry.display().to_string());
        let scan_progress = wake_common::progress::phase("scan", || entry.display().to_string());
        assert!(
            !self.one_shot || !self.one_shot_built,
            "one-shot IncrementalBundler may only build once"
        );
        self.one_shot_built = true;
        let codegen_exec_before = codegen_exec_count(&self.codegen_exec_counts);
        // 首次 build 前惰性探测 Yarn PnP（从入口目录向上找 `.pnp.cjs`）。命中则 fs 变 zip 感知、
        // 解析器切 PnP 模式；非 PnP 项目无副作用。dev/watch 复用同一 bundler，只探一次。
        if self.pnp_detected.is_none() {
            let entry_norm = normalize(entry);
            let start_dir = entry_norm.parent().unwrap_or(Path::new("")).to_path_buf();
            self.enable_pnp(&start_dir);
        }
        // 分阶段计时（仅 `WAKE_TIMING` 环境变量存在时打印，用于定位性能热点）。
        let timing = std::env::var_os("WAKE_TIMING").is_some();
        let t0 = crate::timer::BuildTimer::now();
        let mut resolve_time = std::time::Duration::ZERO;
        let mut read_time = std::time::Duration::ZERO;

        let mut diagnostics = Vec::new();
        let mut cache_warnings: Vec<String> =
            self.pending_cache_warning.take().into_iter().collect();
        let entry_norm = normalize(entry);

        // uses 只进缓存摘要（Tree Shaking 的 keep 集走绑定级 liveness，不读 uses），无缓存则白算。
        let need_uses = self.cache.is_some() || self.load_cache_enabled;
        // Capture this before scanning starts populating the summary table. A retained
        // request miss alone cannot rule out a hit in the independent emission table.
        let cold_single_file = self.one_shot
            && !self.sourcemap
            && !self.code_splitting
            && !self.isolated_chunks
            && self.cache.as_ref().is_none_or(BuildCache::is_empty);

        // 加载选项（CSS 抽取 / 资源阈值 / publicPath）+ 带外产物收集（WAKE-COMPATIBILITY §M3）。
        // Arc 包裹：每层并行读取时克隆句柄进 worker 闭包（`'static` 约束）。
        let load_opts = Arc::new(self.load_options());
        // Persistent artifacts never own source bytes. A one-shot build can therefore fuse exact
        // relative resolution with the real source read even when persistent caching is enabled.
        // Only the generation load cache needs the canonical resolver path for future reuse.
        let prefetch_exact_relative = self.one_shot && !self.load_cache_enabled;

        let mut module_to_id: FxHashMap<ModuleIdentity, u32> =
            FxHashMap::with_capacity_and_hasher(self.last_module_count, Default::default());
        // A successful source read proves that this exact physical candidate is available for the
        // remainder of the one-shot build. Keep its assigned ID alongside the normalized path:
        // package identities may intentionally collapse different install locations, while loader
        // failures and their canonical fallback diagnostics remain physical-path specific.
        let mut successfully_loaded_candidates: FxHashMap<PathBuf, u32> = if prefetch_exact_relative
        {
            FxHashMap::with_capacity_and_hasher(self.last_module_count, Default::default())
        } else {
            FxHashMap::default()
        };
        let mut next_id: u32 = 0;
        let mut modules: FxHashMap<u32, ModuleRec> =
            FxHashMap::with_capacity_and_hasher(self.last_module_count, Default::default());
        let entry_identity = if self.isolated_chunks {
            ModuleIdentity::File(entry_norm.clone())
        } else {
            self.resolver.module_identity(&entry_norm)
        };
        let (entry_id, _) = assign_id(&mut module_to_id, &mut next_id, entry_identity);
        let mut module_resolution_contexts = FxHashMap::default();
        module_resolution_contexts.insert(entry_id, FederationResolutionContext::Broker);
        let mut frontier: Vec<(
            u32,
            PathBuf,
            Option<Arc<Loaded>>,
            FederationResolutionContext,
        )> = vec![(
            entry_id,
            entry_norm.clone(),
            None,
            FederationResolutionContext::Broker,
        )];
        let mut collected_assets: Vec<(u32, String, Vec<u8>)> = Vec::new();
        let mut collected_css: Vec<(u32, String)> = Vec::new();

        let mut stable_link_hash = None;
        // 普通内容编辑：取出上一成功 generation 的图，只刷新 loader snapshot 缺失的模块。
        // 依赖形状不变则 frontier 清空，后续直接进入 link/codegen；否则丢弃候选并走下方完整 BFS。
        if self.load_cache_enabled
            && !self.topology_invalidated.load(Ordering::Acquire)
            && let Some(mut graph) = self.stable_graph.take()
            && graph.entry == entry_norm
            && self
                .refresh_stable_graph(
                    &mut graph,
                    load_opts.clone(),
                    need_uses,
                    timing,
                    &mut read_time,
                )
                .is_some()
        {
            next_id = graph.next_id;
            stable_link_hash = graph.link_hash;
            modules = graph.modules;
            frontier.clear();

            // 全量扫描时带外产物在 loader 消费处收集；复用图时从仍有效的 snapshot 按稳定 id 重放。
            let cache = self.load_cache.lock().unwrap();
            for id in 0..next_id {
                let Some(rec) = modules.get(&id) else {
                    continue;
                };
                if let Some(parsed) = &rec.parsed {
                    extend_module_diagnostics(&mut diagnostics, &parsed.diagnostics, &rec.path);
                }
                let Some(loaded) = cache.entries.get(&rec.path) else {
                    continue;
                };
                collected_assets.extend(
                    loaded
                        .assets
                        .iter()
                        .cloned()
                        .map(|(name, bytes)| (id, name, bytes)),
                );
                if let Some(css) = &loaded.css {
                    collected_css.push((id, css.clone()));
                }
            }
        } else {
            // 候选图不匹配/已失效时不得留到下一次 generation。
            self.stable_graph = None;
        }

        // —— 分层 BFS：每层并行 parse（命中缓存摘要的模块跳过 parse）——
        while !frontier.is_empty() {
            // 1. 驱动层：读文件 + 建内容 cell + 算 content_key；查缓存摘要决定是否需 parse。
            //
            // **并行读取**：本层所有文件经工作窃取执行器并发 `load_source`（I/O 密集——Windows
            // CreateFile + Defender 逐文件同步开销大，串行读 2015 文件实测 ~115ms，并行后 ~25ms）。
            // 结果按输入顺序返回（`Executor::parallel` 保序）→ 后续串行建 cell/查缓存的顺序、
            // assign_id 与产物收集序完全不变 → 产物逐字节一致。读完再做 `&mut self` 的 cell/缓存
            // 记账（这些依赖共享可变状态，本就该串行；它们很便宜）。
            let frontier_items: Vec<(
                u32,
                PathBuf,
                Option<Arc<Loaded>>,
                FederationResolutionContext,
            )> = std::mem::take(&mut frontier);
            let tr = timing.then(crate::timer::BuildTimer::now);
            let loaded_results: Vec<LoadedResult> = {
                let mut slots: Vec<Option<LoadedResult>> = std::iter::repeat_with(|| None)
                    .take(frontier_items.len())
                    .collect();
                let mut misses = Vec::new();
                {
                    let cache = self.load_cache.lock().unwrap();
                    for (index, (id, path, prefetched, resolution_context)) in
                        frontier_items.into_iter().enumerate()
                    {
                        if let Some(loaded) = prefetched {
                            slots[index] = Some((id, path, Ok(loaded), resolution_context));
                        } else if self.load_cache_enabled
                            && let Some(loaded) = cache.entries.get(&path).cloned()
                        {
                            slots[index] = Some((id, path, Ok(loaded), resolution_context));
                        } else {
                            misses.push((index, id, path, resolution_context));
                        }
                    }
                }

                // 2k 小模块场景中，逐文件提交任务的调度成本会高于读取本身。将 miss 限制为
                // 每 worker 少量批次；批内仍逐项计数，并用原始 index 恢复确定性顺序。
                let max_batches = io_batch_limit(self.exec.num_threads(), 0);
                let jobs: Vec<_> = into_bounded_batches(misses, max_batches)
                    .into_iter()
                    .map(|batch| {
                        let fs = self.fs.clone();
                        let opts = load_opts.clone();
                        let load_exec_count = self.load_exec_count.clone();
                        move || {
                            batch
                                .into_iter()
                                .map(|(index, id, path, resolution_context)| {
                                    load_exec_count.fetch_add(1, Ordering::Relaxed);
                                    let loaded = load_source(fs.as_ref(), &path, opts.as_ref())
                                        .map(Arc::new);
                                    (index, id, path, loaded, resolution_context)
                                })
                                .collect::<Vec<_>>()
                        }
                    })
                    .collect();

                // 聚合后一次持锁回填缓存，避免每个小文件各抢一次全局 mutex。
                let batches = self.exec.parallel(jobs);
                let mut cache = self
                    .load_cache_enabled
                    .then(|| self.load_cache.lock().unwrap());
                for batch in batches {
                    for (index, id, path, loaded, resolution_context) in batch {
                        if let Some(cache) = cache.as_mut()
                            && let Ok(value) = &loaded
                        {
                            cache.insert(
                                &self.resolution_environment,
                                path.clone(),
                                Arc::clone(value),
                            );
                        }
                        slots[index] = Some((id, path, loaded, resolution_context));
                    }
                }
                slots
                    .into_iter()
                    .map(|slot| slot.expect("every load slot is filled"))
                    .collect()
            };
            if let Some(t) = tr {
                read_time += t.elapsed();
            }

            let direct_parse = self.one_shot && !self.sourcemap && !self.load_cache_enabled;
            let defer_summaries = direct_parse
                && cold_single_file
                && loaded_results.len() >= 1024
                && self.exec.num_threads() > 1;
            if prefetch_exact_relative {
                successfully_loaded_candidates.reserve(loaded_results.len());
            }
            let mut layer: Vec<LayerItem> = Vec::with_capacity(loaded_results.len());
            // Keep filesystem/cache observations on the driver in frontier order.
            // Direct misses own their bytes, so each can start parsing as soon
            // as the preceding observations in this layer have been recorded.
            let engine = Arc::clone(&self.engine);
            let exec = Arc::clone(&self.exec);
            let mut to_parse = Vec::new();
            let requests =
                loaded_results
                    .into_iter()
                    .filter_map(|(id, path, loaded, resolution_context)| {
                        let i = layer.len();
                        match loaded {
                            Ok(loaded) => {
                                if prefetch_exact_relative {
                                    successfully_loaded_candidates
                                        .entry(path.clone())
                                        .or_insert(id);
                                }
                                let src = loaded.source.as_str();
                                let st = loaded.source_type;
                                let module_assets = loaded.assets.clone();
                                let css = loaded.css.clone();
                                // 带外产物：超阈值资源文件（JS import 的资源 + CSS `url()` 引出的
                                // 字体/图片）+ prod 抽取的 CSS 文本（按模块 id 记序）。
                                collected_assets.extend(
                                    module_assets
                                        .into_iter()
                                        .map(|(name, bytes)| (id, name, bytes)),
                                );
                                if let Some(text) = css {
                                    collected_css.push((id, text));
                                }
                                // Link plans include the complete export surface, so retained builds need a
                                // real content identity even when no body/load cache is enabled.
                                let content_key = content_key_of(
                                    src,
                                    st,
                                    &self.jsx,
                                    self.target_fingerprint,
                                    self.css_in_js,
                                    &path,
                                );

                                let disk_cached = self
                                    .cache
                                    .as_mut()
                                    .and_then(|c| c.shared_summary(content_key));
                                let memory_cached =
                                    self.memory_summaries.get(&content_key).cloned();
                                let cached = disk_cached.or_else(|| {
                                    memory_cached.as_ref().map(|m| m.persisted.clone())
                                });
                                let input =
                                    if direct_parse && cached.is_none() && !self.isolated_chunks {
                                        ScanInput::Loaded(loaded)
                                    } else if self.one_shot {
                                        ScanInput::Tracked(self.engine.new_input(Arc::from(src)))
                                    } else {
                                        ScanInput::Tracked(update_input(
                                            &self.engine,
                                            &mut self.content_cells,
                                            &path,
                                            Arc::from(src),
                                        ))
                                    };
                                layer.push(LayerItem {
                                    id,
                                    path,
                                    federation_resolution_context: resolution_context,
                                    input,
                                    source_type: st,
                                    content_key,
                                    cached,
                                    memory_liveness: memory_cached
                                        .as_ref()
                                        .map(|m| m.liveness.clone()),
                                    memory_block_info: memory_cached.map(|m| m.block_info),
                                    memory_deps: self
                                        .memory_summaries
                                        .get(&content_key)
                                        .map(|m| m.deps.clone()),
                                });
                            }
                            // `Unsupported` 是 loader 对「识别得出、但 wake 有意不支持」的文件类型
                            // （如 `.scss`/`.less`）的信号——与真正的读取失败区分，避免误导为 I/O 问题。
                            Err(e) if e.kind() == std::io::ErrorKind::Unsupported => diagnostics
                                .push(
                                    Diagnostic::error(format!(
                                        "不支持的文件类型 `{}`",
                                        path.display()
                                    ))
                                    .with_code("WAKE0302")
                                    .with_path(path.to_string_lossy().into_owned())
                                    .with_note(e.to_string()),
                                ),
                            Err(e) => diagnostics.push(
                                Diagnostic::error(format!(
                                    "无法读取模块 `{}`：{e}",
                                    path.display()
                                ))
                                .with_code("WAKE0300")
                                .with_path(path.to_string_lossy().into_owned()),
                            ),
                        }
                        if layer.get(i)?.cached.is_some() {
                            return None;
                        }
                        to_parse.push(i);
                        let input = layer[i].input.clone();
                        let st = layer[i].source_type;
                        let compiler = self.compiler.clone();
                        let interner = self.interner.clone();
                        let jsx = self.jsx.clone();
                        let css_in_js = self.css_in_js;
                        let target = self.target.clone();
                        // dev runtime 的 `fileName`：统一正斜杠，避免 Windows 反斜杠进入产物。
                        let file_name = jsx
                            .dev
                            .then(|| Arc::<str>::from(path_to_slash(&layer[i].path)));
                        let progress_path =
                            wake_common::progress::enabled().then(|| path_to_slash(&layer[i].path));
                        Some(move || {
                            let _progress = wake_common::progress::task("parse", || {
                                progress_path.unwrap_or_default()
                            });
                            let (parse_vc, parsed) = match input {
                                ScanInput::Loaded(loaded) => {
                                    let parsed = parse_module(
                                        &loaded.source,
                                        &compiler,
                                        st,
                                        jsx,
                                        target,
                                        file_name,
                                    );
                                    (None, Arc::new(parsed))
                                }
                                ScanInput::Tracked(cell) if direct_parse => {
                                    let parsed = parse_module(
                                        &cell.read(),
                                        &compiler,
                                        st,
                                        jsx,
                                        target,
                                        file_name,
                                    );
                                    (None, Arc::new(parsed))
                                }
                                ScanInput::Tracked(cell) => {
                                    let (vc, parsed) =
                                        parse_request(cell, compiler, st, jsx, target, file_name);
                                    (Some(vc), parsed)
                                }
                            };
                            // 三项只读分析共享一次 AST holder 访问，并留在 parse worker 上并行执行。
                            let (uses, liveness, block_info) = parsed.ast.with_ast(|program| {
                                let uses = if need_uses && parsed.diagnostics.is_empty() {
                                    collect_static_uses(program, interner.as_ref())
                                } else {
                                    Vec::new()
                                };
                                let liveness = Arc::new(collect_module_liveness_with_transforms(
                                    program,
                                    interner.as_ref(),
                                    css_in_js,
                                ));
                                let block_info = scan_concat_block_info(program, interner.as_ref());
                                (uses, liveness, block_info)
                            });
                            // Keep the immutable binding facts until the cache has
                            // established whether it needs their portable spelling.
                            let summary = (need_uses && parsed.diagnostics.is_empty()).then(|| {
                                if defer_summaries {
                                    ScanSummary::Deferred {
                                        deps: parsed
                                            .deps
                                            .iter()
                                            .map(parsed_dep_to_cached)
                                            .collect(),
                                        uses,
                                    }
                                } else {
                                    ScanSummary::Ready(scan_summary(
                                        &parsed, uses, &liveness, block_info, &interner,
                                    ))
                                }
                            });
                            ParsedLayerResult {
                                parse_vc,
                                parsed,
                                summary,
                                liveness,
                                block_info,
                            }
                        })
                    });
            let parsed_results = independent_batched(&engine, &exec, requests, direct_parse);
            drop(engine);
            if layer.is_empty() {
                break;
            }
            if direct_parse {
                self.direct_parse_count += parsed_results.len() as u64;
            }
            // layer 索引天然稠密，直接槽位寻址比为每个模块建立哈希表更便宜。
            let mut parsed_by_idx: Vec<Option<ParsedLayerResult>> =
                std::iter::repeat_with(|| None).take(layer.len()).collect();
            for (&i, res) in to_parse.iter().zip(parsed_results) {
                if self.load_cache_enabled {
                    self.memory_parse_vcs.insert(
                        layer[i].content_key,
                        res.parse_vc.expect("tracked generation"),
                    );
                }
                parsed_by_idx[i] = Some(res);
            }
            // 3. 驱动层：取 deps（parse 或缓存）+ resolve 依赖 + 下一层（BFS 去重处理循环）。
            //
            // 拆三步：Pass 1 串行取预分析结果并做缓存记账（AST 分析已随 parse 并行完成）
            // 并收集扁平 resolve 请求；Pass P 并行 resolve（FS 探测密集）；Pass 2 串行按「模块序×依赖序」
            // 消费结果做 assign_id/建图——**顺序严格复刻原单层循环**，产物逐字节不变。

            // —— Pass 1：串行取预分析结果 + 缓存记账 + 收集 resolve 请求 ——
            let mut pending: Vec<PendingModule> = Vec::with_capacity(layer.len());
            let mut request_count = 0;
            for (i, it) in layer.into_iter().enumerate() {
                let LayerItem {
                    id,
                    path,
                    federation_resolution_context,
                    input,
                    source_type,
                    content_key,
                    cached,
                    memory_liveness,
                    memory_block_info,
                    memory_deps,
                } = it;
                let content_vc = match input {
                    ScanInput::Tracked(cell) => Some(cell),
                    ScanInput::Loaded(_) => None,
                };
                let (
                    deps,
                    has_tla,
                    parsed_opt,
                    parse_vc_opt,
                    cached_liveness,
                    cached_block_info,
                ): ScanParsed = match cached {
                    Some(sum) => {
                        let parsed = parsed_by_idx[i]
                            .take()
                            .map(|result| (result.parse_vc, result.parsed));
                        let memory_parse_vc =
                            self.memory_parse_vcs.get(&content_key).copied();
                        if let Some((_, parsed)) = &parsed {
                            extend_module_diagnostics(
                                &mut diagnostics,
                                &parsed.diagnostics,
                                &path,
                            );
                        }
                        let liveness = Some(memory_liveness.unwrap_or_else(|| {
                            Arc::new(cached_liveness_to_runtime(&sum.liveness, &self.interner))
                        }));
                        let block_info = Some(memory_block_info.unwrap_or(ConcatBlockInfo {
                            is_esm: sum.concat_is_esm,
                            block_safe: sum.concat_block_safe,
                            observes_commonjs_bindings: sum
                                .concat_observes_commonjs_bindings,
                            may_have_meta_property: true,
                        }));
                        (
                            memory_deps.unwrap_or_else(|| {
                                sum.deps.iter().map(cached_dep_to_parsed).collect()
                            }),
                            sum.has_top_level_await,
                            parsed.as_ref().map(|(_, parsed)| Arc::clone(parsed)),
                            parsed.and_then(|(parse_vc, _)| parse_vc).or(memory_parse_vc),
                            liveness,
                            block_info,
                        )
                    }
                    None => {
                        let ParsedLayerResult {
                            parse_vc,
                            parsed,
                            summary,
                            liveness,
                            block_info,
                        } = parsed_by_idx[i].take().expect("miss 模块应已 parse");
                        extend_module_diagnostics(&mut diagnostics, &parsed.diagnostics, &path);
                        let deps = parsed.deps.clone();
                        // 存拥有型 scan 摘要——仅无诊断的干净模块（否则会吞掉告警）。
                        if let Some(ScanSummary::Deferred { deps, uses }) = summary {
                            let live = Arc::clone(&liveness);
                            let interner = Arc::clone(&self.interner);
                            let tla = parsed.has_top_level_await;
                            self.cache.as_mut().expect("cold persistent scan").put_deferred_summary(
                                content_key,
                                move || portable_summary(deps, uses, tla, &live, block_info, &interner),
                            );
                        } else if let Some(ScanSummary::Ready(summary)) = summary {
                            // One-shot cache hits in a later layer already recover
                            // the same facts from the current writer's summary.
                            if !self.one_shot || self.load_cache_enabled {
                                self.memory_summaries.insert(
                                    content_key,
                                    MemoryScanSummary {
                                        persisted: summary.clone(),
                                        deps: deps.clone(),
                                        liveness: liveness.clone(),
                                        block_info,
                                    },
                                );
                            }
                            if let Some(c) = self.cache.as_mut() {
                                c.put_shared_summary(content_key, summary);
                            }
                        }
                        let has_tla = parsed.has_top_level_await;
                        (
                            deps,
                            has_tla,
                            Some(parsed),
                            parse_vc,
                            Some(liveness),
                            Some(block_info),
                        )
                    }
                };

                // Resolve legacy runtime imports using the loader's manifest predicate once
                // per issuer. Only parser-owned requests may use this bridge.
                let public_component_entry =
                    crab_component_package_dir(self.fs.as_ref(), &path).is_some();
                request_count += deps.len();
                // 绑定级活跃性同时承载 minified concat 的 namespace identity 事实；
                // SymbolId 只在当前 parse 世代内解析，持久化边界仍只存公开名与说明符。
                let liveness = cached_liveness.or_else(|| {
                    parsed_opt.as_ref().map(|p| {
                        Arc::new(p.ast.with_ast(|prog| {
                            collect_module_liveness_with_transforms(
                                prog,
                                self.interner.as_ref(),
                                self.css_in_js,
                            )
                        }))
                    })
                });
                // ESM target kind is required by import interop in every linked mode; block safety
                // is consumed only by minified concat but is cheap to retain from the same scan.
                let block_info = cached_block_info.or_else(|| {
                    parsed_opt.as_ref().map(|p| {
                        p.ast
                            .with_ast(|program| scan_concat_block_info(program, &self.interner))
                    })
                });
                pending.push(PendingModule {
                    id,
                    public_component_entry,
                    path,
                    federation_resolution_context,
                    content_key,
                    source_type,
                    content_vc,
                    deps,
                    liveness,
                    block_info,
                    has_top_level_await: has_tla,
                    parse_vc_opt,
                    parsed_opt,
                });
            }

            // —— Pass P：并行 resolve 全部请求（保序）。FS 探测（is_file/扩展名补全）密集，串行 ~77ms ——
            let resolved_flat = if request_count == 0 {
                Vec::new()
            } else {
                let tr = timing.then(crate::timer::BuildTimer::now);
                let mut slots: Vec<Option<ResolveResult>> = std::iter::repeat_with(|| None)
                    .take(request_count)
                    .collect();
                self.resolve_exec_count
                    .fetch_add(request_count as u64, Ordering::Relaxed);

                // Normal resolver jobs must own their requests. For exact reads,
                // keep just the borrowed requests until we know whether to fall back.
                struct IndexedResolveRequest {
                    index: usize,
                    resolution_specifier: String,
                    internal_package_target: bool,
                    from_dir: PathBuf,
                    kind: DependencyKind,
                }
                let owned = |(index, specifier, internal_package_target, from_dir, kind): (
                    usize,
                    &str,
                    bool,
                    &Path,
                    DependencyKind,
                )| IndexedResolveRequest {
                    index,
                    resolution_specifier: specifier.to_owned(),
                    internal_package_target,
                    from_dir: from_dir.to_owned(),
                    kind,
                };
                let mut normal = Vec::new();
                let mut groups = Vec::new();
                let mut paths = Vec::new();
                // A normalized physical path has one deterministic ModuleIdentity for this
                // resolver lifetime. Indexing the first `(identity, path)` work item by path avoids
                // repeating package-identity lookup for duplicate edges without merging distinct
                // physical package installations that share one logical identity.
                let mut exact_work_by_path: FxHashMap<PathBuf, usize> = FxHashMap::default();
                // Borrow parser requests until a job actually has to cross the thread boundary.
                // Keep the same issuer and dependency order as the assignment pass.
                let requests = pending.iter().flat_map(|module| {
                    let from_dir = module.path.parent().unwrap_or(Path::new("."));
                    module.deps.iter().map(move |dep| {
                        let target = crab_component_dependency_resolution_target(
                            module.public_component_entry,
                            dep,
                        );
                        (
                            target,
                            target != dep.specifier,
                            from_dir,
                            dep.kind,
                            module.federation_resolution_context,
                        )
                    })
                });
                // Issuers from different directories can be interleaved in source order.
                // Borrow exact spellings for this frontier. No entry outlives its load proof.
                let mut known = FxHashMap::<_, (&Path, u32)>::default();
                let loaded = |path: &Path, id| {
                    if self.federation_shared_fallback_roots.is_empty() {
                        ResolveResult::Loaded(id)
                    } else {
                        ResolveResult::Internal {
                            path: path.to_owned(),
                            target: ResolutionTarget::Assigned(id),
                            prefetched: None,
                        }
                    }
                };

                let read_batch = |paths: Vec<PathBuf>| {
                    let resolver = Arc::clone(&self.resolver);
                    let load_exec_count = self.load_exec_count.clone();
                    let fs = Arc::clone(&self.fs);
                    let options = Arc::clone(&load_opts);
                    move || {
                        paths
                            .into_iter()
                            .map(|path| {
                                load_exec_count.fetch_add(1, Ordering::Relaxed);
                                let loaded =
                                    load_source(fs.as_ref(), &path, options.as_ref()).ok()?;
                                let identity = resolver.module_identity(&path);
                                Some((path, identity, Arc::new(loaded)))
                            })
                            .collect::<Vec<_>>()
                    }
                };
                // Do not exceed the usual I/O concurrency on large hosts.
                // Wait for a wide frontier of distinct physical paths before
                // starting the first reads. Later duplicate edges join the
                // same driver-owned group even if the read already finished.
                let workers = self.exec.num_threads();
                let stream = workers > 1 && workers <= io_batch_limit(workers, usize::MAX);
                const READ_BATCH: usize = 128;
                self.exec.parallel_produced(|enqueue| {
                    // Drain completed batches on this driver in submission order.
                    // A single result fits even if this batch finishes ahead of
                    // all of its predecessors. No worker waits for a consumer.
                    let mut batches = Vec::new();
                    let mut submit = |paths| {
                        let read = read_batch(paths);
                        let (tx, rx) = std::sync::mpsc::sync_channel(1);
                        batches.push(rx);
                        enqueue(move || {
                            let _ = tx.send(read());
                        });
                    };
                    for (
                        index,
                        (
                            specifier,
                            has_internal_resolution_target,
                            from_dir,
                            kind,
                            resolution_context,
                        ),
                    ) in requests.enumerate()
                    {
                        if !has_internal_resolution_target
                            && is_federation_specifier(specifier, &self.federation_remotes)
                        {
                            slots[index] = Some(
                                if kind == DependencyKind::DynamicImport
                                    && self.platform == BuildPlatform::Browser
                                {
                                    ResolveResult::Federation(specifier.to_owned())
                                } else {
                                    ResolveResult::ForbiddenFederation(specifier.to_owned())
                                },
                            );
                            continue;
                        }
                        if !has_internal_resolution_target
                            && resolution_context == FederationResolutionContext::Broker
                            && let Some((_, share_key, scope)) = self
                                .federation_shared
                                .iter()
                                .find(|(request, _, _)| request == specifier)
                        {
                            slots[index] = Some(ResolveResult::Shared {
                                specifier: specifier.to_owned(),
                                share_key: share_key.clone(),
                                scope: scope.clone(),
                            });
                            continue;
                        }
                        if !has_internal_resolution_target
                            && is_external_specifier(
                                specifier,
                                self.platform,
                                &self.external_packages,
                            )
                        {
                            slots[index] = Some(ResolveResult::External(specifier.to_owned()));
                            continue;
                        }

                        // Repeated imports from sibling issuers can reuse a prior layer's
                        // successful exact read. Never memoize failed or unresolved candidates.
                        let issuer_request = (from_dir.as_os_str(), specifier);
                        if prefetch_exact_relative
                            && let Some(&(path, id)) = known.get(&issuer_request)
                        {
                            slots[index] = Some(loaded(path, id));
                            continue;
                        }
                        let candidate = prefetch_exact_relative
                            .then(|| exact_relative_file_candidate(specifier, from_dir))
                            .flatten()
                            // Node rejects browser resources immediately after resolve; do not
                            // read/transform one merely to emit that same diagnostic.
                            .filter(|path| {
                                self.platform != BuildPlatform::Node
                                    || !is_node_browser_resource(path)
                            });
                        if let Some(candidate) = &candidate
                            && let Some((path, &id)) =
                                successfully_loaded_candidates.get_key_value(candidate)
                        {
                            known.insert(issuer_request, (path, id));
                            slots[index] = Some(loaded(path, id));
                            continue;
                        }
                        let request = (
                            index,
                            specifier,
                            has_internal_resolution_target,
                            from_dir,
                            kind,
                        );
                        let Some(candidate) = candidate else {
                            normal.push(owned(request));
                            continue;
                        };

                        if let Some(&group) = exact_work_by_path.get(&candidate) {
                            let (_, rest): &mut (_, Vec<_>) = &mut groups[group];
                            rest.push(request);
                        } else {
                            exact_work_by_path.insert(candidate.clone(), groups.len());
                            groups.push((request, Vec::new()));
                            paths.push(candidate);
                            if stream && groups.len() >= 1024 && paths.len() >= READ_BATCH {
                                let available = std::mem::take(&mut paths);
                                let batches = available.len().div_ceil(READ_BATCH);
                                for batch in into_bounded_batches(available, batches) {
                                    submit(batch);
                                }
                            }
                        }
                    }
                    let max_batches = io_batch_limit(workers, paths.len());
                    for batch in into_bounded_batches(paths, max_batches) {
                        submit(batch);
                    }

                    // Groups follow the first occurrence of each candidate.
                    // Already loaded and external edges cannot allocate IDs.
                    // If a normal resolver job or a failed speculative read
                    // could claim an earlier ID, leave that suffix to pass 2.
                    let mut ordered = stream
                        && groups.len() >= 1024
                        && normal.is_empty()
                        && !self.isolated_chunks;
                    if ordered {
                        module_to_id.reserve(groups.len());
                        module_resolution_contexts.reserve(groups.len());
                        modules.reserve(pending.len() + groups.len());
                    }
                    let reads = batches
                        .into_iter()
                        .flat_map(|batch| batch.recv().expect("read batch"));
                    for ((first, rest), read) in groups.into_iter().zip(reads) {
                        if let Some((path, identity, loaded)) = read {
                            let target = if ordered {
                                let (id, first_edge) =
                                    assign_id(&mut module_to_id, &mut next_id, identity);
                                #[cfg(test)]
                                {
                                    self.early_ids += 1;
                                }
                                if first_edge {
                                    ResolutionTarget::First(id)
                                } else {
                                    ResolutionTarget::Assigned(id)
                                }
                            } else {
                                ResolutionTarget::Unassigned(identity)
                            };
                            for (index, ..) in rest {
                                // The first edge schedules this physical path for the
                                // next frontier. Later edges need only its ID unless
                                // the path can change their federation context.
                                if let ResolutionTarget::First(id) = &target
                                    && self.federation_shared_fallback_roots.is_empty()
                                {
                                    slots[index] = Some(ResolveResult::Loaded(*id));
                                    continue;
                                }
                                #[cfg(test)]
                                EXACT_DUPLICATE_PAYLOADS.set(EXACT_DUPLICATE_PAYLOADS.get() + 1);
                                let repeated = match &target {
                                    ResolutionTarget::Unassigned(identity) => {
                                        ResolutionTarget::Unassigned(identity.clone())
                                    }
                                    ResolutionTarget::First(id)
                                    | ResolutionTarget::Assigned(id) => {
                                        ResolutionTarget::Assigned(*id)
                                    }
                                };
                                slots[index] = Some(ResolveResult::Internal {
                                    path: path.clone(),
                                    target: repeated,
                                    prefetched: Some(Arc::clone(&loaded)),
                                });
                            }
                            slots[first.0] = Some(ResolveResult::Internal {
                                path,
                                target,
                                prefetched: Some(loaded),
                            });
                        } else {
                            ordered = false;
                            // A failed speculative read is not a resolution result.
                            // Preserve each issuer, kind and request for canonical
                            // directory, TS twin and diagnostic handling.
                            normal.push(owned(first));
                            normal.extend(rest.into_iter().map(owned));
                        }
                    }
                });
                let jobs = into_bounded_batches(normal, io_batch_limit(workers, 0))
                    .into_iter()
                    .map(|batch| {
                        let resolver = Arc::clone(&self.resolver);
                        let platform = self.platform;
                        move || {
                            batch
                                .into_iter()
                                .map(|request| {
                                    let profile = resolution_profile(platform, request.kind);
                                    let resolution = if request.internal_package_target {
                                        resolver.resolve_internal_package_with_profile(
                                            &request.resolution_specifier,
                                            &request.from_dir,
                                            &profile,
                                        )
                                    } else {
                                        resolver.resolve_module_with_profile(
                                            &request.resolution_specifier,
                                            &request.from_dir,
                                            &profile,
                                        )
                                    };
                                    let resolved = match resolution {
                                        Ok(module) => ResolveResult::Internal {
                                            path: module.path,
                                            target: ResolutionTarget::Unassigned(module.identity),
                                            prefetched: None,
                                        },
                                        Err(error) => ResolveResult::Error(error),
                                    };
                                    (request.index, resolved)
                                })
                                .collect::<Vec<_>>()
                        }
                    })
                    .collect();
                for batch in self.exec.parallel(jobs) {
                    for (index, resolved) in batch {
                        slots[index] = Some(resolved);
                    }
                }
                if let Some(t) = tr {
                    resolve_time += t.elapsed();
                }
                slots
            };
            // —— Pass 2：串行按「模块序×依赖序」消费 resolve 结果，assign_id + 建图 + 建 ModuleRec ——
            let mut next: Vec<(
                u32,
                PathBuf,
                Option<Arc<Loaded>>,
                FederationResolutionContext,
            )> = Vec::new();
            let mut resolved_flat = resolved_flat.into_iter();
            for pm in pending {
                let PendingModule {
                    id,
                    public_component_entry: _,
                    path,
                    federation_resolution_context,
                    content_key,
                    source_type,
                    content_vc,
                    deps,
                    liveness,
                    block_info,
                    has_top_level_await,
                    parse_vc_opt,
                    parsed_opt,
                } = pm;
                let mut dep_ids: DepIds = Vec::with_capacity(deps.len());
                let mut external_deps = Vec::new();
                let mut runtime_imports = Vec::new();
                let mut shared_imports = Vec::new();
                for dep in deps.iter() {
                    let resolved = resolved_flat
                        .next()
                        .flatten()
                        .expect("one resolution per request");
                    match resolved {
                        ResolveResult::Loaded(module_id) => {
                            dep_ids.push(ResolvedModuleRequest {
                                request: ModuleRequestKey::new(dep.specifier.clone(), dep.kind.into()),
                                module_id,
                            });
                        }
                        ResolveResult::Internal {
                            path: resolved,
                            target,
                            prefetched,
                        } => {
                            if self.platform == BuildPlatform::Node
                                && is_node_browser_resource(&resolved)
                            {
                                diagnostics.push(
                                    Diagnostic::error(format!(
                                        "Node bundle 不支持浏览器资源模块 `{}`",
                                        resolved.display()
                                    ))
                                    .with_code("WAKE0303")
                                    .with_path(path.to_string_lossy().into_owned())
                                    .with_primary(dep.span, "此资源导入不适用于 Node bundle")
                                    .with_note("请移除此导入，或改用 browser+iife 构建"),
                                );
                                continue;
                            }
                            // Do not collapse two installations before the resolver has
                            // visited their respective downstream requests.
                            let (did, is_new) = match target {
                                ResolutionTarget::Assigned(id) => (id, false),
                                ResolutionTarget::First(id) => (id, true),
                                ResolutionTarget::Unassigned(identity) => {
                                    let identity = if self.isolated_chunks {
                                        ModuleIdentity::File(resolved.clone())
                                    } else {
                                        identity
                                    };
                                    assign_id(&mut module_to_id, &mut next_id, identity)
                                }
                            };
                            // New IDs enter the table at the next layer's successful load.
                            // Even a second installation collapsed into an existing logical
                            // ID owns a distinct, successfully read physical path.
                            if !is_new && prefetched.is_some() {
                                successfully_loaded_candidates.entry(resolved.clone()).or_insert(did);
                            }
                            let target_context = if self
                                .federation_shared_fallback_roots
                                .binary_search(&resolved)
                                .is_ok()
                            {
                                FederationResolutionContext::SharedFallback
                            } else {
                                federation_resolution_context
                            };
                            if let Some(previous_context) =
                                module_resolution_contexts.get(&did).copied()
                                && previous_context != target_context
                            {
                                diagnostics.push(
                                    Diagnostic::error(format!(
                                        "federation module `{}` is reachable through both broker and SharedFallback resolution contexts",
                                        resolved.display()
                                    ))
                                    .with_code(FederationErrorCode::ConfigInvalid.as_str())
                                    .with_path(path.to_string_lossy().into_owned())
                                    .with_primary(
                                        dep.span,
                                        "this edge would give one physical module conflicting shared-dependency semantics",
                                    )
                                    .with_note(
                                        "keep SharedFallback package modules private to the fallback root or split the ambiguous module",
                                    ),
                                );
                            } else {
                                module_resolution_contexts.insert(did, target_context);
                            }
                            if is_new {
                                next.push((
                                    did,
                                    resolved,
                                    prefetched,
                                    target_context,
                                ));
                            }
                            dep_ids.push(ResolvedModuleRequest {
                                request: ModuleRequestKey::new(
                                    dep.specifier.clone(),
                                    dep.kind.into(),
                                ),
                                module_id: did,
                            });
                        }
                        ResolveResult::External(specifier) => {
                            external_deps.push(specifier);
                        }
                        ResolveResult::Federation(specifier) => {
                            runtime_imports.push(specifier);
                        }
                        ResolveResult::Shared {
                            specifier,
                            share_key,
                            scope,
                        } => {
                            shared_imports.push((
                                ModuleRequestKey::new(specifier, dep.kind.into()),
                                share_key,
                                scope,
                            ));
                        }
                        ResolveResult::ForbiddenFederation(specifier) => diagnostics.push(
                            Diagnostic::error(format!(
                                "远程模块 `{specifier}` 只能通过字面量 import() 异步加载"
                            ))
                            .with_code(FederationErrorCode::StaticRemoteUnsupported.as_str())
                            .with_path(path.to_string_lossy().into_owned())
                            .with_primary(dep.span, "此远程请求不是受支持的浏览器动态导入")
                            .with_note(
                                "请改用 import(\"remote/expose\")；静态 import、require() 和 Node 构建不支持 federation",
                            ),
                        ),
                        ResolveResult::Error(error) => diagnostics.push(
                            Diagnostic::error(format!(
                                "无法从 `{}` 解析依赖 `{}`",
                                path.display(),
                                dep.specifier
                            ))
                            .with_code("WAKE0301")
                            .with_path(path.to_string_lossy().into_owned())
                            .with_primary(dep.span, "此依赖")
                            .with_note(error.to_string()),
                        ),
                    }
                }
                if self.platform == BuildPlatform::Node && is_node_browser_resource(&path) {
                    diagnostics.push(
                        Diagnostic::error(format!(
                            "Node bundle 不支持浏览器资源模块 `{}`",
                            path.display()
                        ))
                        .with_code("WAKE0303")
                        .with_path(path.to_string_lossy().into_owned())
                        .with_note("请从 Node 入口移除此资源导入，或改用 browser+iife 构建"),
                    );
                }
                modules.insert(
                    id,
                    ModuleRec {
                        path,
                        federation_resolution_context,
                        content_key,
                        source_type,
                        content_vc,
                        deps,
                        dep_ids,
                        external_deps,
                        runtime_imports,
                        shared_imports,
                        liveness,
                        block_info,
                        has_top_level_await,
                        parse_vc: parse_vc_opt,
                        parsed: parsed_opt,
                    },
                );
            }
            frontier = next;
        }

        if self.component_discovery {
            return federation_factories::discovery(&modules, diagnostics);
        }
        let mut next_workers = WorkerArtifacts::default();
        let resource_urls = self.build_resource_references(
            &mut modules,
            &mut diagnostics,
            &mut collected_assets,
            &mut next_workers,
        );
        let t_scan = t0.elapsed();
        drop(scan_progress);
        let link_progress =
            wake_common::progress::phase("link", || format!("{} modules", modules.len()));
        let t_link_start = timing.then(crate::timer::BuildTimer::now);

        // Distinct resolution contexts can share one filesystem path. Do not
        // cache path-keyed input handles when this is possible.
        let link_fingerprint = (!self.one_shot
            && !self.isolated_chunks
            && self.federation_shared_fallback_roots.is_empty())
        .then(|| {
            let graph = stable_link_hash.unwrap_or_else(|| self.link_graph_hash(&modules));
            (self.link_options_hash(entry_id, next_id), graph)
        });
        let parallel_plans =
            cold_single_file && modules.len() >= 1024 && self.exec.num_threads() > 1;
        let mut live_exports = FxHashMap::default();
        let mut linked_aot = FxHashMap::default();
        let reused = self
            .link_plan
            .as_ref()
            .filter(|plan| Some(plan.fingerprint) == link_fingerprint)
            .map(|plan| Arc::clone(&plan.inputs));
        let (mut keep, mut export_stars) = if reused.is_some() {
            self.link_plan_reuse_count.fetch_add(1, Ordering::Relaxed);
            (FxHashMap::default(), FxHashMap::default())
        } else {
            self.link_plan = None;
            // —— Link：Tree Shaking. Top-level-await propagation and chunk ownership are computed
            // only after optimizer-retained dependency edges have converged. ——
            let resolve = static_import_resolver(&modules);
            let export_stars = self.compute_export_star_lowering(&modules, &resolve);
            linked_aot = aot_imports::resolve(&modules, &resolve, &self.interner, &export_stars);
            let live = self.compute_live_exports(&modules, entry_id, &resolve, &linked_aot);
            let keep = if parallel_plans {
                // The workers will resolve names exactly once, in the same job
                // that sorts requests and hashes the optimizer's link facts.
                live_exports = live;
                FxHashMap::default()
            } else {
                live.into_iter()
                    .filter_map(|(id, result)| {
                        Some((id, ExportKeep::resolve(result, &self.interner)?))
                    })
                    .collect()
            };
            (keep, export_stars)
        };
        let link_time = t_link_start.map_or(std::time::Duration::ZERO, |t| t.elapsed());
        drop(link_progress);
        let codegen_progress =
            wake_common::progress::phase("codegen", || format!("{} modules", modules.len()));
        let t_codegen_start = timing.then(crate::timer::BuildTimer::now);
        let mut optimize_time = std::time::Duration::ZERO;
        let mut body_time = std::time::Duration::ZERO;

        // —— codegen 阶段：设 linker cell（驱动）+ 查产物缓存 + 并行 codegen 未命中者 ——
        let ordered: Vec<u32> = (0..next_id).filter(|id| modules.contains_key(id)).collect();
        self.last_module_count = ordered.len();

        let default_export = self.interner.intern("default");
        let mut css_plan = if self.css_in_js {
            CssEvaluationPlan::from_modules(&modules, &self.interner)
        } else {
            CssEvaluationPlan::default()
        };

        // 3a. Build optimizer identities and read optimizer-owned retained facts. Neither final
        // chunk numbering nor source-map enablement participates in this stage.
        let duplicates = if self.isolated_chunks {
            self.duplicate_origins(&modules)
        } else {
            FxHashSet::default()
        };
        let optimizer_salt =
            optimizer_config_salt(self.minify, self.drop_console, self.drop_debugger);
        let mut prepared = if parallel_plans {
            let frozen = Arc::new(modules);
            let batches = self.exec.parallel_produced(|submit| {
                for chunk in ordered.chunks(128) {
                    let inputs = chunk
                        .iter()
                        .map(|&id| {
                            (
                                id,
                                live_exports.remove(&id),
                                export_stars.remove(&id).unwrap_or_default(),
                                linked_aot.remove(&id).unwrap_or_default(),
                            )
                        })
                        .collect::<Vec<_>>();
                    let graph = Arc::clone(&frozen);
                    let interner = Arc::clone(&self.interner);
                    submit(move || {
                        inputs
                            .into_iter()
                            .map(|(id, names, stars, aot)| {
                                let keep =
                                    names.and_then(|live| ExportKeep::resolve(live, &interner));
                                OptimizerInput::new(id, &graph, keep, stars, aot)
                            })
                            .collect::<Vec<_>>()
                    });
                }
            });
            // No graph mutation or cache lookup until every owned batch has joined.
            modules = Arc::into_inner(frozen).expect("all optimizer input jobs completed");
            #[cfg(test)]
            {
                self.parallel_plans = batches.iter().map(Vec::len).sum();
            }
            Some(batches.into_iter().flatten())
        } else {
            None
        };
        let mut plans: Vec<CgPlan> = Vec::with_capacity(ordered.len());
        let mut recorded = (link_fingerprint.is_some() && reused.is_none())
            .then(|| Vec::with_capacity(ordered.len()));
        for (index, &id) in ordered.iter().enumerate() {
            let module = &modules[&id];
            let (path, content_key, optimize_linker_hash, optimize_linker) = if let Some(inputs) =
                &reused
            {
                let (cell, hash) = inputs[index];
                if !css_plan.token_readers.is_empty() {
                    self.engine
                        .enter(|| css_plan.record_reader(&cell.read(), module, default_export));
                }
                (
                    module.path.clone(),
                    module.content_key,
                    hash,
                    OptimizerLinker::Tracked(cell),
                )
            } else {
                let OptimizerInput {
                    path,
                    content_key,
                    data,
                    optimize_linker_hash,
                } = match &mut prepared {
                    Some(inputs) => inputs.next().expect("one input per module in plan order"),
                    None => OptimizerInput::new(
                        id,
                        &modules,
                        keep.remove(&id).filter(|_| !duplicates.contains(&id)),
                        export_stars.remove(&id).unwrap_or_default(),
                        linked_aot.remove(&id).unwrap_or_default(),
                    ),
                };
                debug_assert_eq!(id, data.module_id);
                css_plan.record_reader(&data, module, default_export);
                let linker = if self.one_shot && !self.sourcemap {
                    OptimizerLinker::Direct(data)
                } else {
                    let cell =
                        update_input(&self.engine, &mut self.optimize_linker_cells, &path, *data);
                    if let Some(inputs) = &mut recorded {
                        inputs.push((cell, optimize_linker_hash));
                    }
                    OptimizerLinker::Tracked(cell)
                };
                (path, content_key, optimize_linker_hash, linker)
            };
            let optimize_key = ((content_key as u128) << 64)
                | ((optimize_linker_hash ^ self.define_hash ^ optimizer_salt) as u128);
            // Persistent keys omit CSS scope and style seed. Emission records omit CSS
            // and its diagnostics. Keep both reads and writes local to ordinary JS.
            let cache_codegen = !css_plan.transforms.contains(&id);
            let cached_retained_requests = if !cache_codegen {
                None
            } else {
                self.cache
                    .as_mut()
                    .and_then(|cache| cache.retained_requests(optimize_key))
                    .and_then(|requests| {
                        let mut retained = Vec::with_capacity(requests.len());
                        for request in requests.iter() {
                            let kind = module_request_kind(request.kind);
                            let dependency = module.dep_ids.iter().find(|dependency| {
                                dependency.request.specifier == request.specifier
                                    && dependency.request.kind == kind
                            })?;
                            retained.push(dependency.clone());
                        }
                        Some(Arc::new(retained))
                    })
            };
            plans.push(CgPlan {
                id,
                path,
                content_key,
                optimize_key,
                cache_codegen,
                optimize_linker_hash,
                optimize_linker: Some(optimize_linker),
                optimized_vc: None,
                direct: None,
                retained_requests: cached_retained_requests,
                body_key: 0,
                emit_linker_vc: None,
                emit_linker_data: None,
                body_vc: None,
                cached_body: None,
                cached_map: None,
                cached_generated_module_requests: None,
                cached_runtime_names: None,
            });
        }

        if let (Some(fingerprint), Some(inputs)) = (link_fingerprint, recorded) {
            self.link_plan = Some(LinkPlan {
                fingerprint,
                inputs: Arc::new(inputs),
            });
        }

        // 3b. A retained-fact miss needs a parse result. Independently, static evaluation needs
        // the AST even on a JS cache hit. Replaying a retained Vc restores it after rescan.
        let need_parse: Vec<usize> = plans
            .iter()
            .enumerate()
            .filter(|(_, p)| {
                let module = &modules[&p.id];
                (p.retained_requests.is_none() && module.needs_parse())
                    || (module.parsed.is_none() && css_plan.static_inputs.contains(&p.id))
            })
            .map(|(i, _)| i)
            .collect();
        self.parse_planned_modules(&need_parse, &plans, &mut modules, &mut diagnostics);

        // Dropping a read in a static cycle could hide a TDZ error.
        let mut cyclic_tokens = FxHashSet::default();
        if !css_plan.token_readers.is_empty() {
            let edges = css_plan
                .static_inputs
                .iter()
                .filter_map(|&id| {
                    let module = modules.get(&id)?;
                    let deps = module
                        .dep_ids
                        .iter()
                        .filter(|dep| {
                            dep.request.kind == ModuleRequestKind::StaticImport
                                && css_plan.static_inputs.contains(&dep.module_id)
                                && modules.contains_key(&dep.module_id)
                        })
                        .map(|dep| dep.module_id)
                        .collect();
                    Some((id, deps))
                })
                .collect();
            for_each_static_component(&edges, |ids| {
                if ids.len() > 1 || edges[&ids[0]].contains(&ids[0]) {
                    cyclic_tokens.extend(ids.iter().copied());
                }
            });
        }
        let cij_scopes = if !css_plan.transforms.is_empty() {
            self.resolve_css_in_js_scopes(&modules, &ordered, &css_plan)
        } else {
            FxHashMap::default()
        };

        let token_paths =
            css_plan.token_paths(&modules, &self.interner, &cij_scopes, &cyclic_tokens);
        // 3c. Optimize retained-fact misses in parallel.
        let optimize_miss: Vec<usize> = plans
            .iter()
            .enumerate()
            .filter(|(_, p)| p.retained_requests.is_none())
            .map(|(i, _)| i)
            .collect();
        // User-provided define text is parsed by the compiler core once for this build, never once
        // per module. The raw form remains the Vc/cache identity; the opaque prepared form is bound
        // to this bundler's backend/interner and cannot be reused with different raw options.
        let prepared_defines = self
            .compiler
            .prepare_defines(&self.define)
            .map_err(|error| error.message().to_owned());
        // A synchronous single file has a fixed final layout. Limit the number of
        // live optimized arenas while leaving enough independent tasks for stealing.
        let window = self.exec.num_threads().max(1).saturating_mul(128);
        let stream = cold_single_file
            && optimize_miss.len() > window
            && !modules.values().any(|module| module.has_top_level_await);
        let mut confirmed = stream.then(|| {
            let mut live = vec![!self.dead_module_elimination; next_id as usize];
            live[entry_id as usize] = true;
            live
        });
        let mut timing_optimizer_modules = 0_usize;
        let mut timing_optimizer_iterations = 0_usize;
        let mut timing_optimizer_passes = Vec::<(String, usize, usize)>::new();
        let mut fused = 0_usize;
        let mut remaining = optimize_miss.as_slice();
        while !remaining.is_empty() {
            let mut len = remaining.len();
            if let Some(live) = &confirmed {
                len = len.min(window);
                let workers = self.exec.num_threads().max(1);
                if workers > 1 {
                    // A broad frontier can expose many more live children at the
                    // next barrier. Stop where the current proof ends, before
                    // allocating their arenas. Only use a short initial batch
                    // once, so a chain cannot degenerate into serial scheduling.
                    let ready = remaining
                        .iter()
                        .take_while(|&&i| live[plans[i].id as usize])
                        .count();
                    if ready >= workers {
                        len = ready;
                    } else if remaining.len() == optimize_miss.len() {
                        len = len.min(workers);
                    }
                }
            }
            let indices;
            (indices, remaining) = remaining.split_at(len);
            #[cfg(test)]
            if let Some(live) = &confirmed
                && indices.iter().all(|&i| live[plans[i].id as usize])
            {
                self.longest_fused_run = self.longest_fused_run.max(indices.len());
            }
            let engine = Arc::clone(&self.engine);
            let executor = Arc::clone(&self.exec);
            let t_optimize_start = timing.then(crate::timer::BuildTimer::now);
            optimize_batches(
                &engine,
                &executor,
                indices,
                stream,
                &mut (&mut *self, &mut plans[..]),
                |(driver, plans), i| {
                    let id = plans[i].id;
                    let cij = cij_scopes.get(&id).cloned();
                    // dev（未开抽取）时把 CSS 以 `<style>` 注入模块体；prod 带出聚合。
                    let inject_style = !driver.extract_css;
                    let css_input = CssCodegenInput {
                        cyclic_tokens: cyclic_tokens.contains(&id),
                        token_paths: token_paths.get(&id).cloned(),
                        scope: cij
                            .as_deref()
                            .map(|scope| {
                                let mut entries: Vec<_> = scope
                                    .iter()
                                    .map(|(name, value)| (name.clone(), value.clone()))
                                    .collect();
                                entries.sort_by(|left, right| left.0.cmp(&right.0));
                                entries
                            })
                            .unwrap_or_default(),
                        seed: cij
                            .as_ref()
                            .map(|_| driver.css_module_seed(&modules[&id].path)),
                        inject_style,
                    };
                    let persist = plans[i].cache_codegen && driver.cache.is_some();
                    // Only use reachability known *before* this batch. Requests
                    // discovered inside it propagate later, in original plan order.
                    let emit = confirmed
                        .as_ref()
                        .filter(|live| live[id as usize])
                        .map(|_| {
                            driver.stream_job(
                                &plans[i],
                                &modules[&id],
                                &resource_urls,
                                optimizer_salt,
                            )
                        });
                    let job = driver.optimizer_job(
                        &mut plans[i],
                        modules.get_mut(&id).expect("optimizer input"),
                        css_input,
                        &prepared_defines,
                    );
                    move || {
                        let (vc, mut artifact) = job();
                        let retained = (persist && artifact.optimized.is_some()).then(|| {
                            Arc::new(
                                artifact
                                    .retained_requests
                                    .iter()
                                    .map(|dependency| CachedRetainedRequest {
                                        specifier: dependency.request.specifier.clone(),
                                        kind: cached_request_kind(dependency.request.kind),
                                    })
                                    .collect::<Vec<_>>(),
                            )
                        });
                        let statistics = if timing && emit.is_some() {
                            artifact.optimized.as_ref().map(|m| m.statistics().clone())
                        } else {
                            None
                        };
                        let emitted = emit.map(|emit| emit(&mut artifact));
                        (vc, artifact, retained, emitted, statistics)
                    }
                },
                |(driver, plans), i, (optimized_vc, out, retained, emitted, statistics)| {
                    if timing
                        && let Some(stats) = statistics
                            .as_ref()
                            .or_else(|| out.optimized.as_ref().map(|m| m.statistics()))
                    {
                        timing_optimizer_modules += 1;
                        timing_optimizer_iterations += stats.iterations();
                        for pass in stats.passes() {
                            if let Some((_, runs, changes)) = timing_optimizer_passes
                                .iter_mut()
                                .find(|(name, _, _)| name == pass.name())
                            {
                                *runs += pass.runs();
                                *changes += pass.changes();
                            } else {
                                timing_optimizer_passes.push((
                                    pass.name().to_owned(),
                                    pass.runs(),
                                    pass.changes(),
                                ));
                            }
                        }
                    }
                    if let Some(retained) = retained {
                        driver
                            .cache
                            .as_mut()
                            .expect("persistent optimizer output")
                            .put_retained_requests(plans[i].optimize_key, retained);
                    }
                    extend_module_diagnostics(&mut diagnostics, &out.diagnostics, &plans[i].path);
                    plans[i].retained_requests = Some(out.retained_requests.clone());
                    plans[i].optimized_vc = optimized_vc;
                    if let Some((key, direct)) = emitted {
                        fused += 1;
                        plans[i].body_key = key;
                        plans[i].direct = Some(direct);
                    } else if driver.one_shot && !driver.sourcemap {
                        plans[i].direct = Some(DirectArtifact::Optimized(out));
                    }
                },
            );
            drop(engine);
            optimize_time +=
                t_optimize_start.map_or(std::time::Duration::ZERO, |started| started.elapsed());
            if let Some(confirmed) = &mut confirmed {
                let started = timing.then(crate::timer::BuildTimer::now);
                self.emit_confirmed_bodies(
                    indices,
                    &mut plans,
                    &modules,
                    &resource_urls,
                    confirmed,
                    optimizer_salt,
                );
                body_time += started.map_or(std::time::Duration::ZERO, |t| t.elapsed());
            }
        }
        #[cfg(test)]
        {
            self.fused_bodies = fused;
            self.streamed_bodies += fused;
        }
        if timing && timing_optimizer_modules != 0 {
            let passes = timing_optimizer_passes
                .iter()
                .map(|(name, runs, changes)| format!("{name}:{runs}/{changes}"))
                .collect::<Vec<_>>()
                .join(" ");
            eprintln!(
                "[wake-optimizer] modules={} avg-iterations={:.2} fused-emissions-in-optimize={fused} passes(run/change)={passes}",
                timing_optimizer_modules,
                timing_optimizer_iterations as f64 / timing_optimizer_modules as f64,
            );
        }
        // Reachability can only grow along retained edges. A full proof
        // covers the whole dense graph. A partial one may miss a back edge
        // and still needs the ordinary fixed point, including on failed loads.
        let all_live = confirmed
            .as_deref()
            .is_some_and(|proof| proof.len() == ordered.len() && proof.iter().all(|&live| live));
        let need_stems = self.code_splitting || self.isolated_chunks;
        let mut filtered_edges = None;
        let live = if !self.dead_module_elimination || all_live {
            None
        } else {
            let mut edges = retained_module_edges(&modules, &mut plans, need_stems);
            let ids = live_modules(&edges, entry_id);
            edges.retain(|module, _| ids.contains(module));
            filtered_edges = Some(edges);
            Some(ids)
        };
        // Call only for successful loads. With no filtering, even a sparse
        // graph needs no second membership index for these IDs.
        let is_live = |id: &u32| live.as_ref().is_none_or(|ids| ids.contains(id));
        // A fixed-layout build with all live bodies streamed has no more cache
        // queries. Transfer just the live entries, in plan order, after the
        // retained requests. A deferred back edge keeps the ordinary path.
        let can_encode = cold_single_file && ordered.len() >= 1024 && self.exec.num_threads() > 1;
        let streamed_all = stream
            && plans.iter().all(|plan| {
                matches!(plan.direct, Some(DirectArtifact::Emitted { .. })) || !is_live(&plan.id)
            });
        let mut encoding =
            if can_encode && streamed_all && !diagnostics.iter().any(|d| d.is_error()) {
                self.start_cache_encoding(plans.iter_mut().filter_map(|plan| {
                    let DirectArtifact::Emitted { body, mappings } = plan.direct.as_mut()? else {
                        return None;
                    };
                    if !is_live(&plan.id) {
                        return None;
                    }
                    Some((plan.body_key, body.code.clone(), mappings.take()?))
                }))
            } else {
                None
            };
        // When the complete live set was known before graph assembly, the
        // encoder can already consume the immutable payloads. Publication
        // remains gated by the diagnostics of the final build.
        let mut final_edges = filtered_edges
            .unwrap_or_else(|| retained_module_edges(&modules, &mut plans, need_stems));
        let portable = if self.isolated_chunks
            && let Some(error) = portable::binding_issue(&final_edges)
        {
            diagnostics.push(error);
            false
        } else {
            self.isolated_chunks && portable::needs_split(&final_edges, entry_id)
        };
        // The app owns exactly one unconditional import in its synthetic entry.
        // Use retained edges, so adding/removing a real lazy boundary in a
        // watch session selects the same layout as a clean build.
        let startup = if self.minify
            && self.code_splitting
            && !self.isolated_chunks
            && self.browser_delivery.virtual_entry
        {
            single_file_startup(&final_edges, entry_id, &modules)
        } else {
            None
        };
        let chunk_graph = if self.code_splitting && !self.isolated_chunks && startup.is_none() {
            compute_chunk_graph(&final_edges, entry_id, self.share_threshold)
        } else {
            None
        };
        let federation_expose_of_chunk = chunk_graph
            .as_ref()
            .map(|graph| federation_chunk_exposes(graph, &self.federation_expose_roots))
            .unwrap_or_default();
        let async_ids = async_module_ids_with_edges(&modules, &final_edges);
        if self.module_format == ModuleFormat::CommonJs {
            if async_ids.contains(&entry_id) {
                let source = modules
                    .iter()
                    .filter(|(id, _)| is_live(id))
                    .find(|(_, module)| module.has_top_level_await)
                    .map(|(_, module)| path_to_slash(&module.path))
                    .unwrap_or_else(|| path_to_slash(&entry_norm));
                diagnostics.push(
                    Diagnostic::error("CommonJS 入口的同步依赖图不支持顶层 await")
                        .with_code("WAKE0304")
                        .with_path(source),
                );
            } else {
                for (&module_id, module) in modules.iter().filter(|(id, _)| is_live(id)) {
                    for request in final_edges
                        .get(&module_id)
                        .into_iter()
                        .flat_map(|edges| &edges.requests)
                        .filter(|request| {
                            request.request.kind == ModuleRequestKind::Require
                                && async_ids.contains(&request.module_id)
                        })
                    {
                        let span = module
                            .deps
                            .iter()
                            .find(|dependency| {
                                dependency.kind == DependencyKind::Require
                                    && dependency.specifier == request.request.specifier
                            })
                            .map(|dependency| dependency.span)
                            .unwrap_or(Span::DUMMY);
                        diagnostics.push(
                            Diagnostic::error(
                                "CommonJS require() 不能同步加载包含顶层 await 的模块",
                            )
                            .with_code("WAKE0304")
                            .with_path(path_to_slash(&module.path))
                            .with_primary(span, "此 require() 指向异步模块"),
                        );
                    }
                }
            }
        }
        // Native entry exports are validated from source facts even on persistent body hits.
        // This intentionally rejects graphs whose host or live-binding semantics are unproven.
        let mut esm_exports = Vec::new();
        if self.module_format == ModuleFormat::Esm {
            if chunk_graph.is_some() {
                diagnostics.push(
                    Diagnostic::error("ESM bundle requires single-file output")
                        .with_code("WAKE0305"),
                );
            }
            for id in ordered.iter().copied().filter(is_live) {
                let rec = &modules[&id];
                let graph_error = if rec.has_top_level_await {
                    Some("ESM bundle does not yet support top-level await")
                } else if !rec.external_deps.is_empty()
                    || !rec.runtime_imports.is_empty()
                    || !rec.shared_imports.is_empty()
                {
                    Some("ESM bundle does not yet support external or federation imports")
                } else if rec
                    .deps
                    .iter()
                    .any(|dep| dep.kind == DependencyKind::Require)
                {
                    Some("ESM bundle does not yet support require()")
                } else {
                    None
                };
                if let Some(message) = graph_error {
                    diagnostics.push(
                        Diagnostic::error(message)
                            .with_code("WAKE0305")
                            .with_path(path_to_slash(&rec.path)),
                    );
                    continue;
                }
                let parsed = rec.parsed.clone().unwrap_or_else(|| {
                    self.engine.enter(|| {
                        parse_request(
                            rec.tracked_content(),
                            self.compiler.clone(),
                            rec.source_type,
                            self.jsx.clone(),
                            self.target.clone(),
                            None,
                        )
                        .1
                    })
                });
                match parsed.ast.with_ast(|program| {
                    crate::esm_bundle::exports(program, self.compiler.interner(), id == entry_id)
                }) {
                    Ok(names) if id == entry_id => esm_exports = names,
                    Ok(_) => {}
                    Err(message) => diagnostics.push(
                        Diagnostic::error(message)
                            .with_code("WAKE0305")
                            .with_path(path_to_slash(&rec.path)),
                    ),
                }
            }
        }
        // Single-package minify can omit the ESM marker. A split runtime needs it for ESM/CJS
        // interop; this final-layout fact is intentionally downstream of optimization.
        let no_esmodule =
            self.minify && !portable && !self.component_factories && chunk_graph.is_none();
        let mut live_ids: Vec<u32> = ordered.iter().copied().filter(is_live).collect();
        if self.component_factories {
            self.validate_component_modules(&modules, &live_ids, &mut diagnostics);
        }

        // 3d. Final body identities and persistent hits. Every body is persisted together with
        // mapping facts, even for an unmapped request, so later map enablement never re-emits JS.
        // Streamed bodies already own the exact final key, code and mapping
        // facts. Only deferred plans may need a lookup or late optimizer job.
        let pending = if streamed_all {
            &mut [][..]
        } else {
            &mut plans[..]
        };
        for plan in pending.iter_mut().filter(|plan| is_live(&plan.id)) {
            if let Some(DirectArtifact::Emitted { .. }) = &plan.direct {
                debug_assert!(async_ids.is_empty() && !portable && chunk_graph.is_none());
                continue;
            }
            let rec = &modules[&plan.id];
            let edges = &final_edges[&plan.id];
            let mut async_deps: Vec<u32> = edges
                .requests
                .iter()
                .filter(|request| request.request.kind == ModuleRequestKind::StaticImport)
                .map(|request| request.module_id)
                .filter(|target| async_ids.contains(target))
                .collect();
            async_deps.sort_unstable();
            async_deps.dedup();
            let mut emit_data = EmitLinkerData::single_file(
                rec,
                resource_urls.get(&plan.id).cloned().unwrap_or_default(),
                no_esmodule,
            );
            emit_data.async_deps = async_deps;
            emit_data.dyn_chunks = dyn_chunks_of(edges, chunk_graph.as_ref());
            if self.component_factories {
                federation_factories::defer_dynamic_shares(&mut emit_data);
            }
            if !rec.runtime_imports.is_empty() {
                emit_data.runtime_import_expose = chunk_graph
                    .as_ref()
                    .and_then(|graph| graph.module_chunk.get(&plan.id))
                    .and_then(|chunk| federation_expose_of_chunk.get(chunk))
                    .cloned();
            }
            if portable {
                portable::local_slots(&mut emit_data, edges);
            }
            let mut emit_hash = hash_emit_linker(&emit_data);
            if portable {
                // Never interpret cached global numeric references as local slots.
                emit_hash = xxh3_64_with_seed(b"wake-local-slots-v2", emit_hash);
            }
            plan.body_key = body_key_of(
                plan.content_key,
                plan.optimize_linker_hash,
                self.define_hash,
                optimizer_salt,
                emit_hash,
            );
            if plan.cache_codegen
                && let Some(cache) = self.cache.as_mut()
            {
                let body = cache.body(plan.body_key);
                let mappings = cache.mappings(plan.body_key);
                if let (Some(body), Some(mappings)) = (body, mappings)
                    && let Some((map, requests, runtime_names)) = module_metadata_from_cache(
                        &body,
                        &emit_data.deps,
                        &mappings,
                        self.sourcemap,
                    )
                {
                    plan.cached_body = Some(body);
                    plan.cached_map = map;
                    plan.cached_generated_module_requests = requests;
                    plan.cached_runtime_names = Some(runtime_names);
                }
            }
            if self.one_shot && !self.sourcemap {
                // Direct emission consumes the value exactly once. Cache hits do not need it
                // at all, and neither path needs an input cell for a later generation.
                if plan.cached_body.is_none() {
                    plan.emit_linker_data = Some(Box::new(emit_data));
                }
            } else {
                plan.emit_linker_vc = Some(update_input(
                    &self.engine,
                    &mut self.emit_linker_cells,
                    &plan.path,
                    emit_data,
                ));
            }
        }

        // A retained-fact hit can still have a missing body (for example after bounded cache
        // eviction). Materialize its optimizer value now, without affecting final chunk planning.
        let late_optimize: Vec<usize> = pending
            .iter()
            .enumerate()
            .filter(|(_, plan)| {
                is_live(&plan.id)
                    && plan.cached_body.is_none()
                    && plan.optimized_vc.is_none()
                    && plan.direct.is_none()
            })
            .map(|(index, _)| index)
            .collect();
        let late_need_parse: Vec<usize> = late_optimize
            .iter()
            .copied()
            .filter(|index| modules[&plans[*index].id].needs_parse())
            .collect();
        self.parse_planned_modules(&late_need_parse, &plans, &mut modules, &mut diagnostics);
        let mut late_requests = Vec::with_capacity(late_optimize.len());
        for &i in &late_optimize {
            let id = plans[i].id;
            late_requests.push(self.optimizer_job(
                &mut plans[i],
                modules.get_mut(&id).expect("late optimizer input"),
                CssCodegenInput::default(),
                &prepared_defines,
            ));
        }
        let engine = Arc::clone(&self.engine);
        let t_late_optimize_start = timing.then(crate::timer::BuildTimer::now);
        let late_results = par_request_batched(&engine, &self.exec, late_requests);
        drop(engine);
        optimize_time +=
            t_late_optimize_start.map_or(std::time::Duration::ZERO, |started| started.elapsed());
        for (&i, (optimized_vc, out)) in late_optimize.iter().zip(late_results) {
            debug_assert_eq!(
                plans[i].retained_requests.as_deref().map(Vec::as_slice),
                Some(out.retained_requests.as_slice()),
                "persisted retained facts must match recomputed optimizer output"
            );
            extend_module_diagnostics(&mut diagnostics, &out.diagnostics, &plans[i].path);
            plans[i].optimized_vc = optimized_vc;
            if self.one_shot && !self.sourcemap {
                plans[i].direct = Some(DirectArtifact::Optimized(out));
            }
        }

        // 3e. Emit JS bodies independently of source-map requests. Mapping facts are collected in
        // the same token walk and handed to the downstream source-map task.
        let body_miss: Vec<usize> = if streamed_all && live.is_none() {
            // Every plan was emitted by an optimizer miss in plan order.
            debug_assert_eq!(optimize_miss.len(), plans.len());
            optimize_miss
        } else {
            plans
                .iter()
                .enumerate()
                .filter(|(_, plan)| is_live(&plan.id) && plan.cached_body.is_none())
                .map(|(index, _)| index)
                .collect()
        };
        let deferred = if streamed_all {
            &[][..]
        } else {
            &body_miss[..]
        };
        let body_requests = deferred
            .iter()
            .filter_map(|&i| {
                let plan = &mut plans[i];
                (!matches!(plan.direct, Some(DirectArtifact::Emitted { .. })))
                    .then(|| self.body_job(plan))
            })
            .collect();
        let engine = Arc::clone(&self.engine);
        let t_body_start = timing.then(crate::timer::BuildTimer::now);
        let emitted = par_request_batched(&engine, &self.exec, body_requests);
        drop(engine);
        body_time += t_body_start.map_or(std::time::Duration::ZERO, |started| started.elapsed());
        let mut timing_trivial_bodies = 0_usize;
        let mut timing_trivial_body_nanos = 0_u64;
        let mut timing_full_body_nanos = 0_u64;
        let mut body_of = FxHashMap::with_capacity_and_hasher(live_ids.len(), Default::default());
        let mut map_of: FxHashMap<u32, Arc<ModuleMappings>> = FxHashMap::default();
        let mut generated_module_requests_of: FxHashMap<u32, Arc<Vec<GeneratedModuleRequest>>> =
            FxHashMap::default();
        let mut runtime_names_of =
            FxHashMap::with_capacity_and_hasher(live_ids.len(), Default::default());
        let mut emitted = emitted.into_iter();
        for &i in &body_miss {
            // Preserve the original source order for diagnostics, CSS and cache recency,
            // regardless of which bodies finished during optimization.
            let (body_vc, out, prepared) = match plans[i].direct.take() {
                Some(DirectArtifact::Emitted { body, mappings }) => (None, body, mappings),
                _ => {
                    let (vc, body) = emitted.next().expect("deferred body result");
                    (vc, body, None)
                }
            };
            extend_module_diagnostics(&mut diagnostics, &out.diagnostics, &plans[i].path);
            if timing {
                if out.sealed_trivial {
                    timing_trivial_bodies += 1;
                    timing_trivial_body_nanos =
                        timing_trivial_body_nanos.saturating_add(out.codegen_nanos);
                } else {
                    timing_full_body_nanos =
                        timing_full_body_nanos.saturating_add(out.codegen_nanos);
                }
            }
            if out.cacheable
                && plans[i].cache_codegen
                && let Some(cache) = self.cache.as_mut()
            {
                let mappings = prepared.unwrap_or_else(|| {
                    #[cfg(test)]
                    {
                        self.driver_mappings += 1;
                    }
                    out.persistent_mappings()
                });
                cache.put_emission(plans[i].body_key, out.code.clone(), mappings);
            }
            if let Some(css) = &out.css {
                collected_css.push((plans[i].id, (**css).clone()));
            }
            plans[i].body_vc = body_vc;
            let (code, requests, runtime) = out.into_factory_parts();
            body_of.insert(plans[i].id, code);
            runtime_names_of.insert(plans[i].id, runtime);
            if !requests.is_empty() {
                generated_module_requests_of.insert(plans[i].id, requests);
            }
        }
        // The one-shot cache is now immutable. Restrict speculative encoding to
        // large cold graphs and keep worker caches on their own budget path.
        if encoding.is_none()
            && can_encode
            && !diagnostics.iter().any(|diagnostic| diagnostic.is_error())
        {
            encoding = self.start_cache_encoding(std::iter::empty());
        }
        if timing && !body_miss.is_empty() {
            eprintln!(
                "[wake-body] trivial={}/{} codegen-cpu(trivial/full)={:.1}/{:.1}ms body-wall={:.1}ms",
                timing_trivial_bodies,
                body_miss.len(),
                timing_trivial_body_nanos as f64 / 1_000_000.0,
                timing_full_body_nanos as f64 / 1_000_000.0,
                body_time.as_secs_f64() * 1000.0,
            );
        }
        let cached = if streamed_all {
            &mut [][..]
        } else {
            &mut plans[..]
        };
        for plan in cached.iter_mut().filter(|plan| is_live(&plan.id)) {
            if let Some(body) = plan.cached_body.take() {
                body_of.insert(plan.id, body);
            }
            if let Some(requests) = plan.cached_generated_module_requests.take() {
                generated_module_requests_of.insert(plan.id, requests);
            }
            if let Some(runtime_names) = plan.cached_runtime_names.take() {
                runtime_names_of.insert(plan.id, runtime_names);
            }
            if let Some(map) = plan.cached_map.take() {
                map_of.insert(plan.id, map);
            }
        }
        if self.sourcemap {
            let mut map_requests = Vec::with_capacity(body_miss.len());
            for &i in &body_miss {
                let body_vc = plans[i].body_vc.expect("new body task value");
                let progress_path =
                    wake_common::progress::enabled().then(|| plans[i].path.display().to_string());
                map_requests.push(move || {
                    let _progress = wake_common::progress::task("sourcemap-facts", || {
                        progress_path.unwrap_or_default()
                    });
                    source_map_facts_request(body_vc)
                });
            }
            let engine = Arc::clone(&self.engine);
            let maps = par_request_batched(&engine, &self.exec, map_requests);
            drop(engine);
            for (&i, map) in body_miss.iter().zip(maps) {
                map_of.insert(plans[i].id, map);
            }
        }
        let layout = portable.then(|| {
            self.portable_layout(
                &modules,
                entry_id,
                &mut final_edges,
                &body_of,
                &mut collected_css,
                &mut diagnostics,
            )
        });
        let component_graph = (self.component_factories && chunk_graph.is_none())
            .then(|| federation_factories::single_graph(&final_edges, entry_id, &live_ids));
        let chunk_graph = if let Some(layout) = &layout {
            live_ids.retain(|id| layout.ids.contains_key(id));
            live_ids.sort_unstable_by_key(|id| &layout.ids[id]);
            collected_assets.retain(|(id, _, _)| layout.ids.contains_key(id));
            Some(&layout.graph)
        } else {
            chunk_graph.as_ref().or(component_graph.as_ref())
        };
        // Keep the graph and cached bodies intact. Only actual factories
        // contribute service requirements and source-map ranges to this file.
        let skip_forwarder = startup.is_some_and(|id| id != entry_id);
        if skip_forwarder {
            runtime_names_of.remove(&entry_id);
        }
        let bodies: Vec<(u32, Arc<String>)> = live_ids
            .iter()
            .filter(|&&id| !skip_forwarder || id != entry_id)
            .map(|id| (*id, body_of[id].clone()))
            .collect();
        // Terminal body/map consumers have taken every one-shot optimized artifact they need.
        // Release plan-owned Arc clones before draining Engine memos so the parallel release owns
        // the final deep AST drops instead of deferring them to this function's serial epilogue.
        drop(plans);

        if self.extract_css && !collected_css.is_empty() {
            let live_id_set: FxHashSet<u32> = live_ids.iter().copied().collect();
            collected_css.retain(|(id, _)| live_id_set.contains(id));
            if layout.is_none() {
                sort_styles(&final_edges, entry_id, &mut collected_css, None);
            }
        }
        let (style_assets, style_files) = if self.extract_css {
            build_style_artifacts(
                &modules,
                chunk_graph,
                &collected_css,
                self.minify,
                self.isolated_chunks,
            )
        } else {
            (Vec::new(), BTreeMap::new())
        };
        let codegen_time = t_codegen_start.map_or(std::time::Duration::ZERO, |t| t.elapsed());
        drop(codegen_progress);
        let emit_progress = wake_common::progress::phase("emit", || entry.display().to_string());
        let t_emit_start = timing.then(crate::timer::BuildTimer::now);

        // —— Emit：无 async chunk 时保留单包路径。分包运行时只在最终包装阶段选择。——
        // 模块 id / 数量用 `live_ids`（DME 后；未启用 DME 时 = 全量 `ordered`）。
        let runtime_capabilities = union_runtime_capabilities(runtime_names_of.values());
        let has_runtime_imports = runtime_capabilities.runtime_import;
        let has_shared_imports = runtime_capabilities.shared;
        if has_shared_imports && self.federation_entry_export.is_none() && !self.component_factories
        {
            diagnostics.push(
                Diagnostic::error("shared runtime imports require a federation expose identity")
                    .with_code(FederationErrorCode::ConfigInvalid.as_str()),
            );
        }

        // Source maps are orthogonal to optimization. The emitter records the exact final byte
        // placement of every surviving source body fragment; merge_bundle_map then conservatively
        // aligns module-local mappings through minify's string rewrites and scope concatenation.
        // Mapping collection must never participate in output decisions.
        let want_map = self.sourcemap;
        let mut maps = MapPass::new(
            self.map_fragments.take(),
            &map_of,
            &bodies,
            want_map && !self.one_shot,
        );
        let cwd = if want_map && !self.isolated_chunks {
            std::env::current_dir().ok()
        } else {
            None
        };
        let map_root = if self.isolated_chunks {
            self.project_root.as_deref()
        } else {
            cwd.as_deref()
        };
        let mut body_placements = Vec::new();
        // Both layouts report final linker offsets, excluding runtime glue.
        let record_linked = |linked: &mut Vec<crate::LinkedModule>,
                             chunk: &OutputChunk,
                             placements: &[BodyPlacement]| {
            for body in placements {
                let id = body.module_id;
                let source = map_source_name(&modules[&id].path, self.project_root.as_deref());
                let start = body.generated_offset;
                let end = start + body.emitted.len();
                debug_assert_eq!(&chunk.code[start..end], body.emitted);
                linked.push(crate::LinkedModule {
                    id: layout
                        .as_ref()
                        .map_or_else(|| source.clone(), |l| l.ids[&id].clone()),
                    source,
                    file: chunk.file_name.clone(),
                    start,
                    end,
                });
            }
        };

        let mut output = match chunk_graph {
            None => {
                let mut bundle = emit(
                    &bodies,
                    &final_edges,
                    startup.unwrap_or(entry_id),
                    self.minify,
                    startup.is_some(),
                    &modules,
                    &self.interner,
                    &async_ids,
                    &generated_module_requests_of,
                    &runtime_names_of,
                    self.module_format,
                    has_runtime_imports,
                    has_shared_imports,
                    self.federation_entry_export.as_ref(),
                    self.federation_entry_export_build_scoped,
                    (want_map || linked.is_some()).then_some(&mut body_placements),
                );
                if self.module_format == ModuleFormat::Esm {
                    crate::esm_bundle::append_exports(&mut bundle, &esm_exports);
                }
                let mut output =
                    crate::single_chunk(bundle, live_ids.len(), diagnostics, live_ids.clone());
                if let Some(name) = self
                    .entry_chunk_name
                    .as_deref()
                    .or((self.hash_single_chunk_entry || startup.is_some()).then_some("entry"))
                {
                    let entry = &mut output.chunks[output.entry_chunk];
                    entry.name = name.to_string();
                    entry.file_name = chunk_filename(name, &entry.code, self.content_hash, false);
                }
                if let Some(linked) = linked {
                    record_linked(linked, output.entry(), &body_placements);
                }
                if want_map {
                    maps.attach_source_map(
                        &mut output.chunks[output.entry_chunk],
                        &body_placements,
                        &modules,
                        self,
                        map_root,
                    );
                }
                output
            }
            Some(g) => {
                let runtime = if let Some(layout) = &layout {
                    SplitRuntime::Isolated(Box::new(isolated_chunks::Plan::new(
                        &modules,
                        &final_edges,
                        layout,
                        self.browser_delivery,
                        &style_assets,
                    )))
                } else {
                    SplitRuntime::Global(build_token(&normalize(entry), &bodies))
                };
                let mut chunk_placements: FxHashMap<u32, Vec<BodyPlacement>> = FxHashMap::default();
                let (mut chunks, entry_chunk, mut delivery) = emit_chunks(
                    &bodies,
                    g,
                    entry_id,
                    runtime,
                    &self.public_path,
                    self.content_hash,
                    &async_ids,
                    &runtime_names_of,
                    &style_files,
                    has_runtime_imports,
                    has_shared_imports,
                    self.federation_entry_export.as_ref(),
                    self.federation_entry_export_build_scoped,
                    &self.federation_expose_roots,
                    self.component_factories,
                    (want_map || linked.is_some()).then_some(&mut chunk_placements),
                );
                if let Some(name) = self.entry_chunk_name.as_deref() {
                    let entry = &mut chunks[entry_chunk];
                    entry.name = name.to_string();
                    entry.file_name =
                        chunk_filename(name, &entry.code, self.content_hash, self.isolated_chunks);
                }
                if let Some(linked) = linked {
                    for chunk in &chunks {
                        record_linked(linked, chunk, &chunk_placements[&chunk.chunk_id]);
                    }
                }
                if want_map {
                    for chunk in &mut chunks {
                        let Some(placements) = chunk_placements.get(&chunk.chunk_id) else {
                            continue;
                        };
                        maps.attach_source_map(chunk, placements, &modules, self, map_root);
                    }
                }
                if let Some(delivery) = &mut delivery {
                    delivery.finish(&chunks[entry_chunk]);
                    if self.browser_delivery.analyze {
                        delivery.startup.analysis =
                            self.mixed_exports(&modules, &final_edges, entry_id, &chunks);
                    }
                }
                let bundle = chunks[entry_chunk].code.clone();
                BuildOutput {
                    component_plan: self.component_factories.then(|| {
                        crate::ComponentPlan::Shares(federation_factories::shared_requirements(
                            &chunks,
                            &modules,
                            &runtime_names_of,
                        ))
                    }),
                    browser_startup: delivery.as_mut().map(|d| std::mem::take(&mut d.startup)),
                    bundle,
                    // Build statistics count compiled origins, even when several
                    // equivalent installations share a single emitted instance.
                    module_count: live.as_ref().map_or(ordered.len(), |ids| ids.len()),
                    updated_module_count: 0,
                    cached_module_count: 0,
                    diagnostics,
                    chunks,
                    entry_chunk,
                    assets: delivery.map(|d| d.assets).unwrap_or_default(),
                }
            }
        };
        self.map_fragments = maps.finish();
        for chunk in &mut output.chunks {
            chunk.styles = style_files
                .get(&chunk.chunk_id)
                .cloned()
                .unwrap_or_default();
        }

        output.updated_module_count = codegen_exec_count(&self.codegen_exec_counts)
            .saturating_sub(codegen_exec_before) as usize;
        output.cached_module_count = output
            .module_count
            .saturating_sub(output.updated_module_count);

        finish_assets(&mut output, style_assets, collected_assets, layout.as_ref());

        // Final output owns every string/map it needs. Remove local Arc owners before the
        // one-shot Engine is drained so its shard jobs perform the final deep drops in parallel.
        drop(bodies);
        drop(body_of);
        drop(map_of);
        drop(generated_module_requests_of);
        drop(runtime_names_of);
        drop(body_placements);
        drop(style_files);

        drop(emit_progress);
        let pre_release_total = t0.elapsed();
        let emit_time = t_emit_start.map_or(std::time::Duration::ZERO, |t| t.elapsed());
        if timing {
            eprintln!(
                "[wake-timing] 模块={} workers={} lifetime={} | scan={:.1?} (read={:.1?} resolve={:.1?}) | link={:.1?} | codegen={:.1?} (optimize={:.1?} body={:.1?}) | emit={:.1?} | pre-release={:.1?}",
                ordered.len(),
                self.exec.num_threads(),
                if self.one_shot { "one-shot" } else { "session" },
                t_scan,
                read_time,
                resolve_time,
                link_time,
                codegen_time,
                optimize_time,
                body_time,
                emit_time,
                pre_release_total,
            );
        }

        // Emitted facts have independent owners. Drain the task graph before
        // opening the persistent cache for publication.
        let cleanup_progress = wake_common::progress::phase("cleanup", String::new);
        let release = if self.one_shot {
            let release_started = crate::timer::BuildTimer::now();
            // These maps only describe a possible later generation. A one-shot bundler rejects a
            // second build, so retaining them would merely serialize their destruction on the
            // caller's return path.
            self.content_cells.clear();
            self.optimize_linker_cells.clear();
            self.emit_linker_cells.clear();
            self.css_codegen_cells.clear();
            self.optimize_options_cells.clear();
            self.memory_summaries.clear();
            self.memory_parse_vcs.clear();
            self.link_plan = None;
            self.stable_graph = None;
            self.topology_invalidated.store(true, Ordering::Release);
            release_modules(&self.exec, modules);

            // `build` is the terminal owner in one-shot mode. Replace the field with an empty
            // inert engine so `release_one_shot` can consume the unique task graph Arc and spread
            // its 128 shard drops across the existing bounded executor.
            let engine = std::mem::replace(&mut self.engine, Arc::new(Engine::new_one_shot()));
            self.released_task_exec_count = self
                .released_task_exec_count
                .saturating_add(engine.exec_count());
            let release_stats = engine.release_one_shot(&self.exec);
            #[cfg(test)]
            {
                self.released_inputs = release_stats.input_cells;
            }
            let release_elapsed = release_started.elapsed();
            Some((release_stats, release_elapsed))
        } else {
            if !output.has_errors() {
                self.worker_artifacts = next_workers;
                let live_content: FxHashSet<u64> =
                    modules.values().map(|module| module.content_key).collect();
                self.memory_summaries
                    .retain(|content_key, _| live_content.contains(content_key));
                self.memory_parse_vcs
                    .retain(|content_key, _| live_content.contains(content_key));
            }

            if output.has_errors() || !self.load_cache_enabled {
                self.stable_graph = None;
                self.topology_invalidated.store(true, Ordering::Release);
            } else {
                self.stable_graph = Some(StableModuleGraph {
                    prefetched: None,
                    has_resources: !resource_urls.is_empty() || !self.worker_artifacts.is_empty(),
                    link_hash: link_fingerprint.map(|(_, graph)| graph),
                    entry: entry_norm,
                    next_id,
                    modules,
                });
                self.topology_invalidated.store(false, Ordering::Release);
            }
            None
        };
        drop(cleanup_progress);

        // 持久化缓存落盘（opt-in）：仅在无错误 **且本次新增过条目**（dirty）时写。
        // 全命中（未变）时缓存内容没变，跳过落盘——缓存文件常和 bundle 一样大，
        // 每次白写会让 `--cache` 的 I/O 反超它省下的 parse（实测小项目会更慢）。
        // The application can overlap a clean first store with exact-file
        // staging. Its final identity check must follow the store's completion.
        // Keep all existing warnings on the synchronous diagnostic path.
        if self.one_shot
            && output.diagnostics.is_empty()
            && output.assets.is_empty()
            && cache_warnings.is_empty()
            && let Some(publication) = publication
            && let Some(CacheDestination::Build(path)) = &self.cache_destination
            && let Some(worker) = encoding.take()
        {
            publication.start(worker, path.clone());
        }
        let mut prepared = encoding.map(|worker| {
            let started = timing.then(crate::timer::BuildTimer::now);
            let prepared = worker.prepared();
            if let Some(start) = started {
                eprintln!("[wake-cache] wait={:.1?}", start.elapsed());
            }
            prepared
        });
        if !output.has_errors()
            && let Some(destination) = &self.cache_destination
            && (prepared.is_some() || self.cache.as_ref().is_some_and(BuildCache::is_dirty))
        {
            let _progress = wake_common::progress::phase("cache-store", || {
                destination.path().display().to_string()
            });
            let stored = match &mut prepared {
                Some(prepared) => prepared.store(destination.path()),
                None => destination.store(self.cache.as_mut().expect("dirty cache")),
            };
            destination.record_store(stored, &mut cache_warnings);
        }
        if let Some(prepared) = prepared {
            self.cache = Some(prepared.into_cache());
        }
        if let Some(warning) = self
            .cache_destination
            .as_ref()
            .and_then(|destination| destination.warning(cache_warnings))
        {
            push_cache_warning(&mut output.diagnostics, warning);
        }

        if timing && let Some((release_stats, release_elapsed)) = release {
            eprintln!(
                "[wake-release] inputs={} memos={} recomputers={} locks={} batches={} elapsed={release_elapsed:.1?} total={:.1?}",
                release_stats.input_cells,
                release_stats.memo_entries,
                release_stats.recomputer_entries,
                release_stats.task_locks,
                release_stats.drop_batches,
                t0.elapsed(),
            );
        }

        output
    }

    fn build_worker_resource(
        &self,
        path: &Path,
        target_identity: &Path,
        owner: u32,
        assets: &mut Vec<(u32, String, Vec<u8>)>,
        diagnostics: &mut Vec<Diagnostic>,
        next_workers: &mut WorkerArtifacts,
    ) -> Result<String, String> {
        let options = crate::BuildOptions {
            project_root: self.project_root.clone(),
            resolve: self.resolve_options.clone(),
            define: self.define.to_vec(),
            extract_css: self.extract_css,
            asset_inline_limit: self.asset_inline_limit,
            public_path: self.public_path.clone(),
            minify: self.minify,
            dead_module_elimination: self.dead_module_elimination,
            css_in_js: self.css_in_js,
            drop_console: self.drop_console,
            drop_debugger: self.drop_debugger,
            tree_shaking: self.tree_shaking,
            jsx: crate::JsxOptions {
                development: self.jsx.dev,
                import_source: self.jsx.import_source.to_string(),
            },
            target_env: self.target.clone(),
            ..crate::BuildOptions::default()
        };
        if let Some(cached) = self.worker_artifacts.get(path)
            && cached.target_identity == target_identity
            && cached.options == options
            && cached.inputs.matches(self.fs.as_ref())
        {
            diagnostics.extend_from_slice(&cached.diagnostics);
            assets.extend(
                cached
                    .files
                    .iter()
                    .map(|(name, bytes)| (owner, name.clone(), bytes.clone())),
            );
            next_workers.insert(path.to_owned(), Arc::clone(cached));
            return Ok(cached.name.clone());
        }

        // Only retained parents record inputs. Nested one-shots observe through the outer
        // recorder and release their engines before the next sibling starts.
        let recorder = self.load_cache_enabled.then(|| {
            Arc::new(crate::worker_inputs::WorkerInputRecorder::new(Arc::clone(
                &self.fs,
            )))
        });
        let worker_fs: Arc<dyn FileSystem> = match &recorder {
            Some(recorder) => recorder.clone(),
            None => Arc::clone(&self.fs),
        };
        let cache_path = self.worker_cache_dir.as_ref().map(|dir| {
            let entry = self
                .project_root
                .as_ref()
                .and_then(|root| path.strip_prefix(root).ok())
                .unwrap_or(path);
            let hash = xxhash_rust::xxh3::xxh3_128(entry.as_os_str().as_encoded_bytes());
            dir.join(format!("{hash:032x}.bin"))
        });
        let output = crate::BuildSession::new_one_shot(worker_fs, options.clone())
            .build_worker_once(crate::BuildRequest::new(path), cache_path);
        let failed = output.has_errors();
        let diagnostics_start = diagnostics.len();
        for diagnostic in output.diagnostics {
            if diagnostic.code.as_deref() == Some("WAKE_CACHE") {
                push_cache_warning(diagnostics, diagnostic);
            } else {
                diagnostics.push(diagnostic);
            }
        }
        if failed {
            return Err(format!("Worker build failed: {}", path.display()));
        }
        let bytes = output.bundle.into_bytes();
        let name = crate::loader::asset_file_name(&path.with_extension("js"), &bytes);
        let start = assets.len();
        assets.push((owner, name.clone(), bytes));
        assets.extend(
            output
                .assets
                .into_iter()
                .map(|asset| (owner, asset.file_name, asset.bytes)),
        );
        if let Some(recorder) = recorder.and_then(Arc::into_inner)
            && let Some(inputs) = recorder.finish()
        {
            next_workers.insert(
                path.to_owned(),
                Arc::new(CachedWorker {
                    target_identity: target_identity.to_owned(),
                    options,
                    inputs,
                    name: name.clone(),
                    files: assets[start..]
                        .iter()
                        .map(|(_, name, bytes)| (name.clone(), bytes.clone()))
                        .collect(),
                    diagnostics: diagnostics[diagnostics_start..]
                        .iter()
                        .filter(|diagnostic| diagnostic.code.as_deref() != Some("WAKE_CACHE"))
                        .cloned()
                        .collect(),
                }),
            );
        }
        Ok(name)
    }

    fn build_resource_references(
        &self,
        modules: &mut FxHashMap<u32, ModuleRec>,
        diagnostics: &mut Vec<Diagnostic>,
        assets: &mut Vec<(u32, String, Vec<u8>)>,
        next_workers: &mut WorkerArtifacts,
    ) -> FxHashMap<u32, Vec<(Span, String, String)>> {
        let mut urls = FxHashMap::default();
        if self.platform != BuildPlatform::Browser {
            return urls;
        }
        // A URL accepted by resource_refs::collect must contain a meta
        // property. The scan and the collector walk the same parser tree.
        let mut ids: Vec<_> = modules
            .iter()
            .filter_map(|(&id, module)| {
                module
                    .block_info
                    .is_none_or(|info| info.may_have_meta_property)
                    .then_some(id)
            })
            .collect();
        ids.sort_unstable();
        // Only the cheap prefilter reads text. Syntax and binding ownership stay in the parser.
        // Restore parse facts on summary hits rather than extending the persistent wire schema.
        let mut built_workers: FxHashMap<PathBuf, (String, Vec<usize>)> = FxHashMap::default();
        for id in ids {
            let rec = modules.get_mut(&id).expect("resource owner");
            let may_reference_resource =
                |source: &str| source.contains("new") && source.contains("import");
            let possible = match &rec.parsed {
                Some(parsed) => may_reference_resource(&parsed.source),
                None => self
                    .engine
                    .enter(|| may_reference_resource(&rec.tracked_content().read())),
            };
            if !possible {
                continue;
            }
            if rec.parsed.is_none() {
                let (vc, parsed) = self.engine.enter(|| {
                    parse_request(
                        rec.tracked_content(),
                        self.compiler.clone(),
                        rec.source_type,
                        self.jsx.clone(),
                        self.target.clone(),
                        self.jsx
                            .dev
                            .then(|| Arc::<str>::from(path_to_slash(&rec.path))),
                    )
                });
                rec.parse_vc = Some(vc);
                rec.parsed = Some(parsed);
            }
            let references = rec
                .parsed
                .as_ref()
                .expect("parsed resource owner")
                .ast
                .with_ast(|program| crate::resource_refs::collect(program, &self.interner));
            for reference in references {
                let split = reference
                    .request
                    .find(['?', '#'])
                    .unwrap_or(reference.request.len());
                let (file, suffix) = reference.request.split_at(split);
                let result: Result<String, String> = (|| {
                    let file = crate::resource_refs::decode_path(file)?;
                    let path = normalize(&rec.path.parent().unwrap_or(Path::new("")).join(file));
                    // Compare physical identities: Windows long and 8.3 paths can spell the
                    // same covered directory differently. This also rejects links escaping it.
                    let target_identity = normalize(
                        &self
                            .resolution_environment
                            .resource_identity(&path)
                            .map_err(|error| format!("{}: {error}", path.display()))?,
                    );
                    if let Some(root) = &self.project_root {
                        let identity = normalize(
                            &self
                                .resolution_environment
                                .resource_identity(root)
                                .map_err(|error| format!("{}: {error}", root.display()))?,
                        );
                        if !target_identity.starts_with(&identity)
                            && !self
                                .resolution_environment
                                .allows_package_resource(root, &rec.path, &path)?
                        {
                            return Err(format!(
                                "static resource resolves outside project root {}",
                                root.display()
                            ));
                        }
                    }
                    if reference.worker {
                        if let Some((name, indexes)) = built_workers.get(&path) {
                            let additional_owners = indexes
                                .iter()
                                .map(|index| {
                                    let (_, file_name, bytes) = &assets[*index];
                                    (id, file_name.clone(), bytes.clone())
                                })
                                .collect::<Vec<_>>();
                            assets.extend(additional_owners);
                            return Ok(name.clone());
                        }
                        let _guard = crate::resource_refs::WorkerGuard::enter(&target_identity)?;
                        let start = assets.len();
                        let name = self.build_worker_resource(
                            &path,
                            &target_identity,
                            id,
                            assets,
                            diagnostics,
                            next_workers,
                        )?;
                        built_workers.insert(
                            path.clone(),
                            (name.clone(), (start..assets.len()).collect()),
                        );
                        Ok(name)
                    } else {
                        let bytes = self
                            .fs
                            .read(&path)
                            .map_err(|error| format!("{}: {error}", path.display()))?;
                        let name =
                            crate::loader::output_asset_name(&path, &bytes, self.isolated_chunks);
                        assets.push((id, name.clone(), bytes));
                        Ok(name)
                    }
                })();
                match result {
                    Ok(name) => urls.entry(id).or_insert_with(Vec::new).push((
                        reference.span,
                        reference.request.clone(),
                        format!(
                            "{}{suffix}",
                            crate::loader::join_public_path(
                                &self.public_path,
                                &crate::resource_refs::encode_file_name(&name)
                            )
                        ),
                    )),
                    Err(error) => diagnostics.push(
                        Diagnostic::error(format!(
                            "cannot build resource URL `{}`: {error}",
                            reference.request
                        ))
                        .with_code("WAKE0304")
                        .with_path(path_to_slash(&rec.path))
                        .with_primary(reference.span, "static resource reference"),
                    ),
                }
            }
        }
        urls
    }

    /// Link 阶段：算每个模块的「保留导出名」（`None` = 不 shake，全保留）。
    ///
    fn compute_export_star_lowering(
        &self,
        modules: &FxHashMap<u32, ModuleRec>,
        resolve: &dyn Fn(u32, &str) -> Option<u32>,
    ) -> FxHashMap<u32, Vec<LinkerExportStar>> {
        // Missing plans and empty plans have the same lowering. Avoid constructing
        // the whole export-resolution index when there are no star requests.
        if !modules.values().any(|module| {
            module
                .liveness
                .as_ref()
                .is_some_and(|facts| !facts.reexport_star.is_empty())
        }) {
            return FxHashMap::default();
        }
        let liveness: FxHashMap<u32, &ModuleLiveness> = modules
            .iter()
            .filter_map(|(&id, module)| module.liveness.as_deref().map(|facts| (id, facts)))
            .collect();
        let esm: FxHashSet<u32> = modules
            .iter()
            .filter_map(|(&id, module)| {
                module
                    .block_info
                    .is_some_and(|info| info.is_esm)
                    .then_some(id)
            })
            .collect();
        compute_export_star_plans(&liveness, resolve, &esm, self.interner.intern("default"))
            .into_iter()
            .map(|(module, plans)| {
                let plans = plans
                    .into_iter()
                    .map(|plan| match plan.resolution {
                        ExportStarResolution::Exact(names) => LinkerExportStar::exact(
                            plan.specifier,
                            names.into_iter().map(|name| self.interner.resolve(name)),
                        ),
                        ExportStarResolution::Runtime { excluded } => LinkerExportStar::runtime(
                            plan.specifier,
                            excluded.into_iter().map(|name| self.interner.resolve(name)),
                        ),
                    })
                    .collect();
                (module, plans)
            })
            .collect()
    }

    /// 从入口出发累计跨模块导出使用（DESIGN §5.3 / PLAN §6.6）：入口全保留；`import *` /
    /// 动态 `import()` / `require()` 目标全保留；具名 import 累加具体名。
    /// `export *` (ReexportAll) 仅在下游消费本模块导出时才传播至目标——避免 barrel 文件
    /// 无条件把整棵 re-export 子树全部标记为 Used::All。
    /// 保守（宁多保留），安全性由 codegen 侧的「纯 + 内部未引用」二次判定兜底。
    fn compute_live_exports(
        &self,
        modules: &FxHashMap<u32, ModuleRec>,
        entry_id: u32,
        resolve: &dyn Fn(u32, &str) -> Option<u32>,
        linked_aot: &FxHashMap<u32, Vec<aot_imports::Import>>,
    ) -> FxHashMap<u32, LiveResult> {
        if !self.tree_shaking {
            return FxHashMap::default();
        }

        // —— 绑定级全程序活跃性（PLAN §6.6 增量）：把 shake 从「模块 + import 名」细化到「绑定」，
        //    识别「被 import 但引用它的代码本身是死代码」的传递性死亡导出（对齐 webpack）——

        // 有绑定分析的模块（prod 冷构建通常全覆盖）。
        let live_mods: FxHashMap<u32, &ModuleLiveness> = modules
            .iter()
            .filter_map(|(&id, rec)| rec.liveness.as_ref().map(|l| (id, l.as_ref())))
            .collect();

        // force_all：① 动态 import / require 目标（不可 shake）；② **缺绑定分析**的模块（缓存摘要命中）
        //   ——其 import 关系未知，须把它自身与全部依赖目标保守全保留，绝不误删它可能用到的导出。
        let mut force_all: FxHashSet<u32> = FxHashSet::default();
        for (&id, rec) in modules.iter() {
            let has_live = rec.liveness.is_some();
            if !has_live {
                force_all.insert(id);
            }
            for dep in rec.deps.iter() {
                let dyn_or_req = matches!(
                    dep.kind,
                    DependencyKind::DynamicImport | DependencyKind::Require
                );
                if dyn_or_req || !has_live {
                    let kind: ModuleRequestKind = dep.kind.into();
                    if let Some(tid) = rec.dep_ids.iter().find_map(|request| {
                        (request.request.specifier == dep.specifier && request.request.kind == kind)
                            .then_some(request.module_id)
                    }) {
                        force_all.insert(tid);
                    }
                }
            }
        }

        // The scan can remove reserved helpers before it knows that a
        // re-export denotes a live state binding. Only linked consumers
        // with a JSX runtime edge can require those helpers after lowering.
        let mut helpers = Vec::new();
        for &id in linked_aot.keys() {
            for runtime in [
                "@crab-dev/aot-dom/jsx-runtime",
                "@crab-dev/aot-dom/jsx-dev-runtime",
            ] {
                if let Some(target) = resolve(id, runtime) {
                    use wake_ecma_transform::AutomaticJsxBinding::{Derive, HookArgs};
                    for binding in [Derive, HookArgs] {
                        helpers.push((target, self.interner.intern(binding.imported())));
                    }
                }
            }
        }
        if helpers.is_empty() {
            compute_live_keep(&live_mods, resolve, entry_id, &force_all)
        } else {
            wake_graph::compute_live_keep_with_exports(
                &live_mods, resolve, entry_id, &force_all, &helpers,
            )
        }
    }

    fn link_options_hash(&self, entry_id: u32, next_id: u32) -> u64 {
        debug_assert!(!self.one_shot, "only retained sessions reuse link plans");
        let mut hasher = std::collections::hash_map::DefaultHasher::new();
        entry_id.hash(&mut hasher);
        next_id.hash(&mut hasher);
        self.tree_shaking.hash(&mut hasher);
        self.code_splitting.hash(&mut hasher);
        self.share_threshold.hash(&mut hasher);
        self.minify.hash(&mut hasher);
        self.platform.hash(&mut hasher);
        self.module_format.hash(&mut hasher);
        self.external_packages.hash(&mut hasher);
        self.federation_remotes.hash(&mut hasher);
        self.component_factories.hash(&mut hasher);
        self.federation_shared.hash(&mut hasher);
        self.federation_shared_fallback_roots.hash(&mut hasher);
        hasher.finish()
    }

    fn link_graph_hash(&self, modules: &FxHashMap<u32, ModuleRec>) -> u64 {
        let mut hasher = std::collections::hash_map::DefaultHasher::new();
        #[cfg(test)]
        FULL_LINK_HASHES.set(FULL_LINK_HASHES.get() + 1);
        let mut ids = modules.keys().copied().collect::<Vec<_>>();
        ids.sort_unstable();
        for id in ids {
            let module = &modules[&id];
            id.hash(&mut hasher);
            path_to_slash(&module.path).hash(&mut hasher);
            module.federation_resolution_context.hash(&mut hasher);
            module.dep_ids.hash(&mut hasher);
            module.external_deps.hash(&mut hasher);
            module.runtime_imports.hash(&mut hasher);
            module.shared_imports.hash(&mut hasher);
            module.has_top_level_await.hash(&mut hasher);
            // The owned summary contains dependency kinds and binding liveness without retaining
            // AST/arena state. Equal semantic summaries deliberately reuse the plan even when a
            // string literal changed and therefore produced a different source content key.
            if let Some(summary) = self.memory_summaries.get(&module.content_key) {
                summary.persisted.hash(&mut hasher);
            } else {
                module.content_key.hash(&mut hasher);
                for dependency in &module.deps {
                    dependency.specifier.hash(&mut hasher);
                    dependency.kind.hash(&mut hasher);
                }
            }
        }
        hasher.finish()
    }
}

/// Share one borrowed lookup between liveness and export-star planning. Small fan-outs
/// can search their existing request slice without allocating a table per module.
fn static_import_resolver(
    modules: &FxHashMap<u32, ModuleRec>,
) -> impl Fn(u32, &str) -> Option<u32> + '_ {
    let mut wide = FxHashMap::default();
    for (&id, module) in modules {
        if module.dep_ids.len() > 8 {
            let imports: FxHashMap<&str, u32> = module
                .dep_ids
                .iter()
                .filter(|dep| dep.request.kind == ModuleRequestKind::StaticImport)
                .map(|dep| (dep.request.specifier.as_str(), dep.module_id))
                .collect();
            wide.insert(id, imports);
        }
    }
    move |id, specifier| {
        if let Some(imports) = wide.get(&id) {
            return imports.get(specifier).copied();
        }
        // A repeated specifier uses the last static request, as in the collected table.
        modules.get(&id)?.dep_ids.iter().rev().find_map(|dep| {
            (dep.request.kind == ModuleRequestKind::StaticImport
                && dep.request.specifier == specifier)
                .then_some(dep.module_id)
        })
    }
}

fn resolution_profile(platform: BuildPlatform, kind: DependencyKind) -> ResolutionProfile {
    let require = matches!(kind, DependencyKind::Require);
    let conditions = match (platform, require) {
        (BuildPlatform::Node, true) => vec!["node".into(), "require".into()],
        (BuildPlatform::Node, false) => vec!["node".into(), "import".into()],
        (BuildPlatform::Browser, true) => vec!["browser".into(), "require".into()],
        (BuildPlatform::Browser, false) => {
            vec!["browser".into(), "import".into(), "module".into()]
        }
    };
    let main_fields = match platform {
        BuildPlatform::Browser => vec!["module".into(), "main".into()],
        BuildPlatform::Node => vec!["main".into(), "module".into()],
    };
    ResolutionProfile {
        conditions,
        main_fields,
    }
}

fn is_federation_specifier(specifier: &str, remotes: &[String]) -> bool {
    remotes.iter().any(|remote| {
        specifier
            .strip_prefix(remote)
            .is_some_and(|expose| expose.starts_with('/') && expose.len() > 1)
    })
}

fn is_external_specifier(specifier: &str, platform: BuildPlatform, packages: &[String]) -> bool {
    (platform == BuildPlatform::Node && is_node_builtin(specifier))
        || packages.iter().any(|package| {
            specifier == package
                || specifier
                    .strip_prefix(package)
                    .is_some_and(|rest| rest.starts_with('/'))
        })
}

fn is_node_browser_resource(path: &Path) -> bool {
    is_asset_path(path)
        || path
            .extension()
            .and_then(|extension| extension.to_str())
            .is_some_and(|extension| {
                matches!(
                    extension.to_ascii_lowercase().as_str(),
                    "css" | "html" | "htm"
                )
            })
}

/// 是否为 Node.js 内置模块（含 `node:` 前缀与 `fs/promises`、`stream/web` 等子路径）。
fn is_node_builtin(spec: &str) -> bool {
    if spec.starts_with("node:") {
        return true;
    }
    // 取第一段（`fs/promises` → `fs`）。
    let head = spec.split('/').next().unwrap_or(spec);
    matches!(
        head,
        "_http_agent"
            | "_http_client"
            | "_http_common"
            | "_http_incoming"
            | "_http_outgoing"
            | "_http_server"
            | "_stream_duplex"
            | "_stream_passthrough"
            | "_stream_readable"
            | "_stream_transform"
            | "_stream_wrap"
            | "_stream_writable"
            | "_tls_common"
            | "_tls_wrap"
            | "assert"
            | "async_hooks"
            | "buffer"
            | "child_process"
            | "cluster"
            | "console"
            | "constants"
            | "crypto"
            | "dgram"
            | "diagnostics_channel"
            | "dns"
            | "domain"
            | "events"
            | "fs"
            | "http"
            | "http2"
            | "https"
            | "inspector"
            | "module"
            | "net"
            | "os"
            | "path"
            | "perf_hooks"
            | "process"
            | "punycode"
            | "querystring"
            | "readline"
            | "repl"
            | "stream"
            | "string_decoder"
            | "sys"
            | "timers"
            | "tls"
            | "trace_events"
            | "tty"
            | "url"
            | "util"
            | "v8"
            | "vm"
            | "wasi"
            | "worker_threads"
            | "zlib"
    )
}

struct OptimizerInput {
    path: PathBuf,
    content_key: u64,
    data: Box<OptimizeLinkerData>,
    optimize_linker_hash: u64,
}

impl OptimizerInput {
    fn new(
        id: u32,
        modules: &FxHashMap<u32, ModuleRec>,
        export_keep: Option<ExportKeep>,
        export_stars: Vec<LinkerExportStar>,
        aot_imports: Vec<aot_imports::Import>,
    ) -> Self {
        let rec = &modules[&id];
        #[cfg(test)]
        NEW_LINK_INPUTS.set(NEW_LINK_INPUTS.get() + 1);
        let mut internal_esm_deps: Vec<_> = rec
            .dep_ids
            .iter()
            .filter(|dependency| {
                modules
                    .get(&dependency.module_id)
                    .and_then(|module| module.block_info)
                    .is_some_and(|info| info.is_esm)
            })
            .map(|dependency| dependency.request.clone())
            .collect();
        internal_esm_deps.sort_unstable();
        internal_esm_deps.dedup();
        let data = Box::new(OptimizeLinkerData {
            module_id: id,
            deps: rec.dep_ids.clone(),
            internal_esm_deps,
            aot_imports,
            export_keep,
            export_stars,
        });
        Self {
            path: rec.path.clone(),
            content_key: rec.content_key,
            optimize_linker_hash: hash_optimize_linker(&data),
            data,
        }
    }
}

enum OptimizerLinker {
    Direct(Box<OptimizeLinkerData>),
    Tracked(Vc<OptimizeLinkerData>),
}

enum DirectArtifact {
    Optimized(Arc<OptimizeArtifact>),
    Emitted {
        body: Arc<EmittedBody>,
        mappings: Option<Arc<CachedModuleMappings>>,
    },
}

/// Per-module staged optimizer/body plan. Process-local Vc values never cross the persistent
/// boundary; stable retained targets, JavaScript, and mapping facts use separate cache entries.
struct CgPlan {
    id: u32,
    path: PathBuf,
    content_key: u64,
    optimize_key: u128,
    cache_codegen: bool,
    optimize_linker_hash: u64,
    // Exactly one initial or late job consumes these facts. Direct jobs can
    // drop their link input on the worker instead of retaining it to assembly.
    optimize_linker: Option<OptimizerLinker>,
    optimized_vc: Option<Vc<OptimizeArtifact>>,
    /// One-shot terminal emission consumes this Arc directly instead of re-entering the task graph.
    direct: Option<DirectArtifact>,
    retained_requests: Option<Arc<Vec<ResolvedModuleRequest>>>,
    body_key: u128,
    emit_linker_vc: Option<Vc<EmitLinkerData>>,
    emit_linker_data: Option<Box<EmitLinkerData>>,
    body_vc: Option<Vc<EmittedBody>>,
    cached_body: Option<Arc<String>>,
    cached_map: Option<Arc<ModuleMappings>>,
    cached_generated_module_requests: Option<Arc<Vec<GeneratedModuleRequest>>>,
    cached_runtime_names: Option<GeneratedModuleRuntimeNames>,
}

fn union_runtime_capabilities<'a>(
    runtimes: impl IntoIterator<Item = &'a GeneratedModuleRuntimeNames>,
) -> GeneratedModuleRuntimeCapabilities {
    let mut union = GeneratedModuleRuntimeCapabilities::default();
    for runtime in runtimes {
        let capabilities = &runtime.capabilities;
        union.meta_url |= capabilities.meta_url;
        union.external_require |= capabilities.external_require;
        union.promise_resolve |= capabilities.promise_resolve;
        union.object_assign |= capabilities.object_assign;
        union.object_keys |= capabilities.object_keys;
        union.object_define_property |= capabilities.object_define_property;
        union.live_export_getter |= capabilities.live_export_getter;
        union.runtime_import |= capabilities.runtime_import;
        union.shared |= capabilities.shared;
    }
    union
}

fn extend_module_diagnostics(
    target: &mut Vec<Diagnostic>,
    diagnostics: &[Diagnostic],
    path: &Path,
) {
    if diagnostics.is_empty() {
        return;
    }
    let path = path_to_slash(path);
    target.extend(
        diagnostics
            .iter()
            .cloned()
            .map(|diagnostic| diagnostic.with_path(path.clone())),
    );
}

/// 内容键：源码、源类型及所有影响 parse/codegen 的配置。JSX dev 还必须隔离文件路径，
/// 否则两个内容相同的组件会错误复用带有另一方 `fileName` 的 codegen 产物。
fn content_key_of(
    src: &str,
    st: SourceType,
    jsx: &JsxRuntimeOptions,
    target_fingerprint: u64,
    css_in_js: bool,
    path: &Path,
) -> u64 {
    content_key_with_parse_version(
        src,
        st,
        jsx,
        target_fingerprint,
        css_in_js,
        path,
        wake_compiler_core::PARSE_PIPELINE_VERSION,
    )
}

fn content_key_with_parse_version(
    src: &str,
    st: SourceType,
    jsx: &JsxRuntimeOptions,
    target_fingerprint: u64,
    css_in_js: bool,
    path: &Path,
    parse_pipeline_version: &str,
) -> u64 {
    content_key_with_pipeline_versions(
        src,
        st,
        jsx,
        target_fingerprint,
        css_in_js,
        path,
        parse_pipeline_version,
        "scope-aware-require-v1+jsx-live-helpers-v2",
    )
}

#[allow(clippy::too_many_arguments)]
fn content_key_with_pipeline_versions(
    src: &str,
    st: SourceType,
    jsx: &JsxRuntimeOptions,
    target_fingerprint: u64,
    css_in_js: bool,
    path: &Path,
    parse_pipeline_version: &str,
    dependency_scan_version: &str,
) -> u64 {
    let mut seed = match st {
        SourceType::Module => 1,
        SourceType::Script => 2,
        SourceType::TypeScript => 3,
        SourceType::Tsx => 4,
        SourceType::Jsx => 5,
    };
    seed ^= xxh3_64_with_seed(parse_pipeline_version.as_bytes(), 0x7061_7273_652d_7631);
    // Scan summaries persist file edges, not the parser's syntactic dependency candidates.
    seed ^= xxh3_64_with_seed(dependency_scan_version.as_bytes(), 0x7363_616e_2d64_6570);
    // JSX 口径改变解析产出的依赖（`@crab-dev/aot-dom/jsx-runtime` ↔ `@crab-dev/aot-dom/jsx-dev-runtime`），
    // 必须参与主键，否则跨 dev/prod 复用摘要会带错依赖。
    seed ^= jsx.salt() ^ target_fingerprint;
    if css_in_js {
        // CSS marker imports change the liveness summary even though they do not change parsing.
        // Keep persistent summaries from CSS-enabled and CSS-disabled builds isolated.
        seed ^= 0x6372_6162_2d63_7373;
    }
    if jsx.dev {
        seed ^= xxh3_64_with_seed(path_to_slash(path).as_bytes(), 0x6a73_782d_6669_6c65);
    }
    xxh3_64_with_seed(src.as_bytes(), seed)
}

fn collect_module_liveness_with_transforms(
    program: &Program,
    interner: &Interner,
    css_in_js: bool,
) -> ModuleLiveness {
    use wake_ecma_ast::{ImportSpecifier, ModuleExportName, Statement};
    use wake_ecma_transform::AutomaticJsxBinding;

    let mut liveness = collect_module_liveness(program, interner);
    // Only root reserved JSX helpers that lowering actually reads. The parser
    // reserves aliases before symbol resolution, including for ordinary locals.
    let mut unused = None;
    for statement in &program.body {
        if let Statement::Import(import) = statement
            && import.span.is_dummy()
        {
            for specifier in &import.specifiers {
                if let ImportSpecifier::Named {
                    imported: ModuleExportName::Ident(name),
                    local,
                    ..
                } = specifier
                    && interner.with_resolved(name.name, |s| {
                        s == AutomaticJsxBinding::Derive.imported()
                            || s == AutomaticJsxBinding::HookArgs.imported()
                    })
                {
                    let unused = unused.get_or_insert_with(|| {
                        wake_ecma_minify::unused_aot_helpers(program, interner)
                    });
                    if !unused.contains(&Some(local.name)) {
                        liveness.root_refs.insert(local.name);
                    }
                }
            }
        }
    }
    // Namespace exposure (including the entry module) follows every named
    // import, even when the corresponding alias has no ordinary reference.
    if let Some(unused) = unused {
        liveness
            .named_imports
            .retain(|import| !unused.contains(&Some(import.local)));
    }
    if css_in_js {
        let consumed = wake_css_in_js::compiler_consumed_imports(program, interner);
        liveness
            .named_imports
            .retain(|import| !consumed.contains(&import.local));
    }
    liveness
}

/// JSX 运行时口径（随 bundler 恒定，传入 parse 任务）。
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct JsxRuntimeOptions {
    pub(crate) dev: bool,
    /// Owned `jsxImportSource`; sessions never leak configuration strings to satisfy task bounds.
    pub(crate) import_source: Arc<str>,
}

impl Default for JsxRuntimeOptions {
    fn default() -> Self {
        JsxRuntimeOptions {
            dev: false,
            import_source: Arc::from("@crab-dev/aot-dom"),
        }
    }
}

impl JsxRuntimeOptions {
    /// 参与 `content_key` 的盐。
    fn salt(&self) -> u64 {
        let mut h = if self.dev { 0x9E37_79B9_7F4A_7C15 } else { 0 };
        h ^= xxh3_64_with_seed(self.import_source.as_bytes(), 0x4A53_5800_0000_0001);
        h
    }
}

/// Stable optimizer identity. It deliberately excludes final chunk ids and map enablement.
fn hash_optimize_linker(data: &OptimizeLinkerData) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut h = std::hash::DefaultHasher::new();
    data.hash(&mut h);
    h.finish()
}

/// Stable final-layout body identity. This is downstream of retained-edge convergence.
fn hash_emit_linker(data: &EmitLinkerData) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut h = std::hash::DefaultHasher::new();
    data.hash(&mut h);
    h.finish()
}

/// Complete optimizer configuration identity for persistent module-body and source-map cache
/// invalidation. The pipeline version applies even to an unminified request because the optimizer
/// still validates and applies trusted edits before emission.
fn optimizer_config_salt(minify: bool, drop_console: bool, drop_debugger: bool) -> u64 {
    let version = xxh3_64_with_seed(
        wake_compiler_core::OPTIMIZER_PIPELINE_VERSION.as_bytes(),
        0x9E37_79B9_7F4A_7C15,
    );
    xxh3_64_with_seed(
        &[
            u8::from(minify),
            u8::from(drop_console),
            u8::from(drop_debugger),
        ],
        version,
    )
}

fn body_key_of(
    content_key: u64,
    optimize_linker_hash: u64,
    define_hash: u64,
    optimizer_salt: u64,
    emit_hash: u64,
) -> u128 {
    body_key_with_emit_version(
        content_key,
        optimize_linker_hash,
        define_hash,
        optimizer_salt,
        emit_hash,
        wake_compiler_core::EMIT_PIPELINE_VERSION,
    )
}

fn body_key_with_emit_version(
    content_key: u64,
    optimize_linker_hash: u64,
    define_hash: u64,
    optimizer_salt: u64,
    emit_hash: u64,
    emit_pipeline_version: &str,
) -> u128 {
    let emit_version_salt =
        xxh3_64_with_seed(emit_pipeline_version.as_bytes(), 0x656d_6974_2d76_3100);
    ((content_key as u128) << 64)
        | ((optimize_linker_hash ^ define_hash ^ optimizer_salt ^ emit_hash ^ emit_version_salt)
            as u128)
}

#[cfg(test)]
mod pipeline_cache_identity_tests {
    use std::path::Path;

    use wake_ecma_ast::SourceType;

    use super::{JsxRuntimeOptions, body_key_with_emit_version, content_key_with_parse_version};

    #[test]
    fn dependency_scan_version_invalidates_persisted_summary_identity() {
        let key = |scan| {
            super::content_key_with_pipeline_versions(
                "function local(require){return require('./internal.js')}",
                SourceType::Module,
                &JsxRuntimeOptions::default(),
                17,
                false,
                Path::new("index.js"),
                "same-parser",
                scan,
            )
        };
        assert_ne!(key("syntactic-require"), key("scope-aware-require-v1"));
    }

    #[test]
    fn parse_pipeline_version_invalidates_the_content_key() {
        let jsx = JsxRuntimeOptions::default();
        let baseline = content_key_with_parse_version(
            "export const answer = 42;",
            SourceType::Module,
            &jsx,
            17,
            false,
            Path::new("src/entry.js"),
            "parse-v1",
        );
        let changed = content_key_with_parse_version(
            "export const answer = 42;",
            SourceType::Module,
            &jsx,
            17,
            false,
            Path::new("src/entry.js"),
            "parse-v2",
        );

        assert_ne!(baseline, changed);
    }

    #[test]
    fn emit_pipeline_version_invalidates_only_the_body_identity_layer() {
        let baseline = body_key_with_emit_version(11, 13, 17, 19, 23, "emit-v1");
        let changed = body_key_with_emit_version(11, 13, 17, 19, 23, "emit-v2");

        assert_ne!(baseline, changed);
        assert_eq!(
            baseline,
            body_key_with_emit_version(11, 13, 17, 19, 23, "emit-v1")
        );
    }
}

/// define 表指纹（固定种子 SipHash，跨进程稳定）——混入产物缓存键，使 define 变化精确失效缓存。
fn hash_define(define: &[(String, String)]) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut h = std::hash::DefaultHasher::new();
    define.hash(&mut h);
    h.finish()
}

/// parse 请求（在 worker 线程的 `enter` 上下文内执行）：登记 parse 任务、返回句柄 + 结果。
fn parse_request(
    cell: Vc<Content>,
    compiler: CompilerBackend,
    source_type: SourceType,
    jsx: JsxRuntimeOptions,
    target: TargetEnv,
    file_name: Option<Arc<str>>,
) -> (Vc<ParsedModule>, Arc<ParsedModule>) {
    // Target/JSX changes rebuild the in-memory parse graph in their setters. JSX and target
    // fingerprints also enter `content_key`, preventing cross-configuration disk-cache reuse.
    let id = TaskId::of("wake_bundler", "parse", &[cell.arg_ref()]);
    let vc = query(id, move || {
        parse_module(
            &cell.read(),
            &compiler,
            source_type,
            jsx.clone(),
            target.clone(),
            file_name.clone(),
        )
    });
    let arc = vc.read();
    (vc, arc)
}

/// Optimizer task output. The owned program and numeric target IDs are process-local; only stable
/// retained request specifiers are persisted. Hashing uses the optimizer's stable fingerprint
/// rather than arena addresses.
#[derive(Clone, Hash)]
enum ModuleStyleUpdate {
    /// The module has no successful direct Crab CSS marker result. Dev runtime state is untouched.
    Absent,
    /// The module still owns its stable style slot, but its successful CSS result is now empty.
    Remove,
    /// The module owns a non-empty style payload that must be inserted or updated.
    Upsert(Arc<String>),
}

struct OptimizeArtifact {
    optimized: Option<Arc<CompilerOptimizedModule>>,
    /// Source-ordered request kind + current-generation target. Persistent conversion drops the
    /// numeric target and stores only the stable key.
    retained_requests: Arc<Vec<ResolvedModuleRequest>>,
    style_update: ModuleStyleUpdate,
    inject_style: bool,
    style_seed: Option<String>,
    diagnostics: Vec<Diagnostic>,
}

impl Hash for OptimizeArtifact {
    fn hash<H: Hasher>(&self, state: &mut H) {
        self.optimized
            .as_ref()
            .map(|program| program.fingerprint())
            .hash(state);
        self.retained_requests.hash(state);
        self.style_update.hash(state);
        self.inject_style.hash(state);
        self.style_seed.hash(state);
        for diagnostic in &self.diagnostics {
            format!("{diagnostic:?}").hash(state);
        }
    }
}

/// Byte-identical body plus module-local mapping facts produced by the same token walk. Mapping
/// facts are always present, making source-map enablement a downstream-only operation.
pub(crate) struct EmittedBody {
    pub(crate) code: Arc<String>,
    pub(crate) mapping_facts: Arc<ModuleMappings>,
    pub(crate) generated_module_requests: Arc<Vec<GeneratedModuleRequest>>,
    pub(crate) runtime_names: GeneratedModuleRuntimeNames,
    pub(crate) css: Option<Arc<String>>,
    diagnostics: Vec<Diagnostic>,
    cacheable: bool,
    /// WAKE_TIMING-only aggregation payload; deliberately excluded from the task fingerprint.
    sealed_trivial: bool,
    codegen_nanos: u64,
}

impl EmittedBody {
    // A direct job can hand its strings to the wrapper without another
    // allocation. Tracked jobs keep their original immutable memo.
    fn into_factory_parts(
        self: Arc<Self>,
    ) -> (
        Arc<String>,
        Arc<Vec<GeneratedModuleRequest>>,
        GeneratedModuleRuntimeNames,
    ) {
        match Arc::try_unwrap(self) {
            Ok(body) => (
                body.code,
                body.generated_module_requests,
                body.runtime_names,
            ),
            Err(body) => (
                body.code.clone(),
                body.generated_module_requests.clone(),
                body.runtime_names.clone(),
            ),
        }
    }

    // A streamed body has no map consumer besides the cache. Move the
    // mapping buffers on the worker so the plan never retains both forms.
    // A shared owner still needs its original facts for hashing and maps.
    fn prepare_streamed(body: &mut Arc<Self>, persist: bool) -> Option<Arc<CachedModuleMappings>> {
        let persist = persist && body.cacheable;
        let Some(out) = Arc::get_mut(body) else {
            return persist.then(|| body.persistent_mappings());
        };
        let Some(facts) = Arc::get_mut(&mut out.mapping_facts) else {
            return persist.then(|| out.persistent_mappings());
        };
        let ModuleMappings { mappings, names } = std::mem::take(facts);
        persist.then(|| {
            // After this handoff, the single-file wrapper redirects by typed
            // numeric ranges only. The cache is the last user of the spelling.
            // A shared request list may still be hashed by its other owner.
            let cached = match Arc::get_mut(&mut out.generated_module_requests) {
                Some(requests) => cached_mappings_from_module(
                    mappings.into_iter(),
                    names,
                    requests.iter_mut().map(|request| GeneratedModuleRequest {
                        specifier: std::mem::take(&mut request.specifier),
                        ..*request
                    }),
                    &out.runtime_names,
                ),
                None => cached_mappings_from_module(
                    mappings.into_iter(),
                    names,
                    out.generated_module_requests.iter().cloned(),
                    &out.runtime_names,
                ),
            };
            Arc::new(cached)
        })
    }

    fn persistent_mappings(&self) -> Arc<CachedModuleMappings> {
        Arc::new(cached_mappings_from_module(
            self.mapping_facts.mappings.iter().copied(),
            self.mapping_facts.names.clone(),
            self.generated_module_requests.iter().cloned(),
            &self.runtime_names,
        ))
    }
}

fn hash_module_mappings<H: Hasher>(map: &ModuleMappings, state: &mut H) {
    map.mappings.len().hash(state);
    for mapping in &map.mappings {
        mapping.gen_line.hash(state);
        mapping.gen_col.hash(state);
        mapping.src_index.hash(state);
        mapping.src_offset.hash(state);
        mapping.name_index.hash(state);
        mapping.is_unmapped.hash(state);
    }
    map.names.hash(state);
}

impl Hash for EmittedBody {
    fn hash<H: Hasher>(&self, state: &mut H) {
        self.code.hash(state);
        hash_module_mappings(&self.mapping_facts, state);
        self.generated_module_requests.hash(state);
        self.runtime_names.hash(state);
        self.css.hash(state);
        for diagnostic in &self.diagnostics {
            format!("{diagnostic:?}").hash(state);
        }
        self.cacheable.hash(state);
    }
}

struct SourceMapFacts(Arc<ModuleMappings>);

impl Hash for SourceMapFacts {
    fn hash<H: Hasher>(&self, state: &mut H) {
        hash_module_mappings(&self.0, state);
    }
}

#[cfg(test)]
mod emitted_body_hash_tests {
    use std::hash::{DefaultHasher, Hash, Hasher};
    use std::sync::Arc;

    use wake_compiler_core::{
        CompilerBackend, LifetimeMode, OptimizeLinkFacts, OptimizeOptions, ParseInput, SourceType,
        TransformEdits,
    };
    use wake_ecma_codegen::{
        GeneratedModuleRequest, GeneratedModuleRequestRole, GeneratedModuleRuntimeNames, Mapping,
        ModuleMappings, ModuleRequestKind,
    };

    use super::{
        EmitLinkerData, EmittedBody, ModuleStyleUpdate, OptimizeArtifact, emit_body,
        new_codegen_exec_counts,
    };

    fn fingerprint(body: &EmittedBody) -> u64 {
        let mut hasher = DefaultHasher::new();
        body.hash(&mut hasher);
        hasher.finish()
    }

    fn body(name_index: Option<u32>, name: &str) -> EmittedBody {
        EmittedBody {
            code: Arc::new("let a=1;".into()),
            mapping_facts: Arc::new(ModuleMappings {
                mappings: vec![Mapping {
                    gen_line: 0,
                    gen_col: 4,
                    src_index: 0,
                    src_offset: 4,
                    name_index,
                    is_unmapped: false,
                }],
                names: vec![name.into()],
            }),
            generated_module_requests: Arc::new(Vec::new()),
            runtime_names: GeneratedModuleRuntimeNames::canonical(),
            css: None,
            diagnostics: Vec::new(),
            cacheable: true,
            sealed_trivial: false,
            codegen_nanos: 0,
        }
    }

    #[test]
    fn terminal_body_handoff_moves_exclusive_names_and_keeps_shared_bodies_unchanged() {
        let emitted = Arc::new(body(Some(0), "source"));
        let spelling = emitted.runtime_names.require.as_ptr();
        let original = fingerprint(&emitted);
        let (code, requests, runtime) = emitted.clone().into_factory_parts();
        assert_eq!(runtime, emitted.runtime_names);
        assert_eq!(fingerprint(&emitted), original);
        assert!(Arc::ptr_eq(&code, &emitted.code));
        assert!(Arc::ptr_eq(&requests, &emitted.generated_module_requests));
        let (moved, facts, names) = emitted.into_factory_parts();
        assert_eq!(names, runtime);
        assert_eq!(names.require.as_ptr(), spelling);
        assert!(Arc::ptr_eq(&code, &moved));
        assert!(Arc::ptr_eq(&requests, &facts));
    }

    #[test]
    fn terminal_mapping_transfer_preserves_shared_facts_and_moves_exclusive_names() {
        let mut emitted = Arc::new(body(Some(0), "original"));
        let expected = emitted.persistent_mappings();
        let shared = emitted.clone();
        let original = fingerprint(&shared);
        let retained = EmittedBody::prepare_streamed(&mut emitted, true).unwrap();
        assert_eq!(retained, expected);
        assert_eq!(fingerprint(&shared), original);
        drop(shared);
        let spelling = emitted.mapping_facts.names[0].as_ptr();
        let moved = EmittedBody::prepare_streamed(&mut emitted, true).unwrap();
        assert_eq!(moved, expected);
        assert_eq!(moved.names[0].as_ptr(), spelling);
        assert!(emitted.mapping_facts.mappings.is_empty());
        assert!(emitted.mapping_facts.names.is_empty());

        let mut uncached = Arc::new(body(Some(0), "original"));
        assert!(EmittedBody::prepare_streamed(&mut uncached, false).is_none());
        assert!(uncached.mapping_facts.mappings.is_empty());
    }

    #[test]
    fn streamed_request_spelling_moves_only_from_an_exclusive_body_and_request_list() {
        let mut source = body(None, "original");
        source.code = Arc::new("r(7)".into());
        source.generated_module_requests = Arc::new(vec![GeneratedModuleRequest {
            start: 2,
            end: 3,
            target_module_id: 7,
            kind: ModuleRequestKind::StaticImport,
            role: GeneratedModuleRequestRole::Value,
            specifier: "./dep.js".into(),
        }]);
        let expected = source.persistent_mappings();
        let mut emitted = Arc::new(source);
        let spelling = emitted.generated_module_requests[0].specifier.as_ptr();
        let mut other = emitted.clone();
        let copied = EmittedBody::prepare_streamed(&mut other, true).unwrap();
        assert_eq!(copied, expected);
        assert_eq!(other.generated_module_requests[0].specifier, "./dep.js");
        drop(other);
        let moved = EmittedBody::prepare_streamed(&mut emitted, true).unwrap();
        assert_eq!(moved, expected);
        assert_eq!(
            moved.generated_module_requests[0].specifier.as_ptr(),
            spelling
        );
        assert_eq!(
            super::redirect_generated_request_targets(
                &emitted.code,
                &emitted.generated_module_requests,
                &super::FxHashSet::from_iter([7]),
                21,
            ),
            "r(21)"
        );

        let mut shared = body(None, "original");
        shared.generated_module_requests = Arc::new(vec![GeneratedModuleRequest {
            specifier: "./dep.js".into(),
            ..emitted.generated_module_requests[0].clone()
        }]);
        let requests = Arc::clone(&shared.generated_module_requests);
        let copy = EmittedBody::prepare_streamed(&mut Arc::new(shared), true).unwrap();
        assert_eq!(
            copy.generated_module_requests,
            expected.generated_module_requests
        );
        assert_eq!(requests[0].specifier, "./dep.js");
    }

    #[test]
    fn mapping_names_and_name_index_participate_in_the_body_fingerprint() {
        let baseline = fingerprint(&body(Some(0), "descriptiveName"));
        assert_ne!(baseline, fingerprint(&body(None, "descriptiveName")));
        assert_ne!(baseline, fingerprint(&body(Some(0), "differentName")));
    }

    #[test]
    fn unmapped_segments_participate_in_the_body_fingerprint() {
        let baseline = body(None, "descriptiveName");
        let mut changed = body(None, "descriptiveName");
        Arc::make_mut(&mut changed.mapping_facts).mappings[0].is_unmapped = true;
        assert_ne!(fingerprint(&baseline), fingerprint(&changed));
    }

    #[test]
    fn generated_module_request_ranges_participate_in_the_body_fingerprint() {
        let baseline = body(None, "descriptiveName");
        let mut changed = body(None, "descriptiveName");
        Arc::make_mut(&mut changed.generated_module_requests).push(GeneratedModuleRequest {
            start: 0,
            end: 3,
            target_module_id: 7,
            kind: ModuleRequestKind::StaticImport,
            role: GeneratedModuleRequestRole::Value,
            specifier: "./dep.js".into(),
        });
        assert_ne!(fingerprint(&baseline), fingerprint(&changed));
    }

    #[test]
    fn runtime_factory_names_participate_in_the_body_fingerprint() {
        let baseline = body(None, "descriptiveName");
        let mut changed = body(None, "descriptiveName");
        changed.runtime_names.exports = "exports$1".into();
        assert_ne!(fingerprint(&baseline), fingerprint(&changed));
    }

    #[test]
    fn runtime_capabilities_participate_in_the_body_fingerprint() {
        let baseline = body(None, "descriptiveName");
        let mut changed = body(None, "descriptiveName");
        changed.runtime_names.capabilities.meta_url = true;
        assert_ne!(fingerprint(&baseline), fingerprint(&changed));
    }

    fn optimized_artifact(backend: &CompilerBackend, source: &str) -> OptimizeArtifact {
        let parsed = backend
            .parse_module(ParseInput::new(source, SourceType::Module))
            .expect("fixture must parse");
        assert!(!parsed.has_errors(), "{:?}", parsed.diagnostics());
        let optimized = backend
            .optimize_module(
                &parsed,
                &OptimizeOptions::bundled_commonjs(),
                &OptimizeLinkFacts::default(),
                &TransformEdits::default(),
                LifetimeMode::Retained,
            )
            .expect("fixture must optimize");
        OptimizeArtifact {
            optimized: Some(optimized),
            retained_requests: Arc::new(Vec::new()),
            style_update: ModuleStyleUpdate::Absent,
            inject_style: false,
            style_seed: None,
            diagnostics: Vec::new(),
        }
    }

    #[test]
    fn invalid_retained_finalization_is_a_noncacheable_diagnostic() {
        let backend = CompilerBackend::new();
        let artifact = optimized_artifact(&backend, "import('remote');");
        let data = EmitLinkerData {
            runtime_imports: vec!["remote".into()],
            runtime_import_expose: Some(String::new()),
            ..EmitLinkerData::default()
        };

        let emitted = emit_body(
            &mut Arc::new(artifact),
            &data,
            &backend,
            &new_codegen_exec_counts(),
            0,
            super::CompilerMapMode::SourceMap,
        );

        assert!(!emitted.cacheable);
        assert!(emitted.code.is_empty());
        assert_eq!(emitted.diagnostics.len(), 1);
        assert!(
            emitted.diagnostics[0]
                .message
                .contains("runtime dynamic request")
        );
    }

    #[test]
    fn invalid_unretained_finalization_facts_are_ignored() {
        let backend = CompilerBackend::new();
        let artifact = optimized_artifact(&backend, "export const answer = 42;");
        let data = EmitLinkerData {
            runtime_imports: vec!["dead-remote".into()],
            runtime_import_expose: Some(String::new()),
            ..EmitLinkerData::default()
        };

        let emitted = emit_body(
            &mut Arc::new(artifact),
            &data,
            &backend,
            &new_codegen_exec_counts(),
            0,
            super::CompilerMapMode::SourceMap,
        );

        assert!(emitted.cacheable);
        assert!(emitted.diagnostics.is_empty());
        assert!(!emitted.code.is_empty());
    }
}

fn optimize_request(
    parse_vc: Vc<ParsedModule>,
    linker_vc: Vc<OptimizeLinkerData>,
    css_input_vc: Vc<CssCodegenInput>,
    options_input_vc: Vc<OptimizeOptionsInput>,
    compiler: CompilerBackend,
) -> (Vc<OptimizeArtifact>, Arc<OptimizeArtifact>) {
    let id = TaskId::of(
        "wake_bundler",
        "optimize",
        &[
            parse_vc.arg_ref(),
            linker_vc.arg_ref(),
            css_input_vc.arg_ref(),
            options_input_vc.arg_ref(),
        ],
    );
    let vc = query(id, move || {
        let parsed = parse_vc.read();
        let css_input = css_input_vc.read();
        let options = options_input_vc.read();
        let data = linker_vc.read();
        optimize_module(&parsed, &data, &css_input, &options, &compiler)
    });
    let value = vc.read();
    (vc, value)
}

fn optimize_module(
    parsed: &ParsedModule,
    data: &OptimizeLinkerData,
    css_input: &CssCodegenInput,
    options: &OptimizeOptionsInput,
    compiler: &CompilerBackend,
) -> OptimizeArtifact {
    let _progress = wake_common::progress::task("optimize", || options.module_name.clone());
    let prepared_defines = match &options.prepared_defines {
        Ok(prepared) => prepared,
        Err(message) => {
            return OptimizeArtifact {
                optimized: None,
                retained_requests: Arc::new(Vec::new()),
                style_update: ModuleStyleUpdate::Absent,
                inject_style: css_input.inject_style,
                style_seed: css_input.seed.clone(),
                diagnostics: vec![Diagnostic::error(format!(
                    "invalid define configuration: {message}"
                ))],
            };
        }
    };
    let interner = compiler.interner();
    let cij = parsed.ast.with_ast(|program| {
        let imported: wake_css_in_js::value::Scope = css_input.scope.iter().cloned().collect();
        css_input.seed.as_deref().map(|seed| {
            let _progress = wake_common::progress::step("css-in-js-transform", String::new);
            let observed = data
                .export_keep
                .as_ref()
                .filter(|_| !css_input.cyclic_tokens)
                .map(|keep| keep.observed_export_names.as_slice());
            wake_css_in_js::transform_for_bundle(
                program,
                interner,
                seed,
                &imported,
                observed,
                css_input.token_paths.as_deref(),
            )
        })
    });

    let mut optimize_options = CompilerOptimizeOptions::bundled_commonjs();
    optimize_options.minify = options.minify;
    optimize_options.defines = options.define.clone();
    optimize_options.drop_console = options.drop_console;
    optimize_options.drop_debugger = options.drop_debugger;
    optimize_options.module_name = Some(options.module_name.clone());
    optimize_options.reserved_names =
        vec!["module".into(), "exports".into(), "__wake_require__".into()];

    let mut link_facts = OptimizeLinkFacts::default();
    link_facts.set_aot_imports(&data.aot_imports);
    for request in &data.internal_esm_deps {
        link_facts.add_internal_esm_request(
            request.specifier.clone(),
            core_module_request_kind(request.kind),
        );
    }
    for star in &data.export_stars {
        match star.resolution() {
            wake_ecma_minify::LinkerExportStarResolution::Exact(names) => {
                link_facts
                    .add_exact_export_star(star.specifier().to_owned(), names.iter().cloned());
            }
            wake_ecma_minify::LinkerExportStarResolution::Runtime { excluded } => {
                link_facts
                    .add_runtime_export_star(star.specifier().to_owned(), excluded.iter().cloned());
            }
        }
    }
    if let Some(keep) = &data.export_keep {
        link_facts.set_export_liveness(
            data.module_id,
            keep.retained_export_names.iter().cloned(),
            keep.observed_export_names.iter().cloned(),
        );
    }

    let mut edits = TransformEdits::default();
    if let Some(result) = &cij {
        for (&span, replacement) in &result.replacements {
            edits.replace_expression(span, replacement.clone());
        }
        for &span in &result.removable_import_spans {
            edits.remove_statement(span);
        }
        for &span in &result.removable_import_binding_spans {
            edits.remove_binding(span);
        }
    }

    let lifetime = if options.one_shot {
        LifetimeMode::OneShot
    } else {
        LifetimeMode::Retained
    };
    let optimized = match compiler.optimize_module_with_prepared_defines(
        &parsed.compiler,
        &optimize_options,
        prepared_defines,
        &link_facts,
        &edits,
        lifetime,
    ) {
        Ok(optimized) => optimized,
        Err(error) => {
            let mut diagnostics = cij
                .as_ref()
                .map(|result| result.diagnostics.clone())
                .unwrap_or_default();
            let message = if error.stage() == CoreCompilerStage::Configuration {
                format!("invalid define configuration: {}", error.message())
            } else {
                error.message().to_owned()
            };
            diagnostics.push(Diagnostic::error(message));
            return OptimizeArtifact {
                optimized: None,
                retained_requests: Arc::new(Vec::new()),
                style_update: ModuleStyleUpdate::Absent,
                inject_style: css_input.inject_style,
                style_seed: css_input.seed.clone(),
                diagnostics,
            };
        }
    };

    let retained_requests = optimized
        .retained_requests()
        .iter()
        .filter_map(|request| {
            let key = ModuleRequestKey::new(
                request.specifier.clone(),
                bundler_module_request_kind(request.kind),
            );
            data.deps
                .iter()
                .find(|dependency| dependency.request == key)
                .cloned()
        })
        .collect::<Vec<_>>();

    let style_update = match cij.as_ref() {
        Some(result)
            if result.owns_style_slot
                && !result
                    .diagnostics
                    .iter()
                    .any(|diagnostic| diagnostic.is_error()) =>
        {
            if result.css.is_empty() {
                ModuleStyleUpdate::Remove
            } else {
                ModuleStyleUpdate::Upsert(Arc::new(result.css.clone()))
            }
        }
        None | Some(_) => ModuleStyleUpdate::Absent,
    };
    OptimizeArtifact {
        optimized: Some(optimized),
        retained_requests: Arc::new(retained_requests),
        style_update,
        inject_style: css_input.inject_style,
        style_seed: css_input.seed.clone(),
        diagnostics: cij.map(|result| result.diagnostics).unwrap_or_default(),
    }
}

const fn core_module_request_kind(kind: ModuleRequestKind) -> CoreModuleRequestKind {
    match kind {
        ModuleRequestKind::StaticImport => CoreModuleRequestKind::StaticImport,
        ModuleRequestKind::DynamicImport => CoreModuleRequestKind::DynamicImport,
        ModuleRequestKind::Require => CoreModuleRequestKind::Require,
    }
}

const fn bundler_module_request_kind(kind: CoreModuleRequestKind) -> ModuleRequestKind {
    match kind {
        CoreModuleRequestKind::StaticImport => ModuleRequestKind::StaticImport,
        CoreModuleRequestKind::DynamicImport => ModuleRequestKind::DynamicImport,
        CoreModuleRequestKind::Require => ModuleRequestKind::Require,
    }
}

fn emit_body_request(
    optimized_vc: Vc<OptimizeArtifact>,
    linker_vc: Vc<EmitLinkerData>,
    compiler: CompilerBackend,
    codegen_exec_counts: CodegenExecCounts,
    codegen_counter_shard: usize,
) -> (Vc<EmittedBody>, Arc<EmittedBody>) {
    let id = TaskId::of(
        "wake_bundler",
        "emit_body",
        &[optimized_vc.arg_ref(), linker_vc.arg_ref()],
    );
    let vc = query(id, move || {
        let mut artifact = optimized_vc.read();
        let data = linker_vc.read();
        emit_body(
            &mut artifact,
            &data,
            &compiler,
            &codegen_exec_counts,
            codegen_counter_shard,
            CompilerMapMode::SourceMap,
        )
    });
    let value = vc.read();
    (vc, value)
}

fn emit_body(
    artifact: &mut Arc<OptimizeArtifact>,
    data: &EmitLinkerData,
    compiler: &CompilerBackend,
    codegen_exec_counts: &[CachePadded<AtomicU64>],
    codegen_counter_shard: usize,
    map_mode: CompilerMapMode,
) -> EmittedBody {
    codegen_exec_counts[codegen_counter_shard].fetch_add(1, Ordering::Relaxed);
    // Terminal jobs own their artifact. Tracked queries keep a shared copy for
    // later emissions and must never lose their optimized module.
    let optimized = match Arc::get_mut(artifact) {
        Some(owned) => owned.optimized.take(),
        None => artifact.optimized.clone(),
    };
    let Some(optimized) = optimized else {
        return EmittedBody {
            code: Arc::new(String::new()),
            mapping_facts: Arc::new(ModuleMappings::default()),
            generated_module_requests: Arc::new(Vec::new()),
            runtime_names: GeneratedModuleRuntimeNames::canonical(),
            css: None,
            diagnostics: Vec::new(),
            cacheable: false,
            sealed_trivial: false,
            codegen_nanos: 0,
        };
    };
    let sealed_trivial = optimized.can_emit_sealed_without_finalization(data.no_esmodule);
    let finalize_facts = compiler_finalize_facts(data, optimized.retained_requests());
    let codegen_started = crate::timer::BuildTimer::now();
    // Tracked and persistent bodies always retain facts for later source-map requests.
    let emission = match compiler.emit_module_once(optimized, &finalize_facts, map_mode) {
        Ok(emission) => emission,
        Err(error) => {
            let codegen_nanos = codegen_started
                .elapsed()
                .as_nanos()
                .min(u128::from(u64::MAX)) as u64;
            return EmittedBody {
                code: Arc::new(String::new()),
                mapping_facts: Arc::new(ModuleMappings::default()),
                generated_module_requests: Arc::new(Vec::new()),
                runtime_names: GeneratedModuleRuntimeNames::canonical(),
                css: None,
                diagnostics: vec![Diagnostic::error(format!(
                    "compiler finalization failed: {}",
                    error.message()
                ))],
                cacheable: false,
                sealed_trivial: false,
                codegen_nanos,
            };
        }
    };
    let codegen_nanos = codegen_started
        .elapsed()
        .as_nanos()
        .min(u128::from(u64::MAX)) as u64;
    let (mut code, mappings, generated_module_requests, runtime_names) = emission.into_parts();
    let mappings = match map_mode {
        CompilerMapMode::SourceMap => compiler_mappings_to_codegen(
            mappings.expect("bundled source-map emission must retain mapping facts"),
        ),
        CompilerMapMode::None => ModuleMappings::default(),
    };
    let generated_module_requests = generated_module_requests
        .into_iter()
        .map(compiler_generated_request_to_codegen)
        .collect();
    let runtime_names = compiler_runtime_names_to_codegen(
        runtime_names.expect("bundled CommonJS emission must expose runtime names"),
    );
    if artifact.inject_style {
        match &artifact.style_update {
            ModuleStyleUpdate::Absent => {}
            ModuleStyleUpdate::Remove => append_style_injection(
                &mut code,
                None,
                artifact.style_seed.as_deref().unwrap_or("module"),
                &runtime_names.require,
            ),
            ModuleStyleUpdate::Upsert(css) => append_style_injection(
                &mut code,
                Some(css),
                artifact.style_seed.as_deref().unwrap_or("module"),
                &runtime_names.require,
            ),
        }
    }
    let css = (!artifact.inject_style)
        .then(|| match &artifact.style_update {
            ModuleStyleUpdate::Upsert(css) => Some(css.clone()),
            ModuleStyleUpdate::Absent | ModuleStyleUpdate::Remove => None,
        })
        .flatten();
    EmittedBody {
        code: Arc::new(code),
        mapping_facts: Arc::new(mappings),
        generated_module_requests: Arc::new(generated_module_requests),
        runtime_names,
        css,
        diagnostics: Vec::new(),
        cacheable: true,
        sealed_trivial,
        codegen_nanos,
    }
}

fn compiler_finalize_facts(
    data: &EmitLinkerData,
    retained_requests: &[wake_compiler_core::ModuleRequest],
) -> ModuleFinalizeFacts {
    let retained = |specifier: &str, kind: ModuleRequestKind| {
        retained_requests.iter().any(|request| {
            request.specifier == specifier && request.kind == core_module_request_kind(kind)
        })
    };
    let mut facts = ModuleFinalizeFacts::default();
    for (span, source, url) in &data.resource_urls {
        facts.rewrite_resource_url(*span, source.clone(), url.clone());
    }
    for dependency in data
        .deps
        .iter()
        .filter(|dependency| retained(&dependency.request.specifier, dependency.request.kind))
    {
        let dynamic_chunk = (dependency.request.kind == ModuleRequestKind::DynamicImport)
            .then(|| {
                data.dyn_chunks.iter().find_map(|chunk| {
                    (chunk.request == dependency.request).then_some(chunk.module_id)
                })
            })
            .flatten();
        facts.resolve_internal(
            dependency.request.specifier.clone(),
            core_module_request_kind(dependency.request.kind),
            dependency.module_id,
            data.async_deps.contains(&dependency.module_id),
            dynamic_chunk,
        );
    }
    for (request, share_key, scope) in data
        .shared_imports
        .iter()
        .filter(|(request, _, _)| retained(&request.specifier, request.kind))
    {
        facts.resolve_runtime_shared(
            request.specifier.clone(),
            core_module_request_kind(request.kind),
            share_key.clone(),
            scope.clone(),
        );
    }
    // Preserve the old finalizer's defensive overlap precedence: runtime dynamic wins over shared,
    // which wins over internal. The resolver normally makes these sets disjoint.
    for specifier in data
        .runtime_imports
        .iter()
        .filter(|specifier| retained(specifier, ModuleRequestKind::DynamicImport))
    {
        facts.resolve_runtime_dynamic(
            specifier.clone(),
            specifier.clone(),
            data.runtime_import_expose.clone(),
        );
    }
    facts.set_no_esmodule(data.no_esmodule);
    facts
}

fn compiler_mappings_to_codegen(mappings: CompilerMappings) -> ModuleMappings {
    let _progress = wake_common::progress::step("sourcemap-extract", String::new);
    ModuleMappings {
        mappings: mappings
            .mappings
            .into_iter()
            .map(|mapping| Mapping {
                gen_line: mapping.generated_line,
                gen_col: mapping.generated_column,
                src_index: mapping.source_index,
                src_offset: mapping.source_offset,
                name_index: mapping.name_index,
                is_unmapped: mapping.is_unmapped,
            })
            .collect(),
        names: mappings.names,
    }
}

fn compiler_generated_request_to_codegen(
    request: CoreGeneratedModuleRequest,
) -> GeneratedModuleRequest {
    GeneratedModuleRequest {
        start: request.start,
        end: request.end,
        target_module_id: request.target_module_id,
        role: match request.role {
            CoreGeneratedModuleRequestRole::Value => GeneratedModuleRequestRole::Value,
            CoreGeneratedModuleRequestRole::DiscardedStatic => {
                GeneratedModuleRequestRole::DiscardedStatic
            }
        },
        specifier: request.request.specifier,
        kind: bundler_module_request_kind(request.request.kind),
    }
}

fn compiler_runtime_names_to_codegen(names: CompilerRuntimeNames) -> GeneratedModuleRuntimeNames {
    GeneratedModuleRuntimeNames {
        module: names.module,
        exports: names.exports,
        require: names.require,
        capabilities: GeneratedModuleRuntimeCapabilities {
            meta_url: names.capabilities.meta_url,
            external_require: names.capabilities.external_require,
            promise_resolve: names.capabilities.promise_resolve,
            object_assign: names.capabilities.object_assign,
            object_keys: names.capabilities.object_keys,
            object_define_property: names.capabilities.object_define_property,
            live_export_getter: names.capabilities.live_export_getter,
            runtime_import: names.capabilities.runtime_import,
            shared: names.capabilities.shared,
        },
    }
}

fn source_map_facts_request(body_vc: Vc<EmittedBody>) -> Arc<ModuleMappings> {
    let id = TaskId::of("wake_bundler", "source_map_facts", &[body_vc.arg_ref()]);
    let vc = query(id, move || {
        SourceMapFacts(body_vc.read().mapping_facts.clone())
    });
    vc.read().0.clone()
}

/// 给模块体追加带稳定 module id 的 `<style>` upsert/remove（dev 路径）。每个 bundle runtime
/// 以其 `__wake_require__` 函数对象作为 WeakMap owner：生成代码保持确定，独立 bundle 即使包含
/// 相同模块路径也不会互相覆盖，动态 chunk 则自然复用入口 runtime 的 owner。
///
/// `typeof document` 守卫使 SSR / node 下静默跳过。
fn append_style_injection(
    js: &mut String,
    css: Option<&str>,
    module_id: &str,
    runtime_require: &str,
) {
    let style_id = format!("crab-css-{:016x}", stable_text_hash(module_id));
    js.push_str("\nif (typeof document !== \"undefined\") {\n");
    js.push_str("  var __wake_cij_owners__ = document.__wake_css_styles__ || (document.__wake_css_styles__ = new WeakMap());\n");
    js.push_str("  var __wake_cij_registry__ = __wake_cij_owners__.get(");
    js.push_str(runtime_require);
    js.push_str(");\n");
    js.push_str(
        "  if (!__wake_cij_registry__) { __wake_cij_registry__ = {}; __wake_cij_owners__.set(",
    );
    js.push_str(runtime_require);
    js.push_str(", __wake_cij_registry__); }\n");
    js.push_str("  var __wake_cij_id__ = ");
    crate::loader::push_js_string(js, &style_id);
    js.push_str(";\n  var __wake_cij__ = __wake_cij_registry__[__wake_cij_id__];\n");
    if let Some(css) = css {
        debug_assert!(
            !css.is_empty(),
            "empty CSS is represented by a remove tombstone"
        );
        js.push_str("  if (!__wake_cij__) { __wake_cij__ = document.createElement(\"style\"); __wake_cij_registry__[__wake_cij_id__] = __wake_cij__; document.head.appendChild(__wake_cij__); }\n");
        js.push_str("  __wake_cij__.textContent = ");
        crate::loader::push_js_string(js, css);
        js.push_str(";\n");
    } else {
        js.push_str("  if (__wake_cij__) { if (__wake_cij__.remove) __wake_cij__.remove(); delete __wake_cij_registry__[__wake_cij_id__]; }\n");
    }
    js.push_str("}\n");
}

#[cfg(test)]
mod style_injection_tests {
    use std::process::Command;

    use super::append_style_injection;

    #[test]
    fn removal_tombstone_deletes_the_existing_runtime_slot() {
        if Command::new("node").arg("--version").output().is_err() {
            eprintln!("node unavailable; skipping Crab CSS style tombstone runtime test");
            return;
        }

        let mut script = String::from(
            r#"const styles = [];
const document = {
  head: { appendChild(style) { styles.push(style); } },
  createElement() {
    return { textContent: '', removed: false, remove() { this.removed = true; } };
  },
};
function __wake_require__() {}
"#,
        );
        append_style_injection(
            &mut script,
            Some("body { color: rebeccapurple; }"),
            "src/index.tsx",
            "__wake_require__",
        );
        script.push_str(
            "if (styles.length !== 1 || !styles[0].textContent.includes('rebeccapurple')) process.exit(2);\n",
        );
        append_style_injection(&mut script, None, "src/index.tsx", "__wake_require__");
        script.push_str(
            "if (!styles[0].removed || Object.keys(__wake_cij_registry__).length !== 0) process.exit(3);\n",
        );

        let executed = Command::new("node").arg("-e").arg(script).output().unwrap();
        assert!(
            executed.status.success(),
            "style tombstone runtime failed: {}",
            String::from_utf8_lossy(&executed.stderr)
        );
    }
}

fn stable_text_hash(text: &str) -> u64 {
    let mut hash = 0xcbf2_9ce4_8422_2325u64;
    for byte in text.as_bytes() {
        hash ^= *byte as u64;
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    hash
}

/// Parse borrowed input and let the parser's owner keep the exact source alive.
fn parse_module(
    source: &str,
    compiler: &CompilerBackend,
    source_type: SourceType,
    jsx: JsxRuntimeOptions,
    target: TargetEnv,
    file_name: Option<Arc<str>>,
) -> ParsedModule {
    let compiler_module = match compiler.parse_bundled_module(
        CompilerParseInput::new(source, source_type)
            .with_target(target)
            .with_jsx(
                jsx.import_source.as_ref(),
                jsx.dev,
                file_name.as_deref().unwrap_or(""),
            ),
    ) {
        Ok(module) => module,
        Err(error) => {
            // Turbo's parse task has an infallible cell shape. Retain a valid empty compiler
            // owner only as a carrier for this terminal diagnostic; scan stops before optimize.
            let placeholder = compiler
                .parse_module(CompilerParseInput::new("", source_type))
                .expect("an empty module always fits parser span limits");
            return ParsedModule {
                ast: placeholder.ast_owner(),
                source: Arc::from(source),
                deps: Vec::new(),
                diagnostics: vec![Diagnostic::error(format!(
                    "compiler parse failed: {}",
                    error.message()
                ))],
                has_top_level_await: false,
                compiler: placeholder,
            };
        }
    };
    let mut deps: Vec<_> = compiler_module
        .dependencies()
        .iter()
        .map(|dependency| ParsedDep {
            specifier: dependency.specifier().to_owned(),
            kind: match dependency.kind() {
                CoreParsedDependencyKind::Import => DependencyKind::Import,
                CoreParsedDependencyKind::ExportFrom => DependencyKind::ExportFrom,
                CoreParsedDependencyKind::DynamicImport => DependencyKind::DynamicImport,
                CoreParsedDependencyKind::Require => DependencyKind::Require,
            },
            span: dependency.span(),
        })
        .collect();
    if deps
        .iter()
        .any(|dependency| dependency.kind == DependencyKind::Require)
    {
        compiler_module.ast_owner().with_ast(|program| {
            exclude_locally_bound_require(program, compiler.interner(), &mut deps);
        });
    }
    let diagnostics = compiler_module
        .diagnostics()
        .iter()
        .map(compiler_diagnostic_to_wake)
        .collect();
    let ast = compiler_module.ast_owner();
    ParsedModule {
        source: ast
            .source_owner()
            .expect("compiler parsed the original source"),
        ast,
        deps,
        diagnostics,
        has_top_level_await: compiler_module.has_top_level_await(),
        compiler: compiler_module,
    }
}

/// Parser candidates remain unchanged in compiler core. File-graph construction can discard a
/// require call only when its callee is proven locally bound; unresolved or ambiguous identities
/// retain the ordinary resolver/diagnostic path. All reads borrow the original parser owner.
fn exclude_locally_bound_require(
    program: &Program<'_>,
    interner: &Interner,
    deps: &mut Vec<ParsedDep>,
) {
    use wake_ecma_ast::{Expression, Visit, walk_expression};
    let require = interner.intern("require");
    let semantic = wake_ecma_semantic::analyze(program, interner);
    let mut bindings: FxHashMap<Span, bool> = FxHashMap::default();
    for reference in &semantic.references {
        if reference.name == require && !reference.span.is_dummy() {
            let bound = reference.resolved.is_some();
            bindings
                .entry(reference.span)
                .and_modify(|all_bound| *all_bound &= bound)
                .or_insert(bound);
        }
    }
    struct Calls<'a> {
        require: wake_common::Atom,
        bindings: &'a FxHashMap<Span, bool>,
        local: FxHashMap<Span, bool>,
    }
    impl<'ast> Visit<'ast> for Calls<'_> {
        fn visit_expression(&mut self, node: &Expression<'ast>) {
            if let Expression::Call(call) = node
                && let Expression::Identifier(callee) = call.callee
                && callee.name == self.require
                && !call.span.is_dummy()
            {
                let bound = self.bindings.get(&callee.span).copied().unwrap_or(false);
                self.local
                    .entry(call.span)
                    .and_modify(|all_bound| *all_bound &= bound)
                    .or_insert(bound);
            }
            walk_expression(self, node);
        }
    }
    let mut calls = Calls {
        require,
        bindings: &bindings,
        local: FxHashMap::default(),
    };
    calls.visit_program(program);
    deps.retain(|dependency| {
        dependency.kind != DependencyKind::Require
            || calls.local.get(&dependency.span) != Some(&true)
    });
}

fn compiler_diagnostic_to_wake(diagnostic: &CompilerDiagnostic) -> Diagnostic {
    Diagnostic {
        severity: match diagnostic.severity() {
            wake_compiler_core::DiagnosticSeverity::Error => Severity::Error,
            wake_compiler_core::DiagnosticSeverity::Warning => Severity::Warning,
            wake_compiler_core::DiagnosticSeverity::Note => Severity::Note,
            wake_compiler_core::DiagnosticSeverity::Help => Severity::Help,
        },
        code: diagnostic
            .code()
            .map(|code| std::borrow::Cow::Owned(code.to_owned())),
        message: diagnostic.message().to_owned(),
        path: diagnostic.path().map(str::to_owned),
        labels: diagnostic
            .labels()
            .iter()
            .map(|label| Label {
                span: label.span(),
                message: label.message().map(str::to_owned),
                primary: label.is_primary(),
            })
            .collect(),
        notes: diagnostic.notes().to_vec(),
    }
}

/// 死模块消除：从 `entry_id` 出发，沿优化器报告的保留依赖边做单调 BFS。
///
/// 边是在源 AST/IR 上按 span 判活后产生的结构化数据；发射后代码的字符串、注释或字面量
/// 不参与模块可达性判定。
fn live_modules(edges: &FxHashMap<u32, ModuleEdges>, entry_id: u32) -> FxHashSet<u32> {
    let mut live: FxHashSet<u32> = FxHashSet::default();
    let mut stack = vec![entry_id];
    while let Some(id) = stack.pop() {
        if !live.insert(id) {
            continue;
        }
        if let Some(module_edges) = edges.get(&id) {
            for request in &module_edges.requests {
                if !live.contains(&request.module_id) {
                    stack.push(request.module_id);
                }
            }
        }
    }
    live
}

#[cfg(test)]
mod retained_dependency_liveness_tests {
    use wake_common::{FxHashMap, FxHashSet};
    use wake_ecma_codegen::ModuleRequestKind;

    use super::{ModuleEdges, ModuleRequestKey, ResolvedModuleRequest, live_modules};

    fn edge(targets: &[u32]) -> ModuleEdges {
        ModuleEdges {
            requests: targets
                .iter()
                .map(|target| ResolvedModuleRequest {
                    request: ModuleRequestKey::new(
                        format!("./{target}.js"),
                        ModuleRequestKind::StaticImport,
                    ),
                    module_id: *target,
                })
                .collect(),
            static_targets: targets.to_vec(),
            dyn_targets: Vec::new(),
            stem: String::new(),
        }
    }

    #[test]
    fn concat_cycle_search_only_visits_dependencies_of_merge_members() {
        let ids: Vec<_> = (0..2048).collect();
        let mut edges = ids
            .iter()
            .map(|&id| (id, edge(&[1])))
            .collect::<FxHashMap<_, _>>();
        edges.insert(1, edge(&[2, 2, 3000]));
        edges.insert(2, edge(&[3]));
        edges.insert(3, edge(&[3]));
        let standalone = ids
            .iter()
            .copied()
            .filter(|&id| id != 1 && id != 3)
            .collect();
        super::CONCAT_VISITS.set(0);
        let result = super::concat_cycle_source_ids(&ids, &edges, 0, &standalone);
        assert_eq!(result, FxHashSet::from_iter([1]));
        assert_eq!(super::CONCAT_VISITS.get(), 3);
    }

    #[test]
    fn concat_cycle_sources_match_paths_through_an_independent_factory() {
        // Every directed graph on four vertices, including back edges.
        for mask in 0..4096 {
            let mut reach = [0_u32; 4];
            let mut edges = FxHashMap::default();
            let mut bit = 1;
            for id in 0..4 {
                let mut targets = Vec::new();
                for other in 0..4 {
                    if id == other {
                        continue;
                    }
                    if mask & bit != 0 {
                        targets.push(other);
                        reach[id as usize] |= 1 << other;
                    }
                    bit <<= 1;
                }
                edges.insert(id, edge(&targets));
            }
            for k in 0..4 {
                for i in 0..4 {
                    if reach[i] & (1 << k) != 0 {
                        reach[i] |= reach[k];
                    }
                }
            }
            for merged in (0_u32..16).step_by(2) {
                let standalone = (1..4).filter(|&i| merged & (1 << i) == 0).collect();
                let expected = (1..4)
                    .filter(|&id| {
                        merged & (1 << id) != 0
                            && (0..4).any(|via| {
                                reach[id as usize] & !merged & (1 << via) != 0
                                    && reach[via] & merged != 0
                            })
                    })
                    .collect::<FxHashSet<_>>();
                let actual = super::concat_cycle_source_ids(&[3, 1, 2, 0], &edges, 0, &standalone);
                assert_eq!(actual, expected, "edges={mask} merged={merged}");
            }
        }
    }

    #[test]
    fn compact_layout_walks_deep_static_chains_without_recursion() {
        const COUNT: u32 = 32_768;
        let modules = (0..COUNT).map(|id| (id, "")).collect::<Vec<_>>();
        // Deliberately include duplicate edges and a target outside this layout.
        let mut edges = (0..COUNT)
            .map(|id| (id, edge(&[id + 1, id + 1])))
            .collect::<FxHashMap<_, _>>();
        let (order, cyclic) = super::topo_sort_modules(&modules, &edges);
        assert!(!cyclic);
        assert!(order.iter().map(|&(id, _)| id).eq((0..COUNT).rev()));
        let ids = order.iter().map(|&(id, _)| id).collect::<Vec<_>>();
        assert!(super::cyclic_module_ids(&ids, &edges).is_empty());
        edges.insert(COUNT - 1, edge(&[0]));
        assert!(super::topo_sort_modules(&modules, &edges).1);
        assert_eq!(super::cyclic_module_ids(&ids, &edges).len(), modules.len());
    }

    #[test]
    fn follows_only_structured_optimizer_edges() {
        let edges = FxHashMap::from_iter([
            (0, edge(&[1, 2])),
            (1, edge(&[3])),
            (2, edge(&[])),
            (3, edge(&[2])),
            // A generated body could contain text resembling a require for this module, but no
            // structured edge reaches it, so it must remain dead.
            (99, edge(&[0])),
        ]);

        assert_eq!(live_modules(&edges, 0), FxHashSet::from_iter([0, 1, 2, 3]));
    }

    #[test]
    fn wide_adjacency_deduplicates_without_copying_payloads() {
        #[derive(Debug, Eq, Hash, PartialEq)]
        struct Request(String);
        let mut requests = (0..128)
            .map(|i| Request(format!("dep-{}", i % 17)))
            .collect::<Vec<_>>();
        let first = requests
            .iter()
            .take(17)
            .map(|r| r.0.as_ptr())
            .collect::<Vec<_>>();
        super::dedup_in_order(&mut requests);
        assert!(requests.iter().map(|r| r.0.as_ptr()).eq(first));
    }

    #[test]
    fn retained_requests_keep_kind_and_spelling_even_for_one_target() {
        let mut requests = edge(&[3, 1, 3, 3, 3, 1]).requests;
        requests[2].request.kind = ModuleRequestKind::DynamicImport;
        requests[3].request.specifier = "./alias.js".into();
        let expected = requests[..4].to_vec();
        for copies in [1, 20] {
            let mut repeated = requests
                .iter()
                .cycle()
                .take(copies * requests.len())
                .cloned()
                .collect();
            super::dedup_in_order(&mut repeated);
            assert_eq!(repeated, expected);
        }
    }

    #[test]
    fn cycles_terminate_and_keep_each_reachable_module_once() {
        let edges = FxHashMap::from_iter([(4, edge(&[5])), (5, edge(&[4]))]);
        assert_eq!(live_modules(&edges, 4), FxHashSet::from_iter([4, 5]));
    }
}

/// Redirect only numeric target literal ranges proven by the typed finalizer and emitted by the
/// same codegen walk as `body`. The whole fact set is validated before the first splice; malformed
/// or stale cache metadata makes this optimization a conservative module-wide no-op.
fn redirect_generated_request_targets<'a>(
    body: &'a str,
    requests: &[GeneratedModuleRequest],
    redirected: &FxHashSet<u32>,
    target: u32,
) -> Cow<'a, str> {
    let mut output = String::new();
    if append_redirects(&mut output, body, requests, redirected, &target.to_string()) {
        Cow::Owned(output)
    } else {
        Cow::Borrowed(body)
    }
}

/// A false result leaves the caller's existing output untouched.
fn append_redirects(
    output: &mut String,
    body: &str,
    requests: &[GeneratedModuleRequest],
    redirected: &FxHashSet<u32>,
    replacement: &str,
) -> bool {
    if redirected.is_empty()
        || !requests
            .iter()
            .any(|request| redirected.contains(&request.target_module_id))
    {
        return false;
    }
    if requests.iter().any(|request| {
        request.role == GeneratedModuleRequestRole::DiscardedStatic
            && request.kind != ModuleRequestKind::StaticImport
    }) {
        return false;
    }
    if !generated_module_requests_are_valid(
        body,
        requests
            .iter()
            .map(|request| (request.start, request.end, request.target_module_id)),
    ) {
        return false;
    }

    output.reserve(body.len());
    let mut cursor = 0usize;
    for request in requests {
        if !redirected.contains(&request.target_module_id) {
            continue;
        }
        let start = request.start as usize;
        let end = request.end as usize;
        output.push_str(&body[cursor..start]);
        output.push_str(replacement);
        cursor = end;
    }
    output.push_str(&body[cursor..]);
    true
}

#[cfg(test)]
mod generated_request_tests {
    use std::sync::Arc;

    use super::{
        ModuleRequestKey, ResolvedModuleRequest, module_metadata_from_cache,
        redirect_generated_request_targets,
    };
    use wake_cache::{
        CachedModuleMappings, CachedModuleRequest, CachedModuleRequestKind, CachedModuleRequestRole,
    };
    use wake_common::FxHashSet;
    use wake_ecma_codegen::{
        GeneratedModuleRequest, GeneratedModuleRequestRole, ModuleRequestKind,
    };

    fn request(body: &str, needle: &str, target_module_id: u32) -> GeneratedModuleRequest {
        let call = body.find(needle).expect("request call");
        let literal = needle.find(char::is_numeric).expect("numeric target");
        let start = call + literal;
        let end = start + target_module_id.to_string().len();
        GeneratedModuleRequest {
            start: start as u32,
            end: end as u32,
            target_module_id,
            kind: ModuleRequestKind::StaticImport,
            role: GeneratedModuleRequestRole::Value,
            specifier: format!("./{target_module_id}.js"),
        }
    }

    #[test]
    fn redirects_only_typed_literal_ranges_and_preserves_user_text_byte_for_byte() {
        let body = concat!(
            "__wake_require__(1);",
            "const s='exports|module.exports|__wake_require__(7)|_r(42)';",
            "const t=`exports|module.exports|__wake_require__(7)|_r(42)`;",
            "/* exports|module.exports|__wake_require__(7)|_r(42) */",
            "const r=/exports\\|module\\.exports\\|__wake_require__\\(7\\)\\|_r\\(42\\)/;",
            "__wake_require__(42);"
        );
        let requests = [
            request(body, "__wake_require__(1)", 1),
            request(body, "__wake_require__(42);", 42),
        ];
        let redirected = FxHashSet::from_iter([1, 42]);

        let result = redirect_generated_request_targets(body, &requests, &redirected, 2002);

        assert_eq!(
            result,
            body.replacen("__wake_require__(1)", "__wake_require__(2002)", 1)
                .replacen("__wake_require__(42);", "__wake_require__(2002);", 1)
        );
        assert!(result.contains("'exports|module.exports|__wake_require__(7)|_r(42)'"));
        assert!(result.contains("`exports|module.exports|__wake_require__(7)|_r(42)`"));
        assert!(result.contains("/* exports|module.exports|__wake_require__(7)|_r(42) */"));
        assert!(
            result.contains("/exports\\|module\\.exports\\|__wake_require__\\(7\\)\\|_r\\(42\\)/")
        );
    }

    #[test]
    fn redirects_append_validated_ranges_directly_to_the_factory_buffer() {
        let body = "log('雪');r(12);r(345);";
        let mut requests = [request(body, "r(12)", 12), request(body, "r(345)", 345)];
        let redirected = FxHashSet::from_iter([12, 345]);
        let mut out = String::with_capacity(96);
        out.push_str("factory{");
        let buffer = out.as_ptr();
        assert!(super::append_redirects(
            &mut out,
            body,
            &requests,
            &redirected,
            "90000"
        ));
        assert_eq!(out, "factory{log('雪');r(90000);r(90000);");
        assert_eq!(out.as_ptr(), buffer);
        requests[1].end += 1;
        assert!(!super::append_redirects(
            &mut out,
            body,
            &requests,
            &redirected,
            "7"
        ));
        assert_eq!(out, "factory{log('雪');r(90000);r(90000);");
    }

    #[test]
    fn redirects_borrow_unchanged_module_text() {
        let body = "$r(1);";
        let requests = [request(body, "$r(1)", 1)];
        let redirected = FxHashSet::from_iter([2]);
        assert!(matches!(
            redirect_generated_request_targets(body, &requests, &redirected, 3),
            std::borrow::Cow::Borrowed(_)
        ));
    }

    #[test]
    fn request_ids_require_exact_unsigned_decimal_spelling() {
        let valid = |literal: &str, id| {
            super::generated_module_requests_are_valid(literal, [(0, literal.len() as u32, id)])
        };
        for id in [0, 1, 9, 10, 999, 1000, 1_000_000_000, u32::MAX] {
            assert!(valid(&id.to_string(), id));
            assert!(!valid(&format!("0{id}"), id));
            assert!(!valid(&format!("+{id}"), id));
        }
        for bad in [
            "",
            " 1",
            "1 ",
            "1.0",
            "1e0",
            "1_0",
            "0x1",
            "１",
            "4294967297",
        ] {
            assert!(!valid(bad, 1));
        }
    }

    #[test]
    fn malformed_or_stale_request_metadata_is_an_atomic_no_op() {
        let body = "__wake_require__(1);__wake_require__(42);";
        let redirected = FxHashSet::from_iter([1, 42]);
        let mut requests = [
            request(body, "__wake_require__(1)", 1),
            request(body, "__wake_require__(42)", 42),
        ];
        requests[1].target_module_id = 7;

        assert_eq!(
            redirect_generated_request_targets(body, &requests, &redirected, 2002),
            body
        );
    }

    #[test]
    fn cached_specifier_maps_to_the_current_generation_and_requires_an_exact_body_literal() {
        let mappings = || {
            Arc::new(CachedModuleMappings {
                mappings: Vec::new(),
                names: Vec::new(),
                generated_module_requests: vec![CachedModuleRequest {
                    start: "__wake_require__(".len() as u32,
                    end: ("__wake_require__(".len() + 2) as u32,
                    specifier: "./dep.js".into(),
                    kind: CachedModuleRequestKind::StaticImport,
                    role: CachedModuleRequestRole::Value,
                }],
                ..CachedModuleMappings::default()
            })
        };
        let deps = vec![ResolvedModuleRequest {
            request: ModuleRequestKey::new("./dep.js", ModuleRequestKind::StaticImport),
            module_id: 42,
        }];

        let (map, requests, runtime_names) =
            module_metadata_from_cache("__wake_require__(42);", &deps, &mappings(), false)
                .expect("stable specifier should map to this generation's target id");
        assert!(map.is_none());
        assert!(
            module_metadata_from_cache("__wake_require__(42);", &deps, &mappings(), true)
                .unwrap()
                .0
                .is_some()
        );
        assert!(runtime_names.is_canonical());
        assert_eq!(requests.expect("request facts")[0].target_module_id, 42);
        assert!(
            module_metadata_from_cache("__wake_require__(41);", &deps, &mappings(), false)
                .is_none(),
            "a body from another generation must miss as one body+metadata unit"
        );
        assert!(
            module_metadata_from_cache("__wake_require__(42);", &[], &mappings(), true).is_none(),
            "an unresolved stable specifier must miss instead of retaining an old process id"
        );
    }
}

#[test]
fn detects_only_modules_inside_dependency_cycles() {
    let module_ids = vec![1, 2, 3, 4];
    let edges = FxHashMap::from_iter([
        (
            1,
            ModuleEdges {
                requests: Vec::new(),
                static_targets: vec![2],
                dyn_targets: Vec::new(),
                stem: String::new(),
            },
        ),
        (
            2,
            ModuleEdges {
                requests: Vec::new(),
                static_targets: vec![1],
                dyn_targets: Vec::new(),
                stem: String::new(),
            },
        ),
        (
            3,
            ModuleEdges {
                requests: Vec::new(),
                static_targets: vec![2],
                dyn_targets: Vec::new(),
                stem: String::new(),
            },
        ),
        (
            4,
            ModuleEdges {
                requests: Vec::new(),
                static_targets: vec![4],
                dyn_targets: Vec::new(),
                stem: String::new(),
            },
        ),
    ]);
    let cyclic = cyclic_module_ids(&module_ids, &edges);
    assert!(cyclic.contains(&1));
    assert!(cyclic.contains(&2));
    assert!(!cyclic.contains(&3));
    assert!(cyclic.contains(&4));
}

#[test]
fn detects_cycles_created_only_by_collapsing_distant_modules_into_concat() {
    // 原图无环：barrel -> icon -> create -> helper。icon/create 已因其它安全约束独立；若
    // barrel/helper 被折叠为同一个 concat，就会凭空形成 concat -> icon -> create -> concat。
    let module_ids = vec![0, 1, 2, 3, 4, 5];
    let edges = FxHashMap::from_iter([
        (
            0,
            ModuleEdges {
                requests: Vec::new(),
                static_targets: vec![1],
                dyn_targets: Vec::new(),
                stem: String::new(),
            },
        ),
        (
            1,
            ModuleEdges {
                requests: Vec::new(),
                static_targets: vec![2],
                dyn_targets: Vec::new(),
                stem: String::new(),
            },
        ),
        (
            2,
            ModuleEdges {
                requests: Vec::new(),
                static_targets: vec![3],
                dyn_targets: Vec::new(),
                stem: String::new(),
            },
        ),
        (
            3,
            ModuleEdges {
                requests: Vec::new(),
                static_targets: vec![4],
                dyn_targets: Vec::new(),
                stem: String::new(),
            },
        ),
        (
            4,
            ModuleEdges {
                requests: Vec::new(),
                static_targets: Vec::new(),
                dyn_targets: Vec::new(),
                stem: String::new(),
            },
        ),
        (
            5,
            ModuleEdges {
                requests: Vec::new(),
                static_targets: Vec::new(),
                dyn_targets: Vec::new(),
                stem: String::new(),
            },
        ),
    ]);
    assert!(cyclic_module_ids(&module_ids, &edges).is_empty());

    let standalone = FxHashSet::from_iter([2, 3]);
    let demoted = concat_cycle_source_ids(&module_ids, &edges, 0, &standalone);

    assert_eq!(demoted, FxHashSet::from_iter([1]));
    assert!(!demoted.contains(&4), "下游 helper 仍可安全留在 concat");
    assert!(!demoted.contains(&5), "无关模块不应被降级");
}

#[test]
fn scc_topology_and_concat_consume_only_structured_edges() {
    let poisoned = concat!(
        "const s='exports|module.exports|__wake_require__(7)|_r(42)';",
        "const t=`exports|module.exports|__wake_require__(7)|_r(42)`;",
        "/* __wake_require__(1);_r(3) */",
        "const r=/__wake_require__\\(2\\)|_r\\(1\\)/;"
    );
    let modules = vec![(1, poisoned), (2, "middle"), (3, "leaf")];
    let edges = FxHashMap::from_iter([
        (
            1,
            ModuleEdges {
                requests: Vec::new(),
                static_targets: vec![2],
                dyn_targets: Vec::new(),
                stem: String::new(),
            },
        ),
        (
            2,
            ModuleEdges {
                requests: Vec::new(),
                static_targets: vec![3],
                dyn_targets: Vec::new(),
                stem: String::new(),
            },
        ),
        (
            3,
            ModuleEdges {
                requests: Vec::new(),
                static_targets: Vec::new(),
                dyn_targets: Vec::new(),
                stem: String::new(),
            },
        ),
    ]);

    assert!(cyclic_module_ids(&[1, 2, 3], &edges).is_empty());
    assert_eq!(
        topo_sort_modules(&modules, &edges)
            .0
            .into_iter()
            .map(|(id, _)| id)
            .collect::<Vec<_>>(),
        vec![3, 2, 1]
    );
    assert_eq!(
        concat_cycle_source_ids(&[1, 2, 3], &edges, 0, &FxHashSet::from_iter([2])),
        FxHashSet::from_iter([1])
    );
}

/// Internal modules whose exported namespace object is observed as an object, rather than only
/// through one statically named property.
///
/// Scope concatenation normally lets several ESM factories share one compact `exports` object.
/// That is valid for target-aware named/default reads, but it is observably wrong for namespace
/// imports, star re-exports, dynamic import, and `require`: the shared object would expose exports
/// belonging to unrelated concat members. These facts come from the current parser generation's
/// liveness model and resolved graph ids; no `SymbolId` crosses the cache boundary.
fn namespace_identity_module_ids(
    modules: &FxHashMap<u32, ModuleRec>,
    final_edges: &FxHashMap<u32, ModuleEdges>,
) -> FxHashSet<u32> {
    let mut targets = FxHashSet::default();
    for (&module_id, module) in modules {
        let requests = final_edges
            .get(&module_id)
            .map(|edges| edges.requests.as_slice())
            .unwrap_or_default();
        let mut retain_static = |specifier: &str| {
            if let Some(request) = requests.iter().find(|request| {
                request.request.specifier == specifier
                    && request.request.kind == ModuleRequestKind::StaticImport
            }) {
                targets.insert(request.module_id);
            }
        };

        if let Some(liveness) = &module.liveness {
            for (_, specifier) in &liveness.namespace_imports {
                retain_static(specifier);
            }
            for specifier in &liveness.reexport_star {
                retain_static(specifier);
            }
            for (_, specifier) in &liveness.ns_reexports {
                retain_static(specifier);
            }
        }

        // Both forms return the target's namespace object at runtime. Keeping their targets
        // factory-owned is also the conservative fallback for modules lacking liveness facts.
        for request in requests.iter().filter(|request| {
            matches!(
                request.request.kind,
                ModuleRequestKind::DynamicImport | ModuleRequestKind::Require
            )
        }) {
            targets.insert(request.module_id);
        }
    }
    targets
}

/// Conservative public names owned by one concat candidate. Missing liveness or a star re-export
/// has no closed name set and therefore returns `None`, forcing a standalone factory.
fn concat_export_names(
    module: &ModuleRec,
) -> Option<impl Iterator<Item = wake_common::Atom> + Clone + '_> {
    let liveness = module.liveness.as_ref()?;
    if !liveness.reexport_star.is_empty() {
        return None;
    }
    // All liveness records were interned by this build, including those
    // restored from disk. Name ownership only needs equality and set union.
    Some(
        liveness
            .exports
            .iter()
            .map(|(name, _)| *name)
            .chain(liveness.ns_reexports.iter().map(|(name, _)| *name))
            .chain(liveness.reexport_named.iter().map(|(name, _, _)| *name)),
    )
}

/// Return modules inside a retained static dependency cycle. Generated body text is deliberately
/// absent from this boundary: optimizer-retained [`ModuleEdges`] are the only graph source.
fn cyclic_module_ids(
    module_ids: &[u32],
    retained_edges: &FxHashMap<u32, ModuleEdges>,
) -> FxHashSet<u32> {
    let ids: FxHashSet<u32> = module_ids.iter().copied().collect();
    let mut edges: FxHashMap<u32, Vec<u32>> = FxHashMap::default();
    for id in module_ids {
        let mut targets = retained_edges
            .get(id)
            .map(|edge| {
                edge.static_targets
                    .iter()
                    .copied()
                    .filter(|target| ids.contains(target))
                    .collect::<Vec<_>>()
            })
            .unwrap_or_default();
        targets.sort_unstable();
        targets.dedup();
        edges.insert(*id, targets);
    }
    let mut cyclic = FxHashSet::default();
    for_each_static_component(&edges, |component| {
        if component.len() > 1 || edges[&component[0]].contains(&component[0]) {
            cyclic.extend(component.iter().copied());
        }
    });
    cyclic
}

/// Iterative DFS over the ordered, closed projection. Return positions in the original
/// slice so callers can reorder borrowed bodies directly, without sorting them again.
/// A back edge is the only reason a compact layout needs the full SCC pass.
fn static_postorder<'g>(ids: &[u32], targets: impl Fn(u32) -> &'g [u32]) -> (Vec<usize>, bool) {
    #[derive(Clone, Copy, PartialEq)]
    enum State {
        Fresh,
        Active,
        Done,
    }
    let positions: FxHashMap<_, _> = ids.iter().enumerate().map(|(i, &id)| (id, i)).collect();
    let mut state = vec![State::Fresh; ids.len()];
    let mut order = Vec::with_capacity(ids.len());
    let mut stack = Vec::new();
    let mut cyclic = false;
    for root in 0..ids.len() {
        if state[root] != State::Fresh {
            continue;
        }
        state[root] = State::Active;
        stack.push((root, targets(ids[root]).iter()));
        while let Some((index, children)) = stack.last_mut() {
            let Some(child) = children.next() else {
                state[*index] = State::Done;
                order.push(*index);
                stack.pop();
                continue;
            };
            let Some(&next) = positions.get(child) else {
                continue;
            };
            match state[next] {
                State::Active => cyclic = true,
                State::Done => {}
                State::Fresh => {
                    state[next] = State::Active;
                    stack.push((next, targets(ids[next]).iter()));
                }
            }
        }
    }
    (order, cyclic)
}

/// Kosaraju on a closed adjacency list. Both the optimizer and the final
/// package projection must account for cycles, including self-references.
fn for_each_static_component(edges: &FxHashMap<u32, Vec<u32>>, mut emit: impl FnMut(&[u32])) {
    let mut ids = edges.keys().copied().collect::<Vec<_>>();
    ids.sort_unstable();
    let (order, cyclic) = static_postorder(&ids, |id| &edges[&id]);
    if !cyclic {
        for index in order.into_iter().rev() {
            emit(std::slice::from_ref(&ids[index]));
        }
        return;
    }

    let mut reverse: FxHashMap<u32, Vec<u32>> = FxHashMap::default();
    for (&id, targets) in edges {
        for target in targets {
            reverse.entry(*target).or_default().push(id);
        }
    }
    let mut seen = FxHashSet::default();
    let mut component = Vec::new();
    let mut stack = Vec::new();
    for index in order.into_iter().rev() {
        let root = ids[index];
        if seen.contains(&root) {
            continue;
        }
        component.clear();
        stack.push(root);
        while let Some(id) = stack.pop() {
            if seen.insert(id) {
                component.push(id);
                if let Some(next) = reverse.get(&id) {
                    stack.extend(next.iter().rev().copied());
                }
            }
        }
        emit(&component);
    }
}

#[cfg(test)]
thread_local! {
    static CONCAT_VISITS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// 返回会因「把所有可合并模块折叠成同一个 concat factory」而**新造出运行时环**的
/// concat 成员。
///
/// 原始模块图可以是无环的，例如：
///
/// ```text
/// barrel (merge) -> icon (standalone) -> create (standalone) -> helper (merge)
/// ```
///
/// 若把 `barrel` 与 `helper` 合为一个 concat factory，图就变成
/// `concat -> icon -> create -> concat`。从 `create` 开始求值时，它先 require concat；concat
/// 又会急切初始化 barrel/icon，并在 `create` 尚未写出导出时拿到缓存里的空 exports。
///
/// 这里精确降级这类路径中位于 standalone **上游**的 merge 成员（例中的 barrel），保留下游
/// helper 的合并收益。设边方向为「模块 → 依赖」：
/// 1. 反向遍历所有 merge 成员，找出仍能走到 merge 的 standalone 边界；
/// 2. 再反向遍历这些边界，其上游 merge 成员就是折叠后闭环的来源。
fn concat_cycle_source_ids(
    module_ids: &[u32],
    retained_edges: &FxHashMap<u32, ModuleEdges>,
    entry_id: u32,
    standalone: &FxHashSet<u32>,
) -> FxHashSet<u32> {
    let merged: FxHashSet<u32> = module_ids
        .iter()
        .copied()
        .filter(|id| *id != entry_id && !standalone.contains(id))
        .collect();
    if merged.is_empty() {
        return FxHashSet::default();
    }

    // A new cycle needs a path from a merge member through at least one
    // standalone factory and back to a merge member. Every vertex of such
    // a path lies in the forward closure of the merge members. Build the
    // inverse only there, even if the rest of the layout is much larger.
    let mut visited: FxHashMap<u32, bool> = module_ids.iter().map(|&id| (id, false)).collect();
    let mut pending: Vec<_> = merged.iter().copied().collect();
    for seed in &pending {
        *visited.get_mut(seed).expect("member belongs to layout") = true;
    }
    let mut reverse: FxHashMap<u32, Vec<u32>> = FxHashMap::default();
    while let Some(id) = pending.pop() {
        #[cfg(test)]
        CONCAT_VISITS.set(CONCAT_VISITS.get() + 1);
        if let Some(edge) = retained_edges.get(&id) {
            for target in &edge.static_targets {
                let Some(seen) = visited.get_mut(target) else {
                    continue;
                };
                if !std::mem::replace(seen, true) {
                    pending.push(*target);
                }
                if *target != id {
                    reverse.entry(*target).or_default().push(id);
                }
            }
        }
    }

    fn reverse_reachable(
        seeds: impl IntoIterator<Item = u32>,
        reverse: &FxHashMap<u32, Vec<u32>>,
    ) -> FxHashSet<u32> {
        let mut seen = FxHashSet::default();
        let mut stack = Vec::new();
        for seed in seeds {
            if seen.insert(seed) {
                stack.push(seed);
            }
        }
        while let Some(id) = stack.pop() {
            if let Some(importers) = reverse.get(&id) {
                for importer in importers {
                    if seen.insert(*importer) {
                        stack.push(*importer);
                    }
                }
            }
        }
        seen
    }

    // standalone（入口也永远是独立 factory）必须同时满足「它能到达某个 merge 成员」，
    // 才可能成为 concat 折叠环的中间边界。
    let can_reach_merge = reverse_reachable(merged.iter().copied(), &reverse);
    let bridge_standalones = can_reach_merge
        .iter()
        .copied()
        .filter(|id| *id == entry_id || standalone.contains(id))
        .collect::<Vec<_>>();
    if bridge_standalones.is_empty() {
        return FxHashSet::default();
    }

    let can_reach_bridge = reverse_reachable(bridge_standalones, &reverse);
    merged
        .into_iter()
        .filter(|id| can_reach_bridge.contains(id))
        .collect()
}
/// Traverse retained edges in source order. A repeated edge is a constant-time
/// state check, and dependencies outside the current layout are ignored.
fn topo_sort_modules<'a>(
    modules: &[(u32, &'a str)],
    retained_edges: &FxHashMap<u32, ModuleEdges>,
) -> (Vec<(u32, &'a str)>, bool) {
    let ids = modules.iter().map(|&(id, _)| id).collect::<Vec<_>>();
    let (order, cyclic) = static_postorder(&ids, |id| {
        retained_edges
            .get(&id)
            .map_or(&[], |edge| edge.static_targets.as_slice())
    });
    (order.into_iter().map(|i| modules[i]).collect(), cyclic)
}

/// Split-runtime namespace interop. Module bodies own their inline typed interop; only `nsOf`
/// needs this entry-local helper when a dynamic chunk resolves an unknown CJS-shaped value.
fn interop_star_helper(name: &str, _no_esmodule: bool) -> String {
    format!(
        "function {name}(m){{if(m&&m.__esModule)return m;var ns={{}};if(m!=null){{for(var k in m)if(Object.prototype.hasOwnProperty.call(m,k)&&k!='default')ns[k]=m[k]}}ns.default=m;return ns}}"
    )
}

/// 拼接各模块（已 codegen 的）函数体 + mini runtime。
///
/// `async_ids`：async 子图（顶层 await）。非空时包装器改 `async function`、runtime 换 Promise 感知版、
/// 且**关闭模块合并**；为空时使用同步 runtime 与结构化 concat 布局。
///
#[derive(Clone, Debug)]
struct BodyPlacement {
    module_id: u32,
    /// Byte offset of `emitted` in the final chunk.
    generated_offset: usize,
    /// Exact final text derived from this module. Synthetic runtime wrappers are excluded.
    emitted: String,
}

#[derive(Clone, Debug)]
struct RelativeBodyPlacement {
    module_id: u32,
    offset: usize,
    emitted: String,
}

/// `body_placements`：非 `None` 时，回填每段存活模块文本在最终 bundle 中的精确字节位置。
/// minify 的 scope concat 可让一个最终 factory 包含多个来源模块，因此同一 factory 可以产生
/// 多条 placement；合成 wrapper 不登记来源。
fn emit(
    bodies: &[(u32, Arc<String>)],
    retained_edges: &FxHashMap<u32, ModuleEdges>,
    entry_id: u32,
    minify: bool,
    inline_startup: bool,
    modules: &FxHashMap<u32, ModuleRec>,
    interner: &Interner,
    async_ids: &FxHashSet<u32>,
    generated_module_requests: &FxHashMap<u32, Arc<Vec<GeneratedModuleRequest>>>,
    runtime_names_by_id: &FxHashMap<u32, GeneratedModuleRuntimeNames>,
    module_format: ModuleFormat,
    has_runtime_imports: bool,
    has_shared_imports: bool,
    federation_entry_export: Option<&(String, String)>,
    federation_entry_export_build_scoped: bool,
    mut body_placements: Option<&mut Vec<BodyPlacement>>,
) -> String {
    let runtime_capabilities = union_runtime_capabilities(runtime_names_by_id.values());
    if minify {
        // A concat factory shares one typed wrapper. A member with conflicting parameter
        // spellings (including a free reference to a short name) keeps its own factory.
        let mut concat_names = GeneratedModuleRuntimeNames::canonical();
        if runtime_names_by_id
            .values()
            .any(|names| names.require == wake_ecma_minify::COMPACT_BUNDLED_REQUIRE)
        {
            concat_names.require = wake_ecma_minify::COMPACT_BUNDLED_REQUIRE.into();
        }
        if runtime_names_by_id.values().any(|names| {
            names.module == wake_ecma_minify::COMPACT_BUNDLED_MODULE
                && names.exports == wake_ecma_minify::COMPACT_BUNDLED_EXPORTS
                && names.require == concat_names.require
        }) {
            concat_names.module = wake_ecma_minify::COMPACT_BUNDLED_MODULE.into();
            concat_names.exports = wake_ecma_minify::COMPACT_BUNDLED_EXPORTS.into();
        }
        // Borrow unchanged bodies through ordering and assembly. Only actual target rewrites and
        // the synthetic concat factory need owned JavaScript.
        let filtered = bodies
            .iter()
            .map(|(id, body)| (*id, body.as_str()))
            .collect::<Vec<_>>();

        // 构建最终模块表。含顶层 await 时**不做模块合并**：合并闭包是单个函数，无法表达
        // 「其中一部分模块是 async、且彼此有 await 依赖顺序」；退回逐模块注册表（仍是紧凑产物）。
        let mut final_modules: Vec<(u32, &str)> = Vec::with_capacity(bodies.len());
        let mut merged_ids = FxHashSet::default();
        let mut concat_body = String::new();
        let exports = |id: &u32| modules.get(id).and_then(concat_export_names);
        let mut concat_fragments = Vec::new();
        let mut concat_id = None;
        if async_ids.is_empty() {
            // —— 模块合并：将所有非 hoist 模块体拼接到一个闭包，避免命名冲突 ——
            // 被合并模块是否全为 ESM（恒 strict-safe）→ 给 concat 函数加 `"use strict"`，使**块级函数声明
            // 变块作用域**，从而可用裸 `{}` 块替代 IIFE 包裹（省 `(function(){`+`})();` 开销）而不发生
            // 顶层名跨模块碰撞。任一非 ESM（可能依赖 sloppy 语义）→ 全走 IIFE 且不加 strict（保守安全）。
            let namespace_identity_ids = namespace_identity_module_ids(modules, retained_edges);
            let block = |id: &u32| modules.get(id).and_then(|module| module.block_info);
            let mut non_entry = filtered.iter().filter(|(id, _)| *id != entry_id).peekable();
            let all_esm = non_entry.peek().is_some()
                && non_entry.all(|(id, _)| block(id).is_some_and(|bi| bi.is_esm));
            if all_esm && !inline_startup {
                concat_body.push_str("\"use strict\";");
            }
            // 拓扑排序：确保依赖模块先于消费方执行，避免
            // `__wake_require__(N)` 在目标写入共享 exports 前返回空对象。
            let (filtered, has_cycle) = topo_sort_modules(&filtered, retained_edges);

            // 非 ESM 的 structured block fact 保守地保留独立 factory：CJS 可重新赋值
            // `module.exports`，不能与 concat 成员共享同一 exports 对象。
            let module_ids = filtered.iter().map(|(id, _)| *id).collect::<Vec<_>>();
            let cyclic = if has_cycle {
                cyclic_module_ids(&module_ids, retained_edges)
            } else {
                FxHashSet::default()
            };
            let mut standalone: FxHashSet<u32> = filtered
                .iter()
                .filter(|(id, _)| {
                    *id != entry_id
                        && (cyclic.contains(id)
                            || namespace_identity_ids.contains(id)
                            || !block(id).is_some_and(|info| {
                                info.is_esm && !info.observes_commonjs_bindings
                            })
                            || !runtime_names_by_id.get(id).is_some_and(|names| {
                                names.module == concat_names.module
                                    && names.exports == concat_names.exports
                                    && names.require == concat_names.require
                            })
                            || exports(id).is_none())
                })
                .map(|(id, _)| *id)
                .collect();

            // **导出名冲突**同理必须降级：concat 让所有成员共享同一个 exports 对象，两个模块
            // 写同一个名字就是后者覆盖前者、静默丢值。`default` 尤其必撞——`export default` 是
            // 最常见的写法，而**每个资源模块恰好都是 `export default "<url>"`**，所以只要有两个
            // 图片/字体被 import，它们的 URL 就会串（实测 `import a from './a.js'` +
            // `import b from './b.js'` 各自 `export default` 曾产出 `"BB"` 而非 `"AB"`）。
            //
            // 按 id 序「先到先得」：首个占用某导出名的模块留在 concat，之后与之冲突的降级为独立
            // 注册模块（有自己的 exports 对象）。保留尽可能多的 scope-hoist 收益。
            {
                let mut claimed = FxHashSet::default();
                for (id, _) in &filtered {
                    if *id == entry_id || standalone.contains(id) {
                        continue;
                    }
                    let names =
                        exports(id).expect("non-standalone concat member has closed export names");
                    if names.clone().any(|name| claimed.contains(&name)) {
                        standalone.insert(*id);
                    } else {
                        claimed.extend(names);
                    }
                }
            }

            // 把任意 merge 成员全部折叠到一个 eager concat factory，可能在**原本无环**的图上
            // 新造出 `concat -> standalone -> concat`。典型例子是 Lucide：barrel（可合并）初始化
            // icon（因重复 default 导出而独立），icon 再依赖 createLucideIcon（独立），后者又依赖
            // concat 内的 helpers。从 createLucideIcon 开始 require 时，循环缓存会暴露尚未初始化的
            // 空 exports。只把 standalone 上游、会闭合该路径的 concat 成员降级即可保留其余合并。
            standalone.extend(concat_cycle_source_ids(
                &module_ids,
                retained_edges,
                entry_id,
                &standalone,
            ));

            merged_ids = filtered
                .iter()
                .map(|(id, _)| *id)
                .filter(|id| *id != entry_id && !standalone.contains(id))
                .collect();
            // Synthetic factories occupy an ID outside the complete real-module domain. Allocate
            // one only when a module is actually merged: a failed scan has no bodies, and a
            // one-module bundle has no concat factory at all. The old eager allocation turned the
            // former into a secondary panic that hid its authoritative loader diagnostic.
            concat_id = (!merged_ids.is_empty()).then(|| {
                bodies
                    .iter()
                    .map(|(id, _)| *id)
                    .max()
                    .and_then(|id| id.checked_add(1))
                    .expect("bundle module id space exhausted before concat factory allocation")
            });

            // r(i) caches the module before calling its factory. An internal request
            // redirected to this same factory therefore reads the shared exports
            // without re-entering it. Standalone targets keep their own identities.
            // Redirect only finalizer-proven numeric target ranges from this exact codegen body.
            let redirect = |id: u32, body| {
                let Some(concat_id) = concat_id else {
                    return Cow::Borrowed(body);
                };
                let requests = generated_module_requests
                    .get(&id)
                    .map(Arc::as_ref)
                    .map(Vec::as_slice)
                    .unwrap_or_default();
                redirect_generated_request_targets(body, requests, &merged_ids, concat_id)
            };

            for (id, body) in &filtered {
                if *id == entry_id || standalone.contains(id) {
                    continue;
                }
                // 块安全（ESM 且无 `var`/`this`）+ 整组 strict → 用裸 `{}` 块（strict 下块级函数声明块作用域，
                // let/const 本就块作用域 → 顶层名不跨块碰撞）。否则用 IIFE 建立真正函数作用域隔离
                // （`var` 会 hoist 出块，sloppy 下块级函数也会 hoist，可能覆盖其他模块的绑定）。
                let block_safe = all_esm && block(id).is_some_and(|bi| bi.block_safe);
                let body = redirect(*id, *body);
                concat_body.push_str(if block_safe { "{" } else { "(function(){" });
                if body_placements.is_some() {
                    concat_fragments.push(RelativeBodyPlacement {
                        module_id: *id,
                        offset: concat_body.len(),
                        emitted: (*body).to_owned(),
                    });
                }
                concat_body.push_str(&body);
                concat_body.push_str(if block_safe { "}" } else { "})();" });
            }

            // 构建最终模块表：入口 + stubs + 独立 CJS 模块 + 合并模块
            for (id, body) in bodies {
                if *id == entry_id || standalone.contains(id) {
                    final_modules.push((*id, body.as_str()));
                }
            }
            if let Some(concat_id) = concat_id {
                final_modules.push((concat_id, &concat_body));
            }
        } else {
            // async 子图存在 → 逐模块注册（`_r` 返回 Promise，由导入点 `await`）。
            final_modules.extend(filtered);
        }
        // Only a structurally synchronous empty factory may use the registry's missing-entry
        // no-op. An async/TLA module keeps an explicit `async function(){}` even when DCE empties
        // its body, preserving the require Promise contract without classifying generated text.
        final_modules.retain(|(id, body)| !body.is_empty() || async_ids.contains(id));
        final_modules.sort_by_key(|(id, _)| *id);

        let mut out =
            String::with_capacity(final_modules.iter().map(|(_, body)| body.len() + 32).sum());
        if federation_entry_export_build_scoped {
            out.push_str(VERIFIED_MODULE_HEADER);
        }
        if inline_startup {
            // The split runtime's strict prelude covered every factory.
            out.push_str("\"use strict\";");
        }
        if module_format == ModuleFormat::Esm {
            out.push_str("const __wake_esm_entry__ = ");
        }

        // Runtime capabilities are part of each byte-identical typed body contract. A concat body
        // may absorb several source modules, so consume all live metadata rather than attempting
        // to rediscover `metaUrl` in generated JavaScript. Default/star interop is emitted inline
        // by typed finalization and therefore has no compact-runtime capability or injection path.
        // minify 下省略 `__esModule` 标记，故不能用它区分「转译 ESM」与「纯 CJS」，改按
        // **是否存在 `default` 键**判定：转译 ESM 必定写了 `exports.default`，而
        // `module.exports = {…}` 的纯 CJS 通常没有。
        //
        // 不能简化为恒取 `m.default`：真 CJS 模块（如 `module.exports = api`）没有 `default`，
        // 取之得 `undefined`。非 ESM 的 block fact 会让它保留独立 factory 所有权；简化
        // interop 会让 `import pkg from 'cjs-pkg'` 直接拿到 undefined。
        // async 变体：async 模块的包装器返回 Promise → 缓存并返回它，导入方 `await` 得到最终 exports。
        out.push_str(if module_format == ModuleFormat::Esm {
            "(function(g){var c={};function r(i){var x=c[i];if(x)return x.exports;var m={exports:{}};c[i]=m;var f=t[i];f&&f.call(void 0,m,m.exports,r);return m.exports}"
        } else { match async_ids.is_empty() {
            true => {
                "(function(g){var c={};function r(i){var x=c[i];if(x)return x.exports;var m={exports:{}};c[i]=m;var f=t[i];f&&f.call(m.exports,m,m.exports,r);return m.exports}"
            }
            false => {
                "(function(g){var c={};function r(i){var x=c[i];if(x)return x.p||x.exports;var m={exports:{}};c[i]=m;var f=t[i],p=f&&f.call(m.exports,m,m.exports,r);if(p&&typeof p.then==='function')return m.p=p.then(function(){return m.exports});return m.exports}"
            }
        }});

        // A closed export set for every original body can rule out default
        // snapshots. Unknown names (including star re-exports) stay conservative.
        let default = interner.intern("default");
        let may_export_default = runtime_capabilities.object_define_property
            && bodies.iter().any(|(id, _)| {
                exports(id).is_none_or(|mut names| names.any(|name| name == default))
            });
        append_typed_runtime_services(
            &mut out,
            "r",
            "g",
            &runtime_capabilities,
            RuntimeLayout::Compact { may_export_default },
        );
        if federation_entry_export_build_scoped
            && let Some((container, _)) = federation_entry_export
        {
            append_federation_asset_context(&mut out, "g", container, true);
        }
        if has_runtime_imports {
            append_federation_runtime_bridge(
                &mut out,
                "r",
                "g",
                federation_entry_export_build_scoped,
                true,
            );
        }
        if has_shared_imports && let Some((container, _)) = federation_entry_export {
            append_federation_shared_bridge(
                &mut out,
                "r",
                "g",
                container,
                federation_entry_export_build_scoped,
                true,
            );
        }

        out.push_str("var t={");
        let replacement = concat_id.map(|id| id.to_string());
        for (id, body) in &final_modules {
            use std::fmt::Write;
            let kw = if async_ids.contains(id) {
                "async function"
            } else {
                "function"
            };
            let runtime_names = runtime_names_by_id.get(id).unwrap_or(&concat_names);
            write!(
                &mut out,
                "{}:{kw}({},{},{}){{",
                id, runtime_names.module, runtime_names.exports, runtime_names.require
            )
            .expect("writing to a String");
            let body_offset = out.len();
            let rewritten = Some(*id) != concat_id
                && replacement.as_deref().is_some_and(|replacement| {
                    generated_module_requests.get(id).is_some_and(|requests| {
                        append_redirects(&mut out, body, requests, &merged_ids, replacement)
                    })
                });
            if !rewritten {
                out.push_str(body);
            }
            if let Some(slot) = body_placements.as_deref_mut() {
                if Some(*id) == concat_id {
                    slot.extend(concat_fragments.drain(..).map(|fragment| BodyPlacement {
                        module_id: fragment.module_id,
                        generated_offset: body_offset + fragment.offset,
                        emitted: fragment.emitted,
                    }));
                } else {
                    slot.push(BodyPlacement {
                        module_id: *id,
                        generated_offset: body_offset,
                        emitted: out[body_offset..].to_owned(),
                    });
                }
            }
            out.push_str("},");
        }
        out.push_str("};r.m=t;r.c=c;");
        if inline_startup {
            // The real module executes in a promise job. Returning its
            // namespace preserves thenable assimilation and TLA rejection.
            // Only the empty synthetic namespace is visible to the host.
            out.push_str(&format!(
                "var e={{}};Promise.resolve().then(function(){{return r({entry_id})}});"
            ));
        } else {
            out.push_str(&format!("var e=r({});", entry_id));
        }
        if let Some((container, expose)) = federation_entry_export {
            append_federation_expose_export(
                &mut out,
                "g",
                "e",
                container,
                expose,
                federation_entry_export_build_scoped,
                true,
            );
            out.push_str("return e;})(typeof globalThis!='undefined'?globalThis:this);");
        } else if module_format == ModuleFormat::Esm {
            out.push_str("return e;})(typeof globalThis!='undefined'?globalThis:this);");
        } else if module_format == ModuleFormat::CommonJs {
            out.push_str(
                "module.exports=e;return e;})(typeof globalThis!='undefined'?globalThis:this);",
            );
        } else {
            out.push_str("if(typeof module!='undefined'&&module.exports)module.exports=e;else g.__wake_entry__=e;return e;})(typeof globalThis!='undefined'?globalThis:this);");
        }
        out
    } else {
        // 非 minify 模式：不 do scope hoisting（无 tree-shaking，所有模块都有 exports/requires）。
        let filtered: Vec<(u32, String)> = bodies
            .iter()
            .map(|(id, body)| (*id, (*body).to_string()))
            .collect();

        let mut out = String::new();
        if federation_entry_export_build_scoped {
            out.push_str(VERIFIED_MODULE_HEADER);
        }
        if module_format == ModuleFormat::Esm {
            out.push_str("const __wake_esm_entry__ = ");
        }
        out.push_str(if module_format == ModuleFormat::Esm {
            crate::esm_bundle::PRELUDE
        } else if async_ids.is_empty() {
            PRELUDE
        } else {
            PRELUDE_ASYNC
        });
        append_typed_runtime_services(
            &mut out,
            "__wake_require__",
            "root",
            &runtime_capabilities,
            RuntimeLayout::Readable,
        );
        if federation_entry_export_build_scoped
            && let Some((container, _)) = federation_entry_export
        {
            append_federation_asset_context(&mut out, "root", container, false);
        }
        if has_runtime_imports {
            append_federation_runtime_bridge(
                &mut out,
                "__wake_require__",
                "root",
                federation_entry_export_build_scoped,
                false,
            );
        }
        if has_shared_imports && let Some((container, _)) = federation_entry_export {
            append_federation_shared_bridge(
                &mut out,
                "__wake_require__",
                "root",
                container,
                federation_entry_export_build_scoped,
                false,
            );
        }
        out.push_str("var __wake_modules__ = {\n");
        // SourceMap：记录实际写入的带缩进模块片段；merge 阶段按 token 对齐到原始模块体。
        for (id, body) in &filtered {
            // async 子图成员的包装器必须是 `async function`：其体内静态导入点被写成
            // `(await __wake_require__(id))`。
            let kw = if async_ids.contains(id) {
                "async function"
            } else {
                "function"
            };
            let runtime_names = runtime_names_by_id
                .get(id)
                .expect("every emitted module body carries typed runtime names");
            let head = format!(
                "{id}: {kw}({}, {}, {}) {{\n",
                runtime_names.module, runtime_names.exports, runtime_names.require
            );
            out.push_str(&head);
            let generated_offset = out.len();
            let mut emitted = String::with_capacity(body.len() + body.lines().count() * 3);
            for l in body.lines() {
                emitted.push_str("  ");
                emitted.push_str(l);
                emitted.push('\n');
            }
            out.push_str(&emitted);
            if let Some(slot) = body_placements.as_deref_mut() {
                slot.push(BodyPlacement {
                    module_id: *id,
                    generated_offset,
                    emitted,
                });
            }
            out.push_str("},\n");
        }
        out.push_str(
            "};\n__wake_require__.m = __wake_modules__;\n__wake_require__.c = __wake_cache__;\n",
        );
        out.push_str(&format!(
            "var __wake_entry__ = __wake_require__({entry_id});\n"
        ));
        if let Some((container, expose)) = federation_entry_export {
            append_federation_expose_export(
                &mut out,
                "root",
                "__wake_entry__",
                container,
                expose,
                federation_entry_export_build_scoped,
                false,
            );
            out.push_str(
                "return __wake_entry__;\n})(typeof globalThis !== \"undefined\" ? globalThis : this);\n",
            );
        } else {
            out.push_str(if module_format == ModuleFormat::Esm {
                "return __wake_entry__;\n})(typeof globalThis !== \"undefined\" ? globalThis : this);\n"
            } else if module_format == ModuleFormat::CommonJs {
                POSTLUDE_COMMONJS
            } else {
                POSTLUDE
            });
        }
        out
    }
}
// ======================================================================
// 代码分割 emit（多产物，DESIGN §6.3 / PLAN §6.5）
// ======================================================================

/// 顶层 await 的 **async 子图**：自身含顶层 await 的模块，加上（传递地）**静态 ESM 导入**了
/// 这类模块的模块。
///
/// 静态导入点由 codegen 写成 `(await __wake_require__(id))`，故导入方本身也必须是 `async function`
/// ——这就是传染的来源，与 esbuild/Rollup 的做法一致。两类边**不**传染：
/// - 动态 `import()`：本就产出 Promise，`Promise.resolve(...)` 会把 async 模块的 Promise 展平；
/// - CJS `require()`：调用点可能嵌在普通函数体内，插不进 `await`（同步 require 一个 async 模块
///   在任何打包器里都无解，见 `docs/TS-SYNTAX-SUPPORT.md` §11）。
///
/// Recompute top-level-await propagation from the optimizer-retained static graph. This prevents
/// a removed conditional import from keeping an otherwise synchronous module body async.
fn async_module_ids_with_edges(
    modules: &FxHashMap<u32, ModuleRec>,
    retained_edges: &FxHashMap<u32, ModuleEdges>,
) -> FxHashSet<u32> {
    let mut set = FxHashSet::default();
    let mut stack = Vec::new();
    for (&id, rec) in modules {
        if rec.has_top_level_await && retained_edges.contains_key(&id) {
            set.insert(id);
            stack.push(id);
        }
    }
    if stack.is_empty() {
        return set;
    }
    // 反向边：被导入者 → 静态 ESM 导入它的模块。
    let mut importers: FxHashMap<u32, Vec<u32>> = FxHashMap::default();
    for (&id, edges) in retained_edges {
        for request in &edges.requests {
            if request.request.kind == ModuleRequestKind::StaticImport {
                importers.entry(request.module_id).or_default().push(id);
            }
        }
    }
    while let Some(id) = stack.pop() {
        let Some(list) = importers.get(&id) else {
            continue;
        };
        for &imp in list {
            if set.insert(imp) {
                stack.push(imp);
            }
        }
    }
    set
}

// Short adjacency lists can retain the first occurrence in place. Bound the
// quadratic scan so a barrel or a generated entry still gets linear work.
fn dedup_in_order<T: Eq + std::hash::Hash>(values: &mut Vec<T>) {
    if values.len() > 12 {
        // Drop all borrowed keys before compacting the original allocation.
        let mut seen = FxHashSet::with_capacity_and_hasher(values.len(), Default::default());
        let keep: Vec<_> = values.iter().map(|value| seen.insert(value)).collect();
        if seen.len() != values.len() {
            drop(seen);
            let mut keep = keep.into_iter();
            values.retain(|_| keep.next().expect("one flag per request"));
        }
        return;
    }
    let mut unique = 0;
    for i in 0..values.len() {
        if !values[..unique].contains(&values[i]) {
            values.swap(unique, i);
            unique += 1;
        }
    }
    values.truncate(unique);
}

/// Build the sole final module graph directly from optimizer-retained typed requests. Request kind
/// and source order remain attached to each current-generation target; no parser-discovered edge
/// set or emitted JavaScript is consulted after this boundary.
fn retained_module_edges(
    modules: &FxHashMap<u32, ModuleRec>,
    plans: &mut [CgPlan],
    need_stems: bool,
) -> FxHashMap<u32, ModuleEdges> {
    // Plans cover exactly the successful loads, even when IDs have holes.
    let mut graph = FxHashMap::with_capacity_and_hasher(plans.len(), Default::default());
    for plan in plans {
        let module_id = plan.id;
        // A cache hit may still need these facts to check a late optimization.
        // Direct jobs already finished optimization and can transfer ownership.
        let retained = if plan.direct.is_some() {
            plan.retained_requests.take()
        } else {
            plan.retained_requests.clone()
        };
        let mut requests = retained.map(Arc::unwrap_or_clone).unwrap_or_default();
        requests.retain(|request| modules.contains_key(&request.module_id));
        dedup_in_order(&mut requests);
        let mut static_targets = Vec::new();
        let mut dyn_targets = Vec::new();
        for request in &requests {
            if request.request.kind == ModuleRequestKind::DynamicImport {
                dyn_targets.push(request.module_id);
            } else {
                static_targets.push(request.module_id);
            }
        }
        dedup_in_order(&mut static_targets);
        dedup_in_order(&mut dyn_targets);
        graph.insert(
            module_id,
            ModuleEdges {
                requests,
                static_targets,
                dyn_targets,
                stem: if need_stems {
                    modules[&module_id]
                        .path
                        .file_stem()
                        .and_then(|stem| stem.to_str())
                        .unwrap_or("chunk")
                        .to_owned()
                } else {
                    String::new()
                },
            },
        );
    }
    graph
}

/// Resolve the single deferred factory for an app-owned virtual import.
/// CommonJS namespace interop can read getters, so keep its import factory.
/// A real dynamic edge or a back-reference to the virtual entry rules out folding.
fn single_file_startup(
    edges: &FxHashMap<u32, ModuleEdges>,
    entry: u32,
    modules: &FxHashMap<u32, ModuleRec>,
) -> Option<u32> {
    let root = edges.get(&entry)?;
    let [target] = root.dyn_targets.as_slice() else {
        return None;
    };
    if *target == entry
        || !root.static_targets.is_empty()
        || !edges.contains_key(target)
        || edges.iter().any(|(&id, edge)| {
            id != entry && (!edge.dyn_targets.is_empty() || edge.static_targets.contains(&entry))
        })
    {
        return None;
    }
    let esm = modules
        .get(target)?
        .block_info
        .is_some_and(|info| info.is_esm && !info.observes_commonjs_bindings);
    Some(if esm { *target } else { entry })
}

/// 本模块每个「跨 chunk」动态 import 的 (说明符, 目标 chunk id)（排序去重；目标落 entry=0 者不入表）。
fn dyn_chunks_of(edges: &ModuleEdges, chunk_graph: Option<&ChunkGraph>) -> DepIds {
    let Some(g) = chunk_graph else {
        return Vec::new();
    };
    let mut v: DepIds = edges
        .requests
        .iter()
        .filter(|request| request.request.kind == ModuleRequestKind::DynamicImport)
        .filter_map(|request| {
            let chunk = *g.module_chunk.get(&request.module_id)?;
            (chunk != 0).then(|| ResolvedModuleRequest {
                request: request.request.clone(),
                module_id: chunk,
            })
        })
        .collect();
    v.sort_by(|left, right| left.request.cmp(&right.request));
    v.dedup();
    v
}

fn federation_chunk_exposes(
    graph: &ChunkGraph,
    roots: &[(String, String)],
) -> BTreeMap<u32, String> {
    let chunk_by_name = graph
        .chunks
        .iter()
        .map(|chunk| (chunk.name.as_str(), chunk.id))
        .collect::<BTreeMap<_, _>>();
    let configured_roots = roots
        .iter()
        .filter_map(|(chunk_name, expose)| {
            chunk_by_name
                .get(chunk_name.as_str())
                .map(|chunk| (*chunk, expose.clone()))
        })
        .collect::<BTreeMap<_, _>>();
    // Direct dynamic roots not present in the expose table are still owners. Development uses
    // these for the standalone application and lazy shared fallback. Counting that anonymous
    // owner prevents a chunk shared by an expose and the local application from inheriting the
    // expose's closure merely because only exposed roots were named here.
    const INTERNAL_OWNER: &str = "\0wake-internal-root";
    let mut root_owners = graph
        .chunk_dynamic_deps
        .get(&0)
        .into_iter()
        .flatten()
        .map(|chunk| {
            (
                *chunk,
                configured_roots
                    .get(chunk)
                    .cloned()
                    .unwrap_or_else(|| INTERNAL_OWNER.to_owned()),
            )
        })
        .collect::<BTreeMap<_, _>>();
    for (chunk, expose) in configured_roots {
        root_owners.insert(chunk, expose);
    }

    let mut owners = BTreeMap::<u32, BTreeSet<String>>::new();
    for (root, owner) in root_owners {
        let mut stack = vec![root];
        let mut visited = BTreeSet::new();
        while let Some(chunk) = stack.pop() {
            if !visited.insert(chunk) {
                continue;
            }
            owners.entry(chunk).or_default().insert(owner.clone());
            if let Some(dependencies) = graph.chunk_deps.get(&chunk) {
                stack.extend(dependencies.iter().copied());
            }
            if let Some(targets) = graph.chunk_dynamic_deps.get(&chunk) {
                stack.extend(targets.iter().copied());
            }
        }
    }
    owners
        .into_iter()
        .filter_map(|(chunk, owners)| {
            (owners.len() == 1)
                .then(|| owners.into_iter().next().unwrap())
                .filter(|owner| owner != INTERNAL_OWNER)
                .map(|owner| (chunk, owner))
        })
        .collect()
}

/// 使用每个 typed body 携带的 collision-free 参数名渲染模块 factory 条目。
/// `async_ids` 中的模块（顶层 await 子图）改用 `async function`。
fn render_module_entries(
    module_ids: &[u32],
    body_of: &FxHashMap<u32, &Arc<String>>,
    async_ids: &FxHashSet<u32>,
    runtime_names_by_id: &FxHashMap<u32, GeneratedModuleRuntimeNames>,
    runtime: &SplitRuntime<'_>,
) -> (String, Vec<BodyPlacement>) {
    let mut out = String::new();
    let mut placements = Vec::new();
    for &id in module_ids {
        if let Some(body) = body_of.get(&id) {
            let kw = if async_ids.contains(&id) {
                "async function"
            } else {
                "function"
            };
            let runtime_names = runtime_names_by_id
                .get(&id)
                .expect("every chunk module body carries typed runtime names");
            let key = runtime.module_key(id);
            out.push_str(&format!(
                "{key}: {kw}({}, {}, {}) {{\n",
                runtime_names.module, runtime_names.exports, runtime_names.require
            ));
            let generated_offset = out.len();
            let mut emitted = String::with_capacity(body.len() + body.lines().count() * 3);
            for line in body.lines() {
                emitted.push_str("  ");
                emitted.push_str(line);
                emitted.push('\n');
            }
            out.push_str(&emitted);
            placements.push(BodyPlacement {
                module_id: id,
                generated_offset,
                emitted,
            });
            out.push_str("},\n");
        }
    }
    (out, placements)
}

enum SplitRuntime<'a> {
    Global(String),
    Isolated(Box<isolated_chunks::Plan<'a>>),
}

impl SplitRuntime<'_> {
    fn module_key(&self, id: u32) -> String {
        match self {
            Self::Global(_) => id.to_string(),
            Self::Isolated(plan) => format!("\"{}\"", plan.layout.ids[&id]),
        }
    }
}

/// 多产物 emit：先渲染并 hash 非 entry chunk（体内无文件名 → hash 无环），再渲染内嵌 f/d 映射的 entry。
fn emit_chunks(
    bodies: &[(u32, Arc<String>)],
    g: &ChunkGraph,
    entry_id: u32,
    mut runtime: SplitRuntime<'_>,
    public_path: &str,
    hashed: bool,
    async_ids: &FxHashSet<u32>,
    runtime_names_by_id: &FxHashMap<u32, GeneratedModuleRuntimeNames>,
    style_files: &BTreeMap<u32, Vec<String>>,
    has_runtime_imports: bool,
    has_shared_imports: bool,
    federation_entry_export: Option<&(String, String)>,
    federation_entry_export_build_scoped: bool,
    federation_expose_roots: &[(String, String)],
    component_factories: bool,
    mut chunk_placements: Option<&mut FxHashMap<u32, Vec<BodyPlacement>>>,
) -> (Vec<OutputChunk>, usize, Option<isolated_chunks::Delivery>) {
    let body_of: FxHashMap<u32, &Arc<String>> = bodies.iter().map(|(id, b)| (*id, b)).collect();
    let runtime_capabilities = union_runtime_capabilities(runtime_names_by_id.values());
    let expose_of_chunk = federation_chunk_exposes(g, federation_expose_roots);

    // 1. 非 entry chunk 先行渲染 + hash（chunk 间只引用数字 id，互相独立）。
    let mut file_of: BTreeMap<u32, String> = BTreeMap::new();
    let mut nonentry: Vec<OutputChunk> = Vec::new();
    for plan in &g.chunks {
        if plan.id == 0 {
            continue;
        }
        let (entries, mut placements) = render_module_entries(
            &plan.modules,
            &body_of,
            async_ids,
            runtime_names_by_id,
            &runtime,
        );
        let federation_container = federation_entry_export_build_scoped
            .then(|| federation_entry_export.map(|(container, _)| container.as_str()))
            .flatten();
        let (code, entries_offset) = match &mut runtime {
            SplitRuntime::Global(_) if component_factories => {
                federation_factories::registration(plan.id, entry_id, &entries)
            }
            SplitRuntime::Global(token) => {
                render_async_chunk(token, plan.id, &entries, federation_container)
            }
            SplitRuntime::Isolated(loader) => loader.render_chunk(plan.id, &entries, &placements),
        };
        if let Some(slot) = chunk_placements.as_deref_mut() {
            for placement in &mut placements {
                placement.generated_offset += entries_offset;
            }
            slot.insert(plan.id, placements);
        }
        let file = chunk_filename(
            &plan.name,
            &code,
            hashed,
            matches!(runtime, SplitRuntime::Isolated(_)),
        );
        file_of.insert(plan.id, file.clone());
        nonentry.push(OutputChunk {
            name: plan.name.clone(),
            file_name: file,
            code,
            kind: plan.kind,
            is_entry: false,
            chunk_id: plan.id,
            module_ids: plan.modules.clone(),
            imports: Vec::new(),         // 回填于下
            dynamic_imports: Vec::new(), // 回填于下
            styles: style_files.get(&plan.id).cloned().unwrap_or_default(),
            source_map: None, // requested maps are merged after every chunk has its final file name
        });
    }
    // 回填非 entry chunk 的静态依赖文件名。
    for c in &mut nonentry {
        if let Some(deps) = g.chunk_deps.get(&c.chunk_id) {
            c.imports = deps
                .iter()
                .filter_map(|d| file_of.get(d).cloned())
                .collect();
        }
        if let Some(targets) = g.chunk_dynamic_deps.get(&c.chunk_id) {
            c.dynamic_imports = targets
                .iter()
                .filter_map(|target| file_of.get(target).cloned())
                .collect();
        }
    }

    // 2. 渲染 entry chunk（内嵌 f/d 映射，引用非 entry 的文件名）。
    let entry_plan = g.chunks.iter().find(|c| c.id == 0).expect("entry chunk");
    let (entries, mut placements) = render_module_entries(
        &entry_plan.modules,
        &body_of,
        async_ids,
        runtime_names_by_id,
        &runtime,
    );
    let delivery = match &runtime {
        SplitRuntime::Global(_) => None,
        SplitRuntime::Isolated(plan) => Some(plan.delivery(
            &nonentry,
            public_path,
            style_files.get(&0).map_or(&[], Vec::as_slice),
        )),
    };
    let (code, entries_offset) = if component_factories {
        federation_factories::registration(0, entry_id, &entries)
    } else {
        render_entry_chunk(
            &runtime,
            entry_id,
            public_path,
            delivery.as_ref(),
            &file_of,
            &g.chunk_deps,
            style_files,
            &json_expose_map(&expose_of_chunk),
            &entries,
            &runtime_capabilities,
            has_runtime_imports,
            has_shared_imports,
            federation_entry_export,
            federation_entry_export_build_scoped,
        )
    };
    if let Some(slot) = chunk_placements {
        for placement in &mut placements {
            placement.generated_offset += entries_offset;
        }
        slot.insert(0, placements);
    }
    let file = chunk_filename(
        &entry_plan.name,
        &code,
        hashed,
        matches!(runtime, SplitRuntime::Isolated(_)),
    );
    let entry = OutputChunk {
        name: entry_plan.name.clone(),
        file_name: file,
        code,
        kind: ChunkKind::Initial,
        is_entry: true,
        chunk_id: 0,
        module_ids: entry_plan.modules.clone(),
        imports: Vec::new(),
        dynamic_imports: g
            .chunk_dynamic_deps
            .get(&0)
            .into_iter()
            .flatten()
            .filter_map(|target| file_of.get(target).cloned())
            .collect(),
        styles: style_files.get(&0).cloned().unwrap_or_default(),
        source_map: None, // requested maps are merged after every chunk has its final file name
    };

    // 3. 按 chunk id 升序组装。
    let mut chunks = vec![entry];
    chunks.extend(nonentry);
    chunks.sort_by_key(|c| c.chunk_id);
    let entry_chunk = chunks.iter().position(|c| c.chunk_id == 0).unwrap();
    (chunks, entry_chunk, delivery)
}

/// entry chunk：启动运行时，安装映射和入口工厂，再运行入口并导出。
fn render_entry_chunk(
    runtime: &SplitRuntime<'_>,
    entry_id: u32,
    public_path: &str,
    delivery: Option<&isolated_chunks::Delivery>,
    files: &BTreeMap<u32, String>,
    dependencies: &FxHashMap<u32, Vec<u32>>,
    styles: &BTreeMap<u32, Vec<String>>,
    x_map: &str,
    entries: &str,
    runtime_capabilities: &GeneratedModuleRuntimeCapabilities,
    has_runtime_imports: bool,
    has_shared_imports: bool,
    federation_entry_export: Option<&(String, String)>,
    federation_entry_export_build_scoped: bool,
) -> (String, usize) {
    // 分割 runtime 跨 chunk 处理未知模块形态，必须使用 codegen 保留的 ESM marker；不能用
    // `default` 自有键猜测，因为合法 CJS 也可能导出 `{ default: value }`。
    let interop_star = interop_star_helper("interopStar", false);
    let mut out = match runtime {
        SplitRuntime::Global(token) => {
            // Only scoped containers install the asset context on this runtime.
            let scoped = federation_entry_export_build_scoped && federation_entry_export.is_some();
            let preload = !scoped
                && (dependencies.values().any(|deps| !deps.is_empty())
                    || styles
                        .iter()
                        .any(|(&id, files)| id != 0 && !files.is_empty()));
            let mut out = RUNTIME_ENTRY_PRELUDE
                .replace(
                    "__WAKE_PRELOAD_ASSETS__",
                    if preload { PRELOAD_ASSETS } else { "" },
                )
                .replace(
                    "__WAKE_FEDERATED_PREFLIGHT__",
                    if scoped { FEDERATED_PREFLIGHT } else { "" },
                )
                .replace(
                    "__WAKE_FEDERATED_SCRIPT__",
                    if scoped { FEDERATED_SCRIPT } else { "" },
                )
                .replace(
                    "__WAKE_FEDERATED_CONTEXT__",
                    if scoped { FEDERATED_CONTEXT } else { "" },
                )
                .replace(
                    "__WAKE_FEDERATED_STYLE__",
                    if scoped { FEDERATED_STYLE } else { "" },
                )
                .replace("__WAKE_NS__", token)
                .replace("__WAKE_INTEROP_STAR__", &interop_star);
            if federation_entry_export_build_scoped
                && let Some((container, _)) = federation_entry_export
            {
                out = scope_federation_entry_runtime(out, token, container);
                out.insert_str(0, VERIFIED_MODULE_HEADER);
                out.push_str("__wake__.federation = __wake_federation_asset_context__;\n");
            }
            out
        }
        SplitRuntime::Isolated(_) => delivery.unwrap().prelude.clone(),
    };
    append_typed_runtime_services(
        &mut out,
        "__wake_require__",
        "g",
        runtime_capabilities,
        RuntimeLayout::Split,
    );
    if has_runtime_imports {
        append_federation_runtime_bridge(
            &mut out,
            "__wake_require__",
            "g",
            federation_entry_export_build_scoped,
            false,
        );
    }
    if has_shared_imports && let Some((container, _)) = federation_entry_export {
        append_federation_shared_bridge(
            &mut out,
            "__wake_require__",
            "g",
            container,
            federation_entry_export_build_scoped,
            false,
        );
    }
    // 配置的 `publicPath` 注入运行时（`loadFile` 用它拼 chunk URL）：子路径部署下动态 import()
    // 才不会按当前页面 URL 相对解析而 404。写在 prelude 之后而非其对象字面量里——registry 可能
    // 已由同 token 的先前加载建好（`g.__WAKE_NS__ || (...)`），字面量那次不会再跑。
    if matches!(runtime, SplitRuntime::Global(_)) {
        if federation_entry_export_build_scoped {
            out.push_str("__wake__.publicPath = new URL(\".\", __wake_federation_asset_context__.sourceUrl || import.meta.url).href;\n");
        } else if federation_entry_export.is_some() {
            out.push_str("__wake__.publicPath = typeof document !== \"undefined\" && document.currentScript ? new URL(\".\", document.currentScript.src).href : \"./\";\n");
        } else {
            out.push_str("__wake__.publicPath = ");
            push_js_string(&mut out, public_path);
            out.push_str(";\n");
        }
        let f_map = json_file_map(files);
        let d_map = json_deps_map(dependencies);
        let s_map = json_styles_map(styles);
        out.push_str(&format!("__wake__.f = {f_map};\n"));
        out.push_str(&format!("Object.assign(__wake__.d, {d_map});\n"));
        out.push_str(&format!("Object.assign(__wake__.s, {s_map});\n"));
        out.push_str(&format!("Object.assign(__wake__.x, {x_map});\n"));
        out.push_str("__wake__.markLoaded(0);\n");
    }
    out.push_str("__wake__.register({\n");
    let entries_offset = out.len();
    out.push_str(entries);
    out.push_str("});\n");
    out.push_str(&format!(
        "var __wake_entry__ = __wake__.require({});\n",
        runtime.module_key(entry_id)
    ));
    if let Some((container, expose)) = federation_entry_export {
        append_federation_expose_export(
            &mut out,
            "g",
            "__wake_entry__",
            container,
            expose,
            federation_entry_export_build_scoped,
            false,
        );
    } else {
        out.push_str(
            "if (typeof module !== \"undefined\" && module.exports) module.exports = __wake_entry__;\n",
        );
        out.push_str("else g.__wake_entry__ = __wake_entry__;\n");
    }
    out.push_str(if delivery.is_some() {
        "});\n"
    } else {
        "})();\n"
    });
    (out, entries_offset)
}

/// async/shared chunk：接入当前 build 的 registry + register 模块 + markLoaded。
fn render_async_chunk(
    token: &str,
    this_chunk_id: u32,
    entries: &str,
    federation_container: Option<&str>,
) -> (String, usize) {
    let mut out = RUNTIME_ASYNC_PRELUDE.replace("__WAKE_NS__", token);
    if let Some(container) = federation_container {
        out = scope_federation_async_runtime(out, token, container);
        out.insert_str(0, VERIFIED_MODULE_HEADER);
    }
    out.push_str("__wake__.register({\n");
    let entries_offset = out.len();
    out.push_str(entries);
    out.push_str("});\n");
    out.push_str(&format!("__wake__.markLoaded({this_chunk_id});\n"));
    out.push_str("})();\n");
    (out, entries_offset)
}

/// `{ 1: "lazy.abcd.js", 2: "shared.efgh.js" }`（chunk id 升序）。
fn json_file_map(file_of: &BTreeMap<u32, String>) -> String {
    let mut s = String::from("{");
    for (i, (cid, file)) in file_of.iter().enumerate() {
        if i > 0 {
            s.push(',');
        }
        s.push_str(&format!(" {cid}: {file:?}"));
    }
    s.push_str(" }");
    s
}

/// `{ 2: [1], 3: [1] }`（chunk id 升序，仅含非空依赖的非 entry chunk）。
fn json_deps_map(chunk_deps: &FxHashMap<u32, Vec<u32>>) -> String {
    let sorted: BTreeMap<u32, &Vec<u32>> = chunk_deps
        .iter()
        .filter(|(cid, deps)| **cid != 0 && !deps.is_empty())
        .map(|(c, d)| (*c, d))
        .collect();
    let mut s = String::from("{");
    for (i, (cid, deps)) in sorted.iter().enumerate() {
        if i > 0 {
            s.push(',');
        }
        let arr: Vec<String> = deps.iter().map(|d| d.to_string()).collect();
        s.push_str(&format!(" {cid}: [{}]", arr.join(", ")));
    }
    s.push_str(" }");
    s
}

/// `{ 1: ["lazy.abcd.css"] }` (chunk id ascending; entry CSS is loaded by HTML).
fn json_styles_map(style_files: &BTreeMap<u32, Vec<String>>) -> String {
    let mut output = String::from("{");
    let mut first = true;
    for (chunk_id, files) in style_files.iter().filter(|(chunk_id, _)| **chunk_id != 0) {
        if !first {
            output.push(',');
        }
        first = false;
        let files = files
            .iter()
            .map(|file| format!("{file:?}"))
            .collect::<Vec<_>>()
            .join(", ");
        output.push_str(&format!(" {chunk_id}: [{files}]"));
    }
    output.push_str(" }");
    output
}

/// `{ 1: "./Alpha", 3: "./Beta" }` for chunks owned by exactly one expose.
fn json_expose_map(exposes: &BTreeMap<u32, String>) -> String {
    let mut output = String::from("{");
    for (index, (chunk, expose)) in exposes.iter().filter(|(chunk, _)| **chunk != 0).enumerate() {
        if index != 0 {
            output.push(',');
        }
        output.push_str(&format!(" {chunk}: "));
        push_js_string(&mut output, expose);
    }
    output.push_str(" }");
    output
}

/// 内容 hash 文件名 `[name].[hash8].js`（关闭 hash 则 `[name].js`）。
fn chunk_filename(name: &str, code: &str, hashed: bool, isolated: bool) -> String {
    if isolated {
        format!("{name}.{}.js", crate::loader::digest128(code.as_bytes()))
    } else if hashed {
        format!("{name}.{}.js", hash8(code))
    } else {
        format!("{name}.js")
    }
}

/// 内容 hash：xxh3 低 32 位 → 8 hex。
fn hash8(s: &str) -> String {
    format!("{:08x}", xxhash_rust::xxh3::xxh3_64(s.as_bytes()) as u32)
}

/// 构建命名空间 token（隔离同进程多 bundle 的全局 registry）。
///
/// Entry path + module count is insufficient for immutable federation builds: two revisions with
/// the same graph shape would reuse the first revision's registered factories. Include every
/// emitted body fingerprint so byte-different builds cannot share a registry, while identical
/// builds intentionally retain one execution instance.
fn build_token(entry_norm: &Path, bodies: &[(u32, Arc<String>)]) -> String {
    let mut s = path_to_slash(entry_norm);
    for (id, body) in bodies {
        s.push('#');
        s.push_str(&id.to_string());
        s.push(':');
        s.push_str(&hash8(body));
    }
    format!("__wake_{}__", hash8(&s))
}

// Hint only requests that would otherwise wait. Real elements still own
// stylesheet order, script execution, failures and retries.
const PRELOAD_ASSETS: &str = r#"    if (!W.nreq && typeof document !== "undefined" && W.f[cid] != null &&
        (deps.length || (W.s[cid] && W.s[cid].length))) {
      var preload = function (file, as) {
        try {
          var hint = document.createElement("link");
          if (!hint.relList || !hint.relList.supports || !hint.relList.supports("preload")) return;
          hint.rel = "preload"; hint.as = as; hint.href = W.publicPath + file;
          var links = document.querySelectorAll && document.querySelectorAll('link[rel="preload"][as="' + as + '"]');
          if (links && Array.prototype.some.call(links, function (link) { return link.href === hint.href; })) return;
          hint.onload = hint.onerror = function () { hint.remove(); };
          (document.head || document.getElementsByTagName("head")[0] || document.documentElement).appendChild(hint);
        } catch (_) {}
      };
      preload(W.f[cid], "script");
      if (deps.length) (W.s[cid] || []).forEach(function (file) {
        if (!stylePromises[file]) preload(file, "style");
      });
    }
"#;

// The v1 browser transport checks this signed prefix before using an object URL.
// Older modules can depend on import.meta.url being their original HTTPS address.
const VERIFIED_MODULE_HEADER: &str = "/* wake:verified-module.v1 */\n";

// Only W.d contains prerequisites of this import. The manifest also lists
// unrelated and nested imports. Keep ensure as the sole owner of native loads.
const FEDERATED_PREFLIGHT: &str = r#"    var broker = g[Symbol.for("wake.federation.v1")];
    if (!chunkPromises[cid] && W.federation && !W.federation.developmentLocal &&
        broker && typeof broker.preflightFederatedAsset === "function") {
      var seen = new Set(), checks = [];
      var visit = function (chunk) {
        if (chunkPromises[chunk] || seen.has(chunk)) return;
        seen.add(chunk);
        (W.d[chunk] || []).forEach(visit);
        var check = function (file, kind) {
          checks.push(broker.preflightFederatedAsset({ name: W.federation.name, buildId: W.federation.buildId,
            expose: W.x[chunk], fileName: file, kind: kind }));
        };
        (W.s[chunk] || []).forEach(function (file) { if (!stylePromises[file]) check(file, "css"); });
        if (W.f[chunk] != null) check(W.f[chunk], "javascript");
      };
      visit(cid);
      return Promise.all(checks).then(function () { return ensure(cid); }).then(function () { return nsOf(require(id)); });
    }
"#;

const FEDERATED_SCRIPT: &str = r#"    var localDevelopment = W.federation && W.federation.developmentLocal === true && expose === undefined;
    if (W.federation && !localDevelopment) {
      var broker = g[Symbol.for("wake.federation.v1")];
      if (!broker || typeof broker.loadFederatedAsset !== "function") {
        var runtimeError = new Error("wake federation runtime cannot load an integrity-bound chunk");
        runtimeError.code = "FED_RUNTIME_ABI";
        return Promise.reject(runtimeError);
      }
      return broker.loadFederatedAsset({ name: W.federation.name, buildId: W.federation.buildId,
                                         expose: expose, fileName: file, kind: "javascript" });
    }
"#;

const FEDERATED_CONTEXT: &str = r#"      if (localDevelopment) {
        url = new URL(file, W.publicPath).href;
        var contexts = g[Symbol.for("wake.federation.asset-contexts.v1")];
        if (!(contexts instanceof Map)) {
          var contextError = new Error("wake federation development asset context registry is unavailable");
          contextError.code = "FED_RUNTIME_ABI";
          rej(contextError); return;
        }
        contexts.set(url, Object.freeze({ name: W.federation.name, buildId: W.federation.buildId,
          generation: W.federation.generation, fileName: file, kind: "javascript", developmentLocal: true }));
        s.type = "module";
      }
"#;

const FEDERATED_STYLE: &str = r#"    var localDevelopment = W.federation && W.federation.developmentLocal === true && expose === undefined;
    if (W.federation && !localDevelopment) {
      var broker = g[Symbol.for("wake.federation.v1")];
      if (!broker || typeof broker.loadFederatedAsset !== "function") {
        var runtimeError = new Error("wake federation runtime cannot load an integrity-bound style");
        runtimeError.code = "FED_RUNTIME_ABI";
        return Promise.reject(runtimeError);
      }
      var federatedStyle = broker.loadFederatedAsset({ name: W.federation.name,
        buildId: W.federation.buildId, expose: expose, fileName: file, kind: "css" });
      stylePromises[file] = federatedStyle;
      federatedStyle.catch(function () { if (stylePromises[file] === federatedStyle) delete stylePromises[file]; });
      return federatedStyle;
    }
"#;

/// entry chunk 运行时前半（`__WAKE_NS__` 为 emit 期替换的构建 token）。开放函数体，由 tail 收尾。
const RUNTIME_ENTRY_PRELUDE: &str = r#"(function () {
"use strict";
var g = typeof globalThis !== "undefined" ? globalThis
      : typeof self !== "undefined" ? self
      : typeof window !== "undefined" ? window : this;
var __wake__ = g.__WAKE_NS__ || (g.__WAKE_NS__ = (function () {
  var modules = {}, cache = {}, chunkPromises = {}, stylePromises = {};
  var W = { m: modules, c: cache, p: chunkPromises, f: {}, d: {}, s: {}, x: {},
            publicPath: "", nreq: null, ndir: ".", npath: null };
  function require(id) {
    var hit = cache[id];
    if (hit) return hit.p || hit.exports;
    var module = { exports: {} };
    cache[id] = module;
    var fac = modules[id];
    if (!fac) throw new Error("wake: module " + id + " not registered");
    var r = fac.call(module.exports, module, module.exports, require);
    // 顶层 await：async 模块的工厂返回 Promise → 缓存并返回它，导入方 await 后得到最终 exports。
    if (r && typeof r.then === "function") {
      module.p = r.then(function () { return module.exports; });
      return module.p;
    }
    return module.exports;
  }
  __WAKE_INTEROP_STAR__
  function register(mods) { for (var k in mods) if (!modules[k]) modules[k] = mods[k]; }
  function markLoaded(cid) { if (!chunkPromises[cid]) chunkPromises[cid] = Promise.resolve(); }
  function loadFile(file, expose) {
    if (W.nreq) {
      return new Promise(function (res, rej) {
        try { W.nreq(W.npath.resolve(W.ndir, file)); res(); } catch (e) { rej(e); }
      });
    }
__WAKE_FEDERATED_SCRIPT__    return new Promise(function (res, rej) {
      var s = document.createElement("script");
      var url = W.publicPath + file;
__WAKE_FEDERATED_CONTEXT__      s.src = url; s.async = true;
      s.onload = function () { res(); };
      s.onerror = function () { rej(new Error("wake: failed to load chunk " + file)); };
      (document.head || document.getElementsByTagName("head")[0] || document.documentElement).appendChild(s);
    });
  }
  function loadStyle(file, expose) {
    if (stylePromises[file]) return stylePromises[file];
    if (W.nreq || typeof document === "undefined") return Promise.resolve();
__WAKE_FEDERATED_STYLE__    var p = new Promise(function (res, rej) {
      var link = document.createElement("link");
      link.rel = "stylesheet"; link.href = W.publicPath + file;
      link.onload = function () { res(); };
      link.onerror = function () { rej(new Error("wake: failed to load style " + file)); };
      (document.head || document.getElementsByTagName("head")[0] || document.documentElement).appendChild(link);
    });
    stylePromises[file] = p;
    p.catch(function () { if (stylePromises[file] === p) delete stylePromises[file]; });
    return p;
  }
  function ensure(cid) {
    if (chunkPromises[cid]) return chunkPromises[cid];
    var deps = W.d[cid] || [];
    var expose = W.x[cid];
__WAKE_PRELOAD_ASSETS__    var p = Promise.all(deps.map(ensure)).then(function () {
      return Promise.all((W.s[cid] || []).map(function (file) { return loadStyle(file, expose); }));
    }).then(function () {
      var file = W.f[cid];
      if (file == null) throw new Error("wake: unknown chunk " + cid);
      return loadFile(file, expose);
    });
    chunkPromises[cid] = p;
    p.catch(function () { if (chunkPromises[cid] === p) delete chunkPromises[cid]; });
    return p;
  }
  // async 模块的 require 返回 Promise，需先解包再取命名空间（同步模块保持原时序）。
  function nsOf(m) { return m && typeof m.then === "function" ? m.then(interopStar) : interopStar(m); }
  function dynImport(cid, id) {
    if (cid == null) return Promise.resolve(nsOf(require(id)));
__WAKE_FEDERATED_PREFLIGHT__    return ensure(cid).then(function () { return nsOf(require(id)); });
  }
  require.import = dynImport;
  W.require = require; W.register = register; W.markLoaded = markLoaded;
  W.ensure = ensure;
  return W;
})());
if (typeof process !== "undefined" && process.versions && process.versions.node && typeof require !== "undefined") {
  __wake__.nreq = require;
  __wake__.ndir = (typeof __dirname !== "undefined") ? __dirname : ".";
  __wake__.npath = require("path");
}
var __wake_require__ = __wake__.require;
"#;

/// async/shared chunk 运行时前半（接入已建 registry）。开放函数体，由 render 收尾。
const RUNTIME_ASYNC_PRELUDE: &str = r#"(function () {
"use strict";
var g = typeof globalThis !== "undefined" ? globalThis
      : typeof self !== "undefined" ? self
      : typeof window !== "undefined" ? window : this;
var __wake__ = g.__WAKE_NS__;
if (!__wake__) throw new Error("wake: runtime not initialized (entry chunk must load first)");
var __wake_require__ = __wake__.require;
"#;

/// Return the BFS id and whether this is the first edge to the module.
fn assign_id(
    module_to_id: &mut FxHashMap<ModuleIdentity, u32>,
    next_id: &mut u32,
    identity: ModuleIdentity,
) -> (u32, bool) {
    use std::collections::hash_map::Entry;
    match module_to_id.entry(identity) {
        Entry::Occupied(entry) => (*entry.get(), false),
        Entry::Vacant(entry) => {
            let id = *next_id;
            *next_id += 1;
            entry.insert(id);
            (id, true)
        }
    }
}
