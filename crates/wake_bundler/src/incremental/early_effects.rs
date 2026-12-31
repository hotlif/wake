//! Run graph-independent work during cold discovery or a stable batch refresh.
//! The normal linker remains the only authority for accepting results.
use super::*;
use std::sync::atomic::AtomicUsize;
use std::time::Duration;

// The speculative window is a single generation. Nothing is reused until
// installation, so ready batches and channel messages share one byte limit.
// Join on the owner as usual. A rejected job stays a normal optimizer miss.
struct Admission {
    available: AtomicUsize,
    limit: usize,
    stats: Option<EffectStats>,
}

#[derive(Default)]
struct EffectStats {
    submitted: AtomicUsize,
    completed: AtomicUsize,
    produced_bytes: AtomicUsize,
    installed: AtomicUsize,
    installed_bytes: AtomicUsize,
}

impl Admission {
    fn new(limit: usize, timing: bool) -> Self {
        Self {
            available: AtomicUsize::new(limit),
            limit,
            stats: timing.then(EffectStats::default),
        }
    }

    fn retain(&self, bytes: usize) -> bool {
        self.available
            .try_update(Ordering::Relaxed, Ordering::Relaxed, |v| {
                v.checked_sub(bytes)
            })
            .is_ok()
    }
}

impl Drop for Admission {
    fn drop(&mut self) {
        if let Some(stats) = &mut self.stats {
            let submitted = *stats.submitted.get_mut();
            let completed = *stats.completed.get_mut();
            let installed = *stats.installed.get_mut();
            let produced = *stats.produced_bytes.get_mut();
            let installed_bytes = *stats.installed_bytes.get_mut();
            eprintln!(
                "[wake-effects] submitted={submitted} completed={completed} rejected={} installed={installed} discarded={} produced_bytes={produced} installed_bytes={installed_bytes} discarded_bytes={} retained_bytes={} limit={}",
                submitted - completed,
                completed - installed,
                produced - installed_bytes,
                self.limit - *self.available.get_mut(),
                self.limit
            );
        }
    }
}

struct Candidate {
    id: u32,
    parsed: Arc<ParsedModule>,
    deps: Arc<DepIds>,
}

struct Output {
    id: u32,
    requests: Arc<DepIds>,
    body: Arc<EmittedBody>,
    elapsed: Duration,
}

impl Output {
    fn charge(&self) -> usize {
        let map = &self.body.mapping_facts;
        size_of::<Self>()
            + size_of::<EmittedBody>()
            + self.body.code.capacity()
            + self.requests.capacity() * size_of::<ResolvedModuleRequest>()
            + map.mappings.capacity() * size_of::<Mapping>()
            + map.names.capacity() * size_of::<String>()
            + map.names.iter().map(String::capacity).sum::<usize>()
            + self.body.generated_module_requests.capacity() * size_of::<GeneratedModuleRequest>()
    }
}

pub(super) struct Window {
    pending: flow::Completions<Vec<Output>>,
    ready: Vec<Output>,
    kernel: Kernel,
    #[cfg(test)]
    refresh: bool,
}

#[derive(Clone)]
struct Kernel {
    admission: Arc<Admission>,
    compiler: CompilerBackend,
    map_mode: CompilerMapMode,
    options: Arc<OptimizeOptionsInput>,
    timing: bool,
}

// Spread a short publication only over lanes not already covered by
// outstanding work. Once all lanes have work, fill a bounded group
// before paying for another queue entry.
fn effect_width(items: usize, workers: usize, active: usize, scan_pressure: bool) -> usize {
    items
        .div_ceil(workers.saturating_sub(active).max(1))
        .clamp(8, if scan_pressure { 16 } else { 32 })
}

impl Window {
    pub(super) fn new(
        driver: &IncrementalBundler,
        prepared: &Result<PreparedDefines, String>,
        timing: bool,
        refresh_batches: Option<usize>,
    ) -> Option<Self> {
        if driver.optimizer_budget.is_some()
            || driver.minify
            || driver.drop_console
            || driver.drop_debugger
            || driver.dead_module_elimination
            || driver.component_factories
            || driver.extract_css
            || driver.module_format != ModuleFormat::Iife
        {
            return None;
        }
        let pressure = io_budget::current();
        if pressure == io_budget::Pressure::Critical {
            return None;
        }
        let limit =
            (pressure.lanes(driver.exec.num_threads()) * 8 * 1024 * 1024).min(64 * 1024 * 1024);
        Some(Self {
            pending: flow::Completions::new(
                refresh_batches.unwrap_or_else(|| driver.exec.num_threads() * 4),
            ),
            ready: Vec::new(),
            #[cfg(test)]
            refresh: refresh_batches.is_some(),
            kernel: Kernel {
                admission: Arc::new(Admission::new(limit, timing)),
                compiler: driver.compiler.clone(),
                map_mode: driver.direct_map_mode(),
                options: Arc::new(OptimizeOptionsInput {
                    define: Arc::clone(&driver.define),
                    prepared_defines: Ok(prepared.as_ref().ok()?.clone()),
                    minify: false,
                    drop_console: false,
                    drop_debugger: false,
                    module_name: String::new(),
                    one_shot: true,
                }),
                timing,
            },
        })
    }

