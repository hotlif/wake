//! Bounded, build-local reuse of successful typed optimization. A shape hash
//! only selects a candidate. Every reuse compares the complete typed inputs.

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, OnceLock};
use wake_common::index::Snapshot;

use super::*;
use crate::typed_ir::ProgramTemplate;
use crate::typed_modules::FinalizationSlot;
use crate::typed_pipeline::TypedPipelineError;

type Output = (TypedProgram, TypedPipelineReport, TypedModulePlan, bool);

#[derive(Default)]
pub(crate) struct Templates {
    defines: OnceLock<Vec<TypedValidatedDefine>>,
    slots: OnceLock<Box<[Snapshot<Slot>]>>,
    #[cfg(test)]
    hits: std::sync::atomic::AtomicUsize,
}

#[derive(Default)]
struct Slot {
    seen: Option<u64>,
    entry: Option<Arc<Entry>>,
}

struct Entry {
    program: ProgramTemplate,
    finalization: Arc<FinalizationSlot>,
    dependencies: Vec<TypedEditDependency>,
    options: TypedPipelineOptions,
    module: TypedModuleOptions,
    report: TypedPipelineReport,
    plan: TypedModulePlan,
}

impl Entry {
    // The optimizer treats a static import source as an opaque request. A
    // bijection preserves equality of requests. Final linking still runs
    // independently for the current module and its own resolved targets.
    fn rebind_imports(
        &self,
        input: &TypedProgram,
        dependencies: &[TypedEditDependency],
        module_id: TypedModuleId,
    ) -> Option<Output> {
        if self.dependencies.len() != dependencies.len() || dependencies.is_empty() {
            return None;
        }
        let mut names = HashMap::with_capacity(dependencies.len());
        let mut distinct = HashSet::with_capacity(dependencies.len());
        for (old, new) in self.dependencies.iter().zip(dependencies) {
            if old.origin != new.origin
                || !matches!(old.origin, IrOrigin::Source(_))
                || new.specifier.is_empty()
                || !distinct.insert(new.specifier.as_str())
                || names
                    .insert(old.specifier.as_str(), new.specifier.as_str())
                    .is_some()
            {
                return None;
            }
        }
        let mut plan = self.plan.clone();
        let sites = plan.rebind_static_imports(self.program.optimized(), &names)?;
        let program = self.program.instantiate_imports(input, &names, sites)?;
        let mut report = self.report.clone();
        for dep in &mut report.retained_dependencies {
            dep.specifier = names.get(dep.specifier.as_str())?.to_string();
        }
        plan.rebind_module(module_id);
        Some((program, report, plan, false))
    }
}

impl Templates {
    #[cfg(test)]
    pub(crate) fn hits(&self) -> usize {
        self.hits.load(std::sync::atomic::Ordering::Relaxed)
    }

    pub(super) fn run(
        &self,
        mut input: TypedProgram,
        edits: &TypedEditInput,
        options: &TypedPipelineOptions,
        module: &TypedModuleOptions,
    ) -> Result<(Output, Option<std::sync::Weak<FinalizationSlot>>), TypedPipelineError> {
        let run = |input| run_typed_pipeline_with_modules(input, edits, options, module);
        let TypedEditInput {
            defines,
            expression_edits,
            removals,
            dependencies,
        } = edits;
        if !options.minify
            || module.mode != TypedModuleMode::BundledCommonJs
            || !module.export_stars.is_empty()
            || options.drop_console
            || options.drop_debugger
            || !expression_edits.is_empty()
            || !removals.is_empty()
            || input.nodes().len() > 512
            // The prepared batch owns a single validated set. Keep one copy
            // of expression trees and require equality on every lookup.
            || self.defines.get_or_init(|| defines.clone()) != defines
        {
            return run(input).map(|out| (out, None));
        }
        let key = shape(&input);
        let slots = self
            .slots
            .get_or_init(|| (0..256).map(|_| Snapshot::default()).collect());
        let slot = &slots[key as usize % slots.len()];
        let observed = slot.load();
        let admit = observed.seen == Some(key);
        let candidate = observed.entry.clone();
        if !admit {
            slot.publish(
                &observed,
                Slot {
                    seen: Some(key),
                    entry: candidate.clone(),
                },
            );
        }
        if let Some(entry) = &candidate
            && entry.options == *options
            && same_module_policy(&entry.module, module)
        {
            if entry.dependencies == *dependencies {
                if entry.program.instantiate(&mut input) {
                    #[cfg(test)]
                    self.hits.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                    let mut plan = entry.plan.clone();
                    plan.rebind_module(module.module_id);
                    return Ok((
                        (input, entry.report.clone(), plan, false),
                        Some(Arc::downgrade(&entry.finalization)),
                    ));
                }
            } else if let Some(output) =
                entry.rebind_imports(&input, dependencies, module.module_id)
            {
                #[cfg(test)]
                self.hits.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                return Ok((output, None));
            }
        }
        if !admit {
            return run(input).map(|out| (out, None));
        }
        let original = input.clone();
        let output = run(input)?;
        // Reject any edit, inlining, propagation or control-flow change that
        // could move a data operand into a value-sensitive position.
        if !output.3
            && output.0.nodes().len() <= 1024
            && output.1.stats.passes.iter().all(|p| {
                p.changes == 0
                    || matches!(
                        p.pass,
                        OptimizationPass::MergeStatements
                            | OptimizationPass::LatePeephole
                            | OptimizationPass::MangleProperties
                            | OptimizationPass::ReuseVariableSlots
                            | OptimizationPass::MangleIdentifiers
                    )
            })
            && let Some(program) = ProgramTemplate::new(original, &output.0)
        {
            let entry = Arc::new(Entry {
                program,
                finalization: Arc::default(),
                dependencies: dependencies.clone(),
                options: options.clone(),
                module: module.clone(),
                report: output.1.clone(),
                plan: output.2.clone(),
            });
            slot.publish(
                &observed,
                Slot {
                    seen: Some(key),
                    entry: Some(entry),
                },
            );
        }
        Ok((output, None))
    }
}

fn same_module_policy(a: &TypedModuleOptions, b: &TypedModuleOptions) -> bool {
    let TypedModuleOptions {
        mode,
        module_id,
        preserve_all_exports,
        export_stars,
        removable_requests,
        associated_request,
        observed_export_names,
        linker_liveness,
    } = a;
    *mode == b.mode
        && *preserve_all_exports == b.preserve_all_exports
        && *export_stars == b.export_stars
        && *removable_requests == b.removable_requests
        && *associated_request == b.associated_request
        && *observed_export_names == b.observed_export_names
        && linker_liveness.roots.len() == b.linker_liveness.roots.len()
        && linker_liveness
            .roots
            .iter()
            .zip(&b.linker_liveness.roots)
            .all(|(x, y)| x.module == *module_id && y.module == b.module_id && x.symbol == y.symbol)
}

fn shape(input: &TypedProgram) -> u64 {
    let mut key = input.nodes().len() as u64;
    for node in input.nodes() {
        if let Some(span) = node.origin().anchor() {
            key = (key.rotate_left(13) ^ (u64::from(span.lo) << 32 | u64::from(span.hi)))
                .wrapping_mul(0x9e3779b97f4a7c15);
        }
    }
    key
}
