use crate::admission::{Admission, Lease};
use crate::memo::{CopyValue, Key};
use crate::plan::{Compute, Op, Value, take};
use crate::{Budget, Event, Failure, Measurement, Plan, Policy};
use crate::{Executor, Metrics, Rejected};
use crossbeam_queue::SegQueue;
use std::collections::{BTreeSet, HashMap, VecDeque};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::{
    Arc,
    atomic::{AtomicUsize, Ordering},
};
use std::thread;
use std::time::Instant;

type Id = usize;
struct Start {
    id: Id,
    code: Arc<Vec<Op>>,
    sink: Option<Sink>,
    submitted: Instant,
    lease: Arc<Lease>,
    replay: bool,
    route: Option<Arc<Route>>,
}
struct Route {
    peers: Arc<Vec<Address>>,
    home: usize,
    width: usize,
    lanes: Arc<[u32]>,
}
impl Route {
    fn shard(&self, lane: usize) -> usize {
        (self.home + lane % self.width) % self.peers.len()
    }
    fn owner(&self, pc: usize) -> usize {
        self.shard(self.lanes[pc] as usize)
    }
    fn home(&self) -> &Address {
        &self.peers[self.home]
    }
}
type Sink = Box<dyn FnMut(Event<Value>) + Send>;
enum Command {
    BeginBlocks(Id, Arc<crate::plan::Blocks>, Value, usize),
    ForkBlocks(Id, scheduler::Runner),
    YieldBlocks(Id, Option<scheduler::Runner>),
    Start(Start, Option<Value>),
    Edge(Id, usize, Value),
    Scatter(Id, usize, usize, Value),
    Observe(Id, Event<Value>),
    Retire(Id),
    Transfer(Id, Vec<(usize, scheduler::Queued)>),
    Returned(Id, Vec<(usize, Value)>),
    Resume(Id, usize, scheduler::Queued),
    Batch(Id, Vec<(usize, Value)>),
    Done(usize, Id, usize, Result<Value, Failure>),
    Released(usize),
    Reply(Id, usize, Result<Value, Failure>),
    Close,
}

#[derive(Clone)]
struct Address {
    availability: Arc<std::sync::atomic::AtomicU8>,
    index: usize,
    queue: Arc<SegQueue<Command>>,
    owner: thread::Thread,
}
impl Address {
    fn post(&self, message: Command) {
        self.queue.push(message);
        self.owner.unpark();
    }
}

#[cfg(feature = "io")]
const LANES: usize = 3;
#[cfg(not(feature = "io"))]
const LANES: usize = 1;

enum Lane {
    Compute(Executor),
    #[cfg(feature = "io")]
    System(crate::io::service::Service),
}
impl Lane {
    // A short prefix keeps the compute queue fed while a completion is routed.
    // Timed inputs stay on the owning shard so expiry can immediately free them.
    fn window(&self, timed: bool) -> usize {
        match self {
            Self::Compute(pool) => pool.num_threads() + if timed { 0 } else { 3 },
            #[cfg(feature = "io")]
            Self::System(service) => service.capacity,
        }
    }
    fn dispatch(&self, job: impl FnOnce() + Send + 'static) {
        match self {
            Self::Compute(pool) => pool.dispatch(job),
            #[cfg(feature = "io")]
            Self::System(service) => service.submit(Box::new(job)),
        }
    }
}
type Pools = [Lane; LANES];

pub struct EngineBuilder {
    balance: bool,
    messages: usize,
    trace: usize,
    cache: Option<usize>,
    shards: Option<usize>,
    max: usize,
    memory: Option<usize>,
    workers: usize,
    #[cfg(feature = "io")]
    readers: usize,
    #[cfg(feature = "io")]
    writers: usize,
    #[cfg(feature = "incremental")]
    incremental: bool,
}
impl EngineBuilder {
    /// Let idle participants take queued, independent compute work.
    pub fn dynamic_balancing(mut self, enabled: bool) -> Self {
        self.balance = enabled;
        self
    }

    pub fn message_budget(mut self, n: usize) -> Self {
        self.messages = n;
        self
    }
    pub fn trace_capacity(mut self, n: usize) -> Self {
        self.trace = n;
        self
    }

    /// Maximum completed pure values per shard. Zero disables reuse.
    pub fn cache_entries(mut self, n: usize) -> Self {
        self.cache = Some(n);
        self
    }

    pub fn shards(mut self, n: usize) -> Self {
        self.shards = Some(n);
        self
    }
    pub fn max_in_flight(mut self, n: usize) -> Self {
        self.max = n;
        self
    }
    pub fn memory_budget(mut self, bytes: usize) -> Self {
        self.memory = Some(bytes);
        self
    }

