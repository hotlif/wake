#![cfg(all(feature = "parallel", not(target_arch = "wasm32")))]
use std::{sync::mpsc, time::Duration};
use wake_dataflow_engine::*;
#[test]
fn shared_ports_and_reversed_inputs_use_blocks() {
    let mut g = Graph::<u64>::new("diamond");
    let source = g.input();
    let mut x = g.stage(source, Stage::new("init", |x| x));
    let mut expected = 13u64;
    for _ in 0..1500 {
        let left = g.stage(x, Stage::new("rotate", |x: u64| x.rotate_left(3)));
        let pair = g.join(left, x);
        x = g.stage(
            pair,
            Stage::new("sub", |(a, b): (u64, u64)| a.wrapping_sub(b)),
        );
        expected = expected.rotate_left(3).wrapping_sub(expected);
    }
    let both = g.join(x, x);
    let plan = g.compile(both);
    let engine = Engine::builder().workers(4).build().unwrap();
    let (tx, rx) = mpsc::channel();
    engine.submit(&plan, 13, move |event| tx.send(event).unwrap());
    assert!(
        matches!(rx.recv_timeout(Duration::from_secs(10)),Ok(Event::Finished(Ok((a,b)))) if (a,b)==(expected,expected))
    );
    assert_eq!(engine.metrics().executed, 3001);
    assert_eq!(engine.metrics().batched_nodes, 3001);
}

use std::sync::{Arc, OnceLock, Weak};
fn drained(engine: &Engine) {
    let start = std::time::Instant::now();
    while engine.metrics().in_flight != 0 {
        assert!(start.elapsed() < Duration::from_secs(10));
        std::thread::yield_now();
    }
    assert_eq!(engine.metrics().reserved_bytes, 0);
    assert_eq!(engine.metrics().reserved_messages, 0);
}

#[test]
fn fan_in_preserves_order_and_releases_last_large_input_before_output() {
    let mut graph = Graph::<u64>::new("fan");
    let input = graph.input();
    let dead = Arc::new(vec![7u8; 1024 * 1024]);
    let weak = Arc::downgrade(&dead);
    graph.stage(input, Stage::new("dead", move |_| dead.len()));
    let data = graph.stage(input, Stage::new("allocate", |n| vec![n; 128 * 1024]));
    let shared = graph.share(data);
    let observed = Arc::new(OnceLock::<Weak<Vec<u64>>>::new());
    let observe = observed.clone();
    let shared = graph.stage(
        shared,
        Stage::new("observe", move |v: Arc<Vec<u64>>| {
            observe.set(Arc::downgrade(&v)).unwrap();
            v
        }),
    );
    assert!(graph.join_all::<u64>(&[]).is_none());
    let mut ports = (0..1025u64)
        .map(|i| {
            graph.stage(
                shared,
                Stage::new("read", move |v: Arc<Vec<u64>>| v[i as usize] + i),
            )
        })
        .collect::<Vec<_>>();
    ports.push(ports[3]);
    let all = graph.join_all(&ports).unwrap();
    let result = graph.stage(
        all,
        Stage::new("check", move |v: Vec<u64>| {
            assert!(observed.get().unwrap().upgrade().is_none());
            v
        }),
    );
    let plan = graph.compile(result);
    assert!(weak.upgrade().is_none());
    let engine = Engine::builder().workers(4).build().unwrap();
    let (tx, rx) = mpsc::channel();
    engine.submit(&plan, 100, move |e| tx.send(e).unwrap());
    let Event::Finished(Ok(values)) = rx.recv_timeout(Duration::from_secs(10)).unwrap() else {
        panic!()
    };
    assert_eq!(values, (100..1125).chain([103]).collect::<Vec<_>>());
    assert_eq!(engine.metrics().executed, engine.metrics().batched_nodes);
    drained(&engine);
}

