//! Build parse, optimizer and emission jobs for both the initial pass and cache recovery.

use crate::incremental::ModuleTable;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::Ordering;

use wake_cache::CachedModuleMappings;
use wake_common::{Diagnostic, FxHashMap, Span};
use wake_compiler_core::{MapMode, PreparedDefines};
use wake_dataflow_engine::incremental::{Engine, TaskOutput, Vc};
use wake_dataflow_engine::worker::flow::{Flow, writers};

use super::{
    CODEGEN_COUNTER_SHARDS, CgPlan, CssCodegenInput, DirectArtifact, EmitLinkerData, EmittedBody,
    IncrementalBundler, ModuleRec, OptimizeArtifact, OptimizeLinkerData, OptimizeOptionsInput,
    OptimizerLinker, ParsedModule, body_key_of, emit_body, emit_body_request,
    extend_module_diagnostics, hash_emit_linker, optimize_module, optimize_request,
    par_request_batched, parse_request, path_to_slash,
};

impl EmitLinkerData {
    pub(super) fn single_file(
        rec: &ModuleRec,
        resource_urls: Vec<(Span, String, String)>,
        no_esmodule: bool,
    ) -> Self {
        Self {
            resource_urls,
            deps: rec.dep_ids.as_ref().clone(),
            dyn_chunks: Vec::new(),
            runtime_imports: rec.runtime_imports.clone(),
            runtime_import_expose: None,
            shared_imports: rec.shared_imports.clone(),
            async_deps: Vec::new(),
            ordered_evaluation: rec.has_top_level_await,
            no_esmodule,
        }
    }
}

#[allow(
    clippy::large_enum_variant,
    reason = "Direct is the per-module cold build path. Keep inputs inline to avoid a second allocation per job."
)]
enum OptimizerInputs {
    Direct {
        parsed: Option<Arc<ParsedModule>>,
        linker: OptimizerLinker,
        css: CssCodegenInput,
        options: OptimizeOptionsInput,
    },
    Tracked {
        linker: Vc<OptimizeLinkerData>,
        css: Vc<CssCodegenInput>,
        options: Vc<OptimizeOptionsInput>,
    },
}

/// Reuse the path's cell so unchanged values preserve the engine revision.
pub(super) fn update_input<T: TaskOutput>(
    engine: &Engine,
    cells: &mut super::ForkMap<PathBuf, Vc<T>>,
    path: &Path,
    data: T,
) -> Vc<T> {
    if let Some(&cell) = cells.get(path) {
        engine.set_input(cell, data);
        cell
    } else {
        let cell = engine.new_input(data);
        cells.insert(path.to_path_buf(), cell);
        cell
    }
}

type PendingEmission = (u128, Arc<String>, Arc<CachedModuleMappings>);

// The destination is a second input. Until publication is authorized,
// the completed encoding is an owned value and occupies no worker.
pub(super) struct CacheEncoding(Flow<wake_cache::PreparedStore>);

impl CacheEncoding {
    pub(super) fn prepared(self) -> wake_cache::PreparedStore {
        self.0.finish()
    }
}

#[derive(Default)]
pub(crate) struct PublicationStore(Option<Flow<Option<Diagnostic>>>);

impl PublicationStore {
    pub(super) fn start(&mut self, task: CacheEncoding, path: PathBuf) {
        assert!(self.0.is_none());
        self.0 = Some(task.0.then(writers(), move |mut store| {
            let _progress =
                wake_common::progress::phase("cache-store", || path.display().to_string());
            let clock = std::env::var_os("WAKE_TIMING").map(|_| crate::timer::BuildTimer::now());
            let mut warnings = Vec::new();
            let result = store.store(&path);
            let target = super::CacheDestination::Build(path);
            target.record_store(result, &mut warnings);
            drop(store);
            if let Some(clock) = clock {
                eprintln!("[wake-cache] publication={:.1?}", clock.elapsed());
            }
            target.warning(warnings)
        }));
    }

    #[cfg(test)]
    pub(super) fn is_pending(&self) -> bool {
        self.0.is_some()
    }