    pub fn workers(mut self, n: usize) -> Self {
        self.workers = n;
        self
    }
    #[cfg(feature = "io")]
    pub fn read_concurrency(mut self, n: usize) -> Self {
        self.readers = n;
        self
    }
    #[cfg(feature = "io")]
    pub fn write_concurrency(mut self, n: usize) -> Self {
        self.writers = n;
        self
    }
    #[cfg(feature = "incremental")]
    pub fn incremental(mut self, enabled: bool) -> Self {
        self.incremental = enabled;

        self
    }
    pub fn build(self) -> std::io::Result<Runtime> {
        #[cfg(feature = "incremental")]
        let cache = self
            .cache
            .unwrap_or(if self.incremental { 1024 } else { 0 });
        #[cfg(not(feature = "incremental"))]
        let cache = self.cache.unwrap_or(0);
        let pools = [
            Lane::Compute(Executor::try_named("wake-compute", self.workers)?),
            #[cfg(feature = "io")]
            Lane::System(crate::io::service::Service::open(
                "wake-read",
                self.readers,
            )?),
            #[cfg(feature = "io")]
            Lane::System(crate::io::service::Service::open(
                "wake-write",
                self.writers,
            )?),
        ];
        let count = self.shards.unwrap_or(self.workers.clamp(1, 4));
        if count == 0 || self.messages == 0 || self.max == 0 || self.memory == Some(0) {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                "capacity must be positive",
            ));
        }
        let pools = Arc::new(pools);
        // Runtime::drop also closes partially started shards on spawn failure.
        let mut runtime = Runtime {
            cache,
            addresses: Arc::default(),
            next: AtomicUsize::new(0),
            admission: Admission {
                max: self.max,
                messages: self.messages,
                memory: self.memory,
                stats: Arc::new(crate::admission::Counters {
                    trace: (self.trace > 0).then(|| crossbeam_queue::ArrayQueue::new(self.trace)),
                    ..Default::default()
                }),
            },
            #[cfg(feature = "incremental")]
            graph: self
                .incremental
                .then(|| Arc::new(crate::incremental::Engine::new())),
        };
        for index in 0..count {
            let pools = pools.clone();
            let queue = Arc::new(SegQueue::new());
            let inbox = queue.clone();
            let availability = Arc::new(std::sync::atomic::AtomicU8::new(0));
            let local = availability.clone();
            let handle = thread::Builder::new()
                .name(format!("wake-scheduler-{index}"))
                .spawn(move || {
                    let address = Address {
                        availability: local,
                        index,
                        queue: inbox,
                        owner: thread::current(),
                    };
                    scheduler::run(cache, pools, address, self.balance && count > 1);
                })?;
            Arc::get_mut(&mut runtime.addresses).unwrap().push(Address {
                availability,
                index,
                queue,
                owner: handle.thread().clone(),
            });
        }
        Ok(runtime)
    }
}

/// Independent branches use multiple scheduler shards. All shards share the same executors. Dropping the handle closes admission
/// without waiting for accepted computations or I/O.
pub struct Runtime {
    cache: usize,
    addresses: Arc<Vec<Address>>,
    next: AtomicUsize,
    admission: Admission,
    #[cfg(feature = "incremental")]
    graph: Option<Arc<crate::incremental::Engine>>,
}
impl Runtime {
    pub fn builder() -> EngineBuilder {
        EngineBuilder {
            balance: true,
            messages: usize::MAX,
            trace: 0,
            cache: None,
            shards: None,
            max: 65536,
            memory: None,
            workers: thread::available_parallelism().map_or(1, usize::from),
            #[cfg(feature = "io")]
            readers: 1,
            #[cfg(feature = "io")]
            writers: 1,
            #[cfg(feature = "incremental")]
            incremental: false,
        }
    }
    pub fn new(workers: usize) -> Self {
        Self::builder()
            .workers(workers.max(1))
            .build()
            .expect("start dataflow runtime")
    }
    /// Explicit revisioned queries only. Effects are never implicitly memoized.
    #[cfg(feature = "incremental")]
    pub fn incremental(&self) -> Option<&Arc<crate::incremental::Engine>> {
        self.graph.as_ref()
    }

