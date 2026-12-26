use std::{
    sync::Arc,
    time::{Duration, Instant},
};
use wake_dataflow_engine::{Graph, Plan, Stage};

pub fn compile(
    n: usize,
    mode: &str,
    built: impl FnOnce(),
) -> (Plan<Arc<[u64]>, u64>, u64, u64, Duration) {
    assert!(n > 0);
    let mut graph = Graph::new("alloc");
    let source = graph.input();
    let shared = matches!(mode, "linear" | "fanout")
        .then(|| graph.stage(source, Stage::new("first", |v: Arc<[u64]>| v[0])));
    let mut expected = 0u64;
    let mut values = Vec::new();
    let mut nodes = Vec::new();
    let mut kernels = 0;
    let mut state = 0x1234_5678_9abc_def0u64;
    // Keep the original serial spine for comparison. The second fixture
    // exposes independent chains with random cross-chain dependencies.
    let stride = if mode == "random-wide" { 1024 } else { 1 };
    for i in 0..n {
        let (node, y) = match mode {
            "linear" => {
                let parent = nodes.pop().unwrap_or_else(|| shared.unwrap());
                (
                    graph.stage(parent, Stage::new("step", |x| x + 1)),
                    i as u64 + 1,
                )
            }
            "fanout" => (
                graph.stage(shared.unwrap(), Stage::new("leaf", move |x| x + i as u64)),
                i as u64,
            ),
            "random" | "random-wide" if i > 1 && i >= stride => {
                state ^= state << 13;
                state ^= state >> 7;
                state ^= state << 17;
                let j = state as usize % i;
                let pair = graph.join(nodes[j], nodes[i - stride]);
                (
                    graph.stage(
                        pair,
                        Stage::new("mix", |(x, y): (u64, u64)| x.rotate_left(7) ^ y),
                    ),
                    u64::rotate_left(values[j], 7) ^ values[i - stride],
                )
            }
            "diamond" => {
                let x = graph.stage(source, Stage::new("leaf", move |v: Arc<[u64]>| v[i]));
                let a = graph.stage(x, Stage::new("left", |x| x + 1));
                let b = graph.stage(x, Stage::new("right", |x| x * 3));
                let pair = graph.join(a, b);
                kernels += 3;
                (
                    graph.stage(pair, Stage::new("merge", |(a, b)| a ^ b)),
                    (i as u64 + 1) ^ (3 * i as u64),
                )
            }
            "wide" | "random" | "random-wide" => (
                graph.stage(source, Stage::new("leaf", move |v: Arc<[u64]>| v[i])),
                i as u64,
            ),
            _ => panic!("unknown shape"),
        };
        kernels += 1;
        nodes.push(node);
        values.push(y);
        if mode == "linear" {
            expected = y
        } else {
            expected = expected.wrapping_add(y);
        }
    }
    if matches!(mode, "linear" | "fanout") {
        kernels += 1;
    }
    drop(values);
    while nodes.len() > 1 {
        nodes = nodes
            .chunks(2)
            .map(|pair| {
                if pair.len() == 1 {
                    pair[0]
                } else {
                    let p = graph.join(pair[0], pair[1]);
                    kernels += 1;
                    graph.stage(
                        p,
                        Stage::pure("sum", |(x, y): (u64, u64)| x.wrapping_add(y)),
                    )
                }
            })
            .collect();
    }
    built();
    let start = Instant::now();
    let plan = graph.compile(nodes[0]);
    drop(nodes);
    (plan, expected, kernels, start.elapsed())
}
