//! End-to-end exercise of the public recursive stream, including bounded
//! publication when the consumer deliberately does not poll.
#![cfg(all(feature = "parallel", not(target_arch = "wasm32"), not(loom)))]
use std::sync::{
    Arc,
    atomic::{AtomicUsize, Ordering},
};
use wake_dataflow_engine::{
    Executor,
    worker::frontier::{Frontier, Policy},
};

#[test]
fn multi_owner_expansion_deduplicates_shared_cyclic_keys_under_pressure() {
    const N: usize = 8192;
    let pool = Arc::new(Executor::new(4));
    for shards in [1, 2, 4, 7] {
        let worker = pool.clone();
        let mut policy = Policy::new(4);
        policy.shards = shards;
        policy.per_shard = 3;
        policy.buffer_bytes = 64 * 1024;
        policy.trace = true;
        let mut stream = Frontier::start(
            policy,
            [0usize, 0, 1, 1],
            [N],
            move |keys| worker.start(move || keys),
            |keys, visit| {
                for &i in keys {
                    for child in [
                        (i * 2 + 1) % N,
                        (i * 2 + 2) % N,
                        i / 2,
                        (i * 37 + 13) % N,
                        N,
                    ] {
                        visit(&child);
                    }
                }
                keys.len() * 1024
            },
        );
        let mut seen = vec![false; N];
        while let Some(batch) = stream.next_finished() {
            for i in batch {
                assert!(!std::mem::replace(&mut seen[i], true));
            }
        }
        assert!(seen.into_iter().all(|x| x));
        let stats = stream.stats();
        assert!(stats.max_depth > 1 && !stats.longest_chain.is_zero());
        assert_eq!(stats.items, N);
        assert!(stats.deferred > 0);
    }
}

#[test]
fn abandoning_consumer_retires_admitted_work_but_does_not_start_all_descendants() {
    let pool = Arc::new(Executor::new(2));
    let worker = pool.clone();
    let count = Arc::new(AtomicUsize::new(0));
    let hits = count.clone();
    let (admitted, receipt) = std::sync::mpsc::channel();
    let mut policy = Policy::new(1);
    policy.buffer_bytes = 1;
    policy.per_shard = 1;
    let mut stream = Frontier::start(
        policy,
        [0usize],
        [],
        move |keys| {
            if keys[0] == 1 {
                admitted.send(()).unwrap();
            }
            let hits = hits.clone();
            worker.start(move || {
                hits.fetch_add(1, Ordering::Relaxed);
                keys
            })
        },
        |keys, visit| {
            visit(&(keys[0] + 1));
            1
        },
    );
    assert_eq!(stream.next_finished(), Some(vec![0]));
    // A result can reach the host before the producer posts its children.
    // Cancel after the second admission to exercise draining, not that race.
    receipt
        .recv_timeout(std::time::Duration::from_secs(5))
        .unwrap();
    drop(stream);
    assert_eq!(count.load(Ordering::Relaxed), 2);
}

#[test]
fn panic_in_worker_reaches_consumer_without_hanging_siblings() {
    let pool = Arc::new(Executor::new(3));
    let worker = pool.clone();
    let failed = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let mut stream = Frontier::start(
            Policy::new(3),
            0..512usize,
            [],
            move |v| {
                worker.start(move || {
                    assert!(!v.contains(&13), "failed kernel");
                    v
                })
            },
            |_, _| 0,
        );
        while stream.next_finished().is_some() {}
    }));
    assert!(failed.is_err());
    assert_eq!(pool.start(|| "ok").finish(), "ok");
}
