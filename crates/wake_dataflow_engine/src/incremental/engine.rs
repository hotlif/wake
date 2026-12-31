//! # wake_dataflow_engine 引擎核心（PLAN §2.5.2–§2.5.3 + §2.5.5 并发整合）
//!
//! 把 [`spike`](crate::incremental::spike) 已对拍验证的红绿算法泛化成 **并发** 任务图：
//!
//! - **算法同构 spike**：`revision` / `Memo{value,fingerprint,verified_at,changed_at,deps}` /
//!   浅校验 → 深校验 → 重算+早期截断，逐条对应 spike 的 `verify_value`。
//! - **值类型擦除**：slot 存 `Arc<dyn Any + Send + Sync>` + [`Hash64`] 指纹（早期截断的比较量）。
//! - **深校验递归**改为「调用对应 Memo 中的闭包」，故依赖只需 `TaskId` 即可重算。
//!
//! ## 并发模型（DESIGN §10.3「revision 串行写、读并行」）
//!
//! - 输入用分段追加表发布。任务分区中的槽位只追加，快照共享不可变值。
//! - 每个任务只有首次成功认领当前版本的线程负责计算，其余请求等待该结果。
//!   任务异常会恢复上一次成功发布的版本并通知等待者。
//! - **同一 revision 内多查询并行**：`set_input`（串行 bump revision）与 query 不并发——
//!   dev 实际就是「一批变更 → 重算」分阶段，故校验期间 revision 固定，正确性大幅简化。
//! - **顶层扇出** [`Engine::par_request`]：各请求在 worker 线程 `enter` 执行其子树，
//!   共享子任务靠 single-flight 去重。
//!
//! 依赖记录纪律（同 spike）：只记直接读（`record_dependency`）；深校验路径不登记调用者依赖。
//! 任务体内的子任务调用与 `Vc::read` 经 thread-local「当前引擎」定位，须在 [`Engine::enter`] 内。
//!
//! 同线程任务栈上的循环依赖会被检测并拒绝；single-flight 协议的并发正确性由 loom 独立验证
//! （`tests/loom_single_flight.rs`），端到端语义由并发对拍压测覆盖。引擎本体不提供抢占任意
//! 正在执行任务的通用 generation 取消，产品层在构建安全点协作取消。

use std::any::Any;
use std::cell::{Cell, RefCell};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
mod storage;
use storage::{Inputs, Published, Slot, Tasks};

use crossbeam_utils::CachePadded;
use wake_common::Hash64;

use super::vc::{RawVc, Revision, TaskId, TaskOutput, Vc};
#[cfg(not(loom))]
use crate::executor::Executor;

/// 类型擦除的任务输出值。
type AnyValue = Arc<dyn Any + Send + Sync>;

/// 重算器：无参闭包，产出 `(擦除值, 指纹)`。深校验递归到某依赖需重算时调用它。
type Recompute = Arc<dyn Fn() -> (AnyValue, Hash64) + Send + Sync>;

/// Each active partition owns an append buffer and up to two index pages.
/// Keep the initial working set small for sparse generations. The mask only
/// selects storage, never identity. Colliding task IDs retain separate slots.
// Miri interprets every empty partition on each fork. Keep multiple shards
// and exercise collisions without paying for the production capacity.
const SHARD_COUNT: usize = if cfg!(miri) { 4 } else { 64 };
const _: () = assert!(SHARD_COUNT.is_power_of_two());

/// A value fingerprinted on a worker, before the driver publishes a revision.
/// The fingerprint must always travel with the exact value that produced it.
pub struct PreparedInput<T> {
    value: T,
    fingerprint: Hash64,
}

impl<T: TaskOutput> PreparedInput<T> {
    pub fn new(value: T) -> Self {
        Self {
            fingerprint: value.fingerprint(),
            value,
        }
    }

    pub fn into_value(self) -> T {
        self.value
    }
}

/// 输入 cell：文件内容、配置切片……由引擎递增分配、外部显式写入。
#[derive(Clone)]
struct InputCell {
    value: AnyValue,
    fingerprint: Hash64,
    /// 该输入的值上次真正变化于哪个 revision（输入级早期截断）。
    changed_at: Revision,
}

// A parser typically reads just one source cell. Avoid allocating and
// retiring a separate edge buffer until a second distinct read occurs.
#[derive(Clone, Default)]
enum DirectDeps {
    #[default]
    Empty,
    One(RawVc),
    Many(Vec<RawVc>),
}