#[test]
fn cancellation_drops_pending_ranges_and_unmatched_slots() {
    let mut graph = Graph::<Arc<[u64]>>::new("cancel");
    let input = graph.input();
    let shared = graph.stage(input, Stage::new("identity", |x| x));
    let nodes = (0..512)
        .map(|i| {
            graph.stage(
                shared,
                Stage::try_new("check", move |v: Arc<[u64]>| {
                    if i == 111 && v[0] == 0 {
                        Err("stop".into())
                    } else {
                        Ok(v)
                    }
                }),
            )
        })
        .collect::<Vec<_>>();
    let result = graph.join_all(&nodes).unwrap();
    let plan = graph.compile(result).reserve_bytes(4096);
    for workers in [1, 4] {
        let engine = Engine::builder()
            .workers(workers)
            .memory_budget(4096)
            .build()
            .unwrap();
        for i in 0..24 {
            let (tx, rx) = mpsc::channel();
            let input: Arc<[u64]> = vec![i % 2; 8192].into();
            let weak = Arc::downgrade(&input);
            engine
                .try_submit(&plan, input, move |e| tx.send(e).unwrap())
                .unwrap();
            match rx.recv_timeout(Duration::from_secs(10)).unwrap() {
                Event::Finished(Err(Failure::Stage { path, .. })) if i % 2 == 0 => {
                    assert_eq!(path, "cancel/check")
                }
                Event::Finished(Ok(v)) if i % 2 == 1 => assert_eq!(v.len(), 512),
                _ => panic!(),
            }
            drained(&engine);
            assert!(weak.upgrade().is_none());
            assert!(matches!(
                rx.recv_timeout(Duration::from_secs(2)),
                Err(mpsc::RecvTimeoutError::Disconnected)
            ));
        }
    }
}

#[test]
fn expired_graph_releases_shared_payload_and_returns_credits() {
    let mut graph = Graph::<Arc<[u64]>>::new("timer").budget(Duration::ZERO);
    let input = graph.input();
    let result = graph.stage(input, Stage::new("len", |v: Arc<[u64]>| v.len()));
    let plan = graph.compile(result).reserve_bytes(65536);
    let engine = Engine::builder()
        .workers(1)
        .memory_budget(65536)
        .build()
        .unwrap();
    let payload: Arc<[u64]> = vec![1; 8192].into();
    let weak = Arc::downgrade(&payload);
    let (tx, rx) = mpsc::channel();
    engine
        .try_submit(&plan, payload, move |e| tx.send(e).unwrap())
        .unwrap();
    assert!(matches!(
        rx.recv_timeout(Duration::from_secs(5)),
        Ok(Event::BudgetExceeded(_))
    ));
    assert!(matches!(
        rx.recv_timeout(Duration::from_secs(5)),
        Ok(Event::Finished(Err(Failure::Timeout(_))))
    ));
    drained(&engine);
    assert!(weak.upgrade().is_none());
}

#[test]
fn repeated_join_ports_do_not_dispatch_a_worker_per_input() {
    let mut graph = Graph::<u64>::new("repeat");
    let mut x = graph.input();
    for _ in 0..4096 {
        let both = graph.join(x, x);
        x = graph.stage(both, Stage::pure("next", |(a, b): (u64, u64)| (a ^ b) + 1));
    }
    let plan = graph.compile(x);
    let engine = Engine::builder().workers(4).shards(4).build().unwrap();
    let (tx, rx) = mpsc::channel();
    engine.submit(&plan, 0, move |e| tx.send(e).unwrap());
    assert!(matches!(
        rx.recv_timeout(Duration::from_secs(10)),
        Ok(Event::Finished(Ok(1)))
    ));
    let m = engine.metrics();
    assert_eq!(m.executed, 4096);
    assert!(m.batches < 512, "unexpected dispatches: {}", m.batches);
}