    pub(crate) fn finish(mut self, output: &mut crate::BuildOutput) {
        let Some(task) = self.0.take() else { return };
        let started = std::env::var_os("WAKE_TIMING").map(|_| crate::timer::BuildTimer::now());
        if let Some(warning) = task.finish() {
            super::push_cache_warning(&mut output.diagnostics, warning);
        }
        if let Some(started) = started {
            eprintln!("[wake-cache] publication-wait={:.1?}", started.elapsed());
        }
    }
}

impl Drop for PublicationStore {
    fn drop(&mut self) {
        // Do not let an authorized write escape the host transaction.
        if let Some(task) = self.0.take() {
            let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| task.finish()));
            if let Err(panic) = result
                && !std::thread::panicking()
            {
                std::panic::resume_unwind(panic);
            }
        }
    }
}

impl IncrementalBundler {
    pub(super) fn start_cache_encoding(
        &mut self,
        emissions: impl Iterator<Item = PendingEmission>,
    ) -> Option<CacheEncoding> {
        if !matches!(
            self.cache_destination,
            Some(super::CacheDestination::Build(_))
        ) || !self.cache.as_ref()?.is_dirty()
        {
            return None;
        }
        let pending = emissions.collect::<Vec<_>>();
        #[cfg(test)]
        {
            self.background_emissions += pending.len();
        }
        let mut cache = self.cache.take().expect("dirty cache");
        Some(CacheEncoding(self.exec.start(move || {
            let started = std::env::var_os("WAKE_TIMING").map(|_| crate::timer::BuildTimer::now());
            let entries = pending.len();
            for (key, code, mappings) in pending {
                cache.put_emission(key, code, mappings);
            }
            let inserted = started.as_ref().map(|t| t.elapsed());
            let store = cache.prepare_first_store();
            if let (Some(start), Some(insert)) = (started, inserted) {
                eprintln!(
                    "[wake-cache] emissions={entries} insert={insert:.1?} prepare={:.1?}",
                    start.elapsed().saturating_sub(insert)
                );
            }
            store
        })))
    }

    // Both scheduling paths run exactly the same emission, including cache
    // identity and mapping construction. Only the handoff point differs.
    pub(super) fn stream_job(
        &self,
        plan: &CgPlan,
        module: &ModuleRec,
        urls: &FxHashMap<u32, Vec<(Span, String, String)>>,
        optimizer_salt: u64,
    ) -> impl FnOnce(&mut Arc<OptimizeArtifact>) -> (u128, DirectArtifact) + Send + use<> {
        // No final-layout rewrite or persisted key is needed here. The
        // worker already owns the optimizer's resolved, retained requests.
        let persist = plan.cache_codegen && self.cache.is_some();
        let no_esmodule = self.minify;
        let data =
            (persist || !super::static_factory(module) || urls.contains_key(&plan.id)).then(|| {
                Box::new(EmitLinkerData::single_file(
                    module,
                    urls.get(&plan.id).cloned().unwrap_or_default(),
                    no_esmodule,
                ))
            });
        let compiler = self.compiler.clone();
        let counts = self.codegen_exec_counts.clone();
        let shard = plan.id as usize & (CODEGEN_COUNTER_SHARDS - 1);
        let progress_path = wake_common::progress::enabled().then(|| path_to_slash(&module.path));
        let content = plan.content_key;
        let linker = plan.optimize_linker_hash;
        let defines = self.define_hash;
        let map_mode = self.direct_map_mode();
        let terminal = self.one_shot;
        move |artifact| {
            let key = if persist {
                body_key_of(
                    content,
                    linker,
                    defines,
                    optimizer_salt,
                    hash_emit_linker(data.as_deref().expect("persistent link facts")),
                )
            } else {
                0
            };
            let _progress =
                wake_common::progress::task("codegen", || progress_path.unwrap_or_default());
            counts[shard].fetch_add(1, Ordering::Relaxed);
            let link = match data.as_deref() {
                Some(data) => super::BodyLink::Layout(data),
                None => super::BodyLink::Static { no_esmodule },
            };
            let mut body = Arc::new(super::emit_linked_body(artifact, link, &compiler, map_mode));
            let mappings = if terminal {
                EmittedBody::prepare_streamed(&mut body, persist)
            } else {
                None
            };
            (key, DirectArtifact::Emitted { body, mappings })
        }
    }

