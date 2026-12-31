//! # 工作窃取执行器（PLAN §2.5.5 / DESIGN §10.5）
//!
//! 自研工作窃取线程池，是 wake_dataflow_engine 榨干 CPU 的调度层。不用 rayon 是因为后续要定制：
//! 任务优先级、generation 取消、依赖阻塞时的续体处理（§10.5）——这些在 rayon 上无法干净实现。
//!
//! **本版范围**：干净可复用的工作窃取池 + 批量 `parallel` API，用于并行执行 **独立** 任务
//! （典型是 Scan 阶段各模块 parse 的扇出，DESIGN §10.6 预算表里的大头）。
//!
//! - 每 worker 一个 [`Worker`] 本地 **LIFO** 队列（新派生任务优先本核执行，吃热缓存）；
//! - 跨核 **FIFO** 窃取（[`Stealer`]，保证扇出广度）；
//! - 全局 [`Injector`] 承接外部提交，普通批量任务可搬运到本地，流水线在途时逐项领取；
//! - 空闲 worker 等待提交代次变化或关闭，不定时轮询空队列。
//!
//! **尚未做**（下一轮，与引擎并发整合一起）：优先级车道、generation 取消、依赖阻塞续体、
//! 绑核。`parallel` 要求任务 `'static`
//! （借用栈数据的 `scope` API 待后续）。

use super::{Mailbox, Signal};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
#[cfg(test)]
use std::sync::mpsc;
use std::sync::{Arc, OnceLock};
use std::thread::{self, JoinHandle};

use crossbeam_deque::{Injector, Steal, Stealer, Worker};

/// 类型擦除的任务体。
type Job = Box<dyn FnOnce() + Send + 'static>;

#[inline]
fn boxed_job(job: impl FnOnce() + Send + 'static) -> Job {
    #[cfg(feature = "stage-profile")]
    let job = wake_common::progress::profile::timed_job(job);
    Box::new(job)
}

/// 线程池共享状态（worker 与提交方共同持有）。
struct Shared {
    injector: Injector<Job>,
    background: Injector<Job>,
    streams: AtomicUsize,
    batches: AtomicUsize,
    stealers: Vec<Stealer<Job>>,
    shutdown: AtomicBool,
    /// Incremented after every submitted batch. A worker can only sleep if
    /// its empty search saw the most recent submission.
    submission: Signal,
    #[cfg(test)]
    idle_probe: OnceLock<Box<dyn Fn(u32) + Send + Sync>>,
}

// Scheduling hints only. A fixed batch can amortize deque traffic, but
// a streaming producer may need its first reply to unlock later jobs.
struct Active<'a>(&'a AtomicUsize);

impl<'a> Active<'a> {
    fn start(count: &'a AtomicUsize) -> Self {
        count.fetch_add(1, Ordering::Relaxed);
        Self(count)
    }
}

impl Drop for Active<'_> {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::Relaxed);
    }
}

impl Shared {
    /// 找一个可执行任务：本地 LIFO → 全局 injector 批量搬运 → 跨核 FIFO 窃取。
    fn find(&self, index: usize, local: &Worker<Job>) -> Option<Job> {
        if let Some(job) = local.pop() {
            return Some(job);
        }
        loop {
            // Flow continuations arrive independently, outside a producer
            // scope. Keep them in the shared FIFO by default. Bound local
            // reservations even when a separate build submits a fixed batch.
            let task = if self.batches.load(Ordering::Relaxed) != 0
                && self.streams.load(Ordering::Relaxed) == 0
            {
                self.injector.steal_batch_with_limit_and_pop(local, 4)
            } else {
                self.injector.steal()
            };
            match task {
                Steal::Success(job) => return Some(job),
                Steal::Empty => break,
                Steal::Retry => continue,
            }
        }
        // Only the owner can push locally and it already checked its queue.
        // Start with the next worker so simultaneous searches spread out.
        let (before, from_self) = self.stealers.split_at(index);
        for stealer in from_self[1..].iter().chain(before) {
            loop {
                match stealer.steal() {
                    Steal::Success(job) => return Some(job),
                    Steal::Empty => break,
                    Steal::Retry => continue,
                }
            }
        }
        // Never prefetch background batches into a local queue. Recheck
        // foreground work after each speculative job.
        self.background_job()
    }

