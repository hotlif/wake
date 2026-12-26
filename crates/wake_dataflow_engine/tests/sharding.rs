#![cfg(all(feature = "parallel", not(target_arch = "wasm32")))]
use std::{collections::BTreeSet, sync::mpsc, time::Duration};
use wake_dataflow_engine::*;
fn tree(n: u32) -> Plan<u64, u64> {
    let mut g = Graph::<u64>::new("tree");
    let root = g.input();
    let mut level = (0..n)
        .map(|i| g.stage(root, Stage::new("leaf", move |x| x + i as u64)))
        .collect::<Vec<_>>();
    while level.len() > 1 {
        level = level
            .chunks(2)
            .map(|v| {
                if v.len() == 1 {
                    return v[0];
                }
                let pair = g.join(v[0], v[1]);
                g.stage(pair, Stage::pure("add", |(x, y)| x + y))
            })
            .collect();
    }
    g.compile(level[0])
}
#[test]
fn one_submission_distributes_leaves_and_joins() {
    let n = 1025;
    let plan = tree(n);
    for shards in [1, 3, 4] {
        let engine = Engine::builder()
            .shards(shards)
            .workers(2)
            .trace_capacity(4096)
            .build()
            .unwrap();
        let (tx, rx) = mpsc::channel();
        engine.submit(&plan, 1, move |e| tx.send(e).unwrap());
        assert!(matches!(
            rx.recv_timeout(Duration::from_secs(5)),
            Ok(Event::Finished(Ok(525825)))
        ));
        assert!(rx.recv_timeout(Duration::from_secs(5)).is_err());
        let mut owners = [BTreeSet::new(), BTreeSet::new()];
        while let Some(trace) = engine.try_trace() {
            owners[usize::from(trace.path.ends_with("add"))].insert(trace.shard);
        }
        for set in owners {
            assert_eq!(set.len(), shards)
        }
        assert_eq!(engine.metrics().executed, 2049);
        assert_eq!(engine.metrics().completed, 1);
    }
}

const LIMIT: Duration = Duration::from_secs(5);