    pub(crate) fn direct_map_mode(&self) -> MapMode {
        if self.fixed_output_options && !self.sourcemap && self.cache.is_none() {
            MapMode::None
        } else {
            MapMode::SourceMap
        }
    }

    /// Follow only already retained requests from a proven live issuer. An edge back
    /// to an earlier window can make another module live later. Leave such modules to
    /// the full graph pass, which also handles cycles and final diagnostic ordering.
    pub(super) fn emit_confirmed_bodies(
        &mut self,
        indices: &[usize],
        plans: &mut [CgPlan],
        modules: &ModuleTable,
        urls: &FxHashMap<u32, Vec<(Span, String, String)>>,
        confirmed: &mut [bool],
        optimizer_salt: u64,
    ) {
        let mut ready = Vec::with_capacity(indices.len());
        let mut jobs = Vec::with_capacity(indices.len());
        for &i in indices {
            let plan = &mut plans[i];
            if !confirmed[plan.id as usize] {
                continue;
            }
            let retained = plan.retained_requests.as_ref().expect("optimized requests");
            for request in retained.iter() {
                confirmed[request.module_id as usize] = true;
            }
            if matches!(plan.direct, Some(DirectArtifact::Emitted { .. })) {
                continue;
            }
            let Some(DirectArtifact::Optimized(mut artifact)) = plan.direct.take() else {
                unreachable!("live streaming plan has a direct optimizer result");
            };
            let job = self.stream_job(plan, &modules[&plan.id], urls, optimizer_salt);
            ready.push(i);
            jobs.push(move || job(&mut artifact));
        }
        if jobs.is_empty() {
            return;
        }
        #[cfg(test)]
        {
            self.streamed_bodies += jobs.len();
        }
        let bodies = par_request_batched(&self.engine, &self.exec, jobs);
        for (i, (key, direct)) in ready.into_iter().zip(bodies) {
            plans[i].body_key = key;
            plans[i].direct = Some(direct);
        }
    }

    pub(super) fn body_job(
        &self,
        plan: &mut CgPlan,
        module: &ModuleRec,
    ) -> impl FnOnce() -> (Option<Vc<EmittedBody>>, Arc<EmittedBody>, bool) + Send + use<> {
        let direct = match plan.direct.take() {
            Some(DirectArtifact::Optimized(artifact)) => Some((
                artifact,
                plan.emit_linker_data
                    .take()
                    .expect("one-shot final linker value"),
            )),
            Some(DirectArtifact::Emitted { .. }) => unreachable!("body already emitted"),
            None => None,
        };
        let optimized_vc = plan.optimized_vc;
        let emit_linker_vc = plan.emit_linker_vc;
        let map_mode = self.direct_map_mode();
        let compiler = self.compiler.clone();
        let counts = self.codegen_exec_counts.clone();
        let shard = plan.id as usize & (CODEGEN_COUNTER_SHARDS - 1);
        let progress_path = wake_common::progress::enabled().then(|| path_to_slash(&module.path));
        move || {
            let _progress =
                wake_common::progress::task("codegen", || progress_path.unwrap_or_default());
            if let Some((mut artifact, data)) = direct {
                counts[shard].fetch_add(1, Ordering::Relaxed);
                (
                    None,
                    Arc::new(emit_body(&mut artifact, &data, &compiler, map_mode)),
                    true,
                )
            } else {
                let (vc, body, executed) = emit_body_request(
                    optimized_vc.expect("body miss optimizer value"),
                    emit_linker_vc.expect("final linker value"),
                    compiler,
                    counts,
                    shard,
                );
                (Some(vc), body, executed)
            }
        }
    }