    fn background_job(&self) -> Option<Job> {
        loop {
            match self.background.steal() {
                Steal::Success(job) => return Some(job),
                Steal::Empty => return None,
                Steal::Retry => continue,
            }
        }
    }

    fn notify_submission(&self, jobs: usize) {
        self.submission.notify(jobs != 1);
    }
}

thread_local! { static ON_POOL:std::cell::Cell<bool> = const { std::cell::Cell::new(false) }; }

/// 单个 worker 线程主循环。
fn worker_loop(shared: Arc<Shared>, index: usize, local: Worker<Job>) {
    ON_POOL.set(true);
    // Background scan work can unblock the next phase. Recheck it at
    // least once per eight picks, even while new foreground jobs arrive.
    const FOREGROUND_BUDGET: usize = 8;
    let mut budget = FOREGROUND_BUDGET;
    loop {
        // A submission during the previous job is already visible to this
        // search. Only a submission racing the search can invalidate sleep.
        let observed = shared.submission.observe();
        // Keep background completions live even under continuous foreground load.
        let background = if budget == 0 {
            budget = FOREGROUND_BUDGET;
            shared.background_job()
        } else {
            None
        };
        if let Some(job) = background.or_else(|| shared.find(index, &local)) {
            budget -= 1;
            job();
            continue;
        }
        #[cfg(test)]
        if let Some(probe) = shared.idle_probe.get() {
            probe(observed);
        }
        if shared.shutdown.load(Ordering::Acquire) {
            // The last owner may have submitted work after our empty search
            // and before setting shutdown. Drain that submission before exit.
            if shared.submission.observe() == observed {
                break;
            }
            continue;
        }
        shared.submission.wait(observed);
    }
}

/// 自研工作窃取线程池。`Drop` 时优雅关闭并 join 全部 worker。
pub struct Executor {
    capacity: usize,
    pool: OnceLock<Pool>,
}

struct Pool {
    shared: Arc<Shared>,
    handles: Vec<JoinHandle<()>>,
}

/// Process-wide execution capacity used by production bundlers. A Wake process may host multiple
/// build contexts; sharing this pool keeps total worker ownership bounded by machine parallelism
/// instead of multiplying it by the number of contexts.
pub fn global_executor() -> Arc<Executor> {
    static GLOBAL: OnceLock<Arc<Executor>> = OnceLock::new();
    Arc::clone(GLOBAL.get_or_init(|| {
        Arc::new(Executor::deferred(
            thread::available_parallelism().map_or(4, usize::from),
        ))
    }))
}

impl Executor {
    /// 起 `num_threads` 个 worker（至少 1）。
    pub fn new(num_threads: usize) -> Executor {
        Self::try_named("wake-worker", num_threads.max(1)).expect("无法创建 worker 线程")
    }

    pub(crate) fn try_named(name: &str, num_threads: usize) -> std::io::Result<Self> {
        let pool = Self::spawn_pool(name, num_threads)?;
        Ok(Self {
            capacity: num_threads,
            pool: OnceLock::from(pool),
        })
    }

    // Host-only builds can query capacity without creating any worker stacks.
    fn deferred(capacity: usize) -> Self {
        Self {
            capacity,
            pool: OnceLock::new(),
        }
    }

    fn shared(&self) -> &Arc<Shared> {
        &self
            .pool
            .get_or_init(|| {
                Self::spawn_pool("wake-worker", self.capacity).expect("无法创建 worker 线程")
            })
            .shared
    }