#[test]
fn cached_overlapping_submissions_share_nodes_and_drain_after_close() {
    let mut g = Graph::<u32>::new("diamond");
    let input = g.input();
    let a = g.stage(input, Stage::pure("a", |x| x + 1));
    let b = g.stage(input, Stage::pure("b", |x| x * 2));
    let c = g.stage(input, Stage::pure("c", |x| x + 3));
    let repeated = g.join(b, b);
    let pair = g.join(a, c);
    let all = g.join(repeated, pair);
    let plan = g.compile(all);
    let engine = Engine::builder()
        .shards(3)
        .workers(1)
        .cache_entries(32)
        .build()
        .unwrap();
    let (tx, rx) = mpsc::channel();
    for i in 0..256 {
        let tx = tx.clone();
        engine.submit_message(&plan, Message::new(i, i as u32 % 4), move |e| {
            tx.send(e).unwrap()
        });
    }
    let mut seen = BTreeSet::new();
    for _ in 0..256 {
        let msg = rx.recv_timeout(LIMIT).unwrap();
        assert!(seen.insert(msg.correlation()));
        let x = msg.correlation() as u32 % 4;
        let Event::Finished(Ok(out)) = msg.into_payload() else {
            panic!()
        };
        assert_eq!(out, ((x * 2, x * 2), (x + 1, x + 3)));
    }
    let metrics = engine.metrics();
    assert_eq!(metrics.executed, 12);
    assert_eq!(metrics.cache_hits + metrics.coalesced, 756);
    engine.submit(&plan, 10, move |event| {
        tx.send(Message::new(999, event)).unwrap()
    });
    drop(engine);
    assert!(matches!(
        rx.recv_timeout(LIMIT).unwrap().into_payload(),
        Event::Finished(Ok(((20, 20), (11, 13))))
    ));
    assert!(rx.recv_timeout(LIMIT).is_err());
}
#[test]
fn remote_timeout_finishes_once_and_discards_late_replies() {
    let (push, requests) = mpsc::channel();
    let mut g = Graph::<u32>::new("timeout").budget(LIMIT);
    let input = g.input();
    let a = g.stage(input, Stage::pure("cpu", |x| x + 2));
    let b = g.stage(
        input,
        Stage::request("remote", move |_, reply: Reply<u32>| {
            push.send(reply).unwrap()
        })
        .budget(Duration::from_millis(150)),
    );
    let output = g.join(a, b);
    let plan = g.compile(output);
    let engine = Engine::builder().workers(1).shards(2).build().unwrap();
    let (tx, rx) = mpsc::channel();
    engine.submit(&plan, 2, move |e| tx.send(e).unwrap());
    let reply = requests.recv_timeout(LIMIT).unwrap();
    assert!(
        matches!(rx.recv_timeout(LIMIT).unwrap(),Event::BudgetExceeded(m) if m.path=="timeout/remote")
    );
    assert!(
        matches!(rx.recv_timeout(LIMIT).unwrap(),Event::Finished(Err(Failure::Timeout(m))) if m.path=="timeout/remote")
    );
    reply.complete(Ok(42));
    assert!(rx.recv_timeout(LIMIT).is_err());
    assert_eq!(engine.metrics().failed, 1);
}
#[test]
fn recursive_forks_return_to_parent_scopes_even_on_immediate_drop() {
    let branch = || {
        Workshop::new("child").budget(LIMIT).parallel(
            Workshop::new("left").stage(Stage::new("inc", |n: u32| n + 1)),
            Workshop::new("right").stage(Stage::new("double", |n: u32| n * 2)),
        )
    };
    let plan = Dataflow::new("root")
        .budget(LIMIT)
        .parallel(branch(), branch())
        .compile();
    let (tx, rx) = mpsc::channel();
    Engine::builder()
        .workers(1)
        .shards(4)
        .build()
        .unwrap()
        .submit(&plan, ((1, 2), (3, 4)), move |e| tx.send(e).unwrap());
    let mut paths = vec![];
    loop {
        match rx.recv_timeout(LIMIT).unwrap() {
            Event::Measured(m) => paths.push(m.path),
            Event::Finished(Ok(((2, 4), (4, 8)))) => break,
            e => panic!("{e:?}"),
        }
    }
    assert_eq!(paths, ["root/child", "root/child", "root"]);
    assert!(rx.recv_timeout(LIMIT).is_err());
}

#[test]
fn tiny_kernels_share_dispatch_without_losing_node_accounting() {
    let engine = Engine::builder()
        .workers(1)
        .shards(2)
        .trace_capacity(10000)
        .build()
        .unwrap();
    let (tx, rx) = mpsc::channel();
    engine.submit(&tree(4096), 1, move |event| tx.send(event).unwrap());
    assert!(matches!(
        rx.recv_timeout(LIMIT),
        Ok(Event::Finished(Ok(8390656)))
    ));
    let stats = engine.metrics();
    assert_eq!(stats.executed, 8191);
    assert!(stats.batched_nodes > stats.batches && stats.batches > 0);
    assert_eq!(std::iter::from_fn(|| engine.try_trace()).count(), 8191);
}

