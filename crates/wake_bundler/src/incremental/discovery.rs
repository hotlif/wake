//! Compute file facts in dependency-ready order. The existing BFS driver is
//! the only owner of module IDs, diagnostics, and cache publication.
use super::*;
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
}

impl IncrementalBundler {
    pub(super) fn accept_discovered(
        &mut self,
        id: u32,
        path: PathBuf,
        resolution: FederationResolutionContext,
        file: std::io::Result<File>,
        requests: &mut usize,
    ) -> LoadedResult {
        let (loaded, fresh) = match file {
            Ok(file) => {
                self.load_cache.insert(
                    &self.resolution_environment,
                    path.clone(),
                    file.loaded.clone(),
                );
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

type Batch = Vec<(PathBuf, std::io::Result<File>)>;

/// Path identity drives computation. The host consumes completed facts
/// only when a deterministic BFS slot is ready for publication.
#[derive(Default)]
pub(super) struct Files {
    ready: FxHashMap<PathBuf, std::io::Result<File>>,
    stream: Option<Frontier<Batch>>,
    trace: bool,
}

impl Files {
    pub(super) fn drain(&mut self) {
        if self.ready.len() >= 1024 {
            return;
        }
        if let Some(stream) = &mut self.stream {
            for batch in stream.ready() {
                self.ready.extend(batch);
            }
        }
    }

    /// Consume each discovered file exactly once. Never probe it again
    /// while constructing the ordered load slots. An empty prefix signals
    /// that normal loading must take over for an undiscovered bridge.
    pub(super) fn take_ready(
        &mut self,
        path: &Path,
        prefix: usize,
    ) -> Option<std::io::Result<File>> {
        loop {
            if let Some(file) = self.ready.remove(path) {
                return Some(file);
            }
            let stream = self.stream.as_mut()?;
            if prefix >= 32 {
                return None;
            }
            let Some(batch) = stream.next_finished() else {
                if self.trace {
                    eprintln!("[wake-frontier] {:?}", stream.stats());
                }
                self.stream = None;
                return None;
            };
            self.ready.extend(batch);
        }
    }

    pub(super) fn scan_pressure(&mut self) -> bool {
        self.drain();
        self.stream
            .as_ref()
            .is_some_and(|s| !s.under_pressure() && self.ready.len() < 512)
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
                    (key, loaded)
                })
                .collect();
            source.reads.fetch_add(count, Ordering::Relaxed);
            result
        })
    }
}

struct Discovery {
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
    import_profile: ResolutionProfile,
    require_profile: ResolutionProfile,
}

/// Shared only for this discovery. Claim a key without doing filesystem
/// work under a table lock. Collisions bypass the slot, never the resolver.
struct SharedResolutions(Box<[ResolutionCell]>);
#[derive(Default)]
struct ResolutionCell {
    claimed: std::sync::atomic::AtomicBool,
    published: OnceLock<ResolutionSlot>,
}

struct ResolutionSlot {
    dir: PathBuf,
    name: String,
    kind: DependencyKind,
    result: ResolveResult,
}

impl SharedResolutions {
    fn new(slots: usize) -> Self {
        Self((0..slots).map(|_| ResolutionCell::default()).collect())
    }

