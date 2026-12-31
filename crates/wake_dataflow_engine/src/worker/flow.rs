//! Owned, single-consumer edges for graphs whose shape is discovered at run time.
use super::{Executor, context};
use crossbeam_queue::ArrayQueue;
use std::ops::ControlFlow;
use std::panic::{AssertUnwindSafe, catch_unwind, resume_unwind};
use std::sync::{Arc, OnceLock, mpsc};
use wake_common::progress::ProgressContext;

/// Producers only publish owned messages. The state owner drains at a
/// revision boundary, without a receiver lock or a sleeping consumer.
pub struct Inbox<T>(crossbeam_queue::SegQueue<T>);

impl<T> Default for Inbox<T> {
    fn default() -> Self {
        Self(crossbeam_queue::SegQueue::new())
    }
}

impl<T> Inbox<T> {
    pub fn send(&self, message: T) {
        self.0.push(message);
    }

    pub fn drain(&self) -> impl Iterator<Item = T> + '_ {
        std::iter::from_fn(|| self.0.pop())
    }
}

type Outcome<T> = std::thread::Result<T>;
enum Half<T> {
    Value(Outcome<T>),
    Consumer(Box<dyn FnOnce(Outcome<T>) + Send>),
}

/// Exactly two arrivals, in either order. The first deposits its half and
/// returns. The second owns both halves and schedules the continuation.
struct Edge<T> {
    slot: ArrayQueue<Half<T>>,
}
impl<T> Edge<T> {
    fn arrive(&self, half: Half<T>) {
        if let Err(second) = self.slot.push(half) {
            match (self.slot.pop().unwrap(), second) {
                (Half::Value(v), Half::Consumer(f)) | (Half::Consumer(f), Half::Value(v)) => f(v),
                _ => unreachable!("one producer and one consumer"),
            }
        }
    }
}

pub struct Flow<T>(Arc<Edge<T>>);

impl<T> Flow<T> {
    /// The unique consumer still owns this handle, so only the producer
    /// can have deposited its half. Readiness includes a captured panic.
    pub fn is_ready(&self) -> bool {
        !self.0.slot.is_empty()
    }
}

/// Single-use producer for a result supplied by an external event loop.
/// Abandoning the event must resolve the edge as well.
pub struct Completion<T> {
    edge: Option<Arc<Edge<T>>>,
    abandoned: fn() -> T,
}

impl<T> Completion<T> {
    pub fn complete(mut self, value: T) {
        self.edge.take().unwrap().arrive(Half::Value(Ok(value)));
    }
}

impl<T: Send + 'static> Completion<T> {
    /// Transfer a reserved result to a newly discovered job. The producer
    /// returns immediately, and the job publishes to the original edge.
    pub fn schedule_background(
        mut self,
        pool: &Executor,
        job: impl FnOnce() -> T + Send + 'static,
    ) {
        schedule(
            pool,
            true,
            ProgressContext::capture(),
            self.edge.take().unwrap(),
            job,
        );
    }
}

impl<T> Drop for Completion<T> {
    fn drop(&mut self) {
        if let Some(edge) = self.edge.take() {
            edge.arrive(Half::Value(catch_unwind(self.abandoned)));
        }
    }
}

fn schedule<T: Send + 'static>(
    pool: &Executor,
    background: bool,
    context: ProgressContext,
    output: Arc<Edge<T>>,
    job: impl FnOnce() -> T + Send + 'static,
) {
    let task = move || {
        let result = catch_unwind(AssertUnwindSafe(|| {
            let _scope = context::Scope::enter();
            let _progress = context.enter();
            job()
        }));
        output.arrive(Half::Value(result));
    };
    #[cfg(not(target_arch = "wasm32"))]
    if background {
        return pool.dispatch_background(task);
    }
    #[cfg(target_arch = "wasm32")]
    let _ = background;
    pool.dispatch(task);
}

impl Executor {
    /// Schedule independent work behind ready foreground jobs. As with
    /// start(), the result is delivered by an edge, never by a waiting worker.
    pub fn start_background<T: Send + 'static>(
        &self,
        job: impl FnOnce() -> T + Send + 'static,
    ) -> Flow<T> {
        let output = Flow::new();
        schedule(
            self,
            true,
            ProgressContext::capture(),
            output.0.clone(),
            job,
        );
        output
    }

    pub fn start<T: Send + 'static>(&self, job: impl FnOnce() -> T + Send + 'static) -> Flow<T> {
        let output = Flow::new();
        schedule(
            self,
            false,
            ProgressContext::capture(),
            output.0.clone(),
            job,
        );
        output
    }
}

