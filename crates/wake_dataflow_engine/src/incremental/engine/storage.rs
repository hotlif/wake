//! Append-only segmented storage. Task IDs are full keys, never bucket IDs.
//! Neither the index links nor an input handle is reused during a generation.
use super::*;
use crate::worker::Signal;
use arc_swap::ArcSwap;
use std::sync::atomic::{AtomicUsize, Ordering::*};
use std::sync::{Mutex, OnceLock};

// Most slots have one reader at a time. Keep their payload inline and
// avoid registering every such slot with the global ArcSwap reader list.
// The first contended read moves the payload to ArcSwap once, so popular
// keys do not serialize subsequent readers. Only the private metadata
// projections below run under the lock. Queries and user drops must not.
pub(super) struct Published<T> {
    local: Mutex<Option<T>>,
    shared: OnceLock<ArcSwap<T>>,
}

impl<T: Clone> Published<T> {
    pub(super) fn new(value: T) -> Self {
        Self {
            local: Mutex::new(Some(value)),
            shared: OnceLock::new(),
        }
    }

    pub(super) fn with<R>(&self, read: impl FnOnce(&T) -> R) -> R {
        if let Some(shared) = self.shared.get() {
            return read(&shared.load());
        }
        if let Ok(slot) = self.local.try_lock()
            && let Some(value) = slot.as_ref()
        {
            return read(value);
        }
        read(&self.promote().load())
    }

    // None means the move has started. A racing reader or writer must
    // release the local lock before waiting for OnceLock publication.
    #[cold]
    fn promote(&self) -> &ArcSwap<T> {
        self.shared.get_or_init(|| {
            let value = self.local.lock().unwrap().take().expect("single promotion");
            ArcSwap::from_pointee(value)
        })
    }

    pub(super) fn swap(&self, next: T) -> T {
        {
            let mut slot = self.local.lock().unwrap();
            if let Some(value) = slot.as_mut() {
                return std::mem::replace(value, next);
            }
        }
        Arc::unwrap_or_clone(self.promote().swap(Arc::new(next)))
    }
}

// At a quiescent fork both branches surrender their private page. The
// inherited page never escapes this type: all interior mutations (including
// promotion and task verification) go through local(). Unrelated pages can
// pass through arbitrarily many forks without copying a cell or building a
// chain of ancestors.
#[derive(Default)]
struct ForkPage<T> {
    local: OnceLock<T>,
    inherited: Mutex<Option<Arc<T>>>,
}

impl<T: Default + Clone> ForkPage<T> {
    fn fork(&mut self) -> Self {
        let inherited = self.inherited.get_mut().unwrap();
        if let Some(private) = self.local.take() {
            debug_assert!(inherited.is_none());
            *inherited = Some(Arc::new(private));
        }
        Self {
            local: OnceLock::new(),
            inherited: Mutex::new(inherited.clone()),
        }
    }

    fn local(&self) -> &T {
        self.local.get_or_init(|| {
            let page = self.inherited.lock().unwrap().take();
            page.map(Arc::unwrap_or_clone).unwrap_or_default()
        })
    }
}

const INPUT_WIDTH: usize = 128;
struct InputPage(Box<[OnceLock<Published<InputCell>>; INPUT_WIDTH]>);
impl Default for InputPage {
    fn default() -> Self {
        Self(Box::new([const { OnceLock::new() }; INPUT_WIDTH]))
    }
}
impl Clone for InputPage {
    fn clone(&self) -> Self {
        let next = Self::default();
        for (source, target) in self.0.iter().zip(next.0.iter()) {
            if let Some(input) = source.get() {
                target.get_or_init(|| Published::new(input.with(Clone::clone)));
            }
        }
        next
    }
}

#[derive(Default)]
pub(super) struct InputPages {
    pages: boxcar::Vec<ForkPage<InputPage>>,
    length: AtomicUsize,
    grow: Mutex<()>,
}

impl InputPages {
    pub fn fork_into(&mut self, next: &Self) {
        let len = *self.length.get_mut();
        next.length.store(len, Relaxed);
        for i in 0..len.div_ceil(INPUT_WIDTH) {
            next.pages.push(self.pages.get_mut(i).unwrap().fork());
        }
    }

    pub fn push(&self, value: Published<InputCell>) -> usize {
        // Reservation order need not be completion order. Only directory
        // growth needs serialization; slots are distinct and published once.
        let i = self.length.fetch_add(1, Relaxed);
        let p = i / INPUT_WIDTH;
        let page = self.pages.get(p).unwrap_or_else(|| {
            let _grow = self.grow.lock().unwrap();
            while self.pages.count() <= p {
                self.pages.push(ForkPage::default());
            }
            &self.pages[p]
        });
        assert!(page.local().0[i % INPUT_WIDTH].set(value).is_ok());
        i
    }

