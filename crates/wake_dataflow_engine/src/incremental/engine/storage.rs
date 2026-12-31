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

const FROZEN: usize = 1 << (usize::BITS - 1);
#[derive(Default)]
pub(super) struct Inputs {
    pub cells: boxcar::Vec<Published<InputCell>>,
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
pub(super) struct Partition(OnceLock<AppendIndex<TaskId, Slot, 2>>);

impl Partition {
    fn slot(&self, id: TaskId) -> &Slot {
        let index = self.0.get_or_init(Default::default);
        index
            .get(&id)
            .unwrap_or_else(|| index.insert(id, Slot::new()).0)
    }
    #[cfg(not(loom))]
    pub fn count(&self) -> usize {
        let Some(index) = self.0.get() else {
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
    pub fn copy_into(&self, next: &Self) {
        for partition in &self.0 {
            let Some(index) = partition.0.get() else {
                continue;
            };
            for (&id, source) in index.iter() {
                if let Some(memo) = source.memo.with(Clone::clone) {
                    let target = next.slot(id);
                    drop(target.memo.swap(Some(memo)));
                    target
                        .verified
                        .store(source.verified.load(Relaxed), Release);
                }
            }
        }
    }
}

#[cfg(all(test, not(loom), not(target_arch = "wasm32")))]
mod tests {
    use super::*;
    use std::sync::Barrier;
    #[test]
    fn empty_and_unverified_shards_do_not_allocate_in_a_fork() {
        let tasks = Tasks::new();
        let fork = Tasks::new();
        tasks.slot(TaskId(1));
        assert_eq!(tasks.0.iter().filter(|p| p.0.get().is_some()).count(), 1);
        tasks.copy_into(&fork);
        assert!(fork.0.iter().all(|p| p.0.get().is_none()));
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