impl<T: Send + 'static> Flow<T> {
    /// Return the producer and the edge without scheduling a waiter.
    pub fn pending(abandoned: fn() -> T) -> (Completion<T>, Self) {
        let flow = Self::new();
        (
            Completion {
                edge: Some(flow.0.clone()),
                abandoned,
            },
            flow,
        )
    }

    fn new() -> Self {
        Self(Arc::new(Edge {
            slot: ArrayQueue::new(1),
        }))
    }

    pub(super) fn deliver(self, f: impl FnOnce(Outcome<T>) + Send + 'static) {
        self.0.arrive(Half::Consumer(Box::new(f)));
    }

    pub fn then<U: Send + 'static>(
        self,
        pool: Arc<Executor>,
        job: impl FnOnce(T) -> U + Send + 'static,
    ) -> Flow<U> {
        let output = Flow::new();
        let edge = output.0.clone();
        let context = ProgressContext::capture();
        self.deliver(move |r| match r {
            Ok(value) => schedule(&pool, false, context, edge, move || job(value)),
            Err(panic) => edge.arrive(Half::Value(Err(panic))),
        });
        output
    }

    /// Only a synchronous host can collect a terminal value.
    pub fn finish(self) -> T {
        context::assert_host();
        // No consumer was previously installed. A ready edge can be
        // consumed directly without allocating a second mailbox.
        if let Some(Half::Value(value)) = self.0.slot.pop() {
            return value.unwrap_or_else(|p| resume_unwind(p));
        }
        let (tx, rx) = mpsc::channel();
        self.deliver(move |r| {
            let _ = tx.send(r);
        });
        #[cfg(feature = "stage-profile")]
        let _wait = wake_common::progress::step("host-flow", String::new);
        rx.recv()
            .expect("flow disconnected")
            .unwrap_or_else(|p| resume_unwind(p))
    }
}

impl<T: Send + 'static, U: Send + 'static> Flow<ControlFlow<T, U>> {
    /// A producer can return the final value directly or request work on
    /// another lane. Only the latter needs to enqueue a continuation.
    pub fn then_pending(
        self,
        pool: Arc<Executor>,
        job: impl FnOnce(U) -> T + Send + 'static,
    ) -> Flow<T> {
        let output = Flow::new();
        let edge = output.0.clone();
        let context = ProgressContext::capture();
        self.deliver(move |r| match r {
            Ok(ControlFlow::Break(value)) => edge.arrive(Half::Value(Ok(value))),
            Ok(ControlFlow::Continue(work)) => {
                schedule(&pool, false, context, edge, move || job(work))
            }
            Err(panic) => edge.arrive(Half::Value(Err(panic))),
        });
        output
    }
}

/// The host owns the admission window. Finished jobs never depend on a
/// consumer draining the queue. Dropping a run drains its in-flight effects.
pub struct Completions<T> {
    send: mpsc::Sender<Outcome<T>>,
    receive: mpsc::Receiver<Outcome<T>>,
    active: usize,
    limit: usize,
}
impl<T: Send + 'static> Completions<T> {
    pub fn new(limit: usize) -> Self {
        assert!(limit > 0);
        let (send, receive) = mpsc::channel();
        Self {
            send,
            receive,
            active: 0,
            limit,
        }
    }
    pub fn available(&self) -> usize {
        self.limit - self.active
    }
    pub fn push(&mut self, work: Flow<T>) {
        assert!(self.available() > 0);
        let send = self.send.clone();
        work.deliver(move |r| {
            let _ = send.send(r);
        });
        self.active += 1;
    }
    /// Drain the completions already published when the host starts a
    /// commit. No replenishment happens inside the iterator.
    pub fn ready(&mut self) -> impl Iterator<Item = T> + '_ {
        context::assert_host();
        let active = &mut self.active;
        self.receive.try_iter().map(move |result| {
            *active -= 1;
            result.unwrap_or_else(|p| resume_unwind(p))
        })
    }
    pub fn next_finished(&mut self) -> Option<T> {
        context::assert_host();
        if self.active == 0 {
            return None;
        }
        self.active -= 1;
        #[cfg(feature = "stage-profile")]
        let _wait = wake_common::progress::step("host-completion", String::new);
        Some(
            self.receive
                .recv()
                .unwrap()
                .unwrap_or_else(|p| resume_unwind(p)),
        )
    }
}
impl<T> Drop for Completions<T> {
    fn drop(&mut self) {
        if context::active() {
            return;
        }
        let mut panic = None;
        for _ in 0..self.active {
            if let Ok(Err(p)) = self.receive.recv() {
                panic.get_or_insert(p);
            }
        }
        if let Some(p) = panic
            && !std::thread::panicking()
        {
            resume_unwind(p);
        }
    }
}

/// Process-wide lanes isolate blocking filesystem calls from compute.
pub fn readers() -> Arc<Executor> {
    static POOL: OnceLock<Arc<Executor>> = OnceLock::new();
    POOL.get_or_init(|| {
        lane(
            "wake-read",
            std::thread::available_parallelism()
                .map_or(4, usize::from)
                .clamp(2, 16),
        )
    })
    .clone()
}
pub fn writers() -> Arc<Executor> {
    static POOL: OnceLock<Arc<Executor>> = OnceLock::new();
    POOL.get_or_init(|| lane("wake-write", 2)).clone()
}
#[cfg(not(target_arch = "wasm32"))]
fn lane(name: &str, n: usize) -> Arc<Executor> {
    Arc::new(Executor::try_named(name, n).expect("create dataflow I/O lane"))
}
#[cfg(target_arch = "wasm32")]
fn lane(_: &str, _: usize) -> Arc<Executor> {
    super::global_executor()
}

