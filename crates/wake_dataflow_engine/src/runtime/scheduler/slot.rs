//! Two single-writer ports, one continuation. A producer never waits for
//! the other port, even when it has been claimed but not yet published.
use crate::plan::Value;
#[cfg(all(test, loom))]
use loom::{
    cell::UnsafeCell,
    sync::atomic::{AtomicPtr, AtomicUsize, Ordering},
};
#[cfg(not(all(test, loom)))]
use std::{
    cell::UnsafeCell,
    sync::atomic::{AtomicPtr, AtomicUsize, Ordering},
};

const WIDTH: usize = usize::BITS as usize / 2;
type Inputs = [UnsafeCell<Option<Value>>; WIDTH];

// The first claimant owns the primary cell. A concurrent second claimant
// needs distinct storage only while that first writer is still publishing.
struct Page {
    inputs: Inputs,
    overlap: AtomicPtr<Inputs>,
}

fn empty_inputs() -> Inputs {
    std::array::from_fn(|_| UnsafeCell::new(None))
}

impl Page {
    #[cold]
    fn concurrent_inputs(&self) -> &Inputs {
        let mut ptr = self.overlap.load(Ordering::Acquire);
        if ptr.is_null() {
            let candidate = Box::into_raw(Box::new(empty_inputs()));
            ptr = self
                .overlap
                .compare_exchange(ptr, candidate, Ordering::AcqRel, Ordering::Acquire)
                .map(|_| candidate)
                .unwrap_or_else(|current| {
                    // SAFETY: this candidate never escaped.
                    drop(unsafe { Box::from_raw(candidate) });
                    current
                });
        }
        // SAFETY: overlap storage remains installed until exclusive retirement.
        unsafe { &*ptr }
    }

    fn release_overlap(&mut self) {
        let ptr = self.overlap.load(Ordering::Relaxed);
        if !ptr.is_null() {
            self.overlap.store(std::ptr::null_mut(), Ordering::Relaxed);
            // SAFETY: the owner is exclusive and detached the only pointer.
            drop(unsafe { Box::from_raw(ptr) });
        }
    }
}

impl Drop for Page {
    fn drop(&mut self) {
        self.release_overlap();
    }
}

#[derive(Default)]
pub(super) struct Recycle {
    spare: [Option<Box<Page>>; 4],
    #[cfg(test)]
    allocations: usize,
}

impl Recycle {
    fn put(&mut self, mut page: Box<Page>) {
        page.release_overlap();
        if let Some(slot) = self.spare.iter_mut().find(|slot| slot.is_none()) {
            *slot = Some(page);
        }
    }

    fn take(&mut self) -> Box<Page> {
        self.spare
            .iter_mut()
            .find_map(Option::take)
            .unwrap_or_else(|| {
                #[cfg(test)]
                {
                    self.allocations += 1;
                }
                Box::new(Page {
                    inputs: empty_inputs(),
                    overlap: AtomicPtr::new(std::ptr::null_mut()),
                })
            })
    }
}

struct Entry {
    claimed: AtomicUsize,
    ready: AtomicUsize,
    completed: AtomicUsize,
    ptr: AtomicPtr<Page>,
}

impl Drop for Entry {
    fn drop(&mut self) {
        let ptr = self.ptr.load(Ordering::Relaxed);
        if !ptr.is_null() {
            // SAFETY: batch teardown is exclusive. Only incomplete pages
            // remain attached, including any unpaired values on cancellation.
            drop(unsafe { Box::from_raw(ptr) });
        }
    }
}

pub(super) struct Slots {
    pages: Vec<Entry>,
    len: usize,
}

impl Slots {
    pub(super) fn new(len: usize) -> Self {
        Self {
            len,
            pages: (0..len.div_ceil(WIDTH))
                .map(|_| Entry {
                    claimed: AtomicUsize::new(0),
                    ready: AtomicUsize::new(0),
                    completed: AtomicUsize::new(0),
                    ptr: AtomicPtr::new(std::ptr::null_mut()),
                })
                .collect(),
        }
    }

