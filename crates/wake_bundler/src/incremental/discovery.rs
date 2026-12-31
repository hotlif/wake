//! Compute file facts in dependency-ready order. The existing BFS driver is
//! the only owner of module IDs, diagnostics, and cache publication.
use super::*;
use std::ops::ControlFlow;
use std::sync::OnceLock;
use wake_dataflow_engine::worker::{
    flow::{Flow, readers},
    frontier::{Frontier, Policy},
};

pub(super) struct File {
    pub loaded: Arc<Loaded>,
    pub key: u64,
    pub cell: Vc<Content>,
    pub parsed: Box<ParsedLayerResult>,
    #[cfg(test)]
    resolver_dispatched: bool,
}

impl IncrementalBundler {
    pub(super) fn accept_discovered(
        &mut self,
        id: u32,
        path: PathBuf,
        resolution: FederationResolutionContext,
        file: ReadyFile,
        requests: &mut usize,
    ) -> LoadedResult {
        let (loaded, fresh) = match file {
            Ok((discovered, file)) => {
                // Path matching normalizes separators and dot components.
                // Preserve the issuer's exact spelling for watcher aliases.
                let key = if path.as_os_str() == discovered.as_os_str() {
                    discovered
                } else {
                    path.clone()
                };
                self.load_cache
                    .insert(&self.resolution_environment, key, file.loaded.clone());
                *requests += file.parsed.edges.len();
                (
                    Ok(file.loaded),
                    Some((file.key, file.cell, Some(file.parsed))),
                )
            }
            Err(error) => (Err(error), None),
        };
        (id, path, loaded, resolution, fresh)
    }
}

type ReadyFile = std::io::Result<(PathBuf, File)>;
type BatchItem = (PathBuf, std::io::Result<File>);
type Batch = Vec<BatchItem>;

/// Path identity drives computation. The host consumes completed facts
/// only when a deterministic BFS slot is ready for publication.
#[derive(Default)]
pub(super) struct Files {
    ready: FxHashMap<PathBuf, std::io::Result<File>>,
    // Keep at most one in-order tail, using the producer's original buffer.
    tail: std::vec::IntoIter<BatchItem>,
    stream: Option<Frontier<Batch>>,
    window: Option<Window>,
    trace: Option<HeadTrace>,
}

#[cfg(test)]
thread_local! {
    pub(super) static ORDERED_ITEMS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

// Each edge holds its own result until its BFS turn. Workers never
// wait for a predecessor or for credits from another shard.
struct Window {
    work: Arc<Discovery>,
    compute: Arc<Executor>,
    pending: std::collections::VecDeque<Flow<Batch>>,
    queued: usize,
    capacity: usize,
    width: usize,
    policy: Policy,
    credits: Arc<std::sync::atomic::AtomicUsize>,
    mode: Mode,
}

#[derive(PartialEq)]
enum Mode {
    Discovering,
    Ordered,
    Fallback,
}

impl Drop for Window {
    fn drop(&mut self) {
        // The host may unwind while a read/parse/resolve chain is in flight.
        for job in self.pending.drain(..) {
            let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| job.finish()));
        }
    }
}

// Count only a missing first slot. A nonempty prefix never waits. Elapsed
// time includes processing out-of-order deliveries and returning credits.
#[derive(Default, Debug)]
struct HeadTrace {
    heads: usize,
    missing: usize,
    bypassed: usize,
    peak_ready: usize,
    peak_window: usize,
    ordered: usize,
    total: std::time::Duration,
    longest: std::time::Duration,
}

impl Files {
    pub(super) const MIN_WINDOW: usize = 128;

    // Recursive work may run out partway through a very wide layer. Once
    // drained, check the remaining suffix once, even if it needs fallback.
    pub(super) fn select_page(&mut self, new_layer: bool, eligible: impl FnOnce() -> bool) {
        let Some(window) = &mut self.window else {
            return;
        };
        if new_layer {
            debug_assert_eq!(window.queued, 0);
            window.mode = Mode::Discovering;
        }
        if window.mode == Mode::Discovering && self.stream.is_none() && self.tail.len() == 0 {
            window.mode = if eligible() {
                Mode::Ordered
            } else {
                Mode::Fallback
            };
        }
    }