impl DirectDeps {
    fn as_slice(&self) -> &[RawVc] {
        match self {
            Self::Empty => &[],
            Self::One(first) => std::slice::from_ref(first),
            Self::Many(edges) => edges,
        }
    }

    fn record(&mut self, raw: RawVc) {
        match self {
            Self::Empty => *self = Self::One(raw),
            Self::One(first) if *first != raw => {
                let mut edges = Vec::with_capacity(4);
                edges.extend([*first, raw]);
                *self = Self::Many(edges);
            }
            Self::Many(edges) if !edges.contains(&raw) => edges.push(raw),
            _ => {}
        }
    }
}

/// 派生任务的记忆条目。`changed_at` 是早期截断的关键量：重算后指纹未变则不推进它。
#[derive(Clone)]
struct Memo {
    // Published with the first result by the owner. One-shot tasks never replay.
    recompute: Option<Recompute>,
    // A quiescent graph can retire the output while preserving a handle's
    // callback and change history. Empty memos never pass deep verification.
    value: Option<AnyValue>,
    fingerprint: Hash64,
    changed_at: Revision,
    deps: DirectDeps,
}

/// [`Engine::release_one_shot`] 已转移并析构的瞬态状态数量。
///
/// 计数用于阶段级性能诊断，也让调用方能验证预期的任务图已经真正释放。`drop_batches`
/// 是提交到 [`Executor`] 的非空析构批次数；它至多为引擎分片数。
#[cfg(not(loom))]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct OneShotReleaseStats {
    pub input_cells: usize,
    pub memo_entries: usize,
    pub recomputer_entries: usize,
    /// Legacy task execution locks. A slot protects only its payload, never
    /// execution of a task or verification of its dependencies.
    pub task_locks: usize,
    pub drop_batches: usize,
}

/// Revision changes are staged between query waves.
pub struct Engine {
    revision: AtomicU64,
    inputs: Inputs,
    tasks: Tasks,
    /// 任务体真正执行的累计次数。
    exec_count: AtomicU64,
    /// 增量开关：false = 「无增量纯并行」降级模式（禁跨 revision 复用，每次变更全量重算，
    /// 但保留本 revision 内 single-flight 去重 + 并行）。DESIGN §6 的降级预案，Gate-2 验收项。
    incremental: AtomicBool,
    /// 单次构建模式：任务值仍通过 `Vc` 槽位跨阶段传递，但进程内不会发生 input 更新或第二个
    /// generation，因此跳过输出指纹、重算器和依赖边。重复并发请求继续
    /// single-flight。该模式必须在创建引擎时确定；第一条派生 query 发布后输入即被冻结。
    one_shot: bool,
}

thread_local! {
    /// 当前线程绑定的引擎（`Engine::enter` 期间有效）。
    static CURRENT: Cell<*const Engine> = const { Cell::new(std::ptr::null()) };
    /// 依赖收集栈：每层对应本线程正在执行的一个任务体。每 worker 线程一份。
    static DEP_STACK: RefCell<Vec<DirectDeps>> = const { RefCell::new(Vec::new()) };
    /// 本线程当前正在处理（深校验/重算中）的任务栈，
    /// 用于同线程循环依赖检测（并发模型下每个请求在单线程内 DFS 展开子树，环必在同线程出现）。
    static ACTIVE: RefCell<Vec<TaskId>> = const { RefCell::new(Vec::new()) };
}

/// RAII：任务处理结束时把它从本线程 [`ACTIVE`] 栈弹出（含 panic 展开）。
struct ActiveGuard;

impl Drop for ActiveGuard {
    fn drop(&mut self) {
        ACTIVE.with(|a| {
            a.borrow_mut().pop();
        });
    }
}

/// RAII：在 `enter` 结束（含 panic 展开）时恢复上一个上下文。
struct ContextGuard(*const Engine);

impl Drop for ContextGuard {
    fn drop(&mut self) {
        CURRENT.with(|c| c.set(self.0));
    }
}

fn with_current<R>(f: impl FnOnce(&Engine) -> R) -> R {
    let ptr = CURRENT.with(|c| c.get());
    assert!(
        !ptr.is_null(),
        "wake_dataflow_engine: 任务读取/调用必须在 Engine::enter(...) 作用域内进行"
    );
    // SAFETY: `enter` 在 `f` 执行期间保证 `ptr` 指向存活的 `Engine`（单线程 enter 由 `&self`
    // 借用担保；并发 par_request 由 `Arc<Engine>` 在整个阻塞期间存活担保）。Engine 内部状态
    // 全部 Send+Sync（分段表和原子发布），跨 worker 线程共享只读安全。
    let engine = unsafe { &*ptr };
    f(engine)
}

