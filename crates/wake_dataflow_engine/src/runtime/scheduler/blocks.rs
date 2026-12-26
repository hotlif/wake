//! Workers claim independent subtrees. A join's first producer deposits
//! its output and leaves. The second owns the continuation, in port order.
use super::slot::{Recycle, Slots};
use super::*;
use crate::plan::Blocks;
use std::ops::Range;
use std::time::Duration;

thread_local! {
    // A Worker may resume a different runner next time. Only retain empty,
    // bounded storage across turns. Unwinding drops the borrowed Vec.
    static RANGES: std::cell::Cell<Vec<RangeWork>> = const { std::cell::Cell::new(Vec::new()) };
    static SCRATCH:std::cell::Cell<Vec<Value>>=const{std::cell::Cell::new(Vec::new())};
}

struct Batch {
    plan: Arc<Blocks>,
    cursor: AtomicUsize,
    slots: Slots,
    spare: AtomicUsize,
    window: usize,
    lease: Arc<Lease>,
}

pub(in crate::runtime) struct Runner {
    seed: Option<Value>,
    roots: Range<usize>,
    recycle: Recycle,
    pending: Vec<RangeWork>,
    queued: Instant,
    // Return admission only after the seed and pending edge values drop.
    batch: Arc<Batch>,
}
impl Batch {
    // A newly admitted graph can take its share on the next split. Existing
    // branches are never suspended: they may be needed to free a join.
    fn claim_branch(&self) -> bool {
        let spare = self.spare.load(Ordering::Relaxed);
        if spare == 0 {
            return false;
        }
        let submissions = self.lease.stats.count.load(Ordering::Relaxed).max(1);
        let limit = self.window.div_ceil(submissions);
        if self.window - spare >= limit {
            return false;
        }
        self.spare
            .compare_exchange(spare, spare - 1, Ordering::Relaxed, Ordering::Relaxed)
            .is_ok()
    }
}
impl Driver {
    pub(super) fn start_blocks(
        &mut self,
        id: Id,
        plan: Arc<Blocks>,
        input: Value,
        budget: usize,
        pools: &Pools,
        address: &Address,
    ) {
        // Admission reserves the caller's payload estimate. Use it also
        // as a soft ceiling for speculative runner-local scratch.
        let scratch = size_of::<Runner>() + 16 * size_of::<Value>();
        let window = pools[0]
            .window(true)
            .saturating_mul(2)
            .min((budget / scratch).max(1));
        let submissions = self.runs[&id]
            .lease
            .stats
            .count
            .load(Ordering::Relaxed)
            .max(1);
        let width = window.div_ceil(submissions).min(plan.roots().len());
        let batch = Arc::new(Batch {
            cursor: AtomicUsize::new(0),
            slots: Slots::new(plan.slots()),
            spare: AtomicUsize::new(window - 1),
            window,
            lease: self.runs[&id].lease.clone(),
            plan,
        });
        if let Some(edges) = batch
            .plan
            .chain()
            .or_else(|| batch.plan.edges().map(|e| e.range(0)))
        {
            let work = RangeWork {
                source: 0,
                edges,
                value: input,
            };
            self.dispatch_blocks(id, Runner::branch(batch, vec![work]), pools, address);
            return;
        }
        for _ in 0..width {
            let runner = Runner {
                roots: 0..0,
                seed: Some(batch.plan.duplicate(&input)),
                recycle: Recycle::default(),
                pending: vec![],
                batch: batch.clone(),
                queued: Instant::now(),
            };
            self.dispatch_blocks(id, runner, pools, address);
        }
    }
    pub(super) fn dispatch_blocks(
        &mut self,
        id: Id,
        mut runner: Runner,
        pools: &Pools,
        address: &Address,
    ) {
        self.active[0] += 1;
        let target = address.clone();
        runner
            .batch
            .lease
            .stats
            .ready_blocks
            .fetch_add(1, Ordering::Relaxed);
        pools[0].dispatch(move || {
            runner
                .batch
                .lease
                .stats
                .ready_blocks
                .fetch_sub(1, Ordering::Relaxed);
            let _scope = crate::worker::context::Scope::enter();
            let result = catch_unwind(AssertUnwindSafe(|| {
                let mut stack = SCRATCH.take();
                let result = runner.drive(id, &target, &mut stack);
                stack.clear();
                if stack.capacity() <= 128 {
                    SCRATCH.set(stack);
                }
                result
            }))
            .unwrap_or_else(|_| {
                Err(Failure::Panic {
                    path: "block".to_owned(),
                })
            });
            let resume = match result {
                Ok(None) => runner.has_work(),
                done => {
                    let event = Event::Finished(done.map(|v| v.unwrap()));
                    target.post(Command::Observe(id, event));
                    false
                }
            };
            if !resume && runner.seed.is_none() {
                if runner.pending.is_empty() && runner.pending.capacity() <= 128 {
                    RANGES.set(std::mem::take(&mut runner.pending));
                }
                runner.batch.spare.fetch_add(1, Ordering::Relaxed);
            }
            runner.queued = Instant::now();
            target.post(Command::YieldBlocks(id, resume.then_some(runner)));
        });
    }
}
impl Runner {
    fn has_work(&self) -> bool {
        !self.batch.lease.cancelled.load(Ordering::Acquire)
            && (!self.roots.is_empty()
                || !self.pending.is_empty()
                || self.batch.cursor.load(Ordering::Relaxed) < self.batch.plan.roots().len())
    }