    pub(super) fn publish(
        &self,
        index: usize,
        right: bool,
        value: Value,
        cache: &mut Recycle,
    ) -> Option<[Value; 2]> {
        assert!(index < self.len);
        let entry = &self.pages[index / WIDTH];
        let offset = index % WIDTH * 2 + usize::from(right);
        let bit = 1usize << offset;
        // Claims stay in the directory even after retirement. A late duplicate
        // must fail before it can see a page that has changed owners.
        let old = entry.claimed.fetch_or(bit, Ordering::Relaxed);
        assert_eq!(old & bit, 0, "duplicate input port");
        let mut ptr = entry.ptr.load(Ordering::Acquire);
        if ptr.is_null() {
            let fresh = Box::into_raw(cache.take());
            ptr = match entry
                .ptr
                .compare_exchange(ptr, fresh, Ordering::AcqRel, Ordering::Acquire)
            {
                Ok(_) => fresh,
                Err(actual) => {
                    // SAFETY: the losing candidate was never published.
                    cache.put(unsafe { Box::from_raw(fresh) });
                    actual
                }
            };
        }
        let peer = 1usize << (offset ^ 1);
        let second = old & peer != 0;
        let pos = index % WIDTH;
        // SAFETY: this pair cannot be retired until both values are taken.
        // Never borrow the page beyond a publication that can return None.
        let page = unsafe { &*ptr };
        let take = |inputs: &Inputs| {
            // SAFETY: called only by the unique consumer after acquiring
            // the corresponding ready bit. Neither writer touches it again.
            #[cfg(all(test, loom))]
            {
                inputs[pos].with_mut(|p| unsafe { (*p).take().unwrap() })
            }
            #[cfg(not(all(test, loom)))]
            unsafe {
                (*inputs[pos].get()).take().unwrap()
            }
        };
        let (first, last) = if second && entry.ready.load(Ordering::Acquire) & peer != 0 {
            // The other value is already visible. Keep our value on the stack.
            (take(&page.inputs), value)
        } else {
            let inputs = if second {
                page.concurrent_inputs()
            } else {
                &page.inputs
            };
            // SAFETY: claim order gives each writer a distinct cell.
            #[cfg(all(test, loom))]
            inputs[pos].with_mut(|p| unsafe { *p = Some(value) });
            #[cfg(not(all(test, loom)))]
            unsafe {
                *inputs[pos].get() = Some(value)
            };
            if entry.ready.fetch_or(bit, Ordering::AcqRel) & peer == 0 {
                return None;
            }
            (take(&page.inputs), take(page.concurrent_inputs()))
        };
        let pair = if right == second {
            [first, last]
        } else {
            [last, first]
        };
        let width = (self.len - index / WIDTH * WIDTH).min(WIDTH);
        if entry.completed.fetch_add(1, Ordering::AcqRel) + 1 == width {
            entry.ptr.store(std::ptr::null_mut(), Ordering::Relaxed);
            // SAFETY: every pair finished taking both inputs before its
            // release. The last acquire owns the now-empty page exclusively.
            cache.put(unsafe { Box::from_raw(ptr) });
        }
        Some(pair)
    }
}

#[cfg(all(test, loom))]
#[test]
fn both_publication_orders_have_one_continuation() {
    loom::model(|| {
        let slot = loom::sync::Arc::new(Slots::new(1));
        let peer = slot.clone();
        let a = loom::thread::spawn(move || {
            peer.publish(0, false, Value::new(7u64), &mut Recycle::default())
        });
        let b = slot.publish(
            0,
            true,
            Value::new(String::from("right")),
            &mut Recycle::default(),
        );
        let left = a.join().unwrap();
        assert_ne!(left.is_some(), b.is_some());
        let [x, y] = left.or(b).unwrap();
        assert_eq!(x.into_inner::<u64>(), 7);
        assert_eq!(y.into_inner::<String>(), "right");
    });
}