/// Publish independent completions in source order. Only the synchronous
/// caller drains work, including any outstanding jobs after a failed commit.
pub fn ordered<T: Send + 'static>(jobs: Vec<Flow<T>>, mut commit: impl FnMut(T)) {
    context::assert_host();
    let mut jobs = jobs.into_iter();
    let result = catch_unwind(AssertUnwindSafe(|| {
        for job in jobs.by_ref() {
            commit(job.finish());
        }
    }));
    if let Err(panic) = result {
        for job in jobs {
            let _ = catch_unwind(AssertUnwindSafe(|| job.finish()));
        }
        resume_unwind(panic)
    }
}

impl Executor {
    /// Fan out ready kernels through the shared batch mailbox. Use one
    /// completion per batch instead of allocating an edge per leaf.
    pub fn fan_out<T, F>(&self, produce: impl FnOnce(&mut dyn FnMut(F))) -> Vec<T>
    where
        T: Send + 'static,
        F: FnOnce() -> T + Send + 'static,
    {
        self.parallel_produced(|submit| {
            produce(&mut |job: F| {
                submit(move || {
                    let _scope = context::Scope::enter();
                    job()
                })
            });
        })
    }
}

#[cfg(test)]
mod event_tests {
    use super::Flow;

    #[test]
    #[cfg(not(target_arch = "wasm32"))]
    fn conditional_handoff_forwards_ready_results_and_panics() {
        use std::ops::ControlFlow::{self, Break, Continue};
        use std::sync::Arc;
        let pool = Arc::new(super::Executor::new(1));
        let ready = pool
            .start(|| Break(42))
            .then_pending(pool.clone(), |_: ()| unreachable!());
        assert_eq!(ready.finish(), 42);
        let work = pool
            .start(|| Continue(21))
            .then_pending(pool.clone(), |n| n * 2);
        assert_eq!(work.finish(), 42);
        for upstream in [true, false] {
            let failure = pool
                .start(move || -> ControlFlow<(), ()> {
                    if upstream {
                        panic!("before")
                    }
                    Continue(())
                })
                .then_pending(pool.clone(), |_| panic!("after"));
            let error = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| failure.finish()))
                .expect_err("worker panic must reach the original consumer");
            assert_eq!(
                error.downcast_ref::<&str>(),
                Some(&if upstream { "before" } else { "after" })
            );
        }
    }

    #[test]
    #[cfg(not(target_arch = "wasm32"))]
    fn worker_hands_off_reserved_output_without_waiting() {
        use std::sync::Arc;
        let pool = Arc::new(super::Executor::new(1));
        let exec = pool.clone();
        let (producer, result) = Flow::pending(|| 0);
        let doubled = result.then(pool.clone(), |x| x * 2);
        pool.start(move || producer.schedule_background(&exec, || 21))
            .finish();
        assert_eq!(doubled.finish(), 42);
    }

    #[test]
    #[cfg(not(target_arch = "wasm32"))]
    fn readiness_preserves_the_single_consumer() {
        let (producer, result) = Flow::pending(|| 0);
        assert!(!result.is_ready());
        producer.complete(42);
        assert!(result.is_ready());
        assert_eq!(result.finish(), 42);
    }

    #[test]
    #[cfg(not(target_arch = "wasm32"))]
    fn reserved_result_propagates_background_panic() {
        let pool = super::Executor::new(1);
        let (producer, result) = Flow::pending(|| 0);
        producer.schedule_background(&pool, || panic!("background failure"));
        let error = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| result.finish()))
            .expect_err("panic must reach the original consumer");
        assert_eq!(error.downcast_ref::<&str>(), Some(&"background failure"));
    }

    #[test]
    #[cfg(not(target_arch = "wasm32"))]
    fn ready_foreground_jobs_precede_background_without_starvation() {
        use std::sync::{
            Arc,
            atomic::{AtomicUsize, Ordering},
        };
        let exec = Arc::new(super::Executor::new(1));
        let pool = exec.clone();
        let background = exec
            .start(move || {
                let progress = Arc::new(AtomicUsize::new(0));
                let read = progress.clone();
                let background = pool.start_background(move || read.load(Ordering::Relaxed));
                for _ in 0..100 {
                    let progress = progress.clone();
                    pool.dispatch(move || {
                        progress.fetch_add(1, Ordering::Relaxed);
                    });
                }
                background
            })
            .finish();
        assert!((1..=8).contains(&background.finish()));
    }

    #[test]
    fn external_events_always_settle_once() {
        let (sender, flow) = Flow::pending(|| 0);
        sender.complete(42);
        assert_eq!(flow.finish(), 42);
        let (sender, flow) = Flow::pending(|| 7);
        drop(sender);
        assert_eq!(flow.finish(), 7);
    }
}