    fn can_submit(&self) -> bool {
        let budget = &self.kernel.admission;
        let remaining = budget.available.load(Ordering::Relaxed);
        remaining > size_of::<EmittedBody>()
            && match io_budget::current() {
                io_budget::Pressure::Normal => true,
                io_budget::Pressure::Elevated => remaining > budget.limit / 2,
                io_budget::Pressure::Critical => false,
            }
    }

    pub(super) fn reserve(&mut self, exec: &Arc<Executor>, budget: usize) -> RefreshBatch {
        let (producer, output) = flow::Flow::pending(Vec::new);
        self.pending.push(output);
        RefreshBatch {
            producer,
            remaining: budget,
            exec: exec.clone(),
            kernel: self.kernel.clone(),
            jobs: Vec::new(),
        }
    }

    /// A dependency-free module already has its final linker inputs
    /// when its read/parse batch arrives. Do not wait for slower siblings.
    /// As with regular scan work, only install() can accept these bodies.
    pub(super) fn submit_leaves(
        &mut self,
        exec: &Executor,
        batch: &[(usize, LoadedResult)],
    ) -> bool {
        self.ready.extend(self.pending.ready().flatten());
        if self.pending.available() == 0 || !self.can_submit() {
            return false;
        }
        // A large read batch must not occupy a worker for the whole layer.
        let mut candidates = batch.iter().filter_map(|(_, (id, _, loaded, _, fresh))| {
            let parsed = fresh.as_ref()?.2.as_deref()?;
            let loaded = loaded.as_ref().ok()?;
            // Parser dependencies do not include loader-associated styles.
            if loaded.source_type != SourceType::Module
                || loaded.associated_style.is_some()
                || !parsed.deps.is_empty()
                || !parsed.block_info.binding_free_effects
                || !eligible_source(&parsed.parsed)
            {
                return None;
            }
            Some(Candidate {
                id: *id,
                parsed: parsed.parsed.clone(),
                deps: EMPTY_RETAINED.with(Arc::clone),
            })
        });
        let mut submitted = false;
        while self.pending.available() > 0 {
            let jobs = candidates.by_ref().take(64).collect::<Vec<_>>();
            if jobs.is_empty() {
                break;
            }
            let kernel = self.kernel.clone();
            #[cfg(test)]
            SCAN_OPTIMIZE.set(SCAN_OPTIMIZE.get() + jobs.len());
            self.pending
                .push(exec.start_background(move || kernel.run(jobs)));
            submitted = true;
        }
        submitted
    }

    pub(super) fn submit(
        &mut self,
        driver: &IncrementalBundler,
        modules: &ModuleTable,
        ids: &[u32],
        scan_pressure: bool,
        has_await: bool,
    ) {
        self.ready.extend(self.pending.ready().flatten());
        if ids.is_empty() || !self.can_submit() {
            return;
        }
        // Saturation leaves the remaining IDs for the normal ready queue.
        // Never wait for capacity or keep typed arenas between stages.
        // When the driver is short of scan results, keep at most one
        // speculative job per worker. Skipped candidates take the normal path.
        let workers = driver.exec.num_threads().max(1);
        let active = (workers * 4).saturating_sub(self.pending.available());
        let available = if scan_pressure {
            workers.saturating_sub(active)
        } else {
            self.pending.available()
        };
        let width = effect_width(ids.len(), workers, active, scan_pressure);
        // Filter before filling a slot. A group of ineligible IDs must not
        // consume an admission or hide later independent work in this page.
        let mut candidates = ids.iter().filter_map(|&id| {
            let module = &modules[&id];
            let parsed = module.parsed.as_ref()?;
            if !module.block_info?.binding_free_effects || !eligible_source(parsed) {
                return None;
            }
            let deps = static_dependencies(module)?;
            // A static edge to an already discovered await is sufficient
            // proof that install() will reject this speculative body. Never
            // delay other branches while waiting for unresolved siblings.
            if has_await
                && deps.iter().any(|dep| {
                    dep.request.kind == ModuleRequestKind::StaticImport
                        && modules
                            .get(&dep.module_id)
                            .is_some_and(|m| m.has_top_level_await)
                })
            {
                return None;
            }
            Some(Candidate {
                id,
                parsed: parsed.clone(),
                deps,
            })
        });
        for _ in 0..available {
            let Some(first) = candidates.next() else {
                break;
            };
            let mut jobs = Vec::with_capacity(width.min(ids.len()));
            jobs.push(first);
            jobs.extend(candidates.by_ref().take(width - 1));
            let kernel = self.kernel.clone();
            #[cfg(test)]
            SCAN_OPTIMIZE.set(SCAN_OPTIMIZE.get() + jobs.len());
            self.pending
                .push(driver.exec.start_background(move || kernel.run(jobs)));
        }
    }

