//! # 工作窃取执行器（PLAN §2.5.5 / DESIGN §10.5）
//!
//! 自研工作窃取线程池，是 wake_turbo 榨干 CPU 的调度层。不用 rayon 是因为后续要定制：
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

use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::mpsc;
use std::sync::{Arc, Condvar, Mutex, OnceLock};
use std::thread::{self, JoinHandle};

use crossbeam_deque::{Injector, Steal, Stealer, Worker};

/// 类型擦除的任务体。
type Job = Box<dyn FnOnce() + Send + 'static>;

/// 线程池共享状态（worker 与提交方共同持有）。
struct Shared {
    injector: Injector<Job>,
    streams: AtomicUsize,
    stealers: Vec<Stealer<Job>>,
    shutdown: AtomicBool,
    /// Incremented after every submitted batch. A worker can only sleep if
    /// its empty search saw the most recent submission.
    submission: Mutex<u64>,
    idle_cv: Condvar,
}

// A producer can wait for an earlier batch before submitting its next one.
// Leave later batches in the shared FIFO until a worker can run them. This
// hint affects load balance only, never which jobs execute or their results.
struct Stream<'a>(&'a AtomicUsize);

impl<'a> Stream<'a> {
    fn start(count: &'a AtomicUsize) -> Self {
        count.fetch_add(1, Ordering::Relaxed);
        Self(count)
    }
}

impl Drop for Stream<'_> {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::Relaxed);
    }
}

impl Shared {
    /// 找一个可执行任务：本地 LIFO → 全局 injector 批量搬运 → 跨核 FIFO 窃取。
    fn find(&self, local: &Worker<Job>) -> Option<Job> {
        if let Some(job) = local.pop() {
            return Some(job);
        }
        loop {
            let task = if self.streams.load(Ordering::Relaxed) != 0 {
                self.injector.steal()
            } else {
                self.injector.steal_batch_and_pop(local)
            };
            match task {
                Steal::Success(job) => return Some(job),
                Steal::Empty => break,
                Steal::Retry => continue,
            }
        }
        for stealer in &self.stealers {
            loop {
                match stealer.steal() {
                    Steal::Success(job) => return Some(job),
                    Steal::Empty => break,
                    Steal::Retry => continue,
                }
            }
        }
        None
    }

    fn notify_submission(&self, jobs: usize) {
        let mut epoch = self.submission.lock().unwrap();
        *epoch = epoch.wrapping_add(1);
        if jobs == 1 {
            self.idle_cv.notify_one();
        } else {
            self.idle_cv.notify_all();
        }
    }

    fn wait_for_submission(&self, observed: u64) -> u64 {
        // The mutex closes the gap between the last unsuccessful steal and
        // sleeping, including when another worker already took the batch
        // out of the injector. No job or queue operation runs under this lock.
        let epoch = self.submission.lock().unwrap();
        *self
            .idle_cv
            .wait_while(epoch, |current| {
                *current == observed && !self.shutdown.load(Ordering::Acquire)
            })
            .unwrap()
    }
}

/// 单个 worker 线程主循环。
fn worker_loop(shared: Arc<Shared>, local: Worker<Job>) {
    let mut observed = 0;
    loop {
        if let Some(job) = shared.find(&local) {
            job();
            continue;
        }
        if shared.shutdown.load(Ordering::Acquire) {
            break;
        }
        observed = shared.wait_for_submission(observed);
    }
}

/// 自研工作窃取线程池。`Drop` 时优雅关闭并 join 全部 worker。
pub struct Executor {
    shared: Arc<Shared>,
    handles: Vec<JoinHandle<()>>,
}

/// Process-wide execution capacity used by production bundlers. A Wake process may host multiple
/// build contexts; sharing this pool keeps total worker ownership bounded by machine parallelism
/// instead of multiplying it by the number of contexts.
pub fn global_executor() -> Arc<Executor> {
    static GLOBAL: OnceLock<Arc<Executor>> = OnceLock::new();
    Arc::clone(GLOBAL.get_or_init(|| Arc::new(Executor::with_default_threads())))
}

