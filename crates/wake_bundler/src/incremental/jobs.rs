//! Build parse and optimizer jobs for both the initial pass and cache recovery.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use wake_common::{Diagnostic, FxHashMap};
use wake_compiler_core::PreparedDefines;
use wake_turbo::{Engine, TaskOutput, Vc};

use super::{
    CgPlan, CssCodegenInput, IncrementalBundler, ModuleRec, OptimizeArtifact, OptimizeOptionsInput,
    extend_module_diagnostics, optimize_request, par_request_batched, parse_request, path_to_slash,
};

/// Reuse the path's cell so unchanged values preserve the engine revision.
pub(super) fn update_input<T: TaskOutput>(
    engine: &Engine,
    cells: &mut FxHashMap<PathBuf, Vc<T>>,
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

impl IncrementalBundler {
    /// The caller selects misses. Ordered results keep diagnostics in plan order.
    pub(super) fn parse_planned_modules(
        &self,
        indices: &[usize],
        plans: &[CgPlan],
        modules: &mut FxHashMap<u32, ModuleRec>,
        diagnostics: &mut Vec<Diagnostic>,
    ) {
        if indices.is_empty() {
            return;
        }
        let requests: Vec<_> = indices
            .iter()
            .map(|&i| {
                let rec = &modules[&plans[i].id];
                let cell = rec.content_vc;
                let source_type = rec.source_type;
                let compiler = self.compiler.clone();
                let jsx = self.jsx.clone();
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
        plan: &CgPlan,
        module: &ModuleRec,
        css: CssCodegenInput,
        prepared_defines: &Result<PreparedDefines, String>,
    ) -> impl FnOnce() -> (Vc<OptimizeArtifact>, Arc<OptimizeArtifact>) + Send + 'static + use<>
    {
        let parse = module.parse_vc.expect("optimizer miss must be parsed");
        let linker = plan.optimize_linker_vc;
        let compiler = self.compiler.clone();
        let css = update_input(&self.engine, &mut self.css_codegen_cells, &plan.path, css);
        let options = update_input(
            &self.engine,
            &mut self.optimize_options_cells,
            &plan.path,
            OptimizeOptionsInput {
                define: self.define.iter().cloned().collect(),
                prepared_defines: prepared_defines.clone(),
                minify: self.minify,
                drop_console: self.drop_console,
                drop_debugger: self.drop_debugger,
                module_name: path_to_slash(&plan.path),
                one_shot: self.one_shot,
            },
        );
        move || optimize_request(parse, linker, css, options, compiler)
    }
}
