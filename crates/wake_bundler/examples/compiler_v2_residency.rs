//! Replay a fixed filesystem. Run without stage-profile for timings and
//! separately with stage-profile for the process-wide Rust allocation meter.
use std::{
    hash::{DefaultHasher, Hash, Hasher},
    path::PathBuf,
    sync::Arc,
    time::Instant,
};
use wake_bundler::{BuildOptions, BuildRequest, BuildSession};
use wake_common::MemoryFileSystem;

#[cfg(feature = "stage-profile")]
#[path = "compiler_v2_work/meter.rs"]
mod meter;

fn main() {
    let mut args = std::env::args().skip(1);
    let case = args.next().expect("rotate | replace | types");
    let n: usize = args.next().unwrap().parse().unwrap();
    let edits: usize = args.next().unwrap().parse().unwrap();
    assert!(n > 0);
    let fs = Arc::new(MemoryFileSystem::default());
    // Replace one dependency or a whole layer, without growing the filesystem.
    let width = if case == "replace" { n } else { 1 };
    let files = if case == "replace" { 3 * n } else { n };
    let index = |i: usize| {
        let first = (i * width) % files;
        (first..first + width)
            .map(|id| format!("import './m{id}.js';"))
            .collect::<String>()
    };
    let (entry, changed) = match case.as_str() {
        "rotate" | "replace" => {
            let extra_statements = if case == "rotate" { 24 } else { 0 };
            for i in 0..files {
                let mut code = format!("console.log('mod-{i}!');");
                for j in 0..extra_statements {
                    code.push_str(&format!("console.log({j});"));
                }
                fs.insert(format!("m{i}.js"), code);
            }
            fs.insert("index.js", index(0));
            ("index.js", "index.js")
        }
        "types" => {
            let mut main = String::new();
            for i in 0..n {
                main.push_str(&format!("export {{v{i}}} from './m{i}';\n"));
                fs.insert(
                    format!("m{i}.ts"),
                    format!("import type {{T}} from './t{i}'; export const v{i}:T={i};"),
                );
                fs.insert(format!("t{i}.ts"), "export type T=number;");
            }
            fs.insert("index.ts", main);
            ("index.ts", "t0.ts")
        }
        _ => panic!("expected rotate, replace or types"),
    };
    let req = BuildRequest::new(entry);
    let paths = [PathBuf::from(changed)];
    let mut session = BuildSession::new(fs.clone(), BuildOptions::default());
    let mut hash = DefaultHasher::new();
    println!("case,size,step,ns,evaluations,released,hash,allocations,live,peak");
    for step in 0..=edits {
        if step > 0 {
            if case != "types" {
                fs.insert(changed, index(step));
            } else {
                fs.insert(
                    changed,
                    format!("export type T=number; export type Extra={step};"),
                );
            }
        }
        #[cfg(feature = "stage-profile")]
        meter::start();
        let start = Instant::now();
        if step > 0 {
            session.invalidate_paths(&paths, false);
        }
        let output = session.build_current_ref(req.clone());
        let ns = start.elapsed().as_nanos();
        #[cfg(feature = "stage-profile")]
        let (allocations, live, peak) = meter::read();
        #[cfg(not(feature = "stage-profile"))]
        let (allocations, live, peak) = (0, 0, 0);
        assert!(!output.has_errors(), "{:?}", output.diagnostics);
        if case != "types" {
            assert!(
                output
                    .entry()
                    .code
                    .contains(&format!("mod-{}!", (step * width) % files))
            );
        } else {
            assert!(output.entry().code.contains(&format!("v{}", n - 1)));
        }
        output.entry().code.hash(&mut hash);
        let report = session.last_execution();
        println!(
            "{case},{n},{step},{ns},{},{},{},{allocations},{live},{peak}",
            report.type_evaluations,
            report.released_cache,
            hash.finish()
        );
    }
}
