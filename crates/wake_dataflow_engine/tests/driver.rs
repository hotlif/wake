#![cfg(feature = "parallel")]
use std::cell::Cell;
use std::rc::Rc;
use wake_dataflow_engine::{Actor, Executor};

// The owner may hold thread-local state. Only messages and jobs cross threads.
struct Tree {
    count: Rc<Cell<usize>>,
    ready: Vec<u32>,
}

impl Actor for Tree {
    type Job = Box<dyn FnOnce() -> u32 + Send>;
    type Message = u32;

    fn next_job(&mut self) -> Option<Self::Job> {
        let depth = self.ready.pop()?;
        Some(Box::new(move || depth))
    }

    fn receive(&mut self, depth: u32) {
        self.count.set(self.count.get() + 1);
        if depth > 0 {
            self.ready.extend([depth - 1; 2]);
        }
    }
}

#[test]
fn only_the_owner_needs_access_to_the_growing_tree() {
    for threads in [1, 4] {
        let executor = Executor::new(threads);
        let mut tree = Tree {
            count: Rc::default(),
            ready: vec![9],
        };
        executor.drive_actor(&mut tree);
        assert_eq!(tree.count.get(), 1023);
        assert!(tree.ready.is_empty());
    }
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn owner_panic_drains_submitted_jobs_before_returning() {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};
    let executor = Executor::new(4);
    let finished = Arc::new(AtomicUsize::new(0));
    let mut submitted = 0;
    let error = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        executor.drive_ready(
            &mut submitted,
            |n| {
                if *n == 8 {
                    return None;
                }
                *n += 1;
                let finished = finished.clone();
                Some(move || finished.fetch_add(1, Relaxed))
            },
            |_, _| panic!("owner failed"),
        );
    }));
    assert!(error.is_err());
    assert_eq!(submitted, 8);
    assert_eq!(finished.load(Relaxed), submitted);
    assert_eq!(executor.parallel(vec![|| 42]), [42]);
}
