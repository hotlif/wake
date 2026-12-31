//! Plan input validation at the boundary where watcher batches are coalesced.
//! Both strategies feed the same content-addressed compiler and linker.
use super::{BuildSession, CommittedBuild};
use crate::{BuildOutput, DeferredChunk};
use std::collections::VecDeque;
use std::sync::{Arc, Weak};

#[derive(Clone, Copy, Default, PartialEq, Eq, Debug)]
pub enum ExecutionMode {
    /// Choose a scan using the previous reachable graph and this edit batch.
    #[default]
    Adaptive,
    /// Revalidate the filesystem, including negative resolution dependencies.
    Dense,
    /// Use explicit changes. Structural changes also validate resolution.
    Sparse,
}

#[derive(Clone, Copy, Default, PartialEq, Eq, Debug)]
pub enum PlanReason {
    #[default]
    Unchanged,
    Initial,
    Forced,
    Rescan,
    MemoryPressure,
    Resolution,
    LocalEdit,
    Publication,
}

/// Policy that retired the compiler generation. None implies no full release.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CacheReleaseReason {
    MemoryBudget,
    InternerGrowth,
    InactivePaths,
}

/// Work performed during the last retained request, excluding output cloning by callers.
#[derive(Clone, Copy, Default, Debug, PartialEq, Eq)]
pub struct ExecutionReport {
    pub selected: ExecutionMode,
    pub reason: PlanReason,
    pub generation: u64,
    /// Reported path events, including repeated notifications before this request.
    pub events: usize,
    /// Read attempts to rule out unreported aliases, including failures.
    /// These are generation filesystem queries, separate from module loads.
    pub reported_file_reads: usize,
    /// UTF-8 bytes returned by successful alias checks, including mismatches.
    pub reported_file_bytes: usize,
    /// Untagged notification batches that required a conservative full rescan.
    pub reported_rescans: usize,
    pub loads: u64,
    pub resolutions: u64,
    pub tasks: u64,
    /// Linked TypeScript checks that missed the consumed-import cache.
    pub type_evaluations: usize,
    /// Type solver steps, including cache hits and repeated SCC visits.
    pub type_nodes_visited: usize,
    /// Import edges inspected by solver steps, plus reverse propagation edges.
    pub type_edges_visited: usize,
    /// Read attempts for type-only sources outside the runtime loader.
    pub type_file_reads: usize,
    pub emitted: usize,
    /// Detached leaf reuse across topology changes within this session.
    pub returning: crate::ReturningWork,
    pub reused_topology: bool,
    pub reused_link_plan: bool,
    /// Largest optimizer submission after admission control.
    pub largest_batch: usize,
    /// Individual estimates exceeding the budget run alone.
    pub oversized_tasks: usize,
    /// Full shared table, including strings introduced by previous edits and forks.
    pub interner_bytes: usize,
    /// Runtime input text before reclamation. A fork charges its own logical
    /// snapshot even if the backing storage is shared with another generation.
    pub input_bytes: usize,
    /// Subset of input_bytes outside the current module graph.
    pub inactive_input_bytes: usize,
    /// Input text detached without discarding the active graph. Readers and
    /// other sessions may still own these bytes.
    pub retired_input_bytes: usize,
    /// Current publication, sampled only when a session target is configured.
    pub output_bytes: usize,
    /// Prior publications held by readers, sampled only with a session target.
    /// Up to eight old generations are rechecked per build. Shared pages can
    /// occur in several publications. Tracks snapshots and lazy JSON even
    /// when first read after retirement. This is a logical size, not unique RSS.
    pub reader_generations: usize,
    pub reader_bytes: usize,
    /// Before release, including current output and interner but excluding old
    /// readers (which cannot be reclaimed by resetting the compiler).
    /// Only sampled when a memory target is configured.
    pub estimated_bytes: usize,
    /// Stale parse results discarded without resetting the active graph.
    pub retired_parses: usize,
    pub release_reason: Option<CacheReleaseReason>,
    /// Cleared retained tasks. Published output remains readable.
    pub released_cache: bool,
}

fn output_bytes(out: &BuildOutput) -> usize {
    out.chunks
        .iter()
        .map(|c| c.code.len() + c.source_map.as_ref().map_or(0, String::len))
        .chain(out.assets.iter().map(|a| a.bytes.len()))
        .fold(out.bundle.len(), usize::saturating_add)
}

struct Reader {
    output: Weak<BuildOutput>,
    layout: Weak<DeferredChunk>,
    maps: Vec<(crate::incremental::MapReader, usize)>,
    output_bytes: usize,
    layout_bytes: usize,
}

#[derive(Default)]
struct Readers {
    generations: VecDeque<Reader>,
    bytes: usize,
}