    pub(super) fn install(
        &mut self,
        driver: &IncrementalBundler,
        plans: &mut [CgPlan],
        async_candidates: &FxHashSet<u32>,
    ) -> (usize, Duration) {
        let mut count = 0;
        let mut counts = [0u64; CODEGEN_COUNTER_SHARDS];
        let mut work = Duration::ZERO;
        let mut installed_bytes = 0;
        // Both discovery and refresh already own these jobs. Join at the
        // existing barrier so late results can suppress duplicate optimization
        // instead of waiting for the same work again when the window drops.
        let batches = std::iter::from_fn(|| self.pending.next_finished());
        for output in self.ready.drain(..).chain(batches.flatten()) {
            // BFS plans are dense. Refresh plans contain sorted changed IDs
            // and may also include layout boundaries without a candidate.
            let index = output.id as usize;
            let plan = if plans.get(index).is_some_and(|p| p.id == output.id) {
                &mut plans[index]
            } else {
                let Ok(index) = plans.binary_search_by_key(&output.id, |p| p.id) else {
                    continue;
                };
                &mut plans[index]
            };
            if !plan.cache_codegen
                || plan.retained_requests.is_some()
                || async_candidates.contains(&output.id)
            {
                continue;
            }
            if self.kernel.timing {
                installed_bytes += output.charge();
            }
            plan.retained_requests = Some(output.requests);
            plan.direct = Some(DirectArtifact::Emitted {
                body: output.body,
                mappings: None,
            });
            counts[output.id as usize & (CODEGEN_COUNTER_SHARDS - 1)] += 1;
            work += output.elapsed;
            count += 1;
        }
        if let Some(stats) = &self.kernel.admission.stats {
            stats.installed.store(count, Ordering::Relaxed);
            stats
                .installed_bytes
                .store(installed_bytes, Ordering::Relaxed);
        }
        for (counter, n) in driver.codegen_exec_counts.iter().zip(counts) {
            if n != 0 {
                counter.fetch_add(n, Ordering::Relaxed);
            }
        }
        #[cfg(test)]
        if self.refresh {
            SCAN_OPTIMIZE.set(SCAN_OPTIMIZE.get() + count);
        } else {
            SCAN_INSTALLED.set(SCAN_INSTALLED.get() + count);
        }
        (count, work)
    }
}

fn static_dependencies(module: &ModuleRec) -> Option<Arc<DepIds>> {
    (module.source_type == SourceType::Module
        && module.associated_style.is_none()
        && module.external_deps.is_empty()
        && static_factory(module))
    .then(|| module.dep_ids.clone())
}

fn eligible_source(parsed: &ParsedModule) -> bool {
    parsed.diagnostics.is_empty()
        && !parsed.has_top_level_await
        && parsed.source.len() <= 16384
        && !parsed.deps.iter().any(|d| d.injected_polyfill)
}

pub(super) struct RefreshBatch {
    remaining: usize,
    exec: Arc<Executor>,
    kernel: Kernel,
    producer: flow::Completion<Vec<Output>>,
    jobs: Vec<Candidate>,
}

impl RefreshBatch {
    pub(super) fn add(&mut self, id: u32, module: &ModuleRec, result: &ParsedLayerResult) {
        if !result.block_info.binding_free_effects || !eligible_source(&result.parsed) {
            return;
        }
        // Admission is local to this block. No global counter or capacity wait.
        let cost = size_of::<Candidate>()
            + size_of::<Output>()
            + size_of::<EmittedBody>()
            + module.dep_ids.len() * size_of::<ResolvedModuleRequest>()
            + result.parsed.source.len();
        if cost <= self.remaining
            && let Some(deps) = static_dependencies(module)
        {
            self.remaining -= cost;
            self.jobs.push(Candidate {
                id,
                parsed: result.parsed.clone(),
                deps,
            });
        }
    }

    pub(super) fn dispatch(self) {
        if !self.jobs.is_empty() {
            self.producer
                .schedule_background(&self.exec, move || self.kernel.run(self.jobs));
        }
    }
}

