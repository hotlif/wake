//! Reclamation at the joined generation boundary. Never drop a parse from
//! the producer that is still publishing its graph.
use super::*;
use std::collections::VecDeque;

const MAX_PENDING: usize = 2048;
const MAX_ATTEMPTS: usize = 128;

#[derive(Clone, Default)]
pub(super) struct Reclamation {
    inactive_sources: usize,
    pending: VecDeque<(u64, Vc<ParsedModule>)>,
}

impl Reclamation {
    // On a stable edit the set of inactive paths does not change. A full
    // scan only needs the live paths, never a walk over past generations.
    pub(super) fn scanned(&mut self, cache: &LoadCache, modules: &ModuleTable, cells: usize) {
        let live = modules.len();
        self.inactive_sources = if cells.saturating_sub(live) > live.saturating_mul(3).max(32) {
            let current: usize = modules
                .values()
                .filter_map(|m| cache.entries.get(&m.path))
                .map(|loaded| loaded.source.len())
                .sum();
            cache.source_bytes.saturating_sub(current)
        } else {
            0
        };
    }

    pub(super) fn nominate(&mut self, key: u64, parse: Vc<ParsedModule>) {
        if self.pending.len() < MAX_PENDING {
            self.pending.push_back((key, parse));
        }
    }
}

fn exceeds(live: usize, inactive: usize, sources: usize, pressure: io_budget::Pressure) -> bool {
    // Under pressure keep the previous count limit. With headroom allow
    // cheap paths to survive under a separate, bounded byte allowance.
    let allowance = live.saturating_mul(32 << 10).clamp(128 << 10, 64 << 20);
    pressure != io_budget::Pressure::Normal
        || inactive
            .saturating_mul(4096)
            .saturating_add(sources.saturating_mul(16))
            > allowance
}

impl IncrementalBundler {
    pub(crate) fn excess_inactive_inputs(&self) -> bool {
        let live = self.last_module_count;
        let inactive = self.content_cells.len().saturating_sub(live);
        inactive > live.saturating_mul(3).max(32)
            && exceeds(
                live,
                inactive,
                self.reclamation.inactive_sources,
                io_budget::current(),
            )
    }

    pub(crate) fn retire_stale_parses(&mut self) -> usize {
        let queue = &mut self.reclamation.pending;
        if queue.is_empty() {
            return 0;
        }
        let (Some(graph), Some(engine)) = (&self.stable_graph, Arc::get_mut(&mut self.engine))
        else {
            return 0;
        };
        // Cap attempts as well as successful retirements. While queued,
        // another path may have acquired the same parse in a later scan.
        let limit = if queue.len() >= MAX_PENDING / 2
            || io_budget::current() != io_budget::Pressure::Normal
        {
            MAX_ATTEMPTS
        } else {
            32
        };
        queue
            .drain(..queue.len().min(limit))
            .filter(|(key, parse)| {
                !graph.scan.owners.contains_key(key) && engine.retire_local_stale_value(*parse)
            })
            .count()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use io_budget::Pressure::*;
    #[test]
    fn byte_allowance_never_extends_the_count_limit_under_pressure() {
        assert!(!exceeds(1025, 4096, 120_000, Normal));
        assert!(exceeds(1025, 4096, 120_000, Elevated));
        assert!(exceeds(1025, 4096, 120_000, Critical));
        assert!(exceeds(1025, 4096, 2 << 20, Normal));
        assert!(exceeds(2, 33, 0, Normal));
        assert!(exceeds(50_000, 160_000, 0, Normal));
    }
}