    /// The caller selects misses. Ordered results keep diagnostics in plan order.
    pub(super) fn parse_planned_modules(
        &self,
        indices: &[usize],
        plans: &[CgPlan],
        modules: &mut ModuleTable,
        diagnostics: &mut Vec<Diagnostic>,
    ) {
        if indices.is_empty() {
            return;
        }
        let requests: Vec<_> = indices
            .iter()
            .map(|&i| {
                let rec = &modules[&plans[i].id];
                let cell = rec.tracked_content();
                let source_type = rec.source_type;
                let compiler = self.compiler.clone();
                let jsx = self.jsx.for_path(&rec.path);
                let target = self.target.clone();
                // dev runtime 的 `fileName`：统一正斜杠，避免 Windows 反斜杠进入产物。
                let file_name = jsx.dev.then(|| Arc::<str>::from(path_to_slash(&rec.path)));
                let progress_path =
                    wake_common::progress::enabled().then(|| path_to_slash(&rec.path));
                move || {
                    let _progress =
                        wake_common::progress::task("parse", || progress_path.unwrap_or_default());
                    parse_request(cell, compiler, source_type, jsx, target, file_name)
                }
            })
            .collect();
        let results = par_request_batched(&self.engine, &self.exec, requests);
        for (&i, (parse_vc, parsed)) in indices.iter().zip(results) {
            let rec = modules
                .get_mut(&plans[i].id)
                .expect("planned module must exist");
            extend_module_diagnostics(diagnostics, &parsed.diagnostics, &rec.path);
            rec.parse_vc = Some(parse_vc);
            rec.parsed = Some(parsed);
        }
    }