impl Readers {
    fn refresh(&mut self) {
        // Bounded round robin: many slow readers must not turn n edits into
        // n² weak-reference probes. Never retain a page on behalf of the meter.
        for _ in 0..self.generations.len().min(8) {
            let mut r = self.generations.pop_front().unwrap();
            if r.output.strong_count() == 0 {
                self.bytes -= std::mem::take(&mut r.output_bytes);
            }
            if r.layout.strong_count() == 0 {
                self.bytes -= std::mem::take(&mut r.layout_bytes);
            }
            r.maps.retain_mut(|(map, bytes)| {
                let current = map.bytes();
                self.bytes -= *bytes;
                self.bytes += current;
                *bytes = current;
                current != 0
            });
            if r.output_bytes != 0 || r.layout_bytes != 0 || !r.maps.is_empty() {
                self.generations.push_back(r);
            }
        }
    }

    fn observe(&mut self, old: &CommittedBuild) {
        self.refresh();
        let output = (Arc::strong_count(&old.output) > 1).then_some(&old.output);
        let layout = old.deferred.as_ref().filter(|d| Arc::strong_count(d) > 1);
        let maps: Vec<_> = old
            .lazy_maps
            .iter()
            .flat_map(|maps| maps.readers())
            .map(|reader| {
                let bytes = reader.bytes();
                (reader, bytes)
            })
            .collect();
        if output.is_some() || layout.is_some() || !maps.is_empty() {
            let output_bytes = output.map_or(0, |o| output_bytes(o));
            let layout_bytes = layout.map_or(0, |d| d.estimated_bytes());
            self.bytes += output_bytes + layout_bytes + maps.iter().map(|(_, n)| n).sum::<usize>();
            self.generations.push_back(Reader {
                output: output.map_or_else(Weak::new, Arc::downgrade),
                layout: layout.map_or_else(Weak::new, Arc::downgrade),
                maps,
                output_bytes,
                layout_bytes,
            });
        }
    }
}

#[derive(Default)]
pub(super) struct Planner {
    pub mode: ExecutionMode,
    pub memory_budget: Option<usize>,
    pub budget_floor: Option<usize>,
    // One generation of headroom for source text that was actually retired.
    // A number only: no extra owner of the discarded input or loader.
    pub reentry_bytes: usize,
    readers: Readers,
    pub inherited: bool,
    pub pressure: bool,
    pub last: ExecutionReport,
    pub reported: crate::incremental::ReportedWork,
    pub events: usize,
    pub structural: bool,
    pub rescan: bool,
}

impl Planner {
    // Rechecking an unchanged notification may detach just the output
    // counters. Its layout and map still belong to the current publication.
    pub(super) fn detach_output(&mut self, old: &Arc<BuildOutput>) {
        if self.memory_budget.is_some() && Arc::strong_count(old) > 1 {
            let bytes = output_bytes(old);
            self.readers.bytes += bytes;
            self.readers.generations.push_back(Reader {
                output: Arc::downgrade(old),
                output_bytes: bytes,
                layout: Weak::new(),
                layout_bytes: 0,
                maps: Vec::new(),
            });
        }
    }

    pub(super) fn observe_readers(&mut self, previous: Option<&CommittedBuild>) {
        if self.memory_budget.is_some()
            && let Some(old) = previous
        {
            self.readers.observe(old);
        }
    }

    pub fn choose(&self, has_inputs: bool) -> (ExecutionMode, PlanReason) {
        use ExecutionMode::*;
        use PlanReason::*;
        if self.pressure {
            return (Dense, MemoryPressure);
        }
        if self.rescan {
            return (Dense, Rescan);
        }
        if !has_inputs {
            return (Dense, Initial);
        }
        match self.mode {
            Sparse | Dense => (self.mode, Forced),
            // Even broad modifications can reuse validated resolution work.
            // The optimizer independently batches all affected modules.
            Adaptive if self.structural => (Sparse, Resolution),
            Adaptive if self.events > 0 => (Sparse, LocalEdit),
            Adaptive => (Sparse, Publication),
        }
    }
}

impl BuildSession {
    /// Set validation policy for the next edit batch. It is not a semantic input.
    pub fn set_execution_mode(&mut self, mode: ExecutionMode) {
        self.planner.mode = mode;
    }

    /// Soft byte budget for simultaneous optimizer scratch arenas. Does not cap
    /// retained source, outputs or process RSS. None restores automatic scheduling.
    pub fn set_optimizer_budget(&mut self, bytes: Option<usize>) {
        self.bundler.optimizer_budget = bytes;
    }

    /// Soft session target. Reserve a quarter for concurrent optimization.
    /// Keep live readers and the current output even when they exceed the target.
    pub fn set_memory_budget(&mut self, bytes: Option<usize>) {
        if self.planner.memory_budget != bytes {
            self.planner.budget_floor = None;
            self.planner.reentry_bytes = 0;
            self.planner.readers = Readers::default();
        }
        self.planner.memory_budget = bytes;
        self.set_optimizer_budget(bytes.map(|n| n / 4));
    }