#[test]
fn periodic_cost_spreads_across_shards_and_reductions_stay_local() {
    let mut g = Graph::<usize>::new("periodic");
    let input = g.input();
    let mut level = (0..8192)
        .map(|i| {
            let name = format!("leaf{i}");
            g.stage(input, Stage::new(name, move |x| x + i))
        })
        .collect::<Vec<_>>();
    while level.len() > 1 {
        level = level
            .as_chunks::<2>()
            .0
            .iter()
            .map(|v| {
                let pair = g.join(v[0], v[1]);
                g.stage(pair, Stage::pure("sum", |(a, b)| a + b))
            })
            .collect();
    }
    let engine = Engine::builder()
        .workers(4)
        .shards(4)
        .trace_capacity(16384)
        .build()
        .unwrap();
    let (tx, rx) = mpsc::channel();
    engine.submit(&g.compile(level[0]), 0, move |e| tx.send(e).unwrap());
    assert!(matches!(
        rx.recv_timeout(LIMIT),
        Ok(Event::Finished(Ok(33550336)))
    ));
    let mut counts = [0; 4];
    let mut owners = vec![usize::MAX; 8192];
    while let Some(trace) = engine.try_trace() {
        if let Some(index) = trace.path.strip_prefix("periodic/leaf") {
            let i = index.parse::<usize>().unwrap();
            owners[i] = trace.owner_shard;
            if i % 256 == 0 {
                counts[trace.owner_shard] += 1;
            }
        }
    }
    assert_eq!(counts, [8; 4]);
    assert!(owners.iter().all(|&owner| owner < 4));
    // The left child owns each reduction. Only a nonlocal right value crosses shards.
    fn crossings(mut owners: Vec<usize>) -> usize {
        let mut total = 0;
        while owners.len() > 1 {
            owners = owners
                .as_chunks::<2>()
                .0
                .iter()
                .map(|pair| {
                    total += usize::from(pair[0] != pair[1]);
                    pair[0]
                })
                .collect();
        }
        total
    }
    let old = crossings((0..8192).map(|i| i / 32 % 4).collect());
    let new = crossings(owners);
    assert!(new < old, "{new} remote edges, previously {old}");
}

#[test]
fn batch_failure_keeps_its_path_and_does_not_poison_the_next_submission() {
    let mut graph = Graph::<usize>::new("wide");
    let root = graph.input();
    let mut level = (0..513)
        .map(|i| {
            graph.stage(
                root,
                Stage::try_new(format!("leaf{i}"), move |v| {
                    if i == 3 && v == 0 {
                        Err("reject".to_string())
                    } else {
                        Ok(v)
                    }
                }),
            )
        })
        .collect::<Vec<_>>();
    while level.len() > 1 {
        level = level
            .chunks(2)
            .map(|v| {
                if v.len() == 1 {
                    return v[0];
                }
                let pair = graph.join(v[0], v[1]);
                graph.stage(pair, Stage::pure("sum", |(x, y)| x + y))
            })
            .collect();
    }
    let plan = graph.compile(level[0]);
    let engine = Engine::builder().workers(2).shards(2).build().unwrap();
    for i in [0, 1] {
        let (tx, rx) = mpsc::channel();
        engine.submit(&plan, i, move |e| tx.send(e).unwrap());
        match rx.recv_timeout(LIMIT).unwrap() {
            Event::Finished(Err(Failure::Stage { path, message })) if i == 0 => {
                assert_eq!(path, "wide/leaf3");
                assert_eq!(message, "reject");
            }
            Event::Finished(Ok(513)) if i == 1 => {}
            e => panic!("{e:?}"),
        }
        assert!(rx.recv_timeout(LIMIT).is_err());
    }
    assert_eq!(engine.metrics().failed, 1);
    assert_eq!(engine.metrics().completed, 1);
}

#[test]
fn memoized_graph_does_not_bypass_cache_under_load() {
    let mut graph = Graph::<u64>::new("warm");
    let root = graph.input();
    let mut nodes = (0..512)
        .map(|_| graph.stage(root, Stage::pure("leaf", |n| n + 1)))
        .collect::<Vec<_>>();
    while nodes.len() > 1 {
        nodes = nodes
            .as_chunks::<2>()
            .0
            .iter()
            .map(|p| {
                let pair = graph.join(p[0], p[1]);
                graph.stage(pair, Stage::pure("sum", |(a, b)| a + b))
            })
            .collect();
    }
    let plan = graph.compile(nodes[0]);
    let engine = Engine::builder()
        .workers(2)
        .shards(3)
        .cache_entries(1024)
        .build()
        .unwrap();
    for _ in 0..2 {
        let (tx, rx) = mpsc::channel();
        engine.submit(&plan, 2, move |e| tx.send(e).unwrap());
        assert!(matches!(
            rx.recv_timeout(LIMIT),
            Ok(Event::Finished(Ok(1536)))
        ));
    }
    let m = engine.metrics();
    assert_eq!((m.executed, m.cache_hits, m.batches), (1023, 1023, 0));
}