    pub(super) fn optimizer_job(
        &mut self,
        plan: &mut CgPlan,
        module: &mut ModuleRec,
        css: CssCodegenInput,
        prepared_defines: &Result<PreparedDefines, String>,
        fuse_hot: bool,
    ) -> impl FnOnce() -> (Option<Vc<OptimizeArtifact>>, Arc<OptimizeArtifact>) + Send + use<> {
        let compiler = self.compiler.clone();
        let parse = module.parse_vc;
        let options = OptimizeOptionsInput {
            define: Arc::clone(&self.define),
            prepared_defines: prepared_defines.clone(),
            minify: self.minify,
            drop_console: self.drop_console,
            drop_debugger: self.drop_debugger,
            module_name: path_to_slash(&module.path),
            // Fused factories consume the optimizer arena on this worker.
            // The retained graph keeps only their emitted body.
            one_shot: self.one_shot || fuse_hot,
        };
        let inputs = match plan
            .optimize_linker
            .take()
            .expect("one optimizer job per plan")
        {
            OptimizerLinker::Tracked(linker) if !fuse_hot => OptimizerInputs::Tracked {
                linker,
                css: update_input(&self.engine, &mut self.css_codegen_cells, &module.path, css),
                options: update_input(
                    &self.engine,
                    &mut self.optimize_options_cells,
                    &module.path,
                    options,
                ),
            },
            linker => {
                OptimizerInputs::Direct {
                    // Resource and static CSS analysis are complete. Only native ESM
                    // still needs the parse owner to validate the final live graph.
                    parsed: if parse.is_none() && self.module_format != super::ModuleFormat::Esm {
                        module.parsed.take()
                    } else {
                        module.parsed.clone()
                    },
                    linker,
                    css,
                    options,
                }
            }
        };
        move || match inputs {
            OptimizerInputs::Direct {
                parsed,
                linker,
                css,
                options,
            } => {
                // An identical source in an earlier scan layer can supply only the parse Vc.
                let parsed = parsed.unwrap_or_else(|| parse.expect("retained parse").read());
                let tracked;
                let linker = match &linker {
                    OptimizerLinker::Direct(data) => data.as_ref(),
                    OptimizerLinker::Tracked(cell) => {
                        tracked = cell.read();
                        tracked.as_ref()
                    }
                };
                let result = optimize_module(&parsed, linker, &css, &options, &compiler);
                (None, Arc::new(result))
            }
            OptimizerInputs::Tracked {
                linker,
                css,
                options,
            } => {
                let (vc, result) = optimize_request(
                    parse.expect("tracked parse"),
                    linker,
                    css,
                    options,
                    compiler,
                );
                (Some(vc), result)
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use wake_common::MemoryFileSystem;

    #[test]
    fn one_shot_omits_mapping_collection_only_without_consumers() {
        let fs = Arc::new(MemoryFileSystem::new());
        let mut terminal = IncrementalBundler::new_one_shot(fs.clone());
        assert_eq!(terminal.direct_map_mode(), MapMode::None);
        terminal.enable_sourcemap();
        assert_eq!(terminal.direct_map_mode(), MapMode::SourceMap);
        let mut cached = IncrementalBundler::new_one_shot(fs.clone());
        let dir = tempfile::tempdir().unwrap();
        cached.enable_persistent_cache(dir.path().join("bundle.bin"));
        assert_eq!(cached.direct_map_mode(), MapMode::SourceMap);
        assert_eq!(
            IncrementalBundler::new(fs).direct_map_mode(),
            MapMode::SourceMap
        );
    }

    #[test]
    fn one_shot_wide_layers_emit_confirmed_leaves_in_the_optimizer() {
        let fs = Arc::new(MemoryFileSystem::new());
        let mut entry = String::new();
        for group in 0..32 {
            let mut branch = String::new();
            for leaf in 0..32 {
                let id = group * 32 + leaf;
                let name = format!("leaf-{id}.js");
                fs.insert(name.clone(), format!("console.log({id});"));
                branch.push_str(&format!("import './{name}';"));
            }
            let name = format!("branch-{group}.js");
            fs.insert(name.clone(), branch);
            entry.push_str(&format!("import './{name}';"));
        }
        fs.insert("entry.js", entry);
        let build = |workers| {
            let mut bundler = IncrementalBundler::new_one_shot(fs.clone());
            bundler
                .set_test_thread_count(workers)
                .enable_minify()
                .enable_dead_module_elimination();
            let output = bundler.build(Path::new("entry.js"));
            assert!(!output.has_errors(), "{:?}", output.diagnostics);
            assert_eq!(output.module_count, 1057);
            assert_eq!(bundler.streamed_bodies, 1057);
            if workers == 4 {
                // The first four jobs include three branches. Their 96 leaves
                // already run alongside the remaining 29 branches. The next
                // 928 leaves must fit in one run despite a 512-result window.
                assert_eq!(bundler.longest_fused_run, (32 - 3) * 32);
            }
            (output.bundle, bundler.fused_bodies)
        };
        let (serial, _) = build(1);
        let (parallel, fused) = build(4);
        assert_eq!(parallel, serial);
        // The scheduler should never have to park a whole window of leaf arenas.
        assert!(fused >= 1024, "fused {fused} of 1057");
    }

    #[test]
    fn one_shot_windows_defer_layout_sensitive_graphs_to_the_final_pass() {
        let fs = Arc::new(MemoryFileSystem::new());
        let mut entry = String::new();
        for index in 0..140 {
            let path = format!("mod-{index}.js");
            entry.push_str(&format!("import './{path}';"));
            fs.insert(path, format!("console.log({index});"));
        }
        fs.insert("lazy.js", "export const lazy = 1;");
        entry.push_str("import('./lazy.js').then(console.log);");
        fs.insert("entry.js", entry);
        for (mapped, split, async_leaf) in [
            (false, false, false),
            (true, false, false),
            (false, true, false),
            (false, false, true),
        ] {
            if async_leaf {
                fs.insert("mod-139.js", "await Promise.resolve(139);");
            }
            let build = |mut bundler: IncrementalBundler| {
                bundler
                    .set_test_thread_count(1)
                    .enable_minify()
                    .enable_dead_module_elimination();
                if mapped {
                    bundler.enable_sourcemap();
                }
                if split {
                    bundler.enable_code_splitting();
                }
                let output = bundler.build(Path::new("entry.js"));
                assert!(!output.has_errors(), "{:?}", output.diagnostics);
                // The entry is initially live. Only the next window's 14
                // leaves are already confirmed when their optimization begins.
                let fused = bundler.one_shot && !mapped && !split && !async_leaf;
                assert_eq!(bundler.fused_bodies, if fused { 15 } else { 0 });
                (output, bundler.streamed_bodies)
            };
            let (regular, _) = build(IncrementalBundler::new(fs.clone()));
            let (terminal, count) = build(IncrementalBundler::new_one_shot(fs.clone()));
            assert_eq!(
                count,
                if mapped || split || async_leaf {
                    0
                } else {
                    142
                }
            );
            assert_eq!(terminal.bundle, regular.bundle);
            assert_eq!(terminal.updated_module_count, regular.updated_module_count);
            assert_eq!(terminal.chunks.len(), regular.chunks.len());
            for (actual, expected) in terminal.chunks.iter().zip(&regular.chunks) {
                assert_eq!(actual.code, expected.code);
                assert_eq!(actual.source_map, expected.source_map);
            }
        }
    }
}