/// 读取一个 `Vc<T>` 的当前值（登记依赖 + 按需校验/重算 + downcast）。任务体内调用。
pub fn read<T: TaskOutput>(vc: Vc<T>) -> Arc<T> {
    with_current(|e| e.read_vc(vc))
}

/// 调用一个派生任务：登记依赖、幂等注册重算器、确保 green，返回其输出句柄。
pub fn query<T: TaskOutput>(id: TaskId, compute: impl Fn() -> T + Send + Sync + 'static) -> Vc<T> {
    query_with_status(id, compute).0
}

/// The flag is true only for the caller that executed the task body.
/// Instrumentation stays outside memoized callbacks shared across forks.
pub fn query_with_status<T: TaskOutput>(
    id: TaskId,
    compute: impl Fn() -> T + Send + Sync + 'static,
) -> (Vc<T>, bool) {
    with_current(|e| e.query_derived(id, compute))
}

fn record_dependency(raw: RawVc) {
    DEP_STACK.with(|s| {
        if let Some(top) = s.borrow_mut().last_mut() {
            top.record(raw);
        }
    });
}

impl Engine {
    /// Snapshot a quiescent retained graph, sharing only immutable payloads and callbacks.
    ///
    /// Input cells, memo metadata, revisions and execution state are independent. Input handles
    /// remain valid in both graphs. Callback captures are NOT deep-cloned: callers must use pure
    /// callbacks with engine-relative handles and immutable configuration, and coordinate any
    /// shared instrumentation separately. Exclusive access prevents snapshotting an active graph.
    pub fn fork(&mut self) -> Self {
        assert!(!self.one_shot, "one-shot graphs cannot be forked");
        let mut next = Self::new();
        next.revision.store(self.revision(), Ordering::Relaxed);
        self.inputs.retained.fork_into(&next.inputs.retained);
        self.tasks.fork_into(&mut next.tasks);
        next.incremental
            .store(self.is_incremental(), Ordering::Relaxed);
        next
    }

    /// Drop a stale derived value between query waves. Keep its stable slot,
    /// callback and change history so even a direct read through an existing
    /// handle can reconstruct it. Current values, inputs and one-shot graphs
    /// are ineligible. A fork or active reader keeps its own immutable value.
    pub fn retire_stale_value<T>(&mut self, vc: Vc<T>) -> bool {
        self.retire_memo(vc.raw(), false)
    }

    /// Equivalent to [`Self::retire_stale_value`] for a known query key.
    /// A cache owner need not evaluate a discarded query to recover its handle.
    pub fn retire_stale_task(&mut self, id: TaskId) -> bool {
        self.retire_memo(RawVc::Task(id), false)
    }

    /// Best-effort eviction for routine cache maintenance. Unlike explicit
    /// retirement, never copy a shared index just to discard a memo.
    pub fn retire_local_stale_value<T>(&mut self, vc: Vc<T>) -> bool {
        self.retire_memo(vc.raw(), true)
    }

    fn retire_memo(&mut self, raw: RawVc, local_only: bool) -> bool {
        let RawVc::Task(id) = raw else {
            return false;
        };
        if self.one_shot {
            return false;
        }
        let revision = self.revision();
        let Some(slot) = self.tasks.retirement_slot(id, local_only) else {
            return false;
        };
        let Some(claim) = slot.claim(revision) else {
            return false;
        };
        if claim.previous() == 0 {
            return false;
        }
        let old = slot.memo.with(Clone::clone).expect("verified task");
        claim.commit(
            0,
            Some(Memo {
                recompute: old.recompute.clone(),
                value: None,
                fingerprint: old.fingerprint,
                changed_at: old.changed_at,
                deps: DirectDeps::Empty,
            }),
        );
        true
    }

    pub fn new() -> Engine {
        Self::with_mode(false)
    }

    fn with_mode(one_shot: bool) -> Engine {
        Engine {
            revision: AtomicU64::new(1),
            inputs: Inputs::default(),
            tasks: Tasks::new(),
            exec_count: AtomicU64::new(0),
            incremental: AtomicBool::new(!one_shot),
            one_shot,
        }
    }

