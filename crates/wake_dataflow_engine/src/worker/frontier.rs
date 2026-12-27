//! A recursive stream of keyed jobs. Only publication needs a host. Shards
//! accept children directly from completed flows, including back edges.
use super::{context, flow::Flow};
use crossbeam_queue::{ArrayQueue, SegQueue};
use std::{
    collections::VecDeque,
    hash::{BuildHasher, Hash},
    panic::{AssertUnwindSafe, catch_unwind, resume_unwind},
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicUsize, Ordering},
        mpsc,
    },
    time::{Duration, Instant},
};
use wake_common::{FxHashSet, progress::ProgressContext};

/// Admission is shared by all branches, including work created by workers.
/// The byte limit covers completed, unconsumed messages. Already admitted
/// work may finish above it. A single large file can always make progress.
#[derive(Clone, Copy)]
pub struct Policy {
    pub shards: usize,
    pub per_shard: usize,
    pub max_items: usize,
    pub batch_bytes: usize,
    pub buffer_bytes: usize,
    pub trace: bool,
}

impl Policy {
    pub fn new(workers: usize) -> Self {
        let workers = workers.max(1);
        // A shard schedules multiple independent kernels. Keep small pools
        // distributed, but avoid a mailbox hop per worker for every fan-out.
        let shards = workers.div_ceil(2).max(workers.min(2)).min(8);
        Self {
            shards,
            per_shard: (6 * workers).div_ceil(shards).max(8),
            max_items: 32,
            batch_bytes: 64 * 1024,
            buffer_bytes: workers * 1024 * 1024,
            trace: false,
        }
    }
    pub fn width(self, mean: usize) -> usize {
        (self.batch_bytes / mean.max(1)).clamp(1, self.max_items)
    }
}

#[derive(Default, Clone, Copy, Debug)]
pub struct Stats {
    pub batches: usize,
    pub items: usize,
    pub deferred: usize,
    pub max_depth: usize,
    /// Longest observed chain of batch execution times, excluding time
    /// in the pending key queue. Not a sum across independent branches.
    pub longest_chain: Duration,
    pub peak_message_bytes: usize,
}

#[derive(Default, Clone, Copy)]
struct Chain {
    depth: usize,
    elapsed: Duration,
}

struct Delivery<B> {
    batch: B,
    count: usize,
    charge: usize,
    buffered: usize,
    chain: Chain,
    resume: Option<Box<dyn FnOnce() + Send>>,
}
#[derive(Default)]
struct Pressure {
    buffered: AtomicUsize,
    cancelled: AtomicBool,
}
pub struct Frontier<B> {
    rx: mpsc::Receiver<std::thread::Result<Delivery<B>>>,
    pressure: Arc<Pressure>,
    policy: Policy,
    stats: Stats,
}

struct Event<K> {
    children: Vec<K>,
    parent: Chain,
    // A completion returns exactly one admission credit to its origin.
    cost: Option<usize>,
}
struct State<K> {
    seen: FxHashSet<K>,
    queue: VecDeque<(K, Chain)>,
    active: usize,
    mean: usize,
}
struct Shard<K> {
    state: ArrayQueue<Box<State<K>>>,
    messages: SegQueue<Event<K>>,
    pending: AtomicUsize,
}

type Expand<K, B> = dyn Fn(&B, &mut dyn FnMut(&K)) -> usize + Send + Sync;
struct Run<K, B> {
    shards: Vec<Shard<K>>,
    policy: Policy,
    pressure: Arc<Pressure>,
    launch: Box<dyn Fn(Vec<K>) -> Flow<B> + Send + Sync>,
    expand: Box<Expand<K, B>>,
    progress: ProgressContext,
    // Last producer disappearing signals graph exhaustion, even on unwind.
    tx: mpsc::Sender<std::thread::Result<Delivery<B>>>,
}