    pub(super) fn refill<'a>(&mut self, remaining: usize, path: impl Fn(usize) -> &'a Path) {
        if self.tail.len() != 0 {
            return;
        }
        let Some(window) = self.window.as_mut().filter(|w| w.mode == Mode::Ordered) else {
            return;
        };
        if !window.pending.is_empty() && window.work.staged.full(window.policy.buffer_bytes) {
            return;
        }
        let capacity = if window.work.staged.full(window.policy.buffer_bytes) {
            1
        } else if window.pending.len() < window.capacity {
            match io_budget::current() {
                io_budget::Pressure::Normal => window.capacity,
                io_budget::Pressure::Elevated => window.capacity.div_ceil(2),
                io_budget::Pressure::Critical => 1,
            }
        } else {
            return;
        };
        let remaining = remaining.min(capacity * window.policy.max_items);
        while window.queued < remaining && window.pending.len() < capacity {
            let mut end = (window.queued + window.width).min(remaining);
            // A recursive result can belong to a much later BFS layer.
            // Count its position but never enqueue a second read. Split
            // runs at holes so the tail always matches consecutive slots.
            if !self.ready.is_empty()
                && let Some(hit) = (window.queued..end).find(|&i| self.ready.contains_key(path(i)))
            {
                if hit == window.queued {
                    window.queued += 1;
                    continue;
                }
                end = hit;
            }
            let paths = (window.queued..end).map(|i| path(i).to_owned()).collect();
            window
                .pending
                .push_back(window.work.launch(paths, &window.compute));
            window.queued = end;
        }
        if let Some(trace) = &mut self.trace {
            trace.peak_window = trace.peak_window.max(window.queued);
        }
    }

    fn take_entry(
        ready: &mut FxHashMap<PathBuf, std::io::Result<File>>,
        path: &Path,
    ) -> Option<ReadyFile> {
        let (key, result) = ready.remove_entry(path)?;
        Some(result.map(|file| (key, file)))
    }

    fn accept_batch(
        ready: &mut FxHashMap<PathBuf, std::io::Result<File>>,
        tail: &mut std::vec::IntoIter<BatchItem>,
        batch: Batch,
        target: Option<&Path>,
    ) -> Option<ReadyFile> {
        if let Some(path) = target
            && let Some((first, _)) = batch.first()
            && first.as_os_str() == path.as_os_str()
        {
            debug_assert_eq!(tail.len(), 0);
            *tail = batch.into_iter();
            let (key, result) = tail.next()?;
            return Some(result.map(|file| (key, file)));
        }
        ready.extend(batch);
        Self::take_entry(ready, target?)
    }

    // Limit speculative consumption. Each completed batch is indivisible.
    const READY_LIMIT: usize = 1024;

    // Frontier::ready limits this turn even if each completed batch
    // immediately admits another one. Stop earlier when the next slot fills.
    fn drain_until(&mut self, target: Option<&Path>) -> Option<ReadyFile> {
        if self.ready.len() + self.tail.len() >= Self::READY_LIMIT {
            return None;
        }
        for batch in self.stream.as_mut()?.ready() {
            if let Some(file) = Self::accept_batch(&mut self.ready, &mut self.tail, batch, target) {
                return Some(file);
            }
            if self.ready.len() + self.tail.len() >= Self::READY_LIMIT {
                break;
            }
        }
        None
    }

    /// Consume each discovered file exactly once. Never probe it again
    /// while constructing the ordered load slots. An empty prefix signals
    /// that normal loading must take over for an undiscovered bridge.
    pub(super) fn take_ready(&mut self, path: &Path, prefix: usize) -> Option<ReadyFile> {
        let file = self.take_slot(path, prefix);
        if let Some(trace) = &mut self.trace {
            trace.peak_ready = trace.peak_ready.max(self.ready.len() + self.tail.len());
        }
        if let (Some(Ok((_, file))), Some(window)) = (&file, &self.window) {
            window.work.staged.consume(file.loaded.source.len());
        }
        if file.is_some()
            && let Some(stream) = &mut self.stream
            && let Some(window) = &self.window
        {
            // A returned file and keys rejected by shard deduplication
            // no longer occupy the speculative window.
            window
                .credits
                .fetch_add(1 + stream.take_duplicates(), Ordering::Relaxed);
        }
        file
    }

    fn take_slot(&mut self, path: &Path, prefix: usize) -> Option<ReadyFile> {
        if let Some((first, _)) = self.tail.as_slice().first()
            && first.as_os_str() == path.as_os_str()
        {
            let (key, result) = self.tail.next()?;
            return Some(result.map(|file| (key, file)));
        }
        if let Some(window) = self.window.as_mut().filter(|w| w.mode == Mode::Ordered) {
            debug_assert_eq!(self.tail.len(), 0);
            if !self.ready.is_empty()
                && let Some(file) = Self::take_entry(&mut self.ready, path)
            {
                window.queued -= 1;
                return Some(file);
            }
            let ready = window.pending.front()?.is_ready();
            if prefix != 0 && !ready {
                return None;
            }
            let start = (!ready && self.trace.is_some()).then(std::time::Instant::now);
            let batch = window.pending.pop_front()?.finish();
            window.queued -= batch.len();
            // Adapt future reads to source size without a metadata pass.
            let bytes: usize = batch
                .iter()
                .filter_map(|(_, file)| file.as_ref().ok())
                .map(|file| file.loaded.source.len())
                .sum();
            window.width = window.policy.width(bytes / batch.len());
            #[cfg(test)]
            ORDERED_ITEMS.set(ORDERED_ITEMS.get() + batch.len());
            if let Some(trace) = &mut self.trace {
                trace.ordered += batch.len();
                if let Some(start) = start {
                    let elapsed = start.elapsed();
                    trace.heads += 1;
                    trace.total += elapsed;
                    trace.longest = trace.longest.max(elapsed);
                }
            }
            self.tail = batch.into_iter();
            let (key, result) = self.tail.next()?;
            debug_assert_eq!(key.as_os_str(), path.as_os_str());
            return Some(result.map(|file| (key, file)));
        }
        // Other shards can interleave with a sequential run. Keep the run
        // intact on a table hit. Before pulling another batch, index its
        // remainder once so later items and alternate spellings stay visible.
        if let Some(file) = Self::take_entry(&mut self.ready, path) {
            return Some(file);
        }
        if !self.tail.as_slice().is_empty() {
            self.ready.extend(std::mem::take(&mut self.tail));
            if let Some(file) = Self::take_entry(&mut self.ready, path) {
                return Some(file);
            }
        }
        // Give a short prefix one nonblocking turn to coalesce siblings.
        // Once we have a full batch, try just one completion per gap, and
        // only while the reorder buffer is below its low-water mark.
        if prefix >= 32 {
            if self.ready.len() + self.tail.len() >= Self::READY_LIMIT / 2 {
                return None;
            }
            let batch = self.stream.as_mut()?.ready().next()?;
            return Self::accept_batch(&mut self.ready, &mut self.tail, batch, Some(path));
        }
        if prefix != 0 {
            return self.drain_until(Some(path));
        }
        let stream = self.stream.as_mut()?;
        let start = self
            .trace
            .as_ref()
            .map(|_| (std::time::Instant::now(), stream.stats().batches));
        loop {
            // With no prefix we must reach the head. Its job can be queued
            // behind the very batches we need to drain to release credits.
            let Some(batch) = stream.next_finished() else {
                if let (Some(trace), Some((start, before))) = (&mut self.trace, start) {
                    let elapsed = start.elapsed();
                    trace.heads += 1;
                    trace.missing += 1;
                    trace.bypassed += stream.stats().batches - before;
                    trace.total += elapsed;
                    trace.longest = trace.longest.max(elapsed);
                    eprintln!("[wake-frontier] {:?}", stream.stats());
                }
                if let Some(window) = &self.window {
                    window
                        .credits
                        .fetch_add(stream.take_duplicates(), Ordering::Relaxed);
                }
                self.stream = None;
                return None;
            };
            if let Some(file) =
                Self::accept_batch(&mut self.ready, &mut self.tail, batch, Some(path))
            {
                if let (Some(trace), Some((start, before))) = (&mut self.trace, start) {
                    let elapsed = start.elapsed();
                    trace.heads += 1;
                    trace.bypassed += stream.stats().batches - before - 1;
                    trace.total += elapsed;
                    trace.longest = trace.longest.max(elapsed);
                }
                return Some(file);
            }
        }
    }

    pub(super) fn scan_pressure(&mut self) -> bool {
        if let Some(window) = self.window.as_ref().filter(|w| w.mode == Mode::Ordered) {
            // Publication must still wait for the head, but a completed
            // sibling shows that the pipeline is making progress. Check
            // readiness without claiming results or returning any credit.
            return self.tail.len() == 0
                && !window.pending.is_empty()
                && !window.pending.iter().any(Flow::is_ready);
        }
        self.drain_until(None);
        self.stream.as_ref().is_some_and(|s| {
            !s.under_pressure() && self.ready.len() + self.tail.len() < Self::READY_LIMIT / 2
        })
    }
}

pub(super) type ReadBatch<K> = Vec<(K, std::io::Result<Arc<Loaded>>)>;