#[test]
fn grouped_side_ranges_preserve_values_and_port_order() {
    // A chain with a delayed consumer of every intermediate. A single
    // runner must also make progress when the admission window is full.
    let mut graph = Graph::<u64>::new("delayed");
    let mut x = graph.input();
    let mut sides = Vec::new();
    for _ in 0..2048 {
        sides.push(x);
        let both = graph.join(x, x);
        x = graph.stage(both, Stage::pure("inc", |(v, _): (u64, u64)| v + 1));
    }
    let combine = |(a, b): (u64, u64)| a.rotate_left(7) ^ b;
    for side in sides {
        let pair = graph.join(x, side);
        x = graph.stage(pair, Stage::pure("fold", combine));
    }
    let plan = graph.compile(x);
    for workers in [1, 4] {
        let engine = Engine::builder().workers(workers).build().unwrap();
        for start in [0, 7, 99] {
            let expected = (start..start + 2048).fold(start + 2048, |a, b| combine((a, b)));
            let (tx, rx) = mpsc::channel();
            engine.submit(&plan, start, move |e| tx.send(e).unwrap());
            assert!(
                matches!(rx.recv_timeout(Duration::from_secs(10)),Ok(Event::Finished(Ok(v))) if v==expected)
            );
            drained(&engine);
        }
    }
}

#[test]
fn compact_captures_drop_dead_rows_and_survive_expansion() {
    for n in [12usize, 2100] {
        let mut g = Graph::<u64>::new("captured");
        let mut x = g.input();
        g.stage(x, Stage::new("unused", |v| v));
        let mut refs = Vec::new();
        let mut expected = 1u64;
        for i in 0..n {
            let arg = Arc::new(i as u64);
            refs.push(Arc::downgrade(&arg));
            let next = g.stage(
                x,
                Stage::try_new("apply", move |v: u64| {
                    if v == 1 && *arg == 3 {
                        return Err("bad row".into());
                    }
                    Ok(v.wrapping_mul(3).wrapping_add(*arg))
                }),
            );
            if i % 2 != 0 {
                x = next;
                expected = expected.wrapping_mul(3).wrapping_add(i as u64);
            }
        }
        let plan = g.compile(x);
        for (i, weak) in refs.iter().enumerate() {
            assert_eq!(weak.upgrade().is_some(), i % 2 != 0);
        }
        for trace in [0, 8] {
            let engine = Engine::builder()
                .workers(2)
                .trace_capacity(trace)
                .build()
                .unwrap();
            for input in [1, 0] {
                let (tx, rx) = mpsc::channel();
                engine.submit(&plan, input, move |e| tx.send(e).unwrap());
                let result = rx.recv_timeout(Duration::from_secs(10)).unwrap();
                match (input, result) {
                    (1, Event::Finished(Ok(v))) => assert_eq!(v, expected),
                    (0, Event::Finished(Err(Failure::Stage { path, message }))) => {
                        assert_eq!(path, "captured/apply");
                        assert_eq!(message, "bad row");
                    }
                    other => panic!("{other:?}"),
                }
            }
        }
        drop(plan);
        // Completion can precede the final runner releasing its plan.
        let start = std::time::Instant::now();
        while refs.iter().any(|weak| weak.strong_count() != 0) {
            assert!(start.elapsed() < Duration::from_secs(5));
            std::thread::yield_now();
        }
    }
}

#[test]
fn captured_tree_leaves_clone_owned_input_and_report_their_stage() {
    let mut graph = Graph::<Vec<u64>>::new("tree");
    let leaves = (0..1024)
        .map(|i| {
            graph.stage(
                graph.input(),
                Stage::try_new("leaf", move |mut seed: Vec<u64>| {
                    let value = seed.pop().unwrap();
                    if value == 0 && i == 501 {
                        return Err("leaf 501".into());
                    }
                    Ok(value + i)
                }),
            )
        })
        .collect::<Vec<_>>();
    let output = graph.join_all(&leaves).unwrap();
    let plan = graph.compile(output);
    let engine = Engine::builder().workers(4).build().unwrap();
    for input in [0, 1] {
        let (tx, rx) = mpsc::channel();
        engine.submit(&plan, vec![input], move |event| tx.send(event).unwrap());
        match (input, rx.recv_timeout(Duration::from_secs(5)).unwrap()) {
            (0, Event::Finished(Err(Failure::Stage { path, message }))) => {
                assert_eq!(path, "tree/leaf");
                assert_eq!(message, "leaf 501");
            }
            (1, Event::Finished(Ok(values))) => assert!(values.into_iter().eq(1..=1024)),
            other => panic!("{other:?}"),
        }
    }
}