impl<B: Send + 'static> Frontier<B> {
    /// Each key is admitted once per run. Known keys are already satisfied.
    /// Expansion reports the batch's byte cost and visits its outgoing keys.
    pub fn start<K: Hash + Eq + Clone + Send + 'static>(
        policy: Policy,
        roots: impl IntoIterator<Item = K>,
        known: impl IntoIterator<Item = K>,
        launch: impl Fn(Vec<K>) -> Flow<B> + Send + Sync + 'static,
        expand: impl Fn(&B, &mut dyn FnMut(&K)) -> usize + Send + Sync + 'static,
    ) -> Self {
        context::assert_host();
        assert!(policy.shards > 0 && policy.per_shard > 0 && policy.max_items > 0);
        let (tx, rx) = mpsc::channel();
        let pressure = Arc::new(Pressure::default());
        let mut states: Vec<_> = (0..policy.shards)
            .map(|_| {
                Box::new(State {
                    seen: FxHashSet::default(),
                    queue: VecDeque::new(),
                    active: 0,
                    mean: 0,
                })
            })
            .collect();
        let mut seeds = vec![Vec::new(); policy.shards];
        for key in known {
            states[owner(&key, policy.shards)].seen.insert(key);
        }
        for key in roots {
            seeds[owner(&key, policy.shards)].push(key);
        }
        let shards = states
            .into_iter()
            .map(|state| {
                let slot = ArrayQueue::new(1);
                assert!(slot.push(state).is_ok());
                Shard {
                    state: slot,
                    messages: SegQueue::new(),
                    pending: AtomicUsize::new(0),
                }
            })
            .collect();
        let run = Arc::new(Run {
            shards,
            policy,
            pressure: pressure.clone(),
            launch: Box::new(launch),
            expand: Box::new(expand),
            progress: ProgressContext::capture(),
            tx,
        });
        let stream = Self {
            rx,
            pressure,
            policy,
            stats: Stats::default(),
        };
        for (i, children) in seeds.into_iter().enumerate() {
            if !children.is_empty() {
                run.post(
                    i,
                    Event {
                        children,
                        parent: Chain::default(),
                        cost: None,
                    },
                );
            }
        }
        stream
    }

    fn accept(&mut self, delivery: std::thread::Result<Delivery<B>>) -> B {
        let item = delivery.unwrap_or_else(|p| resume_unwind(p));
        self.pressure
            .buffered
            .fetch_sub(item.charge, Ordering::Relaxed);
        self.stats.peak_message_bytes = self.stats.peak_message_bytes.max(item.buffered);
        self.stats.items += item.count;
        self.stats.batches += 1;
        self.stats.max_depth = self.stats.max_depth.max(item.chain.depth);
        self.stats.longest_chain = self.stats.longest_chain.max(item.chain.elapsed);
        if let Some(resume) = item.resume {
            self.stats.deferred += 1;
            resume();
        }
        item.batch
    }
    pub fn stats(&self) -> Stats {
        self.stats
    }
    pub fn under_pressure(&self) -> bool {
        self.pressure.buffered.load(Ordering::Relaxed) >= self.policy.buffer_bytes
    }
    /// Bound each host turn even if every completion triggers new work.
    pub fn ready(&mut self) -> impl Iterator<Item = B> + '_ {
        context::assert_host();
        let limit = self.policy.shards * self.policy.per_shard;
        std::iter::from_fn(move || self.rx.try_recv().ok().map(|item| self.accept(item)))
            .take(limit)
    }
    pub fn next_finished(&mut self) -> Option<B> {
        context::assert_host();
        let item = {
            #[cfg(feature = "stage-profile")]
            let _wait = wake_common::progress::step("host-frontier", String::new);
            self.rx.recv().ok()?
        };
        Some(self.accept(item))
    }
}
impl<B> Drop for Frontier<B> {
    fn drop(&mut self) {
        self.pressure.cancelled.store(true, Ordering::Release);
        // Drop deferred credits without admitting descendants. Only the
        // host drains effects, never a worker or an expansion callback.
        if !context::active() {
            let mut error = None;
            for item in self.rx.iter() {
                if let Err(p) = item {
                    error.get_or_insert(p);
                }
            }
            if let Some(p) = error
                && !std::thread::panicking()
            {
                resume_unwind(p)
            }
        }
    }
}

