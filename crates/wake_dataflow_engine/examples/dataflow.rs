//! Release probe of scheduling, fan-out, and completion with no filesystem work.
#[cfg(not(target_arch = "wasm32"))]
fn main() {
    use std::{
        sync::mpsc,
        time::{Duration, Instant},
    };
    use wake_dataflow_engine::{Engine, Event, Graph, Stage};
    fn kernel(mut x: u64) -> u64 {
        for i in 1..12_000 {
            x = x.rotate_left(13).wrapping_mul(0x9e3779b185ebca87) ^ i;
        }
        x
    }
    let mut g = Graph::<u64>::new("probe");
    let a = g.stage(g.input(), Stage::pure("a", kernel));
    let b = g.stage(g.input(), Stage::pure("b", |x| kernel(!x)));
    let pair = g.join(a, b);
    let output = g.stage(pair, Stage::pure("combine", |(a, b)| a ^ b));
    let plan = g.compile(output);
    let mut previous = None;
    for workers in [1, 4, 4, 1, 1, 4] {
        let engine = Engine::builder()
            .workers(workers)
            .shards(workers)
            .build()
            .unwrap();
        let (tx, rx) = mpsc::channel();
        let start = Instant::now();
        for i in 0..10000 {
            let tx = tx.clone();
            engine
                .try_submit(&plan, i, move |e| {
                    if let Event::Finished(r) = e {
                        tx.send((i, r.unwrap())).unwrap()
                    }
                })
                .unwrap();
        }
        let mut outputs = vec![None; 10000];
        for _ in 0..10000 {
            let (i, v) = rx.recv_timeout(Duration::from_secs(30)).unwrap();
            assert!(outputs[i as usize].replace(v).is_none());
        }
        let elapsed = start.elapsed();
        let stats = engine.metrics();
        assert_eq!(stats.executed, 30000);
        if let Some(last) = previous.replace(outputs) {
            assert_eq!(previous.as_ref().unwrap(), &last);
        }
        println!(
            "workers={workers} elapsed_ms={:.1} kernel_time_ms={:.1} mean_busy_workers={:.2}",
            elapsed.as_secs_f64() * 1000.,
            stats.execution_nanos as f64 / 1e6,
            stats.execution_nanos as f64 / elapsed.as_nanos() as f64
        );
    }
}
#[cfg(target_arch = "wasm32")]
fn main() {}