impl Executor {
    /// 起 `num_threads` 个 worker（至少 1）。
    pub fn new(num_threads: usize) -> Executor {
        let num_threads = num_threads.max(1);
        let workers: Vec<Worker<Job>> = (0..num_threads).map(|_| Worker::new_lifo()).collect();
        let stealers = workers.iter().map(|w| w.stealer()).collect();
        let shared = Arc::new(Shared {
            injector: Injector::new(),
            streams: AtomicUsize::new(0),
            stealers,
            shutdown: AtomicBool::new(false),
            submission: Mutex::new(0),
            idle_cv: Condvar::new(),
        });
        let mut handles = Vec::with_capacity(num_threads);
        for (idx, local) in workers.into_iter().enumerate() {
            let shared = shared.clone();
            let handle = thread::Builder::new()
                .name(format!("wake-worker-{idx}"))
                .spawn(move || worker_loop(shared, local))
                .expect("无法创建 worker 线程");
            handles.push(handle);
        }
        Executor { shared, handles }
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
        self.handles.len()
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
        let _stream = Stream::start(&self.shared.streams);
        self.collect_produced(true, produce)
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
        let mut n = 0;
        let (tx, rx) = mpsc::channel::<(usize, T)>();
        let context = wake_common::progress::ProgressContext::capture();
        let mut submit = |job: F| {
            let i = n;
            n += 1;
            let tx = tx.clone();
            let context = context.clone();
            self.shared.injector.push(Box::new(move || {
                let result = {
                    let _progress_context = context.enter();
                    job()
                };
                drop(context);
                // 接收端存活期间发送必成功；失败仅当提交方已放弃（进程退出），忽略。
                let _ = tx.send((i, result));
            }));
            if streaming {
                self.shared.notify_submission(1);
            }
        };
        if streaming {
            // A producer may fail after handing off work. Do not leave
            // outstanding reads running beyond the caller's unwind boundary.
            if let Err(panic) =
                std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| produce(&mut submit)))
            {
                drop(tx);
                rx.into_iter().for_each(drop);
                std::panic::resume_unwind(panic);
            }
        } else {
            produce(&mut submit);
            self.shared.notify_submission(n);
        }
        drop(tx);

        // 主线程休眠收集 n 个结果，按索引归位。
        let mut out: Vec<Option<T>> = (0..n).map(|_| None).collect();
        for _ in 0..n {
            let (i, result) = rx.recv().expect("worker 在返回结果前异常退出");
            out[i] = Some(result);
        }
        out.into_iter()
            .map(|slot| slot.expect("每个索引都应收到结果"))
            .collect()
    }
}

impl Drop for Executor {
    fn drop(&mut self) {
        {
            let _guard = self.shared.submission.lock().unwrap();
            self.shared.shutdown.store(true, Ordering::Release);
            self.shared.idle_cv.notify_all();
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
    fn streaming_workers_leave_the_remaining_batches_available_in_submission_order() {
        let exec = Executor::new(1);
        let gate = Arc::new(std::sync::Barrier::new(2));
        let remaining = exec.parallel_produced(|submit| {
            for index in 0..24 {
                // Confirm the worker has started the first job before queuing the rest.
                let ready = gate.clone();
                let shared = exec.shared.clone();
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
        assert_eq!(exec.shared.streams.load(Ordering::Relaxed), 0);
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
            assert_eq!(exec.shared.streams.load(Ordering::Relaxed), 1);
        });
        assert_eq!(exec.shared.streams.load(Ordering::Relaxed), 0);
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

    #[test]
    #[cfg_attr(miri, ignore = "crossbeam deque")]
    fn submission_between_empty_search_and_wait_is_not_lost() {
        let exec = Executor::new(1);
        let shared = &exec.shared;
        let observed = *shared.submission.lock().unwrap();
        assert_eq!(exec.parallel(vec![|| 42]), vec![42]);
        // The injector is already drained and the notification has passed.
        // A late waiter must retry even though it missed that notification.
        assert_ne!(shared.wait_for_submission(observed), observed);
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