fn owner<K: Hash>(key: &K, shards: usize) -> usize {
    if shards == 1 {
        return 0;
    }
    FxHashSet::<K>::default().hasher().hash_one(key) as usize % shards
}

impl<K: Hash + Eq + Clone + Send + 'static, B: Send + 'static> Run<K, B> {
    fn fail(&self, panic: Box<dyn std::any::Any + Send>) {
        self.pressure.cancelled.store(true, Ordering::Release);
        let _ = self.tx.send(Err(panic));
    }
    // Only the producer changing pending from zero to one owns this turn.
    // Others post and return. Publish the state before relinquishing the
    // last message so an arrival cannot be lost between drain and release.
    fn post(self: &Arc<Self>, index: usize, event: Event<K>) {
        let shard = &self.shards[index];
        shard.messages.push(event);
        if shard.pending.fetch_add(1, Ordering::AcqRel) != 0 {
            return;
        }
        let result = catch_unwind(AssertUnwindSafe(|| {
            let _scope = context::Scope::enter();
            let _progress = self.progress.enter();
            loop {
                if self.pressure.cancelled.load(Ordering::Acquire) {
                    return;
                }
                let mut state = shard.state.pop().expect("one state per active shard");
                let count = shard.pending.load(Ordering::Acquire);
                for _ in 0..count {
                    let event = shard.messages.pop().expect("published before notification");
                    if let Some(cost) = event.cost {
                        state.active -= 1;
                        state.mean = (state.mean * 7 + cost.min(self.policy.batch_bytes)) / 8;
                    }
                    for child in event.children {
                        if !state.seen.contains(&child) {
                            state.seen.insert(child.clone());
                            state.queue.push_back((child, event.parent));
                        }
                    }
                }
                while state.active < self.policy.per_shard
                    && !state.queue.is_empty()
                    && !self.pressure.cancelled.load(Ordering::Acquire)
                {
                    let lanes = (self.policy.per_shard / 3)
                        .saturating_sub(state.active)
                        .max(1);
                    let n = state
                        .queue
                        .len()
                        .div_ceil(lanes)
                        .min(self.policy.width(state.mean));
                    let mut parent = Chain::default();
                    let keys = state
                        .queue
                        .drain(..n)
                        .map(|(key, chain)| {
                            parent.depth = parent.depth.max(chain.depth);
                            parent.elapsed = parent.elapsed.max(chain.elapsed);
                            key
                        })
                        .collect();
                    state.active += 1;
                    let start = self.policy.trace.then(Instant::now);
                    let run = self.clone();
                    (self.launch)(keys).deliver(move |out| {
                        match catch_unwind(AssertUnwindSafe(|| {
                            let _scope = context::Scope::enter();
                            let batch = out.unwrap_or_else(|p| resume_unwind(p));
                            if run.pressure.cancelled.load(Ordering::Acquire) {
                                return;
                            }
                            let mut children = vec![Vec::new(); run.policy.shards];
                            let bytes = (run.expand)(&batch, &mut |key| {
                                children[owner(key, run.policy.shards)].push(key.clone());
                            });
                            let chain = Chain {
                                depth: parent.depth + 1,
                                elapsed: parent.elapsed
                                    + start.map_or(Duration::ZERO, |t| t.elapsed()),
                            };
                            run.publish(index, batch, n, bytes, chain, children);
                        })) {
                            Ok(()) => {}
                            Err(p) => run.fail(p),
                        }
                    });
                }
                assert!(shard.state.push(state).is_ok());
                if shard.pending.fetch_sub(count, Ordering::AcqRel) == count {
                    return;
                }
            }
        }));
        if let Err(p) = result {
            self.fail(p)
        }
    }