    /// 创建单 generation 的瞬态引擎。
    ///
    /// 适合 CLI 冷构建这类“输入在首条 query 前完成组装、所有输出消费完即退出”的调用方。它保留 `Vc`
    /// 类型边界与并发 single-flight，但不计算没有消费者的红绿指纹，也不保存重算闭包/依赖边。
    /// watch、dev server 或任何会在 query 后调用 [`Engine::set_input`] 的宿主必须使用
    /// [`Engine::new`]。
    pub fn new_one_shot() -> Engine {
        Self::with_mode(true)
    }

    /// Retire a quiescent session into the host's existing completion window.
    /// The host must reserve at least one slot and drain the window before
    /// returning. A concurrent owner retains the entire usable graph.
    #[cfg(not(loom))]
    pub fn retire(
        self: Arc<Self>,
        pool: &Executor,
        pending: &mut crate::worker::flow::Completions<()>,
    ) {
        let capacity = pending.available();
        assert!(capacity > 0, "retiring an engine needs a completion slot");
        if capacity == 1 || pool.num_threads() == 1 {
            pending.push(pool.start(move || drop(self)));
            return;
        }
        let engine = match Arc::try_unwrap(self) {
            Ok(engine) => engine,
            Err(shared) => {
                pending.push(pool.start(move || drop(shared)));
                return;
            }
        };
        // Move whole partitions. Visiting their entries or copying each input
        // on the driver would serialize retirement before any worker starts.
        let mut partitions = engine.tasks.0.into_vec();
        let width = partitions
            .len()
            .div_ceil((capacity - 1).min(pool.num_threads()));
        while partitions.len() > width {
            let group = partitions.split_off(partitions.len() - width);
            pending.push(pool.start(move || drop(group)));
        }
        pending.push(pool.start(move || drop(partitions)));
        pending.push(pool.start(move || drop(engine.inputs)));
    }