/// A single IO boundary for discovered keys, ordinary BFS misses and
/// invalidated modules. The caller owns the key and its publication order.
pub(super) struct ModuleReads {
    fs: Arc<dyn FileSystem>,
    options: Arc<LoadOptions>,
    reads: Arc<AtomicU64>,
    io: Arc<Executor>,
    prefetched: Option<(PathBuf, Arc<Loaded>)>,
}
impl ModuleReads {
    pub(super) fn new(
        driver: &IncrementalBundler,
        options: Arc<LoadOptions>,
        prefetched: Option<(PathBuf, Arc<Loaded>)>,
    ) -> Arc<Self> {
        Arc::new(Self {
            fs: driver.fs.clone(),
            options,
            reads: driver.load_exec_count.clone(),
            io: readers(),
            prefetched,
        })
    }
    pub(super) fn batch<K: Send + 'static>(
        self: &Arc<Self>,
        keys: Vec<K>,
        path: fn(&K) -> &Path,
    ) -> Flow<ReadBatch<K>> {
        self.read_batch(keys, path, None)
    }

    fn read_batch<K: Send + 'static>(
        self: &Arc<Self>,
        keys: Vec<K>,
        path: fn(&K) -> &Path,
        ledger: Option<Arc<StagedSources>>,
    ) -> Flow<ReadBatch<K>> {
        let source = self.clone();
        self.io.start(move || {
            let mut count = 0;
            let result = keys
                .into_iter()
                .map(|key| {
                    let name = path(&key);
                    let loaded = if let Some((_, value)) =
                        source.prefetched.as_ref().filter(|(p, _)| p == name)
                    {
                        Ok(value.clone())
                    } else {
                        count += 1;
                        load_source(source.fs.as_ref(), name, &source.options).map(Arc::new)
                    };
                    // Account as soon as the read completes, including a
                    // slow remainder of this batch and a busy parse queue.
                    if let (Some(ledger), Ok(file)) = (&ledger, &loaded) {
                        ledger.produce(file.source.len());
                    }
                    (key, loaded)
                })
                .collect();
            source.reads.fetch_add(count, Ordering::Relaxed);
            result
        })
    }
}

// One ledger per discovery, shared by all producers and the BFS consumer.
// A source stays charged after the frontier message is dequeued, including
// unordered results, pending ordered batches and the tail. Cancelling the
// window drops the ledger with its producers. The limit is soft because the
// length is known only after reading and the next head must always progress.
#[derive(Default)]
struct StagedSources {
    bytes: std::sync::atomic::AtomicUsize,
    peak: std::sync::atomic::AtomicUsize,
    trace: bool,
}

impl StagedSources {
    fn produce(&self, bytes: usize) {
        let total = self.bytes.fetch_add(bytes, Ordering::Relaxed) + bytes;
        if self.trace {
            self.peak.fetch_max(total, Ordering::Relaxed);
        }
    }

    fn consume(&self, bytes: usize) {
        let before = self.bytes.fetch_sub(bytes, Ordering::Relaxed);
        debug_assert!(before >= bytes);
    }

    fn full(&self, limit: usize) -> bool {
        self.bytes.load(Ordering::Relaxed) >= limit
    }
}

struct Discovery {
    staged: Arc<StagedSources>,
    input: Arc<ModuleReads>,
    resolver: Arc<Resolver>,
    engine: Arc<Engine>,
    compiler: CompilerBackend,
    interner: Arc<Interner>,
    jsx: JsxRuntimeOptions,
    target: TargetEnv,
    fingerprint: u64,
    css_in_js: bool,
    resolutions: SharedResolutions,
    import_profile: &'static ResolutionProfile,
    require_profile: &'static ResolutionProfile,
}

/// Shared only for this discovery. Claim a key without doing filesystem
/// work under a table lock. Collisions bypass the slot, never the resolver.
struct SharedResolutions {
    capacity: usize,
    slots: OnceLock<Box<[OnceLock<ResolutionSlot>]>>,
}

struct ResolutionSlot {
    dir: PathBuf,
    name: String,
    kind: DependencyKind,
    result: OnceLock<ResolveResult>,
}

impl ResolutionSlot {
    fn matches(&self, dir: &Path, name: &str, kind: DependencyKind) -> bool {
        self.kind == kind && self.name == name && self.dir == dir
    }
}

impl SharedResolutions {
    fn new(slots: usize) -> Self {
        Self {
            capacity: slots,
            slots: OnceLock::new(),
        }
    }

    fn slot(&self, dir: &Path, name: &str, kind: DependencyKind) -> &OnceLock<ResolutionSlot> {
        let seed = xxh3_64_with_seed(dir.as_os_str().as_encoded_bytes(), kind as u64);
        let index = xxh3_64_with_seed(name.as_bytes(), seed) as usize % self.capacity;
        &self
            .slots
            .get_or_init(|| (0..self.capacity).map(|_| OnceLock::new()).collect())[index]
    }

    // A CPU worker must never wait for a key claimed by an IO worker.
    fn published(&self, dir: &Path, name: &str, kind: DependencyKind) -> Option<ResolveResult> {
        self.slots.get()?;
        self.slot(dir, name, kind)
            .get()
            .filter(|slot| slot.matches(dir, name, kind))?
            .result
            .get()
            .cloned()
    }

    fn resolve(
        &self,
        dir: &Path,
        name: &str,
        kind: DependencyKind,
        compute: impl FnOnce() -> ResolveResult,
    ) -> ResolveResult {
        // Publish identity separately so a colliding request never waits on
        // unrelated IO. Only identical keys share the synchronous lookup.
        let slot = self.slot(dir, name, kind).get_or_init(|| ResolutionSlot {
            dir: dir.to_owned(),
            name: name.to_owned(),
            kind,
            result: OnceLock::new(),
        });
        if slot.matches(dir, name, kind) {
            slot.result.get_or_init(compute).clone()
        } else {
            compute()
        }
    }
}

/// A short worker-local cache for sibling modules. A batch belongs to one
/// resolver and platform. Retaining only a few early imports avoids copying
/// the entire graph into a second cache or taking a shared lock on hits.
#[derive(Default)]
struct BatchResolutions(Vec<(PathBuf, String, DependencyKind, ResolveResult)>);

impl BatchResolutions {
    fn resolve(
        &mut self,
        from: &Path,
        specifier: &str,
        kind: DependencyKind,
        resolve: impl FnOnce() -> ResolveResult,
    ) -> ResolveResult {
        if let Some((.., result)) = self
            .0
            .iter()
            .find(|(dir, name, k, _)| *k == kind && name == specifier && dir == from)
        {
            return result.clone();
        }
        let result = resolve();
        if self.0.len() < 8 && matches!(result, ResolveResult::Internal { .. }) {
            self.0
                .push((from.to_owned(), specifier.to_owned(), kind, result.clone()));
        }
        result
    }
}

