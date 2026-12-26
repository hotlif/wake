#![cfg(all(feature = "parallel", not(target_arch = "wasm32")))]
use std::{sync::mpsc, time::Duration};
use wake_dataflow_engine::*;

#[test]
fn blocks_keep_port_order_and_count_every_kernel() {
    let mut graph = Graph::<u64>::new("ordered");
    let input = graph.input();
    let mut level = (0..4099)
        .map(|i| graph.stage(input, Stage::new("leaf", move |x| x + i)))
        .collect::<Vec<_>>();
    let combine = |(a, b): (u64, u64)| a.rotate_left(9) ^ b;
    let mut expected = (0..4099).map(|i| i + 7u64).collect::<Vec<_>>();
    while level.len() > 1 {
        level = level
            .chunks(2)
            .map(|v| {
                if v.len() == 1 {
                    v[0]
                } else {
                    let pair = graph.join(v[0], v[1]);
                    graph.stage(pair, Stage::new("combine", combine))
                }
            })
            .collect();
        expected = expected
            .chunks(2)
            .map(|v| {
                if v.len() == 1 {
                    v[0]
                } else {
                    combine((v[0], v[1]))
                }
            })
            .collect();
    }
    let plan = graph.compile(level[0]);
    let engine = Engine::builder().workers(4).shards(4).build().unwrap();
    let (tx, rx) = mpsc::channel();
    engine.submit(&plan, 7, move |e| tx.send(e).unwrap());
    assert!(
        matches!(rx.recv_timeout(Duration::from_secs(5)),Ok(Event::Finished(Ok(v))) if v==expected[0])
    );
    let stats = engine.metrics();
    assert_eq!(stats.executed, 8197);
    assert!(stats.batches > 0 && stats.batches < 512);
    assert_eq!(stats.batched_nodes, stats.executed);
}

fn reduction(pure: bool) -> Plan<u64, u64> {
    let mut graph = Graph::new("reduce");
    let input = graph.input();
    let mut level = (0..1024)
        .map(|i| {
            let stage = if pure {
                Stage::pure("leaf", |x: u64| x + 1)
            } else {
                Stage::try_new(format!("leaf{i}"), move |x: u64| {
                    if i == 33 && x == 0 {
                        return Err("bad".into());
                    }
                    assert!(!(i == 963 && x == 1));
                    Ok(x + 1)
                })
            };
            graph.stage(input, stage)
        })
        .collect::<Vec<_>>();
    while level.len() > 1 {
        level = level
            .as_chunks::<2>()
            .0
            .iter()
            .map(|pair| {
                let joined = graph.join(pair[0], pair[1]);
                graph.stage(joined, Stage::pure("sum", |(x, y)| x + y))
            })
            .collect();
    }
    graph.compile(level[0])
}

#[test]
fn block_failure_is_scoped_to_its_submission_and_releases_workers() {
    let plan = reduction(false);
    let engine = Engine::builder().shards(1).workers(1).build().unwrap();
    assert!(matches!(
        engine.replay(&plan, 0, |_| {}),
        Err(Rejected {
            reason: Rejection::NotPure,
            ..
        })
    ));
    let (tx, rx) = mpsc::channel();
    for i in 0..3 {
        let tx = tx.clone();
        engine.submit(&plan, i, move |event| tx.send((i, event)).unwrap());
    }
    drop(tx);
    drop(engine);
    let mut received = [false; 3];
    for _ in 0..3 {
        let (i, event) = rx.recv_timeout(Duration::from_secs(5)).unwrap();
        assert!(!std::mem::replace(&mut received[i as usize], true));
        match (i, event) {
            (0, Event::Finished(Err(Failure::Stage { path, message }))) => {
                assert_eq!((path, message), ("reduce/leaf33".into(), "bad".into()))
            }
            (1, Event::Finished(Err(Failure::Panic { path }))) => {
                assert_eq!(path, "reduce/leaf963")
            }
            (2, Event::Finished(Ok(3072))) => {}
            (_, other) => panic!("{other:?}"),
        }
    }
    assert!(matches!(
        rx.recv_timeout(Duration::from_secs(5)),
        Err(mpsc::RecvTimeoutError::Disconnected)
    ));
}

#[test]
fn replay_bypasses_memo_without_changing_admission_or_cached_values() {
    let plan = reduction(true);
    assert_eq!(plan.message_cost(), 2 * (1024 * 2 + 1023 * 5) + 2);
    let limited = Engine::builder()
        .message_budget(plan.message_cost() - 1)
        .build()
        .unwrap();
    assert!(matches!(
        limited.try_submit(&plan, 2, |_| {}),
        Err(Rejected {
            reason: Rejection::Messages,
            input: 2
        })
    ));
    let engine = Engine::builder()
        .workers(2)
        .shards(2)
        .cache_entries(2048)
        .build()
        .unwrap();
    for round in 0..3 {
        let (tx, rx) = mpsc::channel();
        let cb = move |e| tx.send(e).unwrap();
        if round == 1 {
            engine.replay(&plan, 2, cb).unwrap()
        } else {
            engine.submit(&plan, 2, cb)
        }
        assert!(matches!(
            rx.recv_timeout(Duration::from_secs(5)),
            Ok(Event::Finished(Ok(3072)))
        ));
    }
    let stats = engine.metrics();
    assert_eq!(stats.batched_nodes, 2047);
    assert_eq!(stats.executed, 4094);
    assert_eq!(stats.cache_hits, 2047);
}

#[test]
fn concurrent_tree_claims_count_every_root_once() {
    let plan = reduction(true);
    let engine = Engine::builder().workers(4).shards(4).build().unwrap();
    let (tx, rx) = mpsc::channel();
    for input in 0..24 {
        let tx = tx.clone();
        engine.submit(&plan, input, move |event| tx.send((input, event)).unwrap());
    }
    drop(tx);
    let mut seen = [false; 24];
    for _ in 0..seen.len() {
        let (input, event) = rx.recv_timeout(Duration::from_secs(10)).unwrap();
        assert!(matches!(event, Event::Finished(Ok(v)) if v == (input + 1)*1024));
        assert!(!std::mem::replace(&mut seen[input as usize], true));
    }
    let stats = engine.metrics();
    assert_eq!(stats.executed, 24 * 2047);
    assert_eq!(stats.batched_nodes, stats.executed);
}