    /// 终结瞬态引擎，并在现有工作窃取执行器上并行析构其任务图。
    ///
    /// 这是一个**消费型安全点**：调用方必须已经 join 所有 query，并把最后一个
    /// `Arc<Engine>` 的所有权传入。内部的 [`Arc::try_unwrap`] 会原子验证这一前置条件；
    /// 任一 worker、宿主或并发请求仍持有强引用时，本方法会在移动任何状态前 panic。
    /// 普通 red-green/session 引擎也会被拒绝，因其 memo 与 input 必须跨 generation 保留。
    ///
    /// 成功后先把 input 与各个任务分片移成独立批次，再由
    /// `executor` 并行 drop。方法会等待全部批次完成后返回，因此返回即代表瞬态状态已经
    /// 释放；消费掉 Engine 也使旧 [`Vc`] 无法再被误读。
    #[cfg(not(loom))]
    pub fn release_one_shot(self: Arc<Self>, executor: &Executor) -> OneShotReleaseStats {
        assert!(
            self.one_shot,
            "wake_dataflow_engine: release_one_shot 只能用于 one-shot 引擎"
        );
        let engine = match Arc::try_unwrap(self) {
            Ok(engine) => engine,
            Err(_) => panic!(
                "wake_dataflow_engine: release_one_shot 要求最后一个 Engine 强引用；必须先 join 所有 query"
            ),
        };

        let count = engine.inputs.cells.count();
        let mut stats = OneShotReleaseStats {
            input_cells: count,
            ..Default::default()
        };
        let mut inputs = engine.inputs.cells.into_iter();
        let mut batches = Vec::new();
        for partition in engine.tasks.0.into_vec() {
            let memos = partition.count();
            stats.memo_entries += memos;
            let cells: Vec<_> = inputs.by_ref().take(count.div_ceil(SHARD_COUNT)).collect();
            if memos != 0 || !cells.is_empty() {
                batches.push((partition, cells));
            }
        }
        debug_assert!(inputs.next().is_none());
        stats.drop_batches = batches.len();
        let jobs = batches
            .drain(..)
            .map(|batch| {
                move || std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| drop(batch)))
            })
            .collect::<Vec<_>>();
        let results = executor.parallel(jobs);
        if let Some(payload) = results.into_iter().find_map(Result::err) {
            // A cached user value may implement a panicking Drop. Keep that panic from escaping a
            // worker (which would otherwise lose the completion message and strand `parallel`),
            // but preserve normal Rust propagation after every independent batch has completed.
            std::panic::resume_unwind(payload);
        }
        stats
    }

    /// 「无增量纯并行」降级模式的引擎（DESIGN §6 降级预案）。等价 [`Engine::new`] 后
    /// 调 [`set_incremental(false)`](Engine::set_incremental)。
    pub fn new_pure_parallel() -> Engine {
        let engine = Engine::new();
        engine.set_incremental(false);
        engine
    }

    /// 运行时切换增量模式。`false` 进入「无增量纯并行」（引擎出问题时的降级开关）：
    /// 禁用跨 revision 复用与早期截断，每次变更全量重算，但仍保留 single-flight 去重 + 并行。
    pub fn set_incremental(&self, on: bool) {
        assert!(
            !self.one_shot,
            "wake_dataflow_engine: one-shot 引擎不能切换增量模式"
        );
        self.incremental.store(on, Ordering::Relaxed);
    }

    /// 当前是否处于增量模式。
    pub fn is_incremental(&self) -> bool {
        self.incremental.load(Ordering::Relaxed)
    }

    /// 任务体真正执行的累计次数。
    pub fn exec_count(&self) -> u64 {
        self.exec_count.load(Ordering::Relaxed)
    }

    /// 当前全局 revision。
    pub fn revision(&self) -> Revision {
        self.revision.load(Ordering::Acquire)
    }

    // —— 上下文 ——

    /// 绑定本引擎为当前线程上下文并执行 `f`。任务调用与 `read` 必须在其内进行。
    pub fn enter<R>(&self, f: impl FnOnce() -> R) -> R {
        crate::worker::context::assert_host();
        self.enter_ready(f)
    }

    /// Bind an independent query with all inputs available. Unlike a host
    /// request, a flow may never wait on an in-flight query (Signal enforces it).
    pub fn enter_ready<R>(&self, f: impl FnOnce() -> R) -> R {
        let prev = CURRENT.with(|c| c.replace(self as *const Engine));
        let _guard = ContextGuard(prev);
        f()
    }

    /// 顶层并行请求：每个闭包在一个 worker 线程内 `enter` 执行其子树，按序返回结果。
    /// 共享子任务由 single-flight 保证只执行一次。须以 `Arc<Engine>` 调用（供跨线程共享）。
    #[cfg(not(loom))]
    pub fn par_request<T, F>(self: &Arc<Self>, exec: &Executor, requests: Vec<F>) -> Vec<T>
    where
        T: Send + 'static,
        F: FnOnce() -> T + Send + 'static,
    {
        let jobs: Vec<_> = requests
            .into_iter()
            .map(|req| {
                let engine = Arc::clone(self);
                move || engine.enter(req)
            })
            .collect();
        exec.parallel(jobs)
    }

    // —— 输入 cell ——

    /// 新建一个输入 cell，返回其句柄。
    pub fn new_input<T: TaskOutput>(&self, value: T) -> Vc<T> {
        let fingerprint = if self.one_shot {
            0
        } else {
            value.fingerprint()
        };
        let now = self.revision.load(Ordering::Acquire);
        let cell = Published::new(InputCell {
            value: Arc::new(value),
            fingerprint,
            changed_at: now,
        });
        let idx = if self.one_shot {
            self.inputs.cells.push(cell)
        } else {
            self.inputs.retained.push(cell)
        };
        Vc::from_raw(RawVc::Input(idx.try_into().expect("input index overflow")))
    }

    /// 写入一个输入 cell。普通引擎仅在**指纹确实变化时**才 +1 revision 并记 `changed_at`
    /// （输入级早期截断）。One-shot 引擎允许在第一条派生 query 前组装输入，随后永久冻结。
    /// 并发模型下应在「无并行 query」阶段调用（一批变更后再统一重算）。
    pub fn set_input<T: TaskOutput>(&self, vc: Vc<T>, value: T) {
        self.write_input(vc, value, None);
    }

    /// Same publication and one-shot freeze rules as `set_input`.
    pub fn set_prepared_input<T: TaskOutput>(&self, vc: Vc<T>, input: PreparedInput<T>) {
        self.write_input(vc, input.value, Some(input.fingerprint));
    }

    /// Publish an independent group of prepared inputs under one revision.
    /// As with set_input, all writers must finish before queries resume.
    /// Concurrent groups must have disjoint input cells.
    pub fn publish_inputs<T: TaskOutput>(
        &self,
        inputs: impl IntoIterator<Item = (Vc<T>, PreparedInput<T>)>,
    ) {
        let mut revision = None;
        for (vc, input) in inputs {
            self.write_grouped(vc, input.value, Some(input.fingerprint), &mut revision);
        }
    }

    fn write_input<T: TaskOutput>(&self, vc: Vc<T>, value: T, fingerprint: Option<Hash64>) {
        self.write_grouped(vc, value, fingerprint, &mut None);
    }

    fn write_grouped<T: TaskOutput>(
        &self,
        vc: Vc<T>,
        value: T,
        fingerprint: Option<Hash64>,
        revision: &mut Option<Revision>,
    ) {
        let RawVc::Input(i) = vc.raw() else {
            panic!("wake_dataflow_engine: set_input 只能用于输入 cell");
        };
        let i = i as usize;
        if self.one_shot {
            return self.inputs.set_once(i, Arc::new(value));
        }
        let fingerprint = fingerprint.unwrap_or_else(|| value.fingerprint());
        let cell = self.inputs.retained.cell(i);
        if cell.with(|input| input.fingerprint) != fingerprint {
            let changed_at =
                *revision.get_or_insert_with(|| self.revision.fetch_add(1, Ordering::AcqRel) + 1);
            drop(cell.swap(InputCell {
                value: Arc::new(value),
                fingerprint,
                changed_at,
            }));
        }
    }

    // —— 查询体内使用的原语（会登记依赖）——

    fn read_vc<T: TaskOutput>(&self, vc: Vc<T>) -> Arc<T> {
        let raw = vc.raw();
        if self.one_shot {
            return self
                .value_of(raw)
                .downcast::<T>()
                .expect("wake_dataflow_engine: Vc 读取类型与存储值不匹配");
        }
        record_dependency(raw);
        let value = match raw {
            RawVc::Input(_) => self.value_of(raw),
            RawVc::Task(id) => self.verified(id, |memo| memo.value.clone().expect("verified task")),
        };
        value
            .downcast::<T>()
            .expect("wake_dataflow_engine: Vc 读取类型与存储值不匹配")
    }

    fn query_derived<T: TaskOutput>(
        &self,
        id: TaskId,
        compute: impl Fn() -> T + Send + Sync + 'static,
    ) -> (Vc<T>, bool) {
        let mut executed = false;
        if self.one_shot {
            self.inputs.freeze();
        } else {
            record_dependency(RawVc::Task(id));
        }
        let slot = self.tasks.slot(id);
        let now = self.revision();
        if !slot.current(now) && self.one_shot {
            Self::check_cycle(id);
            if let Some(claim) = slot.claim(now) {
                executed = true;
                ACTIVE.with(|a| a.borrow_mut().push(id));
                let _active = ActiveGuard;
                self.exec_count.fetch_add(1, Ordering::Relaxed);
                claim.commit(
                    now,
                    Some(Memo {
                        value: Some(Arc::new(compute())),
                        fingerprint: 0,
                        changed_at: now,
                        deps: DirectDeps::Empty,
                        recompute: None,
                    }),
                );
            }
        } else if !slot.current(now) {
            executed = self.verify(id, slot, now, || {
                Arc::new(move || {
                    let value = compute();
                    let hash = value.fingerprint();
                    (Arc::new(value) as AnyValue, hash)
                })
            });
        }
        (Vc::from_raw(RawVc::Task(id)), executed)
    }

    fn verified<R>(&self, id: TaskId, read: impl FnOnce(&Memo) -> R) -> R {
        let slot = self.tasks.slot(id);
        let now = self.revision();
        if !slot.current(now) {
            self.verify(id, slot, now, || panic!("missing task {id:?}"));
        }
        slot.memo
            .with(|memo| read(memo.as_deref().expect("published memo")))
    }

    fn check_cycle(id: TaskId) {
        if ACTIVE.with(|a| a.borrow().contains(&id)) {
            let path = ACTIVE.with(|a| a.borrow().clone());
            panic!(
                "wake_dataflow_engine: 检测到循环依赖——任务 {id:?} 在本线程处理链 {path:?} 中被再次请求"
            );
        }
    }
    fn verify(
        &self,
        id: TaskId,
        slot: &Slot,
        now: Revision,
        register: impl FnOnce() -> Recompute,
    ) -> bool {
        Self::check_cycle(id);
        let Some(claim) = slot.claim(now) else {
            return false;
        };
        ACTIVE.with(|a| a.borrow_mut().push(id));
        let _active = ActiveGuard;
        let snapshot = slot.memo.with(Clone::clone);
        if let Some(memo) = &snapshot
            && memo.value.is_some()
            && self.deep_verify(memo.deps.as_slice(), claim.previous())
        {
            claim.commit(now, None);
            return false;
        }
        let recompute = snapshot
            .as_ref()
            .and_then(|m| m.recompute.clone())
            .unwrap_or_else(register);
        let (value, fingerprint, deps) = self.execute(&recompute);
        let changed_at = snapshot
            .as_ref()
            .filter(|m| m.fingerprint == fingerprint)
            .map_or(now, |m| m.changed_at);
        claim.commit(
            now,
            Some(Memo {
                value: Some(value),
                fingerprint,
                changed_at,
                deps,
                recompute: Some(recompute),
            }),
        );
        true
    }

    /// 执行任务体，返回 `(擦除值, 指纹, 本次读到的直接依赖)`。
    fn execute(&self, recompute: &Recompute) -> (AnyValue, Hash64, DirectDeps) {
        self.exec_count.fetch_add(1, Ordering::Relaxed);
        struct Dependencies;
        impl Drop for Dependencies {
            fn drop(&mut self) {
                DEP_STACK.with(|s| {
                    s.borrow_mut().pop();
                });
            }
        }
        DEP_STACK.with(|s| s.borrow_mut().push(DirectDeps::Empty));
        let guard = Dependencies;
        let (value, fingerprint) = recompute();
        let deps = DEP_STACK.with(|s| std::mem::take(s.borrow_mut().last_mut().unwrap()));
        drop(guard);
        (value, fingerprint, deps)
    }

    /// 深校验：任一依赖自 `since` 起可能变化则返回 false（需重算）。
    /// 降级模式（`!incremental`）下恒返回 false——禁跨 revision 复用，强制全量重算。
    fn deep_verify(&self, deps: &[RawVc], since: Revision) -> bool {
        if !self.incremental.load(Ordering::Relaxed) {
            return false;
        }
        for &dep in deps {
            if self.maybe_changed_since(dep, since) {
                return false;
            }
        }
        true
    }

    /// `raw` 的值自 revision `since` 起是否可能变化。
    fn maybe_changed_since(&self, raw: RawVc, since: Revision) -> bool {
        match raw {
            RawVc::Input(i) => self
                .inputs
                .retained
                .cell(i as usize)
                .with(|input| input.changed_at > since),
            RawVc::Task(id) => self.verified(id, |memo| memo.changed_at) > since,
        }
    }

    fn value_of(&self, raw: RawVc) -> AnyValue {
        match raw {
            RawVc::Input(i) => {
                let cell = if self.one_shot {
                    &self.inputs.cells[i as usize]
                } else {
                    self.inputs.retained.cell(i as usize)
                };
                cell.with(|input| input.value.clone())
            }
            RawVc::Task(id) => self.verified(id, |m| m.value.clone().expect("verified task")),
        }
    }
}

