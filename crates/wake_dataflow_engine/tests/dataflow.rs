#![cfg(all(feature = "parallel", not(target_arch = "wasm32")))]
use std::{
    sync::{Arc, mpsc},
    time::Duration,
};
use wake_dataflow_engine::*;
const LIMIT: Duration = Duration::from_secs(5);
#[test]
fn shards_share_capacity_and_return_rejected_inputs() {
    let engine = Engine::builder()
        .workers(2)
        .shards(2)
        .max_in_flight(4)
        .memory_budget(16)
        .build()
        .unwrap();
    let plan = Dataflow::new("value")
        .stage(Stage::new("double", |v: u32| v * 2))
        .compile()
        .reserve_bytes(8);
    let too_big = Dataflow::<u32>::new("oversized")
        .compile()
        .reserve_bytes(17);
    assert_eq!(
        engine
            .try_submit(&too_big, 42, |_| panic!())
            .unwrap_err()
            .input,
        42
    );
    let (tx, rx) = mpsc::channel();
    for i in 0..2 {
        let tx = tx.clone();
        engine
            .try_submit(&plan, i, move |e| {
                tx.send((std::thread::current().id(), e)).unwrap()
            })
            .unwrap();
    }
    let (a, _) = rx.recv_timeout(LIMIT).unwrap();
    let (b, _) = rx.recv_timeout(LIMIT).unwrap();
    assert_ne!(a, b);
    assert_eq!(engine.metrics().rejected, 1);
}
#[test]
fn immutable_broadcast_preserves_identity() {
    let plan = Dataflow::new("share")
        .broadcast(Dataflow::new("a"), Dataflow::new("b"))
        .compile();
    let (tx, rx) = mpsc::channel();
    Engine::new(2).submit(&plan, Arc::from("snapshot") as Arc<str>, move |event| {
        tx.send(event).unwrap()
    });
    let Event::Finished(Ok((a, b))) = rx.recv_timeout(LIMIT).unwrap() else {
        panic!()
    };
    assert!(Arc::ptr_eq(&a, &b));
}

#[test]
fn pure_dataflow_reuses_unchanged_intermediates_and_replays_without_cache() {
    let plan = Dataflow::new("math")
        .stage(Stage::pure("parity", |x: u32| x % 2))
        .stage(Stage::pure("scale", |x: u32| x * 10))
        .compile();
    let engine = Engine::builder()
        .workers(2)
        .shards(2)
        .cache_entries(8)
        .build()
        .unwrap();
    let (tx, rx) = mpsc::channel();
    for x in [1, 3, 1] {
        let tx = tx.clone();
        engine.submit(&plan, x, move |e| tx.send(e).unwrap());
        assert!(matches!(
            rx.recv_timeout(LIMIT).unwrap(),
            Event::Finished(Ok(10))
        ));
    }
    assert_eq!(engine.metrics().executed, 3);
    assert_eq!(engine.metrics().cache_hits, 3);
    engine
        .replay(&plan, 3, move |e| tx.send(e).unwrap())
        .unwrap();
    assert!(matches!(
        rx.recv_timeout(LIMIT).unwrap(),
        Event::Finished(Ok(10))
    ));
    assert_eq!(engine.metrics().executed, 5);
    let untrusted = Dataflow::new("side effect")
        .stage(Stage::new("opaque", |x: u32| x))
        .compile();
    assert!(engine.replay(&untrusted, 1, |_| panic!()).is_err());
}

#[test]
fn arbitrary_dag_routes_once_per_edge_and_prunes_unused_nodes() {
    let mut g = Graph::<u32>::new("diamond");
    let input = g.input();
    let a = g.stage(input, Stage::pure("increment", |x| x + 1));
    let b = g.stage(input, Stage::pure("double", |x| x * 2));
    let ab = g.join(a, b);
    let c = g.stage(ab, Stage::pure("sum", |(x, y)| x + y));
    let result = g.join(c, a);
    let _ = g.stage(input, Stage::new("dead", |_| -> u32 { panic!() }));
    let plan = g.compile(result);
    let (tx, rx) = mpsc::channel();
    let engine = Engine::builder().workers(4).shards(3).build().unwrap();
    for i in 0..10000 {
        let tx = tx.clone();
        engine.submit_message(&plan, Message::new(i, i as u32), move |m| {
            tx.send(m).unwrap()
        });
    }
    let mut seen = vec![false; 10000];
    for _ in 0..10000 {
        let m = rx.recv_timeout(LIMIT).unwrap();
        let i = m.correlation() as u32;
        assert!(!std::mem::replace(&mut seen[i as usize], true));
        let Event::Finished(Ok(pair)) = m.into_payload() else {
            panic!()
        };
        assert_eq!(pair, (3 * i + 1, i + 1));
    }
    assert_eq!(engine.metrics().executed, 30000);
}