    fn resolve(
        &self,
        dir: &Path,
        name: &str,
        kind: DependencyKind,
        compute: impl FnOnce() -> ResolveResult,
    ) -> ResolveResult {
        let seed = xxh3_64_with_seed(dir.as_os_str().as_encoded_bytes(), kind as u64);
        let index = xxh3_64_with_seed(name.as_bytes(), seed) as usize % self.0.len();
        let cell = &self.0[index];
        if let Some(slot) = cell.published.get() {
            return if slot.kind == kind && slot.name == name && slot.dir == dir {
                slot.result.clone()
            } else {
                compute()
            };
        }
        let result = compute();
        if !cell.claimed.swap(true, Ordering::Relaxed) {
            let _ = cell.published.set(ResolutionSlot {
                dir: dir.to_owned(),
                name: name.to_owned(),
                kind,
                result: result.clone(),
            });
        }
        result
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
    fn parse(&self, path: &Path, loaded: Arc<Loaded>) -> File {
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
            ))
        };
        File {
            loaded,
            key,
            cell,
            parsed,
        }
    }

    fn resolve(&self, path: &Path, file: &mut File, recent: &mut BatchResolutions) {
        let from = path.parent().unwrap_or(Path::new("."));
        file.parsed.edges = file
            .parsed
            .parsed
            .deps
            .iter()
            .map(|dep| {
                // Package bridges and injected code have issuer-specific rules.
                // Never guess a physical file from a specifier.
                if dep.injected_polyfill
                    || !(dep.specifier.starts_with("./") || dep.specifier.starts_with("../"))
                {
                    return None;
                }
                Some(recent.resolve(from, &dep.specifier, dep.kind, || {
                    self.resolutions
                        .resolve(from, &dep.specifier, dep.kind, || {
                            let profile = if dep.kind == DependencyKind::Require {
                                &self.require_profile
                            } else {
                                &self.import_profile
                            };
                            match self.resolver.resolve_module_with_profile(
                                &dep.specifier,
                                from,
                                profile,
                            ) {
                                Ok(module) => ResolveResult::Internal {
                                    path: module.path,
                                    target: ResolutionTarget::Unassigned(module.identity),
                                    prefetched: None,
                                },
                                Err(error) => ResolveResult::Error(error),
                            }
                        })
                }))
            })
            .collect();
    }
}

impl Discovery {
    fn launch(self: &Arc<Self>, paths: Vec<PathBuf>, compute: &Arc<Executor>) -> Flow<Batch> {
        let parse = self.clone();
        let resolve = self.clone();
        self.input
            .batch(paths, |path| path)
            .then(compute.clone(), move |loaded| {
                parse.engine.enter_ready(|| {
                    loaded
                        .into_iter()
                        .map(|(path, source)| {
                            let result = source.map(|file| parse.parse(&path, file));
                            (path, result)
                        })
                        .collect::<Batch>()
                })
            })
            .then(self.input.io.clone(), move |mut batch| {
                // Reuse capacity on this IO worker. Never share resolution
                // facts across builds, options, or resolver generations.
                thread_local!{
                    static SCRATCH:std::cell::Cell<BatchResolutions>=const {std::cell::Cell::new(BatchResolutions(Vec::new()))};
                }
                let mut recent = SCRATCH.take();
                for (path, file) in &mut batch {
                    if let Ok(file) = file {
                        resolve.resolve(path, file, &mut recent);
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
                    emit(child);
                }
            }
        }
    }
    cost
}

impl Drop for Files {
    fn drop(&mut self) {
        if self.trace
            && let Some(stream) = &self.stream
        {
            eprintln!("[wake-frontier] {:?}", stream.stats());
        }
    }
}

impl IncrementalBundler {
    pub(super) fn discover_files(
        &self,
        options: Arc<LoadOptions>,
        roots: impl Iterator<Item = PathBuf>,
    ) -> Files {
        let work = Arc::new(Discovery {
            input: ModuleReads::new(self, options, None),
            resolver: self.resolver.clone(),
            engine: self.engine.clone(),
            compiler: self.compiler.clone(),
            interner: self.interner.clone(),
            jsx: self.jsx.clone(),
            target: self.target.clone(),
            fingerprint: self.target_fingerprint,
            css_in_js: self.css_in_js,
            resolutions: SharedResolutions::new(1024),
            import_profile: resolution_profile(self.platform, DependencyKind::Import),
            require_profile: resolution_profile(self.platform, DependencyKind::Require),
        });
        let compute = self.exec.clone();
        let platform = self.platform;
        let mut policy = Policy::new(compute.num_threads());
        policy.trace = std::env::var_os("WAKE_TIMING").is_some();
        let stream = Frontier::start(
            policy,
            roots,
            self.content_cells.keys().cloned(),
            move |paths| work.launch(paths, &compute),
            move |batch, emit| successors(platform, batch, emit),
        );
        Files {
            ready: FxHashMap::default(),
            stream: Some(stream),
            trace: policy.trace,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn file_batch_size_tracks_source_cost() {
        assert_eq!(Policy::new(4).width(0), 32);
        assert_eq!(Policy::new(4).width(512), 32);
        assert_eq!(Policy::new(4).width(8192), 8);
        assert_eq!(Policy::new(4).width(128 * 1024), 1);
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