    fn drive(
        &mut self,
        id: Id,
        target: &Address,
        stack: &mut Vec<Value>,
    ) -> Result<Option<Value>, Failure> {
        use Ordering::Relaxed;
        let batch = &self.batch;
        let stats = &batch.lease.stats;
        let began = Instant::now();
        stats.batches.fetch_add(1, Relaxed);

        stats
            .queue
            .fetch_add(began.duration_since(self.queued).as_nanos() as u64, Relaxed);
        if self.seed.is_none() && batch.plan.chain().is_none() {
            // Keep the adjacency loop free of grouping checks for plans
            // whose fan-outs cannot contain multiple join ports.
            return if batch.plan.edges().unwrap().group_joins {
                self.drive_dag::<true>(id, target, began)
            } else {
                self.drive_dag::<false>(id, target, began)
            };
        }
        let result = if self.seed.is_none() {
            self.drive_chain(began)
        } else {
            self.drive_tree(stack, began)
        };
        self.batch
            .lease
            .stats
            .block_stats()
            .nanos
            .fetch_add(began.elapsed().as_nanos() as u64, Relaxed);
        result
    }

    fn drive_chain(&mut self, began: Instant) -> Result<Option<Value>, Failure> {
        let batch = &self.batch;
        let mut work = self.pending.pop().unwrap();
        let mut count = 0;
        let result = loop {
            if batch.lease.cancelled.load(Ordering::Acquire) {
                break Ok(None);
            }
            let Some(i) = work.edges.next() else {
                break Ok(Some(work.value));
            };
            count += 1;
            work.value = match batch.plan.stage(i as usize, work.value) {
                Ok(value) => value,
                Err(err) => break Err(err),
            };
            if count % 32 == 0
                && !work.edges.is_empty()
                && began.elapsed() >= Duration::from_micros(500)
            {
                self.pending.push(work);
                break Ok(None);
            }
        };
        batch
            .lease
            .stats
            .block_stats()
            .nodes
            .fetch_add(count, Ordering::Relaxed);
        result
    }

    fn drive_tree(
        &mut self,
        stack: &mut Vec<Value>,
        began: Instant,
    ) -> Result<Option<Value>, Failure> {
        use Ordering::Relaxed;
        let batch = &self.batch;
        let local = batch.lease.stats.block_stats();
        let roots = batch.plan.roots();
        while !batch.lease.cancelled.load(Ordering::Acquire) {
            if self.roots.is_empty() {
                let remaining = roots.len().saturating_sub(batch.cursor.load(Relaxed));
                if remaining == 0 {
                    break;
                }
                // Shrink claims near the tail so every runner can still help.
                // Unconsumed roots travel with the runner across time slices.
                let amount = (remaining / batch.window / 4).clamp(1, 8);
                let start = batch.cursor.fetch_add(amount, Relaxed);
                if start >= roots.len() {
                    break;
                }
                self.roots = start..(start + amount).min(roots.len());
            }
            let mut segment = &roots[self.roots.next().unwrap()];
            loop {
                let mut count = 0;
                let result = batch.plan.execute(
                    segment,
                    self.seed.as_ref().unwrap(),
                    stack,
                    &mut count,
                    &batch.lease.cancelled,
                );
                // Publish before the handoff: the final continuation can finish
                // on another CPU immediately after a successful deposit.
                local.nodes.fetch_add(count, Relaxed);
                let Some(value) = result? else {
                    return Ok(None);
                };
                let Some((slot, right)) = segment.next else {
                    return Ok(Some(value));
                };
                let Some(pair) = batch.slots.publish(slot, right, value, &mut self.recycle) else {
                    break;
                };
                stack.extend(pair);
                segment = &batch.plan.joins()[slot];
            }
            if began.elapsed() >= Duration::from_micros(500) {
                break;
            }
        }
        Ok(None)
    }
}

// Count only runnable ranges, never future successors. When there is
// already a ready runner per worker, keep advancing the local stack.
fn donation(depth: usize, queued: usize, workers: usize) -> usize {
    if queued >= workers {
        return 0;
    }
    let minimum = if queued == 0 { 8 } else { 16 };
    let share = (depth / 2).min(32);
    if share >= minimum { share } else { 0 }
}