impl Discovery {
    fn parse(&self, path: &Path, loaded: Arc<Loaded>, recent: &mut ScanBatch) -> File {
        let st = loaded.source_type;
        let key = content_key_of(
            &loaded.source,
            st,
            &self.jsx,
            self.fingerprint,
            self.css_in_js,
            path,
        );
        let cell = self.engine.new_input::<Content>(Arc::clone(&loaded.source));
        let parsed = {
            let _progress = wake_common::progress::task("parse", || path_to_slash(path));
            let name = self.jsx.dev.then(|| Arc::<str>::from(path_to_slash(path)));
            let env = IncrementalBundler::target_for_path(self.target.clone(), path);
            let (vc, parsed) = parse_request(
                cell,
                self.compiler.clone(),
                st,
                self.jsx.for_path(path),
                env,
                name,
            );
            Box::new(analyze_scan(
                Some(vc),
                parsed,
                &self.interner,
                true,
                self.css_in_js,
                false,
                Some(recent),
            ))
        };
        File {
            loaded,
            key,
            cell,
            parsed,
            #[cfg(test)]
            resolver_dispatched: false,
        }
    }

    // Fill a prefix on the CPU and resume at the first miss on the IO lane.
    // Non-relative and injected edges keep a slot for the ordered driver.
    fn fill_edges(
        path: &Path,
        file: &mut File,
        mut lookup: impl FnMut(&Path, &ParsedDep) -> Option<ResolveResult>,
    ) -> bool {
        let edges = &mut file.parsed.edges;
        let remaining = &file.parsed.deps[edges.len()..];
        if remaining.is_empty() {
            return true;
        }
        let from = path.parent().unwrap_or(Path::new("."));
        edges.reserve_exact(remaining.len());
        for dep in remaining {
            if dep.injected_polyfill
                || !(dep.specifier.starts_with("./") || dep.specifier.starts_with("../"))
            {
                edges.push(None);
            } else if let Some(result) = lookup(from, dep) {
                edges.push(Some(result));
            } else {
                return false;
            }
        }
        true
    }

    fn resolve(
        &self,
        from: &Path,
        dep: &ParsedDep,
        recent: &mut BatchResolutions,
    ) -> ResolveResult {
        recent.resolve(from, &dep.specifier, dep.kind, || {
            self.resolutions
                .resolve(from, &dep.specifier, dep.kind, || {
                    let profile = if dep.kind == DependencyKind::Require {
                        self.require_profile
                    } else {
                        self.import_profile
                    };
                    match self
                        .resolver
                        .resolve_module_with_profile(&dep.specifier, from, profile)
                    {
                        Ok(module) => ResolveResult::Internal {
                            path: module.path,
                            target: ResolutionTarget::Unassigned(module.identity),
                            prefetched: None,
                        },
                        Err(error) => ResolveResult::Error(error),
                    }
                })
        })
    }

    fn launch(self: &Arc<Self>, paths: Vec<PathBuf>, compute: &Arc<Executor>) -> Flow<Batch> {
        let parse = self.clone();
        let resolve = self.clone();
        self.input
            .read_batch(paths, |path| path, Some(self.staged.clone()))
            .then(compute.clone(), move |loaded| {
                let mut batch = parse.engine.enter_ready(|| {
                    let mut recent = ScanBatch::memory();
                    loaded
                        .into_iter()
                        .map(|(path, source)| {
                            let result = source.map(|file| parse.parse(&path, file, &mut recent));
                            (path, result)
                        })
                        .collect::<Batch>()
                });
                for (path, result) in &mut batch {
                    if let Ok(file) = result
                        && !Self::fill_edges(path, file, |from, dep| {
                            parse.resolutions.published(from, &dep.specifier, dep.kind)
                        })
                    {
                        return ControlFlow::Continue(batch);
                    }
                }
                ControlFlow::Break(batch)
            })
            .then_pending(self.input.io.clone(), move |mut batch| {
                // Reuse capacity on this IO worker. Never share resolution
                // facts across builds, options, or resolver generations.
                thread_local!{
                    static SCRATCH:std::cell::Cell<BatchResolutions>=const {std::cell::Cell::new(BatchResolutions(Vec::new()))};
                }
                let mut recent = SCRATCH.take();
                for (path, file) in &mut batch {
                    if let Ok(file) = file {
                        #[cfg(test)]
                        { file.resolver_dispatched = true; }
                        Self::fill_edges(path, file, |from, dep| {
                            Some(resolve.resolve(from, dep, &mut recent))
                        });
                    }
                }
                recent.0.clear();
                SCRATCH.set(recent);
                batch
            })
    }
}

fn successors(platform: BuildPlatform, batch: &Batch, emit: &mut dyn FnMut(&PathBuf)) -> usize {
    let mut cost = 0;
    let mut first = None;
    for (_, file) in batch {
        if let Ok(file) = file {
            let bytes = file.loaded.source.len();
            cost += bytes;
            for edge in file.parsed.edges.iter().flatten() {
                // Distinct installations can share a package ID. Only
                // the ordered pass can choose its winning installation.
                if let ResolveResult::Internal {
                    path: child,
                    target: ResolutionTarget::Unassigned(identity),
                    ..
                } = edge
                    && identity.is_path_scoped()
                    && !(platform == BuildPlatform::Node && is_node_browser_resource(child))
                {
                    // Skip a repeated common successor before cloning and hashing.
                    // All issuer edges remain available to ordered publication.
                    if first != Some(child.as_os_str()) {
                        first.get_or_insert(child.as_os_str());
                        emit(child);
                    }
                }
            }
        }
    }
    cost
}

impl Drop for Files {
    fn drop(&mut self) {
        if let Some(trace) = &self.trace {
            if let Some(stream) = &self.stream {
                eprintln!("[wake-frontier] {:?}", stream.stats());
            }
            eprintln!(
                "[wake-head] heads={} bypassed={} peak_ready={} total_ns={} longest_ns={} peak_window={} ordered={} missing={} peak_staged_source_bytes={}",
                trace.heads,
                trace.bypassed,
                trace.peak_ready,
                trace.total.as_nanos(),
                trace.longest.as_nanos(),
                trace.peak_window,
                trace.ordered,
                trace.missing,
                self.window
                    .as_ref()
                    .map_or(0, |w| w.work.staged.peak.load(Ordering::Relaxed))
            );
        }
    }
}

