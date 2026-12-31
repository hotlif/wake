//! Plan input validation at the boundary where watcher batches are coalesced.
//! Both strategies feed the same content-addressed compiler and linker.
use super::BuildSession;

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

/// Work performed during the last retained request, excluding output cloning by callers.
#[derive(Clone, Copy, Default, Debug, PartialEq, Eq)]
pub struct ExecutionReport {
    pub selected: ExecutionMode,
    pub reason: PlanReason,
    pub generation: u64,
    /// Reported path events, including repeated notifications before this request.
    pub events: usize,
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
    pub reused_topology: bool,
    pub reused_link_plan: bool,
    /// Largest optimizer submission after admission control.
    pub largest_batch: usize,
    /// Individual estimates exceeding the budget run alone.
    pub oversized_tasks: usize,
    /// Only sampled when a memory target is configured. Includes committed payloads.
    pub estimated_bytes: usize,
    /// Cleared retained tasks after exceeding the byte target or accumulating
    /// too many unreachable input paths. Published output remains readable.
    pub released_cache: bool,
}

#[derive(Default)]
pub(super) struct Planner {
    pub mode: ExecutionMode,
    pub memory_budget: Option<usize>,
    pub inherited: bool,
    pub pressure: bool,
    pub last: ExecutionReport,
    pub events: usize,
    pub structural: bool,
    pub rescan: bool,
}

impl Planner {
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
            p.pressure = b.excess_inactive_inputs();
            if let Some(budget) = p.memory_budget {
                let out = &committed.output;
                let output_bytes = out.bundle.len()
                    + out
                        .chunks
                        .iter()
                        .map(|c| c.code.len() + c.source_map.as_ref().map_or(0, |m| m.len()))
                        .sum::<usize>()
                    + out.assets.iter().map(|a| a.bytes.len()).sum::<usize>()
                    + committed.deferred.as_ref().map_or(0, |d| d.byte_len());
                report.estimated_bytes = b.retained_estimate().saturating_add(output_bytes);
                p.pressure |=
                    report.estimated_bytes > budget.saturating_sub(b.optimizer_budget.unwrap_or(0));
            }
            if p.pressure {
                b.release_session_cache();
                report.released_cache = true;
            }
        } else {
            report.reason = PlanReason::Unchanged;
        }
        p.events = 0;
        p.structural = false;
        p.rescan = false;
    }
}
