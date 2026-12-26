#![cfg(feature = "incremental")]
//! Model one revision of a task. The output is intentionally relaxed to
//! exercise the publication edge independently of the memo container.
#![cfg(loom)]

use loom::sync::Arc;
use loom::sync::atomic::{AtomicUsize, Ordering::*};

#[derive(Default)]
struct Task {
    revision: AtomicUsize,
    output: AtomicUsize,
    runs: AtomicUsize,
}

impl Task {
    fn query(&self) {
        if self
            .revision
            .compare_exchange(0, usize::MAX, AcqRel, Acquire)
            .is_ok()
        {
            self.runs.fetch_add(1, Relaxed);
            self.output.store(42, Relaxed);
            self.revision.store(1, Release);
        } else {
            while self.revision.load(Acquire) != 1 {
                loom::thread::yield_now();
            }
        }
        assert_eq!(self.output.load(Relaxed), 42);
    }
}

#[test]
fn publish_once_per_revision() {
    loom::model(|| {
        let task = Arc::new(Task::default());
        let other = task.clone();
        let worker = loom::thread::spawn(move || other.query());
        task.query();
        worker.join().unwrap();
        assert_eq!(task.runs.load(Relaxed), 1);
    });
}

#[test]
fn freeze_observes_every_admitted_publication() {
    const FROZEN: usize = 1 << (usize::BITS - 1);
    loom::model(|| {
        let cells = Arc::new((AtomicUsize::new(0), AtomicUsize::new(0)));
        let other = cells.clone();
        let writer = loom::thread::spawn(move || {
            if other.0.compare_exchange(0, 1, AcqRel, Acquire).is_err() {
                return false;
            }
            other.1.store(42, Relaxed);
            other.0.fetch_sub(1, AcqRel);
            true
        });
        cells.0.fetch_or(FROZEN, AcqRel);
        while cells.0.load(Acquire) != FROZEN {
            loom::thread::yield_now();
        }
        let observed = cells.1.load(Relaxed);
        assert_eq!(observed, if writer.join().unwrap() { 42 } else { 0 });
    });
}