    pub fn last_execution(&self) -> ExecutionReport {
        if let Some(c) = &self.committed
            && c.clean_hit
        {
            return ExecutionReport {
                generation: c.generation,
                selected: ExecutionMode::Sparse,
                ..Default::default()
            };
        }
        self.planner.last
    }

    pub(super) fn finish_report(&mut self, built: bool) {
        let p = &mut self.planner;
        let report = &mut p.last;
        let b = &mut self.bundler;
        let reported = std::mem::take(&mut p.reported);
        report.reported_file_reads = reported.reads;
        report.reported_file_bytes = reported.bytes;
        report.reported_rescans = reported.rescans;
        report.loads = b.load_exec_count().saturating_sub(report.loads);
        report.resolutions = b.resolve_exec_count().saturating_sub(report.resolutions);
        report.tasks = b.task_exec_count().saturating_sub(report.tasks);
        if built {
            report.type_evaluations = b.type_work.evaluations;
            report.type_nodes_visited = b.type_work.nodes;
            report.type_edges_visited = b.type_work.edges;
            report.type_file_reads = b.type_work.reads;
            report.largest_batch = b.largest_batch;
            report.oversized_tasks = b.oversized_tasks;
            let committed = self.committed.as_ref().unwrap();
            report.emitted = committed.output.updated_module_count;
            report.returning = b.returning_work();
            let (bytes, excess) = b.sample_interner();
            report.interner_bytes = bytes;
            (report.input_bytes, report.inactive_input_bytes) = b.input_bytes();
            let target = p.memory_budget.map(|budget| {
                let limit = budget.saturating_sub(b.optimizer_budget.unwrap_or(0));
                (limit, b.retained_estimate())
            });
            if !excess {
                // Apply the same text weighting as retained_estimate. A
                // previously oversized live graph cannot exempt idle bytes.
                let source_limit = target.map(|(limit, _)| limit / 16);
                (report.retired_input_bytes, report.retired_parses) =
                    b.retire_inactive_inputs(source_limit);
            }
            if excess {
                report.release_reason = Some(CacheReleaseReason::InternerGrowth);
            } else if b.excess_inactive_inputs() {
                report.release_reason = Some(CacheReleaseReason::InactivePaths);
            }
            if let Some((limit, before)) = target {
                let layout = committed
                    .deferred
                    .as_ref()
                    .or(committed.eager_layout.as_ref());
                report.output_bytes = output_bytes(&committed.output)
                    .saturating_add(layout.map_or(0, |d| d.estimated_bytes()))
                    .saturating_add(b.map_fragments.as_ref().map_or(0, |m| m.estimated_bytes()));
                let fixed = bytes.saturating_add(report.output_bytes);
                report.estimated_bytes = before.saturating_add(fixed);
                let retained = if report.retired_input_bytes == 0 {
                    report.estimated_bytes
                } else {
                    b.retained_estimate().saturating_add(fixed)
                };
                // If even a fresh graph exceeds the target, repeating a reset
                // per edit cannot help. After a shrink ratchet the floor
                // down even when the new graph still exceeds the target.
                let live = report
                    .input_bytes
                    .saturating_sub(report.inactive_input_bytes);
                let reentry = std::mem::take(&mut p.reentry_bytes).min(live.saturating_mul(16));
                if retained <= limit {
                    // On immediate regrowth, do not discard an already cold
                    // reload and force a second one on the following edit.
                    // Never exempt old readers, idle text or a larger graph.
                    p.reentry_bytes = p
                        .budget_floor
                        .unwrap_or(0)
                        .saturating_sub(limit)
                        .min(report.retired_input_bytes.saturating_mul(16));
                    p.budget_floor = None;
                } else if p.budget_floor != Some(0)
                    && retained > p.budget_floor.unwrap_or(limit.saturating_add(reentry))
                {
                    report.release_reason = Some(CacheReleaseReason::MemoryBudget);
                    p.budget_floor = Some(0);
                } else {
                    let allowance = (retained / 8).clamp(1 << 20, 8 << 20);
                    let next = retained.saturating_add(allowance);
                    p.budget_floor = Some(match p.budget_floor {
                        Some(old) if old != 0 => old.min(next),
                        _ => next,
                    });
                }
            }
            p.pressure = report.release_reason.is_some();
            if p.pressure {
                b.release_session_cache();
                report.released_cache = true;
            } else {
                report.retired_parses += b.retire_stale_parses(report.retired_parses);
            }
        } else {
            report.reason = PlanReason::Unchanged;
            if p.memory_budget.is_some() {
                p.readers.refresh();
            }
        }
        report.reader_generations = p.readers.generations.len();
        report.reader_bytes = p.readers.bytes;
        p.events = 0;
        p.structural = false;
        p.rescan = false;
    }
}