    fn spawn_pool(name: &str, num_threads: usize) -> std::io::Result<Pool> {
        if num_threads == 0 {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                format!("{name} capacity must be positive"),
            ));
        }
        let workers: Vec<Worker<Job>> = (0..num_threads).map(|_| Worker::new_lifo()).collect();
        let stealers = workers.iter().map(|w| w.stealer()).collect();
        let shared = Arc::new(Shared {
            injector: Injector::new(),
            background: Injector::new(),
            streams: AtomicUsize::new(0),
            batches: AtomicUsize::new(0),
            stealers,
            shutdown: AtomicBool::new(false),
            submission: Signal::default(),
            #[cfg(test)]
            idle_probe: OnceLock::new(),
        });
        let mut pool = Pool {
            shared,
            handles: Vec::with_capacity(num_threads),
        };
        for (idx, local) in workers.into_iter().enumerate() {
            let shared = pool.shared.clone();
            let handle = thread::Builder::new()
                .name(format!("{name}-{idx}"))
                .spawn(move || worker_loop(shared, idx, local))?;
            pool.handles.push(handle);
        }
        Ok(pool)
    }

    /// 用机器可用并行度（`available_parallelism`）创建，回退 4。
    pub fn with_default_threads() -> Executor {
        let n = thread::available_parallelism()
            .map(|n| n.get())
            .unwrap_or(4);
        Executor::new(n)
    }

    /// worker 线程数。
    pub fn num_threads(&self) -> usize {
        self.capacity
    }

    /// Approximate number of workers waiting for submissions. This snapshot
    /// is for sizing optional work only. It neither reserves lanes nor proves
    /// that other tasks have finished.
    pub fn idle_threads(&self) -> usize {
        self.pool
            .get()
            .map_or(0, |p| p.shared.submission.sleepers())
    }

    /// Schedule one independent job without collecting a batch or waiting.
    /// The caller owns result delivery and must report its own failures.
    /// An unwinding job cannot terminate a worker.
    pub fn dispatch(&self, job: impl FnOnce() + Send + 'static) {
        self.shared().injector.push(boxed_job(move || {
            let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(job));
        }));
        self.shared().notify_submission(1);
    }

    pub(super) fn dispatch_background(&self, job: impl FnOnce() + Send + 'static) {
        self.shared().background.push(boxed_job(move || {
            let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(job));
        }));
        self.shared().notify_submission(1);
    }

    /// 并行执行一批 **独立** 任务，按输入顺序返回结果。提交后阻塞直至全部完成
    /// （主线程经 channel 休眠等待，不占核，保证与串行基线对比公平）。
    ///
    /// 任务须 `'static`（不借用调用栈）。空批直接返回空。
    pub fn parallel<T, F>(&self, jobs: Vec<F>) -> Vec<T>
    where
        T: Send + 'static,
        F: FnOnce() -> T + Send + 'static,
    {
        if jobs.is_empty() {
            return Vec::new();
        }
        let _batch = Active::start(&self.shared().batches);
        self.collect_produced(false, |submit| jobs.into_iter().for_each(submit))
    }

    /// Start independent batches as the caller discovers them. Only owned jobs
    /// enter the pool. The producer stays on the calling thread and may borrow
    /// local state. Results retain submission order.
    pub fn parallel_produced<T, F>(&self, produce: impl FnOnce(&mut dyn FnMut(F))) -> Vec<T>
    where
        T: Send + 'static,
        F: FnOnce() -> T + Send + 'static,
    {
        let _stream = Active::start(&self.shared().streams);
        self.collect_produced(true, produce)
    }

    /// Run a dynamically expanding graph. Each completion can immediately
    /// unlock more work, regardless of the submission order. The driver owns
    /// readiness and deduplication, and workers never wait for their children.
    pub fn drive_ready<S, F, T>(
        &self,
        state: &mut S,
        mut next: impl FnMut(&mut S) -> Option<F>,
        mut complete: impl FnMut(&mut S, T),
    ) where
        F: FnOnce() -> T + Send + 'static,
        T: Send + 'static,
    {
        super::context::assert_host();
        if self.num_threads() <= 1 {
            while let Some(job) = next(state) {
                let value = {
                    let _scope = super::context::Scope::enter();
                    job()
                };
                complete(state, value);
            }
            return;
        }
        let limit = self.num_threads() * 4;
        // A dynamic stream has no ordered return vector. Send one message
        // per completion and drain outstanding work if the driver unwinds.
        let _stream = Active::start(&self.shared().streams);
        let context = wake_common::progress::ProgressContext::capture();
        let tx = Arc::new(Mailbox::new());
        let mut active = 0;
        let run = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            loop {
                while active < limit {
                    let Some(job) = next(state) else { break };
                    let sender = tx.clone();
                    let context = context.clone();
                    self.shared().injector.push(boxed_job(move || {
                        let result =
                            std::panic::catch_unwind(std::panic::AssertUnwindSafe(move || {
                                let _scope = super::context::Scope::enter();
                                let _progress = context.enter();
                                job()
                            }));
                        sender.send(result);
                    }));
                    active += 1;
                    self.shared().notify_submission(1);
                }
                if active == 0 {
                    break;
                }
                // Coalesce demands already in the channel before rescheduling an owner.
                let first = tx.receive();
                for result in std::iter::once(first).chain(std::iter::from_fn(|| tx.messages.pop()))
                {
                    active -= 1;
                    match result {
                        Ok(value) => complete(state, value),
                        Err(panic) => std::panic::resume_unwind(panic),
                    }
                }
            }
        }));
        if let Err(panic) = run {
            for _ in 0..active {
                drop(tx.receive());
            }
            std::panic::resume_unwind(panic);
        }
    }

    fn collect_produced<T, F>(
        &self,
        streaming: bool,
        produce: impl FnOnce(&mut dyn FnMut(F)),
    ) -> Vec<T>
    where
        T: Send + 'static,
        F: FnOnce() -> T + Send + 'static,
    {
        super::context::assert_host();
        let mut n = 0;
        let replies = Arc::new(Mailbox::new());
        let context = wake_common::progress::ProgressContext::capture();
        let produced = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            produce(&mut |job: F| {
                let i = n;
                let tx = replies.clone();
                let context = context.clone();
                self.shared().injector.push(boxed_job(move || {
                    let result =
                        std::panic::catch_unwind(std::panic::AssertUnwindSafe(move || {
                            let _progress = context.enter();
                            job()
                        }));
                    tx.send((i, result));
                }));
                n += 1;
                if streaming {
                    self.shared().notify_submission(1);
                }
            });
        }));
        if !streaming && n != 0 {
            self.shared().notify_submission(n);
        }
        let mut out: Vec<Option<T>> = (0..n).map(|_| None).collect();
        let mut failure = produced.err();
        for _ in 0..n {
            let (i, result) = replies.receive();
            match result {
                Ok(value) => out[i] = Some(value),
                Err(payload) => {
                    failure.get_or_insert(payload);
                }
            }
        }
        if let Some(payload) = failure {
            std::panic::resume_unwind(payload);
        }
        out.into_iter().map(Option::unwrap).collect()
    }
}