    pub fn submit_message<I: crate::Frozen, O: crate::Frozen>(
        &self,
        plan: &Plan<I, O>,
        message: crate::Message<I>,
        mut sink: impl FnMut(crate::Message<Event<O>>) + Send + 'static,
    ) {
        let key = message.correlation();
        self.submit(plan, message.into_payload(), move |event| {
            sink(crate::Message::new(key, event))
        });
    }
    /// Overload is reported inline. Accepted callbacks run on the owning shard and
    /// must only forward events or perform short, nonblocking work.
    pub fn submit<I: Send + 'static, O: Send + 'static>(
        &self,
        plan: &Plan<I, O>,
        input: I,
        sink: impl FnMut(Event<O>) + Send + 'static,
    ) {
        let mut callback = Some(sink);
        if self.enqueue(plan, input, &mut callback, false).is_err() {
            let _scope = crate::worker::context::Scope::enter();
            let _ = catch_unwind(AssertUnwindSafe(|| {
                callback.unwrap()(Event::Finished(Err(Failure::Overloaded)))
            }));
        }
    }

    pub fn try_trace(&self) -> Option<crate::Trace> {
        self.admission.stats.trace.as_ref()?.pop()
    }
    pub fn metrics(&self) -> Metrics {
        self.admission.stats.snapshot()
    }
    pub fn try_submit<I: Send + 'static, O: Send + 'static>(
        &self,
        plan: &Plan<I, O>,
        input: I,
        sink: impl FnMut(Event<O>) + Send + 'static,
    ) -> Result<(), Rejected<I>> {
        self.enqueue(plan, input, &mut Some(sink), false)
    }
    /// Re-execute an immutable input snapshot, bypassing all cached results.
    pub fn replay<I: crate::Frozen, O: crate::Frozen>(
        &self,
        plan: &Plan<I, O>,
        input: I,
        sink: impl FnMut(Event<O>) + Send + 'static,
    ) -> Result<(), Rejected<I>> {
        if plan.blocks.as_ref().is_some_and(|b| !b.pure())
            || plan
                .code
                .iter()
                .any(|op| matches!(op,Op::Execute(_,_,f) if f.pure.is_none()))
        {
            return Err(Rejected {
                input,
                reason: crate::Rejection::NotPure,
            });
        }
        self.enqueue(plan, input, &mut Some(sink), true)
    }
    fn enqueue<I: Send + 'static, O: Send + 'static>(
        &self,
        plan: &Plan<I, O>,
        input: I,
        callback: &mut Option<impl FnMut(Event<O>) + Send + 'static>,
        replay: bool,
    ) -> Result<(), Rejected<I>> {
        let lease = match self.admission.accept(plan.bytes, plan.message_cost()) {
            Ok(lease) => lease,
            Err(reason) => return Err(Rejected { input, reason }),
        };
        // Trace and memo subscribers need the original per-node routing.
        let expanded;
        let plan = if let Some(blocks) = &plan.blocks
            && (self.admission.stats.trace.is_some() || (self.cache > 0 && !replay))
        {
            expanded = blocks.expand::<I, O>().reserve_bytes(plan.bytes);
            &expanded
        } else {
            plan
        };
        let mut sink = callback.take().unwrap();
        let sink = Box::new(move |e| {
            sink(match e {
                Event::BudgetExceeded(m) => Event::BudgetExceeded(m),
                Event::Measured(m) => Event::Measured(m),
                Event::Finished(r) => Event::Finished(r.map(take)),
            })
        });
        let id = self.next.fetch_add(1, Ordering::Relaxed);
        let submitted = Instant::now();
        // Stable placement keeps memo keys and in-flight subscriptions together.
        let home = plan
            .affinity
            .filter(|_| self.cache > 0 && !replay)
            .unwrap_or(id)
            % self.addresses.len();
        let width = plan.placement.width.min(self.addresses.len());
        let route = (width > 1).then(|| {
            Arc::new(Route {
                peers: self.addresses.clone(),
                home,
                width,
                lanes: plan.placement.lanes.clone(),
            })
        });
        let start = |sink| Start {
            id,
            code: plan.code.clone(),
            sink,
            submitted,
            lease: lease.clone(),
            replay,
            route: route.clone(),
        };
        // Register every receiver before the seed becomes visible. FIFO inboxes
        // preserve this ordering even if the host immediately drops the runtime.
        if let Some(route) = &route {
            for lane in 1..width {
                route.peers[route.shard(lane)].post(Command::Start(start(None), None));
            }
        }
        if let Some(blocks) = &plan.blocks {
            self.addresses[home].post(Command::Start(start(Some(sink)), None));
            self.addresses[home].post(Command::BeginBlocks(
                id,
                blocks.clone(),
                Value::new(input),
                self.admission.memory.map_or(usize::MAX, |_| plan.bytes),
            ));
        } else {
            self.addresses[home].post(Command::Start(start(Some(sink)), Some(Value::new(input))));
        }
        Ok(())
    }
}
impl Drop for Runtime {
    fn drop(&mut self) {
        for address in self.addresses.iter() {
            address.post(Command::Close);
        }
    }
}

mod scheduler;
