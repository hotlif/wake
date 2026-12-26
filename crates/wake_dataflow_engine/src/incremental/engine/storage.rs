//! Append-only segmented storage. Task IDs are full keys, never bucket IDs.
//! Neither the index links nor an input handle is reused during a generation.
use super::*;
use crate::worker::Signal;
use arc_swap::{ArcSwap, ArcSwapOption};
use std::sync::atomic::{AtomicUsize, Ordering::*};

const FROZEN: usize = 1 << (usize::BITS - 1);
#[derive(Default)]
pub(super) struct Inputs {
    pub cells: boxcar::Vec<ArcSwap<InputCell>>,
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
        let next = Arc::new(InputCell {
            value,
            fingerprint: 0,
            changed_at: 1,
        });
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
    pub memo: ArcSwapOption<Memo>,
}

impl Slot {
    fn new() -> Self {
        Self {
            verified: AtomicU64::new(0),
            ready: Signal::default(),
            memo: ArcSwapOption::empty(),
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
pub(super) struct Partition(AppendIndex<TaskId, Slot, 2>);

impl Partition {
    fn slot(&self, id: TaskId) -> &Slot {
        self.0
            .get(&id)
            .unwrap_or_else(|| self.0.insert(id, Slot::new()).0)
    }
    #[cfg(not(loom))]
    pub fn count(&self) -> usize {
        self.0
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
            for (&id, source) in partition.0.iter() {
                if let Some(memo) = source.memo.load_full() {
                    let target = next.slot(id);
                    target.memo.store(Some(memo));
                    target
                        .verified
                        .store(source.verified.load(Relaxed), Release);
                }
            }
        }
    }
}
