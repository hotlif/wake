#![cfg(all(feature = "parallel", not(target_arch = "wasm32")))]
use std::sync::Arc;
use wake_dataflow_engine::{
    Executor,
    worker::flow::{Completions, readers, writers},
};

#[test]
fn one_worker_can_continue_and_recover_after_failure() {
    let cpu = Arc::new(Executor::new(1));
    let mut results = Completions::new(2);
    for n in 0..2 {
        results.push(
            readers()
                .start(move || {
                    assert!(
                        std::thread::current()
                            .name()
                            .unwrap()
                            .starts_with("wake-read")
                    );
                    n
                })
                .then(cpu.clone(), |n| n * 2)
                .then(writers(), |x| {
                    assert!(
                        std::thread::current()
                            .name()
                            .unwrap()
                            .starts_with("wake-write")
                    );
                    x + 1
                }),
        );
    }
    assert_eq!(results.available(), 0);
    let mut values = std::iter::from_fn(|| results.next_finished()).collect::<Vec<_>>();
    values.sort();
    assert_eq!(values, [1, 3]);
    let failed = cpu
        .start(|| panic!("failed"))
        .then(cpu.clone(), |_: ()| unreachable!());
    assert!(std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| failed.finish())).is_err());
    assert_eq!(cpu.start(|| 42).finish(), 42);
}

#[test]
fn nested_collection_is_rejected_even_on_one_worker() {
    let cpu = Arc::new(Executor::new(1));
    let worker = cpu.clone();
    let failed = cpu.start(move || worker.start(|| 1).finish());
    assert!(std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| failed.finish())).is_err());
    assert_eq!(cpu.start(|| 3).finish(), 3);
}

#[test]
fn dynamic_and_ordered_jobs_cannot_collect_other_work() {
    for workers in [1, 2] {
        let pool = Executor::new(workers);
        let independent = Arc::new(Executor::new(1));
        let probe = || {
            let other = independent.clone();
            move || {
                std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    other.start(|| 1).finish()
                }))
                .is_err()
            }
        };
        let mut jobs = Some(probe());
        pool.drive_ready(&mut jobs, Option::take, |_, rejected| assert!(rejected));
        pool.ordered_window(
            0..1,
            1,
            &mut (),
            |_, _| probe(),
            |_, _, rejected| assert!(rejected),
        );
    }
}

#[test]
fn ordered_publication_drains_uncommitted_effects_on_failure() {
    use std::sync::atomic::{AtomicUsize, Ordering};
    let pool = Executor::new(2);
    let completed = Arc::new(AtomicUsize::new(0));
    let jobs = (0..32)
        .map(|i| {
            let completed = completed.clone();
            pool.start(move || {
                completed.fetch_add(1, Ordering::SeqCst);
                i
            })
        })
        .collect();
    let mut committed = Vec::new();
    let failure = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        wake_dataflow_engine::worker::flow::ordered(jobs, |i| {
            if i == 3 {
                panic!("commit failed");
            }
            committed.push(i);
        });
    }));
    assert!(failure.is_err());
    assert_eq!(committed, [0, 1, 2]);
    assert_eq!(completed.load(Ordering::SeqCst), 32);
}

#[test]
fn page_refills_return_every_credit_and_preserve_exactly_once_delivery() {
    let pool = Arc::new(Executor::new(3));
    let mut events = Completions::new(7);
    let mut seen = Vec::new();
    for i in 0..1024 {
        if events.available() == 0 {
            seen.push(events.next_finished().unwrap());
            seen.extend(events.ready());
        }
        events.push(pool.start(move || i).then(pool.clone(), |v| v + 1));
    }
    while let Some(value) = events.next_finished() {
        seen.push(value);
    }
    assert_eq!(events.available(), 7);
    seen.sort_unstable();
    assert!(seen.into_iter().eq(1..=1024));
}