#[test]
fn deferred_reply_releases_worker_and_preserves_admission() {
    let engine = Engine::builder()
        .workers(1)
        .max_in_flight(2)
        .memory_budget(12)
        .build()
        .unwrap();
    let (pending, request) = mpsc::channel();
    let plan = Dataflow::new("external")
        .stage(Stage::request("read", move |x: u32, reply: Reply<u32>| {
            pending.send((x, reply)).unwrap();
        }))
        .compile()
        .reserve_bytes(8);
    let (tx, rx) = mpsc::channel();
    let sender = tx.clone();
    engine
        .try_submit(&plan, 4, move |e| sender.send(e).unwrap())
        .unwrap();
    let (x, reply) = request.recv_timeout(LIMIT).unwrap();
    assert_eq!(
        engine
            .try_submit(&plan, 5, |_| panic!())
            .unwrap_err()
            .reason,
        Rejection::Memory
    );
    let fast = Dataflow::new("other")
        .stage(Stage::pure("double", |x: u32| x * 2))
        .compile()
        .reserve_bytes(4);
    engine
        .try_submit(&fast, 6, move |e| tx.send(e).unwrap())
        .unwrap();
    assert!(matches!(
        rx.recv_timeout(LIMIT).unwrap(),
        Event::Finished(Ok(12))
    ));
    reply.complete(Ok(x));
    assert!(matches!(
        rx.recv_timeout(LIMIT).unwrap(),
        Event::Finished(Ok(4))
    ));
}

#[test]
fn coalesced_consumers_never_block_a_worker() {
    let engine = Engine::builder()
        .workers(1)
        .shards(2)
        .cache_entries(1)
        .build()
        .unwrap();
    let plan = Dataflow::new("pure")
        .stage(Stage::pure("kernel", |x: u64| {
            (0..500_000).fold(x, |a, i| std::hint::black_box(a.wrapping_add(i)))
        }))
        .compile();
    let (tx, rx) = mpsc::channel();
    for _ in 0..256 {
        let tx = tx.clone();
        engine.submit(&plan, 1, move |e| tx.send(e).unwrap());
    }
    for _ in 0..256 {
        assert!(matches!(
            rx.recv_timeout(LIMIT).unwrap(),
            Event::Finished(Ok(124999750001))
        ));
    }
    let m = engine.metrics();
    assert_eq!(m.executed, 1);
    assert_eq!(m.coalesced + m.cache_hits, 255);
}
#[test]
fn timeout_keeps_credit_until_backend_relinquishes_reply() {
    let engine = Engine::builder()
        .workers(1)
        .max_in_flight(1)
        .build()
        .unwrap();
    let (pending, req) = mpsc::channel();
    let plan = Dataflow::new("delayed")
        .stage(
            Stage::request("request", move |(): (), reply: Reply<u32>| {
                pending.send(reply).unwrap()
            })
            .budget(Duration::from_millis(100)),
        )
        .compile();
    let (tx, rx) = mpsc::channel();
    engine.submit(&plan, (), move |e| tx.send(e).unwrap());
    let reply = req.recv_timeout(LIMIT).unwrap();
    assert!(matches!(
        rx.recv_timeout(LIMIT).unwrap(),
        Event::BudgetExceeded(_)
    ));
    assert!(matches!(
        rx.recv_timeout(LIMIT).unwrap(),
        Event::Finished(Err(Failure::Timeout(_)))
    ));
    assert_eq!(
        engine
            .try_submit(&plan, (), |_| panic!())
            .unwrap_err()
            .reason,
        Rejection::InFlight
    );
    reply.complete(Ok(1));
    assert!(rx.recv_timeout(LIMIT).is_err());
    assert_eq!(engine.metrics().in_flight, 0);
}
#[test]
fn dropped_backend_reply_finishes_exactly_once() {
    let plan = Dataflow::new("lost")
        .stage(Stage::request("call", |(): (), _: Reply<u8>| {}))
        .compile();
    let (tx, rx) = mpsc::channel();
    Engine::new(1).submit(&plan, (), move |e| tx.send(e).unwrap());
    assert!(matches!(
        rx.recv_timeout(LIMIT).unwrap(),
        Event::Finished(Err(Failure::Stage { .. }))
    ));
    assert!(rx.recv_timeout(LIMIT).is_err());
}