impl Default for Engine {
    fn default() -> Engine {
        Engine::new()
    }
}

impl<T: TaskOutput> Vc<T> {
    /// 读取当前值（登记依赖 + 按需校验）。等价于自由函数 [`read`]，须在 [`Engine::enter`] 内。
    pub fn read(self) -> Arc<T> {
        read(self)
    }
}

#[test]
fn input_groups_only_advance_when_a_dependency_changes() {
    let engine = Engine::new();
    let a = engine.new_input(0u64);
    let b = engine.new_input(1u64);
    let original = engine.revision();
    for _ in 0..2 {
        engine.publish_inputs([(a, PreparedInput::new(10)), (b, PreparedInput::new(11))]);
        assert_eq!(engine.revision(), original + 1);
        engine.enter(|| assert_eq!((*a.read(), *b.read()), (10, 11)));
    }
}

#[cfg(all(test, not(loom)))]
mod retained_tests {
    use super::*;
    #[cfg(not(target_arch = "wasm32"))]
    use crate::worker::flow::Completions;

    #[test]
    fn explicit_retirement_never_registers_a_missing_query_or_retires_the_current_value() {
        let mut engine = Engine::new();
        let id = TaskId(1);
        assert!(!engine.retire_stale_task(id));
        let input = engine.new_input(4u64);
        let value = engine.enter(|| query(id, move || *input.read() + 1));
        assert!(!engine.retire_stale_task(id));
        let fork = engine.fork();
        engine.set_input(input, 7);
        assert!(engine.retire_stale_task(id));
        assert!(!engine.retire_stale_task(id));
        assert_eq!(engine.enter(|| *value.read()), 8);
        assert_eq!(fork.enter(|| *value.read()), 5);
        assert_eq!(fork.exec_count(), 0);
    }

