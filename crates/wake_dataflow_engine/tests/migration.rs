#![cfg(all(feature = "parallel", not(target_arch = "wasm32")))]
use std::{collections::BTreeSet, sync::mpsc, time::Duration};
use wake_dataflow_engine::*;
fn burst() -> Plan<u64, u64> {
    let mut graph = Graph::<u64>::new("burst");
    let input = graph.input();
    let mut level = (0..8192usize)
        .map(|i| {
            let block = i / 64;
            let hot = block % 4 == (block / 8) % 4;
            graph.stage(
                input,
                Stage::new(i.to_string(), move |x: u64| {
                    if hot {
                        std::hint::black_box(
                            (0..4000u64).fold(x, |a, n| std::hint::black_box(a.wrapping_add(n))),
                        );
                    }
                    x + i as u64
                }),
            )
        })
        .collect::<Vec<_>>();
    while level.len() > 1 {
        level = level
            .as_chunks::<2>()
            .0
            .iter()
            .map(|v| {
                let p = graph.join(v[0], v[1]);
                graph.stage(p, Stage::pure("sum", |(a, b)| a + b))
            })
            .collect();
    }
    graph.compile(level[0])
}
#[test]
fn live_migration_preserves_one_execution_per_node() {
    let plan = burst();
    for enabled in [false, true] {
        let engine = Engine::builder()
            .shards(4)
            .workers(2)
            .dynamic_balancing(enabled)
            .trace_capacity(16384)
            .build()
            .unwrap();
        let (tx, rx) = mpsc::channel();
        engine.submit(&plan, 1, move |e| tx.send(e).unwrap());
        assert!(matches!(
            rx.recv_timeout(Duration::from_secs(10)),
            Ok(Event::Finished(Ok(33558528)))
        ));
        let mut migrated = 0;
        let mut seen = BTreeSet::new();
        while let Some(t) = engine.try_trace() {
            if t.shard != t.owner_shard {
                migrated += 1;
            }
            if !t.path.ends_with("/sum") {
                assert!(seen.insert(t.path));
            }
        }
        assert_eq!(seen.len(), 8192);
        assert_eq!(engine.metrics().executed, 16383);
        assert_eq!(migrated, engine.metrics().migrated_nodes);
        assert_eq!(migrated > 0, enabled);
    }
}

#[test]
fn immediate_shutdown_drains_concurrent_submissions() {
    let plan = burst();
    let engine = Engine::builder().shards(4).workers(3).build().unwrap();
    let (tx, rx) = mpsc::channel();
    for n in 1..=3 {
        let tx = tx.clone();
        engine.submit_message(&plan, Message::new(n, n), move |result| {
            tx.send(result).unwrap()
        });
    }
    drop(tx);
    drop(engine);
    let mut ids = BTreeSet::new();
    for _ in 0..3 {
        let msg = rx.recv_timeout(Duration::from_secs(15)).unwrap();
        let id = msg.correlation();
        assert!(ids.insert(id));
        let Event::Finished(Ok(sum)) = msg.into_payload() else {
            panic!("unexpected result")
        };
        assert_eq!(sum, 8192 * id + 8192 * 8191 / 2);
    }
    assert!(matches!(
        rx.recv_timeout(Duration::from_secs(2)),
        Err(mpsc::RecvTimeoutError::Disconnected)
    ));
}

#[test]
fn pinned_cache_keeps_subscriptions_on_original_owner() {
    let plan = burst();
    let engine = Engine::builder()
        .shards(4)
        .workers(2)
        .cache_entries(8192)
        .build()
        .unwrap();
    for _ in 0..2 {
        let (tx, rx) = mpsc::channel();
        engine.submit(&plan, 1, move |e| tx.send(e).unwrap());
        assert!(matches!(
            rx.recv_timeout(Duration::from_secs(15)),
            Ok(Event::Finished(Ok(33558528)))
        ));
    }
    assert_eq!(engine.metrics().migrated_nodes, 0);
    assert_eq!(engine.metrics().cache_hits, 8191);
}