    pub fn cell(&self, i: usize) -> &Published<InputCell> {
        self.pages[i / INPUT_WIDTH].local().0[i % INPUT_WIDTH]
            .get()
            .expect("published input")
    }
}

const FROZEN: usize = 1 << (usize::BITS - 1);
#[derive(Default)]
pub(super) struct Inputs {
    // One-shot engines transfer the append buffer directly into release jobs.
    pub cells: boxcar::Vec<Published<InputCell>>,
    pub retained: InputPages,
    writers: AtomicUsize,
    changed: Signal,
}
impl Inputs {
    pub fn freeze(&self) {
        if self.writers.load(Acquire) == FROZEN {
            return;
        }
        self.writers.fetch_or(FROZEN, AcqRel);
        loop {
            let epoch = self.changed.observe();
            if self.writers.load(Acquire) == FROZEN {
                return;
            }
            self.changed.wait(epoch);
        }
    }

    pub fn set_once(&self, i: usize, value: AnyValue) {
        let cell = &self.cells[i];
        // Admit a writer only before freeze. Queries wait for admitted
        // publications. Drop the old user value after releasing our ticket.
        let next = InputCell {
            value,
            fingerprint: 0,
            changed_at: 1,
        };
        self.writers
            .try_update(AcqRel, Acquire, |s| (s < FROZEN - 1).then_some(s + 1))
            .unwrap_or_else(|_| {
                panic!("wake_dataflow_engine: one-shot 引擎在派生 query 开始后不可更新输入")
            });
        let old = cell.swap(next);
        if self.writers.fetch_sub(1, AcqRel) == FROZEN + 1 {
            self.changed.notify(true);
        }
        drop(old);
    }
}

const RUNNING: u64 = u64::MAX;
use wake_common::index::AppendIndex;
pub(super) struct Slot {
    verified: AtomicU64,
    ready: Signal,
    pub memo: Published<Option<Arc<Memo>>>,
}

impl Slot {
    fn new() -> Self {
        Self {
            verified: AtomicU64::new(0),
            ready: Signal::default(),
            memo: Published::new(None),
        }
    }

    pub fn current(&self, now: Revision) -> bool {
        self.verified.load(Acquire) == now
    }

    pub fn claim(&self, now: Revision) -> Option<Claim<'_>> {
        loop {
            let previous = self.verified.load(Acquire);
            if previous == now {
                return None;
            }
            if previous == RUNNING {
                let epoch = self.ready.observe();
                if self.verified.load(Acquire) == RUNNING {
                    self.ready.wait(epoch);
                }
                continue;
            }
            if self
                .verified
                .compare_exchange(previous, RUNNING, AcqRel, Acquire)
                .is_ok()
            {
                return Some(Claim {
                    slot: self,
                    publish: previous,
                });
            }
        }
    }
}

/// On unwind reset the previous generation and wake all dependents.
/// A successful publisher stores the immutable result before the revision.
pub(super) struct Claim<'a> {
    slot: &'a Slot,
    publish: Revision,
}
impl Claim<'_> {
    pub fn previous(&self) -> Revision {
        self.publish
    }
    pub fn commit(mut self, now: Revision, memo: Option<Memo>) {
        let old = memo.and_then(|m| self.slot.memo.swap(Some(Arc::new(m))));
        self.publish = now;
        drop(self);
        drop(old);
    }
}
impl Drop for Claim<'_> {
    fn drop(&mut self) {
        self.slot.verified.store(self.publish, Release);
        self.slot.ready.notify(true);
    }
}

#[derive(Default)]
struct TaskIndex(AppendIndex<TaskId, Slot, 2>);

impl Clone for TaskIndex {
    fn clone(&self) -> Self {
        let next = Self::default();
        for (&id, source) in self.0.iter() {
            if let Some(memo) = source.memo.with(Clone::clone) {
                let slot = Slot {
                    verified: AtomicU64::new(source.verified.load(Relaxed)),
                    ready: Signal::default(),
                    memo: Published::new(Some(memo)),
                };
                next.0.insert(id, slot);
            }
        }
        next
    }
}

#[derive(Default)]
pub(super) struct Partition(ForkPage<TaskIndex>);

impl Partition {
    fn slot(&self, id: TaskId) -> &Slot {
        let index = &self.0.local().0;
        index
            .get(&id)
            .unwrap_or_else(|| index.insert(id, Slot::new()).0)
    }
    #[cfg(not(loom))]
    pub fn count(&self) -> usize {
        let Some(TaskIndex(index)) = self.0.local.get() else {
            return 0;
        };
        index
            .iter()
            .filter(|(_, s)| s.verified.load(Relaxed) != 0)
            .count()
    }
}

