//! Same graphs as allocations, without the instrumented allocator.
#[cfg(all(feature = "parallel", not(target_arch = "wasm32")))]
#[path = "support/shapes.rs"]
mod shapes;
#[cfg(all(feature = "parallel", not(target_arch = "wasm32")))]
fn main() {
    use std::{
        io::{self, Write},
        sync::{Arc, mpsc},
        time::{Duration, Instant},
    };
    use wake_dataflow_engine::{Engine, Event};
    let args = std::env::args().collect::<Vec<_>>();
    let n = args[1].parse::<usize>().unwrap();
    let runs = args[3].parse::<u64>().unwrap();
    let engine = Engine::builder().workers(4).shards(4).build().unwrap();
    let input: Arc<[u64]> = (0..n as u64).collect();
    let started = Instant::now();
    let mut build = Duration::ZERO;
    let (plan, expected, kernels, compile) =
        shapes::compile(n, &args[2], || build = started.elapsed());
    if args.iter().any(|s| s == "--phases") {
        eprintln!("{} {}", build.as_nanos(), compile.as_nanos());
    }
    let signal = |label: &str| {
        if args.iter().any(|s| s == "--probe") {
            println!("{label}");
            io::stdout().flush().unwrap();
            io::stdin().read_line(&mut String::new()).unwrap();
        }
    };
    for i in 1..=runs {
        let (tx, rx) = mpsc::channel();
        signal("ready");
        let start = Instant::now();
        engine
            .try_submit(&plan, input.clone(), move |event| tx.send(event).unwrap())
            .unwrap();
        let Event::Finished(Ok(value)) = rx.recv_timeout(Duration::from_secs(90)).unwrap() else {
            panic!()
        };
        let ns = start.elapsed().as_nanos();
        assert_eq!(value, expected);
        assert_eq!(engine.metrics().executed, i * kernels);
        println!("{ns} {value}");
        signal("done");
    }
}
#[cfg(any(not(feature = "parallel"), target_arch = "wasm32"))]
fn main() {}