    fn publish(
        self: &Arc<Self>,
        index: usize,
        batch: B,
        count: usize,
        bytes: usize,
        chain: Chain,
        mut children: Vec<Vec<K>>,
    ) {
        let charge = bytes.max(self.policy.batch_bytes.max(1));
        let pending = self.pressure.buffered.fetch_add(charge, Ordering::Relaxed);
        let defer = pending.saturating_add(charge) >= self.policy.buffer_bytes;
        let cost = bytes / count;
        let resume = defer.then(|| {
            let run = self.clone();
            Box::new(move || {
                run.post(
                    index,
                    Event {
                        children: Vec::new(),
                        parent: chain,
                        cost: Some(cost),
                    },
                )
            }) as Box<dyn FnOnce() + Send>
        });
        let _ = self.tx.send(Ok(Delivery {
            batch,
            count,
            charge,
            buffered: pending.saturating_add(charge),
            chain,
            resume,
        }));
        let local = std::mem::take(&mut children[index]);
        for (i, keys) in children.into_iter().enumerate() {
            if !keys.is_empty() {
                self.post(
                    i,
                    Event {
                        children: keys,
                        parent: chain,
                        cost: None,
                    },
                );
            }
        }
        if !defer || !local.is_empty() {
            self.post(
                index,
                Event {
                    children: local,
                    parent: chain,
                    cost: (!defer).then_some(cost),
                },
            );
        }
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    use crate::Executor;
    use std::time::Duration;

    #[test]
    fn descendants_run_before_host_poll_and_cycles_terminate() {
        let pool = Arc::new(Executor::new(2));
        let (tx, rx) = mpsc::channel();
        let worker = pool.clone();
        let mut stream = Frontier::start(
            Policy::new(2),
            [0usize],
            [7],
            move |batch| {
                let tx = tx.clone();
                worker.start(move || {
                    if batch.contains(&3) {
                        tx.send(()).unwrap();
                    }
                    batch
                })
            },
            |batch, emit| {
                for key in batch {
                    for dep in match key {
                        0 => &[1, 2][..],
                        1 | 2 => &[3, 7],
                        _ => &[0],
                    } {
                        emit(dep);
                    }
                }
                128
            },
        );
        rx.recv_timeout(Duration::from_secs(5)).unwrap();
        let mut actual = Vec::new();
        while let Some(batch) = stream.next_finished() {
            actual.extend(batch);
        }
        actual.sort();
        assert_eq!(actual, [0, 1, 2, 3]);
        assert_eq!(stream.stats().items, 4);
    }

    #[test]
    fn stalled_host_bounds_expansion_and_resumes_every_item() {
        let pool = Arc::new(Executor::new(1));
        let mut policy = Policy::new(1);
        policy.buffer_bytes = 1;
        policy.per_shard = 1;
        policy.max_items = 1;
        let (tx, rx) = mpsc::channel();
        let worker = pool.clone();
        let mut stream = Frontier::start(
            policy,
            0usize..20,
            [],
            move |v| {
                let tx = tx.clone();
                worker.start(move || {
                    tx.send(v[0]).unwrap();
                    v
                })
            },
            |_, _| 100,
        );
        assert_eq!(rx.recv().unwrap(), 0);
        assert!(rx.recv_timeout(Duration::from_millis(20)).is_err());
        let mut v = Vec::new();
        while let Some(batch) = stream.next_finished() {
            v.extend(batch);
        }
        assert_eq!(v, (0..20).collect::<Vec<_>>());
        assert!(stream.stats().deferred > 0);
    }

    #[test]
    fn panic_ends_the_run_and_releases_deferred_work() {
        let pool = Arc::new(Executor::new(2));
        let worker = pool.clone();
        let result = catch_unwind(AssertUnwindSafe(move || {
            let mut f = Frontier::start(
                Policy::new(2),
                [1usize],
                [],
                move |v| worker.start(move || v),
                |_, _| panic!("expansion failed"),
            );
            f.next_finished()
        }));
        assert!(result.is_err());
        assert_eq!(pool.start(|| 42).finish(), 42);
    }
}