    #[test]
    fn retired_values_rebuild_on_demand_and_do_not_invalidate_forks_and_readers() {
        let mut engine = Engine::new();
        let input = engine.new_input(7u64);
        let unrelated = engine.new_input(0u64);
        let (source, downstream, reader) = engine.enter(|| {
            let source = query(TaskId(1), move || *input.read() + 1);
            let downstream = query(TaskId(2), move || *source.read() + 1);
            (source, downstream, source.read())
        });
        assert!(!engine.retire_stale_value(input));
        assert!(!engine.retire_stale_value(source));
        let before = engine.fork();
        engine.set_input(unrelated, 1);
        assert!(engine.retire_stale_value(source));
        assert!(!engine.retire_stale_value(source));
        let after = engine.fork();
        let calls = engine.exec_count();
        engine.enter(|| assert_eq!(*downstream.read(), 9));
        // Same fingerprint. Only the retired source re-executed.
        assert_eq!(engine.exec_count(), calls + 1);
        after.set_input(input, 10);
        after.enter(|| assert_eq!(*downstream.read(), 12));
        before.enter(|| assert!(Arc::ptr_eq(&source.read(), &reader)));
        assert_eq!(*reader, 8);
        drop(before);
        assert_eq!(Arc::strong_count(&reader), 1);
    }

