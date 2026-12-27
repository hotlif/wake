//! Run separately from timing benchmarks. Counts allocations across all threads.
#[cfg(all(feature = "parallel", not(target_arch = "wasm32")))]
#[path = "support/shapes.rs"]
mod shapes;
#[cfg(all(feature = "parallel", not(target_arch = "wasm32")))]
mod native {
    use std::{
        alloc::{GlobalAlloc, Layout, System},
        sync::{
            Arc,
            atomic::{AtomicUsize, Ordering::Relaxed},
            mpsc,
        },
        time::{Duration, Instant},
    };
    use wake_dataflow_engine::{Engine, Event};
    static LIVE: AtomicUsize = AtomicUsize::new(0);
    static PEAK: AtomicUsize = AtomicUsize::new(0);
    static CALLS: AtomicUsize = AtomicUsize::new(0);
    static BYTES: AtomicUsize = AtomicUsize::new(0);
    struct Meter;
    // SAFETY: all allocation requests are forwarded unchanged to System.
    // Counters do not allocate or otherwise reenter this allocator.
    unsafe impl GlobalAlloc for Meter {
        unsafe fn alloc(&self, l: Layout) -> *mut u8 {
            let p = unsafe { System.alloc(l) };
            if !p.is_null() {
                CALLS.fetch_add(1, Relaxed);
                BYTES.fetch_add(l.size(), Relaxed);
                PEAK.fetch_max(LIVE.fetch_add(l.size(), Relaxed) + l.size(), Relaxed);
            }
            p
        }
        unsafe fn dealloc(&self, p: *mut u8, l: Layout) {
            LIVE.fetch_sub(l.size(), Relaxed);
            unsafe { System.dealloc(p, l) }
        }
    }
    #[global_allocator]
    static ALLOC: Meter = Meter;
    pub fn run() {
        let args: Vec<_> = std::env::args().collect();
        let n = args[1].parse::<usize>().unwrap();
        let mode = args[2].as_str();
        let runs = args[3].parse::<usize>().unwrap();
        let engine = Engine::builder().workers(4).shards(4).build().unwrap();
        let input: Arc<[u64]> = (0..n as u64).collect();
        println!("mode n iteration us calls bytes live peak");
        let base = LIVE.load(Relaxed);
        PEAK.store(base, Relaxed);
        let start = Instant::now();
        let profile = args.iter().any(|s| s == "--phases");
        let (plan, expected, kernels, compile) = super::shapes::compile(n, mode, || {
            if profile {
                let live = LIVE.load(Relaxed);
                let peak = PEAK.swap(live, Relaxed);
                println!(
                    "{mode} {n} graph {} - - {} {}",
                    start.elapsed().as_micros(),
                    live.saturating_sub(base),
                    peak.saturating_sub(base)
                );
            }
        });
        println!(
            "{mode} {n} plan {} - - {} {}",
            compile.as_micros(),
            LIVE.load(Relaxed).saturating_sub(base),
            PEAK.load(Relaxed).saturating_sub(base)
        );
        for i in 0..runs {
            let (tx, rx) = mpsc::channel();
            let before = LIVE.load(Relaxed);
            PEAK.store(before, Relaxed);
            let calls = CALLS.load(Relaxed);
            let bytes = BYTES.load(Relaxed);
            let start = Instant::now();
            engine
                .try_submit(&plan, input.clone(), move |e| tx.send(e).unwrap())
                .unwrap();
            let Event::Finished(Ok(value)) = rx.recv_timeout(Duration::from_secs(90)).unwrap()
            else {
                panic!()
            };
            let us = start.elapsed().as_micros();
            assert_eq!(value, expected);
            assert_eq!(engine.metrics().executed, (i as u64 + 1) * kernels);
            while engine.metrics().in_flight > 0 {
                assert!(start.elapsed() < Duration::from_secs(90));
                std::thread::yield_now();
            }
            drop(rx);
            println!(
                "{mode} {n} {i} {us} {} {} {} {}",
                CALLS.load(Relaxed) - calls,
                BYTES.load(Relaxed) - bytes,
                LIVE.load(Relaxed).saturating_sub(base),
                PEAK.load(Relaxed).saturating_sub(before)
            );
        }
    }
}
fn main() {
    #[cfg(all(feature = "parallel", not(target_arch = "wasm32")))]
    native::run();
}
