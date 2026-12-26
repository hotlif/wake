#![cfg(feature = "incremental")]
use std::sync::{Arc, Barrier};
use wake_dataflow_engine::incremental::{Engine, TaskId, query};

#[test]
fn failed_owner_wakes_waiter_and_allows_retry() {
    let engine = Engine::new();
    let id = TaskId(7);
    let gate = Arc::new(Barrier::new(2));
    let other = gate.clone();
    std::thread::scope(|s| {
        let failed = s.spawn(|| {
            engine.enter(|| {
                query(id, move || -> u32 {
                    other.wait();
                    panic!("producer failed")
                })
            })
        });
        gate.wait();
        let result = engine.enter(|| query(id, || 42u32).read());
        assert_eq!(*result, 42);
        assert!(failed.join().is_err());
    });
    assert_eq!(engine.exec_count(), 2);
}

#[test]
fn concurrent_append_and_colliding_tasks_survive_fork() {
    let mut engine = Engine::new();
    let start = Arc::new(Barrier::new(8));
    let per_worker = if cfg!(miri) { 4 } else { 128u64 };
    let handles = std::thread::scope(|s| {
        let engine = &engine;
        let jobs = (0..8u64)
            .map(|worker| {
                let start = start.clone();
                s.spawn(move || {
                    engine.enter(|| {
                        start.wait();
                        (0..per_worker)
                            .map(|i| {
                                let n = per_worker * worker + i;
                                let input = engine.new_input(n);
                                let id = TaskId(n << 20);
                                let out = query(id, move || *input.read() + 1);
                                assert_eq!(*out.read(), n + 1);
                                (input, out, n)
                            })
                            .collect::<Vec<_>>()
                    })
                })
            })
            .collect::<Vec<_>>();
        jobs.into_iter()
            .flat_map(|j| j.join().unwrap())
            .collect::<Vec<_>>()
    });
    let fork = engine.fork();
    for (input, out, n) in handles {
        fork.set_input(input, n + 1);
        assert_eq!(*fork.enter(|| out.read()), n + 2);
        assert_eq!(*engine.enter(|| out.read()), n + 1);
    }
}
