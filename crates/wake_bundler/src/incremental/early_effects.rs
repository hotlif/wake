//! Run graph-independent work during cold discovery or a stable batch refresh.
//! The normal linker remains the only authority for accepting results.
use super::*;
use std::time::Duration;

struct Candidate {
    id: u32,
    parsed: Arc<ParsedModule>,
    deps: DepIds,
}

struct Output {
    id: u32,
    requests: Arc<DepIds>,
    body: Arc<EmittedBody>,
    elapsed: Duration,
}

pub(super) struct Window {
    pending: flow::Completions<Vec<Output>>,
    ready: Vec<Output>,
    kernel: Kernel,
    refresh: bool,
}

#[derive(Clone)]
struct Kernel {
    compiler: CompilerBackend,
    map_mode: CompilerMapMode,
    options: Arc<OptimizeOptionsInput>,
    timing: bool,
}

impl Window {
    pub(super) fn new(
        driver: &IncrementalBundler,
        prepared: &Result<PreparedDefines, String>,
        timing: bool,
        refresh_batches: Option<usize>,
    ) -> Option<Self> {
        if driver.minify
            || driver.drop_console
            || driver.drop_debugger
            || driver.dead_module_elimination
            || driver.component_factories
            || driver.extract_css
            || driver.module_format != ModuleFormat::Iife
        {
            return None;
        }
        Some(Self {
            pending: flow::Completions::new(
                refresh_batches.unwrap_or_else(|| driver.exec.num_threads() * 4),
            ),
            ready: Vec::new(),
            refresh: refresh_batches.is_some(),
            kernel: Kernel {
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

    pub(super) fn submit(
        &mut self,
        driver: &IncrementalBundler,
        modules: &ModuleTable,
        ids: &[u32],
        scan_pressure: bool,
    ) {
        self.ready.extend(self.pending.ready().flatten());
        // Saturation leaves the remaining IDs for the normal ready queue.
        // Never wait for capacity or keep typed arenas between stages.
        // Leave half the speculation window free while scan has little
        // completed work. The normal optimizer owns any skipped candidates.
        let workers = driver.exec.num_threads().max(1);
        let available =
            self.pending
                .available()
                .saturating_sub(if scan_pressure { workers * 2 } else { 0 });
        let width = ids
            .len()
            .div_ceil(workers * 4)
            .clamp(1, if scan_pressure { 16 } else { 32 });
        for group in ids.chunks(width).take(available) {
            let jobs: Vec<_> = group
                .iter()
                .filter_map(|&id| {
                    let module = &modules[&id];
                    let parsed = module.parsed.as_ref()?;
                    if !module.block_info?.binding_free_effects || !eligible_source(parsed) {
                        return None;
                    }
                    Some(Candidate {
                        id,
                        parsed: parsed.clone(),
                        deps: static_dependencies(module)?,
                    })
                })
                .collect();
            if jobs.is_empty() {
                continue;
            }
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
    ) -> (usize, Duration) {
        let mut count = 0;
        let mut counts = [0u64; CODEGEN_COUNTER_SHARDS];
        let mut work = Duration::ZERO;
        // Refresh owns one edge per parse batch. Consume late outputs here
        // instead of draining them on drop and scheduling the same work twice.
        // Discovery remains opportunistic and takes only available results.
        let batches = std::iter::from_fn(|| {
            if self.refresh {
                self.pending.next_finished()
            } else {
                self.pending.ready().next()
            }
        });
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
            if !plan.cache_codegen || plan.retained_requests.is_some() {
                continue;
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
        for (counter, n) in driver.codegen_exec_counts.iter().zip(counts) {
            if n != 0 {
                counter.fetch_add(n, Ordering::Relaxed);
            }
        }
        #[cfg(test)]
        if self.refresh {
            SCAN_OPTIMIZE.set(SCAN_OPTIMIZE.get() + count);
        }
        (count, work)
    }
}

fn static_dependencies(module: &ModuleRec) -> Option<DepIds> {
    (module.source_type == SourceType::Module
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
        jobs.into_iter()
            .filter_map(|job| job.run(&self.compiler, &self.options, self.map_mode, self.timing))
            .collect()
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