impl IncrementalBundler {
    pub(super) fn discover_files(
        &self,
        options: Arc<LoadOptions>,
        roots: impl ExactSizeIterator<Item = PathBuf>,
    ) -> Files {
        let pressure = io_budget::current();
        let workers = pressure.lanes(self.exec.num_threads());
        let trace = std::env::var_os("WAKE_TIMING").is_some();
        let work = Arc::new(Discovery {
            staged: Arc::new(StagedSources {
                trace,
                ..Default::default()
            }),
            input: ModuleReads::new(self, options, None),
            resolver: self.resolver.clone(),
            engine: self.engine.clone(),
            compiler: self.compiler.clone(),
            interner: self.interner.clone(),
            jsx: self.jsx.clone(),
            target: self.target.clone(),
            fingerprint: self.target_fingerprint,
            css_in_js: self.css_in_js,
            resolutions: SharedResolutions::new(if pressure == io_budget::Pressure::Normal {
                1024
            } else {
                128
            }),
            import_profile: resolution_profile(self.platform, DependencyKind::Import),
            require_profile: resolution_profile(self.platform, DependencyKind::Require),
        });
        let compute = self.exec.clone();
        let platform = self.platform;
        let mut policy = Policy::new(workers);
        // Read, parse and (only for misses) resolve. Allow one wave per
        // stage rather than queueing two waves behind each busy lane.
        // Frontier splits an idle shard across per_shard / 3 lanes.
        // Preserve at least two, so a blocked sibling cannot hold up
        // another sibling's entire subtree in the very same read batch.
        policy.per_shard = (3 * workers).div_ceil(policy.shards).max(6);
        if pressure != io_budget::Pressure::Normal {
            policy.per_shard = policy.per_shard.min(3);
            policy.max_items = 16;
            policy.batch_bytes /= 2;
            policy.buffer_bytes /= 4;
        }
        policy.trace = trace;
        // Reserve two rounds even for a nearly full first layer. Long
        // narrow runs recycle credits as the host consumes their files.
        let count = roots.len();
        let limit = (policy.shards * policy.per_shard * policy.max_items)
            .clamp(2 * Files::MIN_WINDOW, Files::READY_LIMIT);
        let budget = Arc::new(std::sync::atomic::AtomicUsize::new(
            limit.saturating_sub(count),
        ));
        let window = Window {
            credits: budget.clone(),
            work: work.clone(),
            compute: compute.clone(),
            pending: Default::default(),
            capacity: (policy.shards * policy.per_shard).min(32),
            width: policy.max_items,
            queued: 0,
            mode: Mode::Discovering,
            policy,
        };
        // Reserve before enqueueing, including duplicates, to bound fan-out.
        // At exhaustion leave that edge to ordered discovery, never block.
        let stream = (count < Files::MIN_WINDOW).then(|| {
            let owner = work.clone();
            Frontier::start(
                policy,
                roots,
                self.content_cells.keys().cloned(),
                move |paths| work.launch(paths, &compute),
                move |batch, emit| {
                    if owner.staged.full(policy.buffer_bytes) {
                        // Stop expanding this branch. The ordinary loader
                        // takes any omitted edge without blocking this shard.
                        return batch
                            .iter()
                            .filter_map(|(_, result)| result.as_ref().ok())
                            .map(|file| file.loaded.source.len())
                            .sum();
                    }
                    successors(platform, batch, &mut |child| {
                        if budget
                            .try_update(Ordering::Relaxed, Ordering::Relaxed, |n| n.checked_sub(1))
                            .is_ok()
                        {
                            emit(child);
                        }
                    })
                },
            )
        });
        Files {
            ready: FxHashMap::default(),
            tail: Default::default(),
            stream,
            window: Some(window),
            trace: policy.trace.then(HeadTrace::default),
        }
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn duplicate_edges_release_discovery_capacity() {
        let fs = Arc::new(wake_common::MemoryFileSystem::from_files([
            ("a.js", "import './b.js';"),
            ("b.js", "import './a.js';"),
        ]));
        let driver = IncrementalBundler::new(fs);
        let mut files = driver.discover_files(
            Arc::new(driver.load_options()),
            std::iter::once(PathBuf::from("a.js")),
        );
        for path in ["a.js", "b.js"] {
            assert!(files.take_ready(Path::new(path), 0).unwrap().is_ok());
        }
        assert!(files.take_ready(Path::new("missing.js"), 0).is_none());
        let w = files.window.as_ref().unwrap();
        let policy = w.policy;
        let limit = (policy.shards * policy.per_shard * policy.max_items)
            .clamp(2 * Files::MIN_WINDOW, Files::READY_LIMIT);
        assert_eq!(w.credits.load(Ordering::Relaxed), limit);
        assert_eq!(driver.load_exec_count(), 2);
    }

    #[test]
    fn successful_reads_are_charged_before_any_parse_runs() {
        let fs = Arc::new(wake_common::MemoryFileSystem::from_files([("a.js", "abc")]));
        let driver = IncrementalBundler::new(fs);
        let input = ModuleReads::new(&driver, Arc::new(driver.load_options()), None);
        let ledger = Arc::new(StagedSources::default());
        let files = input
            .read_batch(
                vec![PathBuf::from("a.js"), PathBuf::from("missing.js")],
                |path| path,
                Some(ledger.clone()),
            )
            .finish();
        assert!(files[0].1.is_ok() && files[1].1.is_err());
        assert_eq!(ledger.bytes.load(Ordering::Relaxed), 3);
    }

    #[test]
    fn staged_sources_survive_delivery_until_their_bfs_slots_are_taken() {
        let fs = Arc::new(wake_common::MemoryFileSystem::from_files([
            ("a.js", "console.log(1);"),
            ("b.js", "console.log(2);"),
        ]));
        let driver = IncrementalBundler::new(fs);
        let paths = ["a.js", "b.js"].map(PathBuf::from);
        let mut files = driver.discover_files(Arc::new(driver.load_options()), paths.into_iter());
        assert!(files.take_ready(Path::new("missing.js"), 0).is_none());
        let owner = files.window.as_ref().unwrap().work.clone();
        let bytes = "console.log(1);".len();
        assert!(owner.staged.full(2 * bytes));
        for (name, left) in [("b.js", bytes), ("a.js", 0)] {
            assert!(files.take_ready(Path::new(name), 0).unwrap().is_ok());
            assert_eq!(owner.staged.bytes.load(Ordering::Relaxed), left);
        }
    }

    #[test]
    fn narrow_chains_cross_the_initial_discovery_wave() {
        let fs = Arc::new(wake_common::MemoryFileSystem::from_files((0..192).map(
            |i| {
                (
                    format!("src/m{i}.js"),
                    if i < 184 {
                        format!("import './m{}.js';", i + 8)
                    } else {
                        String::new()
                    },
                )
            },
        )));
        let mut driver = IncrementalBundler::new(fs);
        driver.set_test_thread_count(4);
        let path = |i| PathBuf::from(format!("src/m{i}.js"));
        let mut files = driver.discover_files(Arc::new(driver.load_options()), (0..8).map(path));
        for i in 0..192 {
            assert!(
                files.take_ready(&path(i), 0).is_some_and(|v| v.is_ok()),
                "slot {i}"
            );
        }
        assert_eq!(driver.load_exec_count(), 192);
    }

    use super::*;

    #[test]
    fn published_relative_edges_and_leaves_skip_the_resolver_lane() {
        let fs = Arc::new(wake_common::MemoryFileSystem::from_files([
            ("src/index.js", "import './shared.js'; import './child.js';"),
            ("src/shared.js", "console.log(1);"),
            ("src/child.js", "import 'pkg'; import './shared.js';"),
        ]));
        let driver = IncrementalBundler::new(fs);
        let mut files = driver.discover_files(
            Arc::new(driver.load_options()),
            std::iter::once(PathBuf::from("src/index.js")),
        );
        let mut take = |name: &str| files.take_ready(Path::new(name), 0).unwrap().unwrap().1;
        assert!(take("src/index.js").resolver_dispatched);
        let child = take("src/child.js");
        let shared = take("src/shared.js");
        assert!(matches!(
            child.parsed.edges.as_slice(),
            [None, Some(ResolveResult::Internal { path, .. })] if path == Path::new("src/shared.js")
        ));
        assert!(shared.parsed.edges.is_empty());
        assert!(!child.resolver_dispatched && !shared.resolver_dispatched);
    }

    #[test]
    fn resolver_resumes_after_the_published_prefix_with_edge_slots_intact() {
        let fs = Arc::new(wake_common::MemoryFileSystem::from_files([
            ("src/index.js", "import './shared.js'; import './child.js';"),
            ("src/shared.js", "console.log(1);"),
            ("src/new.js", "console.log(2);"),
            (
                "src/child.js",
                "import './shared.js'; import 'pkg'; import './new.js'; import './missing.js';",
            ),
        ]));
        let driver = IncrementalBundler::new(fs);
        let mut files = driver.discover_files(
            Arc::new(driver.load_options()),
            std::iter::once(PathBuf::from("src/index.js")),
        );
        let (_, child) = files
            .take_ready(Path::new("src/child.js"), 0)
            .unwrap()
            .unwrap();
        assert!(child.resolver_dispatched);
        assert!(matches!(
            child.parsed.edges.as_slice(),
            [
                Some(ResolveResult::Internal { path: shared, .. }),
                None,
                Some(ResolveResult::Internal { path: new, .. }),
                Some(ResolveResult::Error(_)),
            ] if shared == Path::new("src/shared.js") && new == Path::new("src/new.js")
        ));
        assert!(
            files
                .take_ready(Path::new("src/new.js"), 0)
                .unwrap()
                .is_ok()
        );
    }

    #[test]
    fn publication_reuses_only_an_exact_cache_path_spelling() {
        for spelling in ["src/leaf.js", "src/./leaf.js"] {
            let fs = Arc::new(wake_common::MemoryFileSystem::from_files([(
                "src/leaf.js",
                "console.log(1);",
            )]));
            let mut driver = IncrementalBundler::new(fs);
            let path = PathBuf::from("src/leaf.js");
            let mut files = driver.discover_files(
                Arc::new(driver.load_options()),
                std::iter::once(path.clone()),
            );
            let (_, leaf) = files.take_ready(&path, 0).unwrap().unwrap();
            let mut owned = PathBuf::with_capacity(256);
            owned.push(spelling);
            let bytes = owned.as_os_str().as_encoded_bytes().as_ptr();
            files
                .window
                .as_ref()
                .unwrap()
                .work
                .staged
                .produce(leaf.loaded.source.len());
            files.ready.insert(owned, Ok(leaf));
            let ready = files.take_ready(&path, 0).unwrap();
            let (_, original, result, ..) = driver.accept_discovered(
                0,
                path.clone(),
                FederationResolutionContext::Broker,
                ready,
                &mut 0,
            );
            assert!(result.is_ok());
            let (stored, _) = driver.load_cache.entries.get_key_value(&path).unwrap();
            assert_eq!(original.as_os_str(), path.as_os_str());
            assert_eq!(stored.as_os_str(), path.as_os_str());
            if spelling == "src/leaf.js" {
                assert_eq!(stored.as_os_str().as_encoded_bytes().as_ptr(), bytes);
            }
        }
    }

    #[test]
    fn blocked_head_holds_window_credits_even_after_later_errors_finish() {
        let fs = Arc::new(wake_common::MemoryFileSystem::from_files([("a.js", "")]));
        let driver = IncrementalBundler::new(fs);
        let mut files = driver.discover_files(
            Arc::new(driver.load_options()),
            (0..128).map(|i| PathBuf::from(i.to_string())),
        );
        files.select_page(true, || true);
        let window = files.window.as_mut().unwrap();
        assert!(window.mode == Mode::Ordered);
        window.capacity = 2;
        window.policy.max_items = 1;
        window.width = 1;
        let (slow, head) = Flow::pending(Vec::new);
        let (fast, next) = Flow::pending(Vec::new);
        window.pending.extend([head, next]);
        window.queued = 2;
        assert!(files.scan_pressure());
        fast.complete(vec![("b".into(), Err(std::io::ErrorKind::NotFound.into()))]);
        // A stalled predecessor does not imply the scan pool is saturated.
        assert!(!files.scan_pressure());
        assert_eq!(files.window.as_ref().unwrap().pending.len(), 2);
        assert!(files.take_ready(Path::new("a"), 1).is_none());
        files.refill(10000, |_| panic!("credit returned too early"));
        slow.complete(vec![(
            "a".into(),
            Err(std::io::ErrorKind::PermissionDenied.into()),
        )]);
        let error = files.take_ready(Path::new("a"), 0).unwrap().err().unwrap();
        assert_eq!(error.kind(), std::io::ErrorKind::PermissionDenied);
        files.refill(9999, |index| {
            assert_eq!(index, 1);
            Path::new("a.js")
        });
        let error = files.take_ready(Path::new("b"), 1).unwrap().err().unwrap();
        assert_eq!(error.kind(), std::io::ErrorKind::NotFound);
        assert!(files.take_ready(Path::new("a.js"), 0).unwrap().is_ok());
        assert!(files.ready.is_empty());
        assert_eq!(files.window.as_ref().unwrap().queued, 0);
    }

    #[test]
    fn ordered_runs_skip_already_discovered_slots_across_pages() {
        let fs = Arc::new(wake_common::MemoryFileSystem::from_files([
            ("a.js", ""),
            ("b.js", ""),
        ]));
        let driver = IncrementalBundler::new(fs);
        let mut files = driver.discover_files(
            Arc::new(driver.load_options()),
            (0..128).map(|i| PathBuf::from(i.to_string())),
        );
        let paths = ["early.js", "a.js", "gap.js", "b.js", "late.js"];
        for index in [0, 2, 4] {
            files.ready.insert(
                paths[index].into(),
                Err(std::io::ErrorKind::PermissionDenied.into()),
            );
        }
        files.select_page(true, || true);
        for (i, name) in paths.iter().enumerate() {
            files.refill(paths.len() - i, |j| Path::new(paths[i + j]));
            let file = files.take_ready(Path::new(name), 0).unwrap();
            if i % 2 == 0 {
                assert_eq!(
                    file.err().unwrap().kind(),
                    std::io::ErrorKind::PermissionDenied
                );
            } else {
                assert_eq!(file.unwrap().0, Path::new(name));
            }
        }
        assert_eq!(driver.load_exec_count(), 2);
        assert_eq!(files.window.as_ref().unwrap().queued, 0);
    }

    #[test]
    fn file_batch_size_tracks_source_cost() {
        assert_eq!(Policy::new(4).width(0), 32);
        assert_eq!(Policy::new(4).width(512), 32);
        assert_eq!(Policy::new(4).width(8192), 8);
        assert_eq!(Policy::new(4).width(128 * 1024), 1);
    }

    #[test]
    fn short_prefix_is_published_before_a_slow_sibling_finishes() {
        use std::sync::mpsc;

        let head = PathBuf::from("slow");
        let (send, receive) = mpsc::channel();
        let stream = Frontier::start(
            Policy::new(1),
            [head.clone()],
            [],
            move |_| {
                let (producer, job) = Flow::pending(Vec::new);
                send.send(producer).unwrap();
                job
            },
            |_, _| 0,
        );
        let mut files = Files {
            stream: Some(stream),
            ready: FxHashMap::default(),
            tail: Default::default(),
            window: None,
            trace: None,
        };
        let producer = receive.recv().unwrap();
        let (published, signal) = mpsc::channel();
        let slow = std::thread::spawn(move || {
            // The timeout only releases a stuck test. Correctness depends on
            // the order of these events, not a latency threshold.
            let saw_prefix = signal
                .recv_timeout(std::time::Duration::from_secs(5))
                .is_ok();
            producer.complete(vec![(head, Err(std::io::ErrorKind::NotFound.into()))]);
            saw_prefix
        });
        let next = files.take_ready(Path::new("slow"), 1);
        let _ = published.send(());
        assert!(
            slow.join().unwrap(),
            "publication waited for the slow sibling"
        );
        assert!(next.is_none());
        assert!(matches!(
            files.take_ready(Path::new("slow"), 0),
            Some(Err(_))
        ));
        assert!(files.take_ready(Path::new("slow"), 0).is_none());
    }

    fn queued_errors<const N: usize>(paths: [&str; N]) -> Files {
        let mut policy = Policy::new(1);
        policy.per_shard = 2;
        policy.max_items = 1;
        let stream = Frontier::start(
            policy,
            paths.map(PathBuf::from),
            [],
            |mut keys| {
                let (producer, job) = Flow::pending(Vec::new);
                producer.complete(vec![(
                    keys.pop().unwrap(),
                    Err(std::io::ErrorKind::NotFound.into()),
                )]);
                job
            },
            |_, _| 0,
        );
        Files {
            stream: Some(stream),
            ready: FxHashMap::default(),
            tail: Default::default(),
            window: None,
            trace: None,
        }
    }

    #[test]
    fn audit_missing_head_records_batches_and_wait() {
        let mut files = queued_errors(["a", "b"]);
        files.trace = Some(HeadTrace::default());
        assert!(files.take_ready(Path::new("fallback"), 0).is_none());
        let trace = files.trace.as_ref().unwrap();
        assert_eq!((trace.heads, trace.bypassed, trace.peak_ready), (1, 2, 2));
    }

    #[test]
    fn head_trace_separates_unrelated_batches_from_buffer_hits() {
        let mut files = queued_errors(["a", "b", "c"]);
        files.trace = Some(HeadTrace::default());
        assert!(files.take_ready(Path::new("c"), 0).is_some());
        assert!(files.take_ready(Path::new("a"), 0).is_some());
        let trace = files.trace.as_ref().unwrap();
        assert_eq!(trace.heads, 1);
        assert_eq!(trace.bypassed, 2);
        assert_eq!(trace.peak_ready, 2);
    }

    fn error_batch() -> Files {
        let mut policy = Policy::new(1);
        policy.per_shard = 1;
        let stream = Frontier::start(
            policy,
            ["head", "src/second", "third"].map(PathBuf::from),
            [],
            |keys| {
                assert_eq!(keys.len(), 3);
                let (producer, job) = Flow::pending(Vec::new);
                producer.complete(
                    keys.into_iter()
                        .map(|key| {
                            let error = std::io::Error::other(key.display().to_string());
                            (key, Err(error))
                        })
                        .collect::<Batch>(),
                );
                job
            },
            |_, _| 0,
        );
        Files {
            stream: Some(stream),
            ready: FxHashMap::default(),
            tail: Default::default(),
            window: None,
            trace: None,
        }
    }

    #[test]
    fn consecutive_slots_bypass_the_reorder_buffer() {
        let mut files = error_batch();
        for (prefix, name) in ["head", "src/second", "third"].into_iter().enumerate() {
            let result = files.take_ready(Path::new(name), prefix).unwrap();
            assert_eq!(result.err().unwrap().to_string(), name);
            assert_eq!(files.ready.capacity(), 0);
        }
        assert!(files.take_ready(Path::new("head"), 0).is_none());
    }

    #[test]
    fn interleaved_hits_preserve_the_tail_and_count_it_toward_pressure() {
        let mut files = error_batch();
        assert!(matches!(
            files.take_ready(Path::new("head"), 0),
            Some(Err(_))
        ));
        assert_eq!(files.tail.len(), 2);
        for i in 0..Files::READY_LIMIT / 2 - 2 {
            files.ready.insert(
                PathBuf::from(i.to_string()),
                Err(std::io::ErrorKind::NotFound.into()),
            );
        }
        assert!(!files.scan_pressure());
        assert!(matches!(files.take_ready(Path::new("0"), 1), Some(Err(_))));
        assert!(files.scan_pressure());
        assert_eq!(files.tail.len(), 2);
        assert!(matches!(
            files.take_ready(Path::new("src/second"), 2),
            Some(Err(_))
        ));
        assert_eq!(files.tail.len(), 1);
    }

    #[test]
    fn nonconsecutive_slots_and_aliases_are_delivered_once() {
        let mut files = error_batch();
        for (path, expected) in [
            ("head", "head"),
            ("third", "third"),
            ("src/./second", "src/second"),
        ] {
            let result = files.take_ready(Path::new(path), 0).unwrap();
            assert_eq!(result.err().unwrap().to_string(), expected);
        }
        assert!(files.take_ready(Path::new("src/second"), 0).is_none());
        assert!(files.take_ready(Path::new("third"), 0).is_none());
    }

    #[test]
    fn head_delivery_skips_the_reorder_buffer() {
        let mut files = queued_errors(["head"]);
        assert!(matches!(
            files.take_ready(Path::new("head"), 0),
            Some(Err(_))
        ));
        assert_eq!(files.ready.capacity(), 0);
    }

    #[test]
    fn long_prefix_coalesces_one_ready_batch_only_when_there_is_room() {
        let mut files = queued_errors(["head", "later", "tail"]);
        for i in 0..Files::READY_LIMIT / 2 {
            files.ready.insert(
                PathBuf::from(i.to_string()),
                Err(std::io::ErrorKind::NotFound.into()),
            );
        }
        let head = Path::new("head");
        assert!(files.take_ready(head, 32).is_none());
        assert_eq!(files.stream.as_ref().unwrap().stats().batches, 0);
        files.ready.clear();
        assert!(matches!(files.take_ready(head, 32), Some(Err(_))));
        assert_eq!(files.stream.as_ref().unwrap().stats().batches, 1);
        let tail = Path::new("tail");
        assert!(files.take_ready(tail, 33).is_none());
        assert_eq!(files.stream.as_ref().unwrap().stats().batches, 2);
        assert!(matches!(files.take_ready(tail, 0), Some(Err(_))));
        assert!(matches!(
            files.take_ready(Path::new("later"), 1),
            Some(Err(_))
        ));
    }

    #[test]
    fn short_prefix_drains_one_bounded_turn_and_stops_at_the_requested_file() {
        let mut files = queued_errors(["a", "b", "head", "tail"]);
        let head = Path::new("head");
        assert!(files.take_ready(head, 1).is_none());
        assert_eq!(files.stream.as_ref().unwrap().stats().batches, 2);
        assert!(matches!(files.take_ready(head, 1), Some(Err(_))));
        assert_eq!(files.stream.as_ref().unwrap().stats().batches, 3);
        assert_eq!(files.ready.len(), 2);
        for name in ["head", "a", "b", "tail"] {
            let item = files.take_ready(Path::new(name), 0);
            assert_eq!(item.is_some(), name != "head");
        }
    }

    #[test]
    fn full_ready_buffer_yields_a_prefix_but_still_accepts_the_next_required_file() {
        let mut files = Files::default();
        for index in 0..Files::READY_LIMIT {
            files.ready.insert(
                PathBuf::from(index.to_string()),
                Err(std::io::ErrorKind::NotFound.into()),
            );
        }
        let head = PathBuf::from("head");
        files.stream = Some(Frontier::start(
            Policy::new(1),
            [head.clone()],
            [],
            |keys| {
                readers().start(move || {
                    keys.into_iter()
                        .map(|key| (key, Err(std::io::ErrorKind::NotFound.into())))
                        .collect::<Batch>()
                })
            },
            |_, _| 0,
        ));
        assert!(files.take_ready(&head, 1).is_none());
        assert!(matches!(files.take_ready(&head, 0), Some(Err(_))));
        assert!(files.take_ready(&head, 0).is_none());
    }

    #[test]
    fn colliding_keys_can_resolve_while_the_first_lookup_is_running() {
        let cache = SharedResolutions::new(1);
        assert!(
            cache
                .published(Path::new("src"), "./a", DependencyKind::Import)
                .is_none()
        );
        assert!(cache.slots.get().is_none());
        let (started, active) = std::sync::mpsc::channel();
        let (finished, release) = std::sync::mpsc::channel();
        std::thread::scope(|scope| {
            let lookup = &cache;
            let first = scope.spawn(move || {
                lookup.resolve(Path::new("src"), "./a", DependencyKind::Import, || {
                    started.send(()).unwrap();
                    release
                        .recv_timeout(std::time::Duration::from_secs(5))
                        .unwrap();
                    ResolveResult::Loaded(1)
                })
            });
            active
                .recv_timeout(std::time::Duration::from_secs(5))
                .unwrap();
            assert!(
                cache
                    .published(Path::new("src"), "./a", DependencyKind::Import)
                    .is_none()
            );
            let second = cache.resolve(Path::new("src"), "./b", DependencyKind::Import, || {
                ResolveResult::Loaded(2)
            });
            finished.send(()).unwrap();
            assert!(matches!(second, ResolveResult::Loaded(2)));
            assert!(matches!(first.join().unwrap(), ResolveResult::Loaded(1)));
            assert!(matches!(
                cache.published(Path::new("src"), "./a", DependencyKind::Import),
                Some(ResolveResult::Loaded(1))
            ));
            for (dir, name, kind) in [
                ("src", "./b", DependencyKind::Import),
                ("src", "./a", DependencyKind::Require),
                ("other", "./a", DependencyKind::Import),
            ] {
                assert!(cache.published(Path::new(dir), name, kind).is_none());
            }
        });
    }

    #[test]
    fn cold_resolution_racers_share_one_lookup() {
        let cache = SharedResolutions::new(1);
        let calls = AtomicU64::new(0);
        let start = std::sync::Barrier::new(8);
        std::thread::scope(|scope| {
            for _ in 0..8 {
                scope.spawn(|| {
                    start.wait();
                    let result =
                        cache.resolve(Path::new("src"), "./a", DependencyKind::Import, || {
                            calls.fetch_add(1, Ordering::Relaxed);
                            // The first lookup is still doing IO when the other readers arrive.
                            std::thread::sleep(std::time::Duration::from_millis(20));
                            ResolveResult::Loaded(1)
                        });
                    assert!(matches!(result, ResolveResult::Loaded(1)));
                });
            }
        });
        assert_eq!(calls.load(Ordering::Relaxed), 1);
    }

    #[test]
    fn workers_share_published_resolution_and_collisions_never_alias() {
        let cache = SharedResolutions::new(1);
        let calls = AtomicU64::new(0);
        let resolve = |dir: &str, name: &str, kind| {
            let path = Path::new(dir).join(name);
            let result = cache.resolve(Path::new(dir), name, kind, || {
                calls.fetch_add(1, Ordering::Relaxed);
                ResolveResult::Internal {
                    target: ResolutionTarget::Unassigned(ModuleIdentity::File(path.clone())),
                    path: path.clone(),
                    prefetched: None,
                }
            });
            assert!(matches!(result,ResolveResult::Internal{path:actual,..} if actual==path));
        };
        resolve("a", "./common", DependencyKind::Import);
        std::thread::scope(|scope| {
            for _ in 0..8 {
                scope.spawn(|| resolve("a", "./common", DependencyKind::Import));
            }
        });
        assert_eq!(calls.load(Ordering::Relaxed), 1);
        resolve("b", "./common", DependencyKind::Import);
        resolve("a", "./other", DependencyKind::Import);
        resolve("a", "./common", DependencyKind::Require);
        assert_eq!(calls.load(Ordering::Relaxed), 4);
    }

    #[test]
    fn sibling_resolution_is_local_to_directory_and_request_kind() {
        let mut batch = BatchResolutions::default();
        let mut misses = 0;
        let mut lookup = |dir: &str, name: &str, kind| {
            batch.resolve(Path::new(dir), name, kind, || {
                misses += 1;
                let path = Path::new(dir).join(name);
                ResolveResult::Internal {
                    target: ResolutionTarget::Unassigned(ModuleIdentity::File(path.clone())),
                    path,
                    prefetched: None,
                }
            })
        };
        lookup("src", "./common", DependencyKind::Import);
        lookup("src", "./common", DependencyKind::Import);
        lookup("other", "./common", DependencyKind::Import);
        lookup("src", "./common", DependencyKind::Require);
        lookup("src", "./alt", DependencyKind::Import);
        assert_eq!(misses, 4);
    }
}
