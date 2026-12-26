//! Compare scheduling on identical independent JS modules. This deliberately
//! excludes graph discovery, linking and publication. Run in release mode.
use std::{sync::Arc, thread, time::Instant};
use wake_compiler_core::{
    CompilerBackend, CompilerEmission, LifetimeMode, MapMode, ModuleFinalizeFacts,
    OptimizeLinkFacts, OptimizeOptions, ParseInput, SourceType, TransformEdits,
};
use wake_dataflow_engine::worker::Executor;

fn compile(backend: &CompilerBackend, sources: &[String]) -> Vec<CompilerEmission> {
    let options = OptimizeOptions::bundled_commonjs();
    sources
        .iter()
        .map(|source| {
            let parsed = backend
                .parse_module(ParseInput::new(source, SourceType::Module))
                .unwrap();
            assert!(!parsed.has_errors());
            let module = backend
                .optimize_module(
                    &parsed,
                    &options,
                    &OptimizeLinkFacts::default(),
                    &TransformEdits::default(),
                    LifetimeMode::OneShot,
                )
                .unwrap();
            backend
                .emit_module_once(module, &ModuleFinalizeFacts::default(), MapMode::None)
                .unwrap()
        })
        .collect()
}

fn main() {
    let mut args = std::env::args()
        .skip(1)
        .map(|s| s.parse::<usize>().unwrap());
    let n = args.next().unwrap_or(10000);
    let workers = args.next().unwrap_or(4);
    let rounds = args.next().unwrap_or(6);
    assert!(n >= workers && workers > 0 && rounds > 0);
    let sources = Arc::new(
        (0..n)
            .map(|i| format!("console.log('node-{i}-revision-0');"))
            .collect::<Vec<_>>(),
    );
    let backend = CompilerBackend::new();
    let pool = Executor::new(workers);
    let mut reference = None;
    // Rotate the first method and omit the first complete warmup cycle.
    for round in 0..=rounds {
        for step in 0..4 {
            let mode = (round + step) % 4;
            let width = n.div_ceil(workers * 8);
            let start = Instant::now();
            let blocks = match mode {
                0 => sources
                    .chunks(width)
                    .map(|chunk| compile(&backend, chunk))
                    .collect(),
                1 => thread::scope(|scope| {
                    let handles = sources
                        .chunks(width * 8)
                        .map(|group| {
                            let compiler = &backend;
                            scope.spawn(move || {
                                group
                                    .chunks(width)
                                    .map(|c| compile(compiler, c))
                                    .collect::<Vec<_>>()
                            })
                        })
                        .collect::<Vec<_>>();
                    handles
                        .into_iter()
                        .flat_map(|h| h.join().unwrap())
                        .collect()
                }),
                _ => pool.fan_out(|submit| {
                    let size = if mode == 2 { width } else { 1 };
                    for i in (0..n).step_by(size) {
                        let input = sources.clone();
                        let compiler = backend.clone();
                        submit(move || compile(&compiler, &input[i..(i + size).min(n)]));
                    }
                }),
            };
            let ns = start.elapsed().as_nanos();
            let codes = blocks
                .iter()
                .flatten()
                .map(|x| x.code())
                .collect::<Vec<_>>();
            assert_eq!(codes.len(), n);
            let expected = reference
                .get_or_insert_with(|| codes.iter().map(|x| x.to_string()).collect::<Vec<_>>());
            assert_eq!(&codes, expected);
            if round > 0 {
                println!(
                    "{n},{workers},{round},{},{},{ns}",
                    ["serial", "scoped", "flow", "per_module"][mode],
                    blocks.len()
                );
            }
        }
    }
}