    #[test]
    fn a_partition_can_grow_past_its_bucket_count_and_fork() {
        let mut engine = Engine::new();
        let input = engine.new_input(7u64);
        // All ids select partition zero, including pairs that previously
        // differed in the highest partition bit. Cross multiple append
        // segments and force collisions in the two 256-bucket index pages.
        let count = if cfg!(miri) { 4 } else { 513 };
        let tasks = engine.enter(|| {
            (0..count)
                .map(|n| {
                    let id = TaskId((n * SHARD_COUNT as u64) << 32);
                    query(id, move || *input.read() + n)
                })
                .collect::<Vec<_>>()
        });
        assert_eq!(engine.tasks.0[0].count(), tasks.len());
        let fork = engine.fork();
        fork.set_input(input, 11);
        for (n, task) in tasks.into_iter().enumerate() {
            assert_eq!(engine.enter(|| *task.read()), 7 + n as u64);
            assert_eq!(fork.enter(|| *task.read()), 11 + n as u64);
        }
    }

    #[test]
    fn single_dependency_needs_no_edge_buffer_and_revalidation_can_change_arity() {
        let mut engine = Engine::new();
        let condition = engine.new_input(0u64);
        let other = engine.new_input(10u64);
        let id = TaskId(23);
        let derived = engine.enter(|| {
            query(id, move || {
                if *condition.read() == 0 {
                    *condition.read()
                } else {
                    *condition.read() + *other.read()
                }
            })
        });
        let check_single = |e: &Engine| {
            e.tasks.slot(id).memo.with(|memo| {
                let deps = &memo.as_ref().unwrap().deps;
                assert_eq!(deps.as_slice(), &[condition.raw()]);
                assert!(matches!(deps, DirectDeps::One(_)));
            });
        };
        check_single(&engine);
        let fork = engine.fork();
        engine.set_input(condition, 1);
        engine.enter(|| assert_eq!(*derived.read(), 11));
        engine.set_input(other, 12);
        engine.enter(|| assert_eq!(*derived.read(), 13));
        engine.set_input(condition, 0);
        engine.enter(|| assert_eq!(*derived.read(), 0));
        check_single(&engine);
        fork.enter(|| assert_eq!(*derived.read(), 0));
        check_single(&fork);
    }

    #[test]
    #[cfg(not(target_arch = "wasm32"))]
    fn retained_release_distributes_owned_tasks_but_preserves_shared_graphs() {
        let pool = Executor::new(3);
        let mut pending = Completions::new(4);
        let engine = Arc::new(Engine::new());
        let input = engine.new_input(10u64);
        let values: Vec<_> = engine.enter(|| {
            (0..SHARD_COUNT)
                .map(|i| {
                    let vc = query(TaskId((i as u64) << 32), move || *input.read() + i as u64);
                    (vc, Arc::downgrade(&vc.read()))
                })
                .collect()
        });
        let shared = engine.clone();
        shared.retire(&pool, &mut pending);
        assert_eq!(pending.available(), 3);
        assert_eq!(pending.next_finished(), Some(()));
        engine.enter(|| assert_eq!(*values[0].0.read(), 10));
        engine.retire(&pool, &mut pending);
        assert!(
            pending.available() < 3,
            "all partitions assigned to a single task"
        );
        drop(pending);
        assert!(values.iter().all(|(_, weak)| weak.upgrade().is_none()));
    }
}