impl Kernel {
    fn run(&self, jobs: Vec<Candidate>) -> Vec<Output> {
        let count = jobs.len();
        let mut outputs = Vec::with_capacity(count);
        let mut bytes = 0;
        for job in jobs {
            if let Some(output) = job.run(&self.compiler, &self.options, self.map_mode, self.timing)
            {
                bytes += output.charge();
                outputs.push(output);
            }
        }
        if let Some(stats) = &self.admission.stats {
            stats.submitted.fetch_add(count, Ordering::Relaxed);
            stats.completed.fetch_add(outputs.len(), Ordering::Relaxed);
            stats.produced_bytes.fetch_add(bytes, Ordering::Relaxed);
        }
        // Reserve once per batch. Even a single oversized result must
        // leave capacity for later small jobs.
        if !self.admission.retain(bytes) {
            outputs.retain(|output| self.admission.retain(output.charge()));
        }
        outputs
    }
}

impl Candidate {
    fn run(
        self,
        compiler: &CompilerBackend,
        options: &OptimizeOptionsInput,
        map_mode: CompilerMapMode,
        timing: bool,
    ) -> Option<Output> {
        let started = timing.then(crate::timer::BuildTimer::now);
        let data = OptimizeLinkerData {
            module_id: self.id,
            deps: self.deps,
            ..Default::default()
        };
        let mut artifact = Arc::new(optimize_module(
            &self.parsed,
            &data,
            &CssCodegenInput {
                inject_style: true,
                ..Default::default()
            },
            options,
            compiler,
        ));
        let elapsed = started.map_or(Duration::ZERO, |t| t.elapsed());
        if !artifact.diagnostics.is_empty()
            || !artifact.optimized.as_ref()?.has_sealed_effect_sites()
        {
            return None;
        }
        let body = emit_linked_body(
            &mut artifact,
            BodyLink::Static { no_esmodule: false },
            compiler,
            map_mode,
        );
        if !body.diagnostics.is_empty() {
            return None;
        }
        Some(Output {
            id: self.id,
            requests: artifact.retained_requests.clone(),
            body: Arc::new(body),
            elapsed,
        })
    }
}

#[test]
fn small_publications_use_bounded_background_groups() {
    assert_eq!(effect_width(8, 4, 0, true), 8);
    assert_eq!(effect_width(40, 4, 0, false), 10);
    assert_eq!(effect_width(512, 4, 0, true), 16);
    assert_eq!(effect_width(512, 4, 0, false), 32);
    assert_eq!(effect_width(32, 4, 2, false), 16);
    assert_eq!(effect_width(32, 4, 3, true), 16);
    assert_eq!(effect_width(32, 4, 10, false), 32);
}

#[test]
fn completed_outputs_share_the_window_even_before_the_host_drains_them() {
    let ledger = Admission::new(1024, false);
    assert!(ledger.retain(512));
    assert!(!ledger.retain(513));
    assert!(ledger.retain(512));
    assert!(!ledger.retain(1));
}

#[test]
fn speculative_effects_preserve_component_style_edges() {
    use wake_common::MemoryFileSystem;

    // HMR offers resolved modules. A wide replacement also offers parsed
    // leaves before the loader's synthetic style edge enters the graph.
    for (hot, width) in [(true, 128), (false, 1024)] {
        let fs = Arc::new(MemoryFileSystem::from_files([
            ("index.js", "console.log('before');"),
            ("pkg/package.json", r#"{"name":"@crab-dev/rc-card"}"#),
            ("pkg/esm/Card.js", "console.log('card');"),
            ("pkg/css/Card.css", ".card{color:red}"),
        ]));
        let entry = Path::new("index.js");
        let mut driver = IncrementalBundler::new(fs.clone());
        driver.set_test_thread_count(4).enable_sourcemap();
        driver.enable_load_cache();
        driver.module_hot = hot;
        if !hot {
            assert!(!driver.build(entry).has_errors());
        }
        let mut source = String::from("import './pkg/esm/Card.js';");
        for id in 1..width {
            let name = format!("leaf-{id}.js");
            source.push_str(&format!("import './{name}';"));
            fs.insert(name, format!("console.log('leaf-{id}');"));
        }
        fs.insert(entry, source);
        if !hot {
            driver.invalidate_paths(&[entry.into()], false);
        }
        SCAN_INSTALLED.set(0);
        let actual = driver.build(entry);
        assert!(!actual.has_errors(), "{:?}", actual.diagnostics);
        assert!(
            SCAN_INSTALLED.get() > 0,
            "plain leaves should still overlap for width {width}"
        );

        let mut reference = IncrementalBundler::new(fs);
        reference.set_test_thread_count(1).enable_sourcemap();
        reference.enable_load_cache();
        reference.module_hot = hot;
        let expected = reference.build(entry);
        assert!(!expected.has_errors(), "{:?}", expected.diagnostics);
        assert_eq!(expected.module_count, width + 2);
        assert_eq!(actual.bundle, expected.bundle);
        assert_eq!(actual.entry().source_map, expected.entry().source_map);
    }
}