pub(super) struct Tasks(pub Box<[CachePadded<Partition>]>);
impl Tasks {
    pub fn new() -> Self {
        Self(
            (0..SHARD_COUNT)
                .map(|_| CachePadded::new(Partition::default()))
                .collect(),
        )
    }
    pub fn slot(&self, id: TaskId) -> &Slot {
        self.0[(id.0 >> 32) as usize & (SHARD_COUNT - 1)].slot(id)
    }
    // Routine retirement skips shared pages. Explicit eviction can detach
    // them but must never create a new task for an absent query.
    pub fn retirement_slot(&mut self, id: TaskId, local_only: bool) -> Option<&Slot> {
        let page = &mut self.0[(id.0 >> 32) as usize & (SHARD_COUNT - 1)].0;
        if page.local.get().is_none() {
            let shared = page.inherited.get_mut().unwrap().as_ref()?;
            if Arc::strong_count(shared) > 1 && (local_only || shared.0.get(&id).is_none()) {
                return None;
            }
        }
        page.local().0.get(&id)
    }
    pub fn fork_into(&mut self, next: &mut Self) {
        for (source, target) in self.0.iter_mut().zip(next.0.iter_mut()) {
            target.0 = source.0.fork();
        }
    }
}

#[cfg(all(test, not(loom), not(target_arch = "wasm32")))]
mod tests {
    use super::*;
    use std::sync::Barrier;
    #[test]
    fn empty_and_unverified_shards_do_not_populate_private_indexes_in_a_fork() {
        let mut tasks = Tasks::new();
        let mut fork = Tasks::new();
        tasks.slot(TaskId(1));
        assert_eq!(
            tasks.0.iter().filter(|p| p.0.local.get().is_some()).count(),
            1
        );
        tasks.fork_into(&mut fork);
        assert!(fork.0.iter().all(|p| p.0.local.get().is_none()));
    }

    #[test]
    fn a_fork_detaches_only_the_shard_it_verifies() {
        let mut accepted = Engine::new();
        let input = accepted.new_input(1u64);
        let (first, second) = accepted.enter(|| {
            (
                query(TaskId(1), move || *input.read()),
                query(TaskId(1 << 32), move || *input.read() + 1),
            )
        });
        let mut child = accepted.fork();
        let local_count = |e: &Engine| {
            e.tasks
                .0
                .iter()
                .filter(|p| p.0.local.get().is_some())
                .count()
        };
        assert_eq!(local_count(&child), 0);
        assert_eq!(local_count(&accepted), 0);
        assert!(!child.retire_stale_task(TaskId(2)));
        assert_eq!(local_count(&child), 0);
        child.set_input(input, 9);
        assert!(!child.retire_local_stale_value(second));
        assert_eq!(local_count(&child), 0);
        std::thread::scope(|scope| {
            for _ in 0..4 {
                scope.spawn(|| child.enter(|| assert_eq!(*first.read(), 9)));
            }
        });
        assert_eq!(local_count(&child), 1);
        assert_eq!(local_count(&accepted), 0);
        assert_eq!(child.exec_count(), 1);
        assert_eq!(accepted.enter(|| (*first.read(), *second.read())), (1, 2));
        assert_eq!(child.enter(|| *second.read()), 10);
    }

    #[test]
    fn uncontended_snapshots_stay_local_and_retire_outside_the_lock() {
        let initial = Arc::new(7);
        let weak = Arc::downgrade(&initial);
        let slot = Published::new(initial);
        let snapshot = slot.with(Clone::clone);
        let retired = slot.swap(Arc::new(42));
        assert!(slot.shared.get().is_none());
        assert!(slot.local.try_lock().is_ok());
        assert!(Arc::ptr_eq(&snapshot, &retired));
        drop(retired);
        assert_eq!(*snapshot, 7);
        drop(snapshot);
        assert!(weak.upgrade().is_none());
    }

    #[test]
    fn racing_promotion_and_publication_keep_a_single_current_value() {
        let slot = Published::new((0usize, !0usize));
        let start = Barrier::new(5);
        let iterations = if cfg!(miri) { 5 } else { 2_048 };
        std::thread::scope(|scope| {
            let start = &start;
            let slot = &slot;
            for reader in 0..4 {
                scope.spawn(move || {
                    start.wait();
                    // Race the normal lookup path against an explicit
                    // promotion, even when the scheduler runs us serially.
                    if reader == 0 {
                        slot.promote();
                    }
                    let mut previous = 0;
                    for _ in 0..iterations {
                        let (value, check) = slot.with(|pair| *pair);
                        assert_eq!(value, !check);
                        assert!(value >= previous);
                        previous = value;
                    }
                });
            }
            start.wait();
            for value in 1..=iterations {
                assert_eq!(slot.swap((value, !value)), (value - 1, !(value - 1)));
            }
        });
        assert!(slot.local.lock().unwrap().is_none());
        assert_eq!(slot.with(|pair| pair.0), iterations);
    }
}