impl Drop for Pool {
    fn drop(&mut self) {
        {
            self.shared.shutdown.store(true, Ordering::Release);
            self.shared.submission.notify(true);
        }
        // A continuation may own the last handle. A pool must never join
        // itself or another pool from a worker. Shutdown drains submitted jobs.
        if super::context::active() || ON_POOL.get() {
            return;
        }
        for handle in self.handles.drain(..) {
            let _ = handle.join();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    #[cfg_attr(miri, ignore = "crossbeam deque")]
    fn deferred_capacity_starts_only_on_submission() {
        let exec = Executor::deferred(2);
        assert_eq!(exec.num_threads(), 2);
        assert_eq!(exec.idle_threads(), 0);
        assert!(exec.pool.get().is_none());
        std::thread::scope(|scope| {
            for i in 0..4 {
                let pool = &exec;
                scope.spawn(move || assert_eq!(pool.parallel(vec![move || i]), vec![i]));
            }
        });
        assert_eq!(exec.pool.get().unwrap().handles.len(), 2);
    }

    #[test]
    #[cfg_attr(miri, ignore = "crossbeam deque")]
    fn streaming_workers_leave_the_remaining_batches_available_in_submission_order() {
        let exec = Executor::new(1);
        let gate = Arc::new(std::sync::Barrier::new(2));
        let remaining = exec.parallel_produced(|submit| {
            for index in 0..24 {
                // Confirm the worker has started the first job before queuing the rest.
                let ready = gate.clone();
                let shared = exec.shared().clone();
                let gate = gate.clone();
                submit(move || {
                    if index == 0 {
                        gate.wait();
                        gate.wait();
                    }
                    shared.injector.len()
                });
                if index == 0 {
                    ready.wait();
                }
            }
            // Every batch is queued before the first observation. There is
            // exactly one consumer, so the remaining sizes are deterministic.
            gate.wait();
        });
        assert_eq!(remaining, (0..24).rev().collect::<Vec<_>>());
        assert_eq!(exec.shared().streams.load(Ordering::Relaxed), 0);
    }

    #[test]
    #[cfg_attr(miri, ignore = "crossbeam deque")]
    fn unwinding_producer_releases_only_its_own_stream_after_jobs_finish() {
        let exec = Executor::new(2);
        let done = Arc::new(AtomicBool::new(false));
        exec.parallel_produced::<(), fn()>(|_| {
            let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                exec.parallel_produced(|submit| {
                    let done = done.clone();
                    submit(move || done.store(true, Ordering::Release));
                    panic!("stop producing");
                });
            }));
            assert!(result.is_err());
            assert!(done.load(Ordering::Acquire));
            assert_eq!(exec.shared().streams.load(Ordering::Relaxed), 1);
        });
        assert_eq!(exec.shared().streams.load(Ordering::Relaxed), 0);
    }

    #[test]
    #[cfg_attr(miri, ignore = "crossbeam deque")]
    fn jobs_can_finish_while_the_producer_is_still_gathering_work() {
        let exec = Executor::new(2);
        let (tx, rx) = mpsc::channel();
        let job = |index, tx: mpsc::Sender<_>| {
            move || {
                tx.send(index).unwrap();
                index
            }
        };
        let output = exec.parallel_produced(|submit| {
            submit(job(5, tx.clone()));
            assert_eq!(
                rx.recv_timeout(std::time::Duration::from_secs(5)).unwrap(),
                5
            );
            submit(job(3, tx.clone()));
            submit(job(1, tx));
        });
        assert_eq!(output, [5, 3, 1]);
    }

    fn busy_single_worker() -> (Executor, mpsc::Sender<()>) {
        let pool = Executor::new(1);
        let (started, running) = mpsc::channel();
        let (release, resume) = mpsc::channel();
        pool.dispatch(move || {
            started.send(()).unwrap();
            resume.recv().unwrap();
        });
        let timeout = std::time::Duration::from_secs(5);
        running.recv_timeout(timeout).unwrap();
        (pool, release)
    }

    #[test]
    #[cfg_attr(miri, ignore = "crossbeam deque")]
    fn ready_continuations_stay_available_until_pickup() {
        let (pool, release) = busy_single_worker();
        let (tx, rx) = mpsc::channel();
        for id in 0..24 {
            let shared = pool.shared().clone();
            let send = tx.clone();
            pool.dispatch(move || send.send((id, shared.injector.len())).unwrap());
        }
        drop(tx);
        release.send(()).unwrap();
        drop(pool);
        assert_eq!(
            rx.into_iter().collect::<Vec<_>>(),
            (0..24).map(|i| (i, 23 - i)).collect::<Vec<_>>()
        );
    }

    #[test]
    #[cfg_attr(miri, ignore = "crossbeam deque")]
    fn busy_worker_parks_against_the_last_submission_on_its_first_empty_search() {
        let (pool, release) = busy_single_worker();
        let timeout = std::time::Duration::from_secs(5);
        let (idle, parked) = mpsc::channel();
        assert!(
            pool.shared()
                .idle_probe
                .set(Box::new(move |epoch| {
                    let _ = idle.send(epoch);
                }))
                .is_ok()
        );
        let done = Arc::new(AtomicUsize::new(0));
        for _ in 0..8 {
            let done = done.clone();
            pool.dispatch(move || {
                done.fetch_add(1, Ordering::Relaxed);
            });
        }
        let expected = pool.shared().submission.observe();
        release.send(()).unwrap();
        assert_eq!(parked.recv_timeout(timeout).unwrap(), expected);
        assert_eq!(done.load(Ordering::Relaxed), 8);
    }

    #[test]
    #[cfg_attr(miri, ignore = "crossbeam deque")]
    fn shutdown_drains_both_queues_if_the_last_owner_submits_after_an_empty_search() {
        let (pool, release) = busy_single_worker();
        let timeout = std::time::Duration::from_secs(5);
        // Force the final two submissions and shutdown into the interval
        // between the worker's empty search and its shutdown check.
        let shared = pool.shared().clone();
        let owner = std::sync::Mutex::new(Some(pool));
        let (finished, results) = mpsc::channel();
        let on_idle = move |_| {
            if let Some(last) = owner.lock().unwrap().take() {
                let foreground = finished.clone();
                last.dispatch(move || foreground.send(1).unwrap());
                let background = finished.clone();
                last.dispatch_background(move || background.send(2).unwrap());
                drop(last);
            }
        };
        assert!(shared.idle_probe.set(Box::new(on_idle)).is_ok());
        drop(shared);
        release.send(()).unwrap();
        assert_eq!(results.recv_timeout(timeout).unwrap(), 1);
        assert_eq!(results.recv_timeout(timeout).unwrap(), 2);
    }

    #[test]
    #[cfg_attr(miri, ignore = "crossbeam deque")]
    fn submission_between_empty_search_and_wait_is_not_lost() {
        let exec = Executor::new(1);
        let shared = exec.shared();
        let observed = shared.submission.observe();
        assert_eq!(exec.parallel(vec![|| 42]), vec![42]);
        // The injector is already drained and the notification has passed.
        // A late waiter must retry even though it missed that notification.
        shared.submission.wait(observed);
        assert_ne!(shared.submission.observe(), observed);
    }

    #[test]
    #[cfg_attr(miri, ignore = "crossbeam deque")]
    fn single_jobs_and_full_batches_reuse_the_same_sleeping_workers() {
        let exec = Executor::new(4);
        for round in 0..100 {
            assert_eq!(exec.parallel(vec![move || round]), vec![round]);
            let jobs = (0..64).map(|i| move || (round, i)).collect();
            let results = exec.parallel(jobs);
            assert!(results.into_iter().eq((0..64).map(|i| (round, i))));
        }
    }

    #[test]
    #[cfg_attr(
        miri,
        ignore = "crossbeam 无锁结构在 miri 慢且有已知假阳性；见模块文档"
    )]
    fn global_executor_has_one_process_owner() {
        let first = global_executor();
        let second = global_executor();
        assert!(Arc::ptr_eq(&first, &second));
        assert!(first.num_threads() >= 1);
    }

    #[test]
    #[cfg_attr(
        miri,
        ignore = "crossbeam 无锁结构在 miri 慢且有已知假阳性；见模块文档"
    )]
    fn global_executor_supports_concurrent_submitters() {
        let submitters = (0..4)
            .map(|owner| {
                let executor = global_executor();
                std::thread::spawn(move || {
                    let jobs = (0..128)
                        .map(|value| move || owner * 1_000 + value)
                        .collect::<Vec<_>>();
                    executor.parallel(jobs)
                })
            })
            .collect::<Vec<_>>();
        for (owner, submitter) in submitters.into_iter().enumerate() {
            let output = submitter.join().expect("submitter");
            assert_eq!(output[0], owner * 1_000);
            assert_eq!(output[127], owner * 1_000 + 127);
        }
    }

    #[test]
    #[cfg_attr(
        miri,
        ignore = "crossbeam 无锁结构在 miri 慢且有已知假阳性；见模块文档"
    )]
    fn parallel_preserves_order_and_runs_all() {
        let exec = Executor::new(4);
        // miri 下线程解释慢，缩小规模。
        let n = if cfg!(miri) { 40 } else { 1000 };
        let jobs: Vec<_> = (0..n).map(|i| move || i as u64 * i as u64).collect();
        let results = exec.parallel(jobs);
        assert_eq!(results.len(), n);
        for (i, &r) in results.iter().enumerate() {
            assert_eq!(r, i as u64 * i as u64, "结果错位或缺失");
        }
    }

    #[test]
    #[cfg_attr(
        miri,
        ignore = "crossbeam 无锁结构在 miri 慢且有已知假阳性；见模块文档"
    )]
    fn every_job_executes_exactly_once() {
        let exec = Executor::new(4);
        let n = if cfg!(miri) { 40 } else { 500 };
        let counter = Arc::new(AtomicUsize::new(0));
        let jobs: Vec<_> = (0..n)
            .map(|_| {
                let counter = counter.clone();
                move || {
                    counter.fetch_add(1, Ordering::Relaxed);
                }
            })
            .collect();
        let out = exec.parallel(jobs);
        assert_eq!(out.len(), n);
        assert_eq!(counter.load(Ordering::Relaxed), n, "任务执行次数应恰为 n");
    }

    #[test]
    #[cfg_attr(
        miri,
        ignore = "crossbeam 无锁结构在 miri 慢且有已知假阳性；见模块文档"
    )]
    fn reused_across_batches() {
        let exec = Executor::new(3);
        for round in 0..5u64 {
            let jobs: Vec<_> = (0..50u64).map(|i| move || i + round).collect();
            let results = exec.parallel(jobs);
            let expect: u64 = (0..50u64).map(|i| i + round).sum();
            assert_eq!(results.iter().sum::<u64>(), expect);
        }
    }
}
