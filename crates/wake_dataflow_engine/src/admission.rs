//! Nonblocking, engine-wide admission. Credits follow work even after timeout.
use std::sync::{
    Arc,
    atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering::Relaxed},
};
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Rejection {
    NotPure,
    Messages,
    InFlight,
    Memory,
    MissingReservation,
}
#[derive(Debug)]
pub struct Rejected<I> {
    pub input: I,
    pub reason: Rejection,
}
#[derive(Debug, Default, Clone, Copy)]
pub struct Metrics {
    pub reserved_messages: usize,
    pub lost_traces: u64,
    pub in_flight: usize,
    pub reserved_bytes: usize,
    pub rejected: u64,
    pub migrated_nodes: u64,
    pub batches: u64,
    pub batched_nodes: u64,
    pub executed: u64,
    pub queue_nanos: u64,
    pub execution_nanos: u64,
    pub cache_hits: u64,
    pub coalesced: u64,
    pub completed: u64,
    pub failed: u64,
}
// Count block work once per handoff. Independent writers should not
// invalidate the cache line used by admission or another compute thread.
#[derive(Default)]
#[repr(align(64))]
pub(crate) struct BlockStats {
    pub nodes: AtomicU64,
    pub nanos: AtomicU64,
}

const STRIPES: usize = 16;
static NEXT_STRIPE: AtomicUsize = AtomicUsize::new(0);
thread_local! {
    static STRIPE: usize = NEXT_STRIPE.fetch_add(1, Relaxed) % STRIPES;
}

#[derive(Default)]
pub(crate) struct Counters {
    pub blocks: [BlockStats; STRIPES],
    pub ready_blocks: AtomicUsize,
    pub trace: Option<crossbeam_queue::ArrayQueue<Trace>>,
    pub lost: AtomicU64,
    pub messages: AtomicUsize,
    pub count: AtomicUsize,
    pub bytes: AtomicUsize,
    pub rejected: AtomicU64,
    pub migrated_nodes: AtomicU64,
    pub batches: AtomicU64,
    pub batched_nodes: AtomicU64,
    pub executed: AtomicU64,
    pub queue: AtomicU64,
    pub execution: AtomicU64,
    pub hits: AtomicU64,
    pub coalesced: AtomicU64,
    pub completed: AtomicU64,
    pub failed: AtomicU64,
}
impl Counters {
    pub fn block_stats(&self) -> &BlockStats {
        &self.blocks[STRIPE.with(|index| *index)]
    }

    pub fn snapshot(&self) -> Metrics {
        let in_flight = self.count.load(std::sync::atomic::Ordering::Acquire);
        let (nodes, nanos) = self.blocks.iter().fold((0u64, 0u64), |(n, t), b| {
            (
                n.wrapping_add(b.nodes.load(Relaxed)),
                t.wrapping_add(b.nanos.load(Relaxed)),
            )
        });
        Metrics {
            reserved_messages: self.messages.load(Relaxed),
            lost_traces: self.lost.load(Relaxed),
            in_flight,
            reserved_bytes: self.bytes.load(Relaxed),
            rejected: self.rejected.load(Relaxed),
            migrated_nodes: self.migrated_nodes.load(Relaxed),
            batches: self.batches.load(Relaxed),
            batched_nodes: self.batched_nodes.load(Relaxed).wrapping_add(nodes),
            executed: self.executed.load(Relaxed).wrapping_add(nodes),
            queue_nanos: self.queue.load(Relaxed),
            execution_nanos: self.execution.load(Relaxed).wrapping_add(nanos),
            cache_hits: self.hits.load(Relaxed),
            coalesced: self.coalesced.load(Relaxed),
            completed: self.completed.load(Relaxed),
            failed: self.failed.load(Relaxed),
        }
    }
}
pub(crate) struct Admission {
    pub max: usize,
    pub messages: usize,
    pub memory: Option<usize>,
    pub stats: Arc<Counters>,
}
fn charge(counter: &AtomicUsize, n: usize, max: usize) -> bool {
    counter
        .try_update(Relaxed, Relaxed, |x| x.checked_add(n).filter(|v| *v <= max))
        .is_ok()
}
impl Admission {
    pub fn accept(&self, bytes: usize, messages: usize) -> Result<Arc<Lease>, Rejection> {
        let reject = |reason| {
            self.stats.rejected.fetch_add(1, Relaxed);
            Err(reason)
        };
        if bytes == 0 && self.memory.is_some() {
            return reject(Rejection::MissingReservation);
        }
        if !charge(&self.stats.count, 1, self.max) {
            return reject(Rejection::InFlight);
        }
        if !charge(&self.stats.bytes, bytes, self.memory.unwrap_or(usize::MAX)) {
            self.stats
                .count
                .fetch_sub(1, std::sync::atomic::Ordering::Release);
            return reject(Rejection::Memory);
        }
        if !charge(&self.stats.messages, messages, self.messages) {
            self.stats.bytes.fetch_sub(bytes, Relaxed);
            self.stats
                .count
                .fetch_sub(1, std::sync::atomic::Ordering::Release);
            return reject(Rejection::Messages);
        }
        Ok(Arc::new(Lease {
            messages,
            stats: self.stats.clone(),
            bytes,
            cancelled: AtomicBool::new(false),
        }))
    }
}
pub(crate) struct Lease {
    messages: usize,
    pub stats: Arc<Counters>,
    bytes: usize,
    pub cancelled: AtomicBool,
}
impl Drop for Lease {
    fn drop(&mut self) {
        self.stats.messages.fetch_sub(self.messages, Relaxed);
        self.stats.bytes.fetch_sub(self.bytes, Relaxed);
        self.stats
            .count
            .fetch_sub(1, std::sync::atomic::Ordering::Release);
    }
}

#[derive(Clone, Debug)]
pub struct Trace {
    pub owner_shard: usize,
    pub shard: usize,
    pub path: String,
    pub resource: crate::Resource,
    pub queue: std::time::Duration,
    pub execution: std::time::Duration,
}
impl Counters {
    pub fn record(
        &self,
        (owner_shard, shard): (usize, usize),
        path: &str,
        resource: crate::Resource,
        queued: std::time::Instant,
        start: std::time::Instant,
    ) {
        if owner_shard != shard {
            self.migrated_nodes.fetch_add(1, Relaxed);
        }
        let execution = start.elapsed();
        let queue = start.duration_since(queued);
        self.execution
            .fetch_add(execution.as_nanos() as u64, Relaxed);
        self.queue.fetch_add(queue.as_nanos() as u64, Relaxed);
        if let Some(buffer) = &self.trace
            && buffer
                .force_push(Trace {
                    owner_shard,
                    shard,
                    path: path.to_owned(),
                    resource,
                    queue,
                    execution,
                })
                .is_some()
        {
            self.lost.fetch_add(1, Relaxed);
        }
    }
}