// A range owns one value, regardless of fan-out. Move it into its final
// consumer. Earlier consumers receive independent copies (Arc for shared data).
struct RangeWork {
    source: usize,
    edges: Range<u32>,
    value: Value,
}

impl Runner {
    fn branch(batch: Arc<Batch>, pending: Vec<RangeWork>) -> Self {
        Self {
            batch,
            roots: 0..0,
            seed: None,
            recycle: Recycle::default(),
            pending,
            queued: Instant::now(),
        }
    }

    fn drive_dag<const GROUP_JOINS: bool>(
        &mut self,
        id: Id,
        target: &Address,
        began: Instant,
    ) -> Result<Option<Value>, Failure> {
        let batch = &self.batch;
        let plan = &batch.plan;
        let edges = plan.edges().unwrap();
        let stats = &batch.lease.stats;
        let local = stats.block_stats();
        let mut count = 0;
        let publish = |count: &mut u64| {
            if *count > 0 {
                local.nodes.fetch_add(*count, Ordering::Relaxed);
                *count = 0;
            }
        };
        let workers = batch.window.div_ceil(2);
        let mut steps = 0usize;
        let result = loop {
            if batch.lease.cancelled.load(Ordering::Acquire) {
                break Ok(None);
            }
            // Keep the current continuation local. Move a group of older
            // ranges to another runner without cloning their payloads.
            let depth = self.pending.len();
            if GROUP_JOINS
                && depth >= 16
                && batch.spare.load(Ordering::Relaxed) != 0
                && let group @ 1.. =
                    donation(depth, stats.ready_blocks.load(Ordering::Relaxed), workers)
                && batch.claim_branch()
            {
                let mut other = RANGES.take();
                // A resumed join commonly pushes a short continuation before
                // consuming the next range. Avoid doubling a full donated Vec.
                if other.capacity() < group {
                    other.reserve_exact(group + 4);
                }
                other.extend(self.pending.drain(depth - group - 1..depth - 1));
                publish(&mut count);
                target.post(Command::ForkBlocks(id, Self::branch(batch.clone(), other)));
                continue;
            }
            let Some(work) = self.pending.last_mut() else {
                break Ok(None);
            };
            // A small fan-out into joins may unlock no work at all.
            // Process those locally. Stage siblings can run independently.
            // A failed claim leaves all remaining work on this runner.
            if work.edges.len() > 1
                && batch.spare.load(Ordering::Relaxed) != 0
                && stats.ready_blocks.load(Ordering::Relaxed) < workers
                && (!GROUP_JOINS
                    || work.edges.len() > 16
                    || work
                        .edges
                        .clone()
                        .any(|edge| !plan.is_join(edges.target(edge).0)))
                && batch.claim_branch()
            {
                let mid = work.edges.start + work.edges.len() as u32 / 2;
                let other = RangeWork {
                    source: work.source,
                    edges: mid..work.edges.end,
                    value: plan.copy(work.source, &work.value),
                };
                work.edges.end = mid;
                publish(&mut count);
                let mut pending = RANGES.take();
                pending.push(other);
                target.post(Command::ForkBlocks(
                    id,
                    Self::branch(batch.clone(), pending),
                ));
                continue;
            }
            if steps != 0
                && steps.is_multiple_of(32)
                && began.elapsed() >= Duration::from_micros(500)
            {
                break Ok(None);
            }
            steps += 1;
            // With no spare capacity, drain later consumers first to avoid
            // stacking a range for every step of a long dependency chain.
            let edge = if GROUP_JOINS && depth >= 128 {
                work.edges.next_back()
            } else {
                work.edges.next()
            };
            let (node, right) = edges.target(edge.unwrap());
            let input = if work.edges.is_empty() {
                self.pending.pop().unwrap().value
            } else {
                plan.copy(work.source, &work.value)
            };
            let output = if let Some((slot, merge)) = plan.join(node) {
                publish(&mut count);
                let Some([a, b]) = batch.slots.publish(slot, right, input, &mut self.recycle)
                else {
                    continue;
                };
                merge(a, b)
            } else {
                count += 1;
                match plan.stage(node, input) {
                    Ok(value) => value,
                    Err(error) => break Err(error),
                }
            };
            let range = edges.range(node);
            if range.is_empty() {
                break Ok(Some(output));
            }
            self.pending.push(RangeWork {
                source: node,
                edges: range,
                value: output,
            });
        };
        publish(&mut count);
        local
            .nanos
            .fetch_add(began.elapsed().as_nanos() as u64, Ordering::Relaxed);
        result
    }
}

#[cfg(test)]
#[test]
fn donation_tracks_ready_ranges_and_queued_runners() {
    assert_eq!(donation(1, 0, 4), 0);
    assert_eq!(donation(16, 0, 4), 8);
    assert_eq!(donation(16, 1, 4), 0);
    assert_eq!(donation(64, 2, 4), 32);
    assert_eq!(donation(128, 4, 4), 0);
}