#[test]
fn bounded_trace_and_message_credits() {
    let engine = Engine::builder()
        .workers(1)
        .message_budget(6)
        .trace_capacity(1)
        .build()
        .unwrap();
    let plan = Dataflow::new("run")
        .stage(Stage::pure("a", |x: u32| x + 1))
        .stage(Stage::pure("b", |x: u32| x + 2))
        .compile();
    let (tx, rx) = mpsc::channel();
    engine
        .try_submit(&plan, 1, move |e| tx.send(e).unwrap())
        .unwrap();
    assert!(matches!(
        rx.recv_timeout(LIMIT).unwrap(),
        Event::Finished(Ok(4))
    ));
    assert_eq!(engine.try_trace().unwrap().path, "run/b");
    assert!(engine.try_trace().is_none());
    assert_eq!(engine.metrics().lost_traces, 1);
    let huge = Dataflow::new("big")
        .stage(Stage::pure("a", |x: u32| x + 1))
        .stage(Stage::pure("b", |x: u32| x + 2))
        .stage(Stage::pure("c", |x: u32| x + 3))
        .compile();
    assert_eq!(
        engine
            .try_submit(&huge, 0, |_| panic!())
            .unwrap_err()
            .reason,
        Rejection::Messages
    );
}

#[test]
fn legacy_blocking_batch_rejected_inside_kernel_and_pool_recovers() {
    let engine = Engine::new(1);
    let other = Arc::new(Executor::new(1));
    let plan = Dataflow::new("guard")
        .stage(Stage::new("nested", move |n: u32| {
            if n == 1 {
                other.parallel(vec![|| 7])[0]
            } else {
                n
            }
        }))
        .compile();
    let (tx, rx) = mpsc::channel();
    for i in 1..=2 {
        let tx = tx.clone();
        engine.submit(&plan, i, move |e| tx.send(e).unwrap());
        match rx.recv_timeout(LIMIT).unwrap() {
            Event::Finished(Err(Failure::Panic { .. })) if i == 1 => {}
            Event::Finished(Ok(2)) if i == 2 => {}
            other => panic!("{other:?}"),
        }
    }
}

#[test]
fn one_worker_routes_reverse_replies_without_waiting_or_mixing_runs() {
    let engine = Engine::builder().workers(1).shards(1).build().unwrap();
    let (tx, rx) = mpsc::channel();
    let branch = |name: &'static str| {
        let tx = tx.clone();
        Stage::request(name, move |n: u32, reply: Reply<u32>| {
            tx.send((n, name, reply)).unwrap()
        })
    };
    let mut graph = Graph::<u32>::new("external");
    let a = graph.stage(graph.input(), branch("left"));
    let b = graph.stage(graph.input(), branch("right"));
    let pair = graph.join(a, b);
    let plan = graph.compile(pair);
    let (send, done) = mpsc::channel();
    for i in 0..2 {
        let send = send.clone();
        engine.submit(&plan, i, move |event| send.send((i, event)).unwrap());
    }
    let mut requests = Vec::new();
    for _ in 0..4 {
        requests.push(rx.recv_timeout(LIMIT).unwrap());
    }
    requests.sort_by_key(|(n, side, _)| (*n, *side));
    for (n, side, reply) in requests.into_iter().rev() {
        if side == "right" {
            reply.complete(Ok(100 + n));
            assert!(done.try_recv().is_err());
        } else {
            reply.complete(Ok(n));
            let (id, Event::Finished(Ok(values))) = done.recv_timeout(LIMIT).unwrap() else {
                panic!()
            };
            assert_eq!((id, values), (n, (n, n + 100)));
        }
    }
}
