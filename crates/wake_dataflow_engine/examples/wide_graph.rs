//! One submission, N distinct inputs, N-1 reductions. Optional probe handshake
//! keeps graph construction and reference evaluation out of process CPU samples.
#[cfg(not(target_arch = "wasm32"))]
fn main() {
    use std::{
        io::{self, Write},
        sync::{Arc, mpsc},
        time::{Duration, Instant},
    };
    use wake_dataflow_engine::{Engine, Event, Graph, Stage};
    let args = std::env::args().collect::<Vec<_>>();
    let n = args[1].parse::<usize>().unwrap();
    let shards = args[2].parse().unwrap();
    let rounds = args[3].parse::<usize>().unwrap();
    let probe = args.iter().any(|a| a == "--probe");
    let hotspot = args.iter().any(|a| a == "--hotspot");
    let skew = args.iter().any(|a| a == "--skew");
    let signal = |line: &str| {
        if probe {
            println!("{line}");
            io::stdout().flush().unwrap();
            io::stdin().read_line(&mut String::new()).unwrap();
        }
    };
    let input: Arc<[u64]> = (0..n as u64).collect();
    let kernel = move |mut x: u64| {
        // Concentrate the same total work on one stripe of the previous layout.
        let rounds = if hotspot {
            // Adversarial alignment for the four-shard, 128-wide block layout.
            // Concentrate arithmetic on one logical owner, keeping the DAG fixed.
            let block = x / 128;
            if block % 4 == (block / 8) % 4 {
                rounds * 4
            } else {
                0
            }
        } else if skew {
            if (x / 32).is_multiple_of(4) {
                rounds * 4
            } else {
                0
            }
        } else {
            rounds
        };
        for i in 1..=rounds {
            x = x.rotate_left(13).wrapping_mul(0x9e3779b185ebca87) ^ (i as u64);
        }
        x
    };
    let expected = input
        .iter()
        .copied()
        .map(kernel)
        .fold(0u64, u64::wrapping_add);
    let repeats = args
        .iter()
        .find_map(|s| s.strip_prefix("--repeat="))
        .map_or(1, |v| v.parse::<u64>().unwrap());
    if args.iter().any(|s| s == "--direct") {
        for _ in 0..repeats {
            signal("ready");
            let start = Instant::now();
            let value = std::thread::scope(|scope| {
                let jobs = input
                    .chunks(n.div_ceil(4))
                    .map(|chunk| {
                        scope.spawn(move || {
                            chunk
                                .iter()
                                .copied()
                                .map(kernel)
                                .fold(0u64, u64::wrapping_add)
                        })
                    })
                    .collect::<Vec<_>>();
                jobs.into_iter()
                    .map(|job| job.join().unwrap())
                    .fold(0u64, u64::wrapping_add)
            });
            let elapsed = start.elapsed();
            assert_eq!(value, expected);
            println!("{} {}", elapsed.as_nanos(), value);
            signal("done");
        }
        return;
    }
    let mut graph = Graph::<Arc<[u64]>>::new("wide");
    let source = graph.input();
    let mut level = (0..n)
        .map(|i| {
            graph.stage(
                source,
                Stage::new("leaf", move |v: Arc<[u64]>| kernel(v[i])),
            )
        })
        .collect::<Vec<_>>();
    while level.len() > 1 {
        level = level
            .chunks(2)
            .map(|chunk| {
                if chunk.len() == 1 {
                    return chunk[0];
                }
                let pair = graph.join(chunk[0], chunk[1]);
                graph.stage(
                    pair,
                    Stage::pure("sum", |(x, y): (u64, u64)| x.wrapping_add(y)),
                )
            })
            .collect();
    }
    let plan = graph.compile(level[0]);
    let engine = Engine::builder().workers(4).shards(shards).build().unwrap();
    for iteration in 1..=repeats {
        let (tx, rx) = mpsc::channel();
        signal("ready");
        let start = Instant::now();
        engine
            .try_submit(&plan, input.clone(), move |event| tx.send(event).unwrap())
            .unwrap();
        let Event::Finished(Ok(value)) = rx.recv_timeout(Duration::from_secs(60)).unwrap() else {
            panic!()
        };
        let elapsed = start.elapsed();
        assert_eq!(value, expected);
        assert_eq!(engine.metrics().executed, iteration * (2 * n as u64 - 1));
        println!("{} {}", elapsed.as_nanos(), value);
        if probe {
            eprintln!("migrated {}", engine.metrics().migrated_nodes);
        }
        signal("done");
    }
}
#[cfg(target_arch = "wasm32")]
fn main() {}