#[cfg(all(test, not(loom)))]
#[test]
fn publication_moves_heap_owners_and_teardown_drops_unmatched_inputs() {
    use std::sync::Arc;
    let slot = Slots::new(1);
    let right = std::thread::scope(|scope| {
        let left = scope.spawn(|| {
            slot.publish(
                0,
                false,
                Value::new(vec![5u32, 6, 7]),
                &mut Recycle::default(),
            )
        });
        let b = slot.publish(
            0,
            true,
            Value::new(String::from("b")),
            &mut Recycle::default(),
        );
        let a = left.join().unwrap();
        assert_ne!(a.is_some(), b.is_some());
        a.or(b).unwrap()
    });
    let [a, b] = right;
    assert_eq!(a.into_inner::<Vec<u32>>(), [5, 6, 7]);
    assert_eq!(b.into_inner::<String>(), "b");
    let partial = Slots::new(1);
    let payload: Arc<[u8]> = vec![0; 1024].into();
    let weak = Arc::downgrade(&payload);
    assert!(
        partial
            .publish(0, true, Value::new(payload), &mut Recycle::default())
            .is_none()
    );
    assert!(weak.upgrade().is_some());
    drop(partial);
    assert!(weak.upgrade().is_none());
}

#[cfg(all(test, not(loom)))]
#[test]
fn pages_follow_live_blocks() {
    let slots = Slots::new(WIDTH * 1000 + 1);
    let mut cache = Recycle::default();
    assert_eq!(cache.allocations, 0);
    for i in 0..=WIDTH {
        assert!(slots.publish(i, false, Value::new(i), &mut cache).is_none());
        let [a, b] = slots
            .publish(i, true, Value::new(i + 1), &mut cache)
            .unwrap();
        assert_eq!(
            (a.into_inner::<usize>(), b.into_inner::<usize>()),
            (i, i + 1)
        );
    }
    assert_eq!(cache.allocations, 1);
    assert!(slots.pages[0].ptr.load(Ordering::Relaxed).is_null());
    assert!(
        slots.pages[2..]
            .iter()
            .all(|e| e.ptr.load(Ordering::Relaxed).is_null())
    );
}

#[cfg(all(test, not(loom)))]
#[test]
fn duplicate_cannot_reopen_retired_page() {
    let slots = Slots::new(1);
    let mut cache = Recycle::default();
    slots.publish(0, true, Value::new(1usize), &mut cache);
    let pair = slots
        .publish(0, false, Value::new(2usize), &mut cache)
        .unwrap();
    drop(pair);
    assert!(cache.spare.iter().any(Option::is_some));
    assert!(
        std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            slots.publish(0, true, Value::new(3usize), &mut cache);
        }))
        .is_err()
    );
    assert_eq!(cache.allocations, 1);
    assert!(slots.pages[0].ptr.load(Ordering::Relaxed).is_null());
}

#[cfg(all(test, not(loom)))]
#[test]
fn partial_last_page_retired_by_one_of_two_concurrent_pairs() {
    let slots = Slots::new(WIDTH + 2);
    std::thread::scope(|scope| {
        let workers = [0, 1].map(|i| {
            scope.spawn({
                let slots = &slots;
                move || {
                    let mut cache = Recycle::default();
                    slots.publish(WIDTH + i, true, Value::new(i), &mut cache);
                    let [left, right] = slots
                        .publish(WIDTH + i, false, Value::new(i + 2), &mut cache)
                        .unwrap();
                    assert_eq!(left.into_inner::<usize>(), i + 2);
                    assert_eq!(right.into_inner::<usize>(), i);
                    cache
                }
            })
        });
        let caches = workers.map(|w| w.join().unwrap());
        assert!(caches.iter().any(|c| c.spare.iter().any(Option::is_some)));
    });
    assert!(slots.pages[1].ptr.load(Ordering::Relaxed).is_null());
}

#[cfg(all(test, not(loom)))]
#[test]
fn sequential_arrivals_use_one_value_per_join() {
    assert!(size_of::<Page>() <= WIDTH * size_of::<Value>() + size_of::<usize>());
    let slots = Slots::new(WIDTH);
    let mut cache = Recycle::default();
    for i in 0..WIDTH {
        assert!(
            slots
                .publish(i, i % 2 == 0, Value::new(i), &mut cache)
                .is_none()
        );
    }
    for i in (0..WIDTH).rev() {
        let [a, b] = slots
            .publish(i, i % 2 != 0, Value::new(i + 1), &mut cache)
            .unwrap();
        assert_eq!(a.into_inner::<usize>(), i + usize::from(i % 2 == 0));
        assert_eq!(b.into_inner::<usize>(), i + usize::from(i % 2 != 0));
    }
    assert_eq!(cache.allocations, 1);
}
