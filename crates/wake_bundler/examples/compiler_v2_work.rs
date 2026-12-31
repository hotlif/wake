//! Compare forced and adaptive validation on one deterministic edit history.
//! Rebuild with --features stage-profile to collect work separately from time.
use serde_json::json;
use std::{path::PathBuf, sync::Arc, time::Instant};
use wake_bundler::{BuildOptions, BuildRequest, BuildSession, ExecutionMode};
use wake_common::MemoryFileSystem;

#[cfg(feature = "stage-profile")]
#[path = "compiler_v2_work/meter.rs"]
mod meter;

fn probe(mode: ExecutionMode, n: usize, bytes: usize, edits: usize) {
    let input = |id, rev| format!("console.log('node-{id}-v{rev}-{}');", "x".repeat(bytes));
    let files = (0..n).map(|id| (format!("m{id}.js"), input(id, 0)));
    let fs = Arc::new(MemoryFileSystem::from_files(files));
    fs.insert(
        "index.js",
        (0..n)
            .map(|id| format!("import './m{id}.js';\n"))
            .collect::<String>(),
    );
    let req = BuildRequest::new("index.js");
    let mut session = BuildSession::new(
        fs.clone(),
        BuildOptions {
            module_hot: true,
            code_splitting: true,
            tree_shaking: true,
            ..Default::default()
        },
    );
    session.set_execution_mode(mode);
    let mut old = None;
    for step in 0..=edits {
        let broad = step > 0 && step % 5 == 0;
        let count = if step == 0 {
            0
        } else if broad {
            n * 4 / 5
        } else {
            1
        };
        let paths: Vec<_> = (0..count)
            .map(|i| {
                let p = PathBuf::from(format!("m{i}.js"));
                fs.insert(&p, input(i, step));
                p
            })
            .collect();
        #[cfg(feature = "stage-profile")]
        {
            wake_bundler::work::take();
            meter::start();
        }
        let start = Instant::now();
        if step != 0 {
            session.invalidate_paths(&paths, false);
        }
        let (output, lazy) = session.build_for_dev_server_shared(req.clone());
        let ns = start.elapsed().as_nanos();
        assert!(!output.has_errors(), "{:?}", output.diagnostics);
        let first = Instant::now();
        let code = lazy
            .as_ref()
            .map_or_else(|| output.entry().code.as_str(), |d| d.code());
        let visible = first.elapsed().as_nanos();
        #[cfg(feature = "stage-profile")]
        let (allocations, live, peak) = meter::read();
        assert!(code.contains(&format!("node-0-v{step}-")));
        let report = session.last_execution();
        if count > 0 {
            assert_eq!(report.emitted, count);
        }
        let mut row = json!({"mode":format!("{mode:?}"),"reason":format!("{:?}",report.reason),
            "step":step,"paths":count,"ns":ns,"visible_ns":visible,"js":code.len(),
            "hash":xxhash_rust::xxh3::xxh3_64(code.as_bytes()),"loads":report.loads,"resolutions":report.resolutions,
            "emitted":report.emitted,"tasks":report.tasks,"typeChecks":report.type_evaluations,
            "retainedOldJs":old.as_ref().map_or(0,|(_,_,len)|*len)});
        #[cfg(feature = "stage-profile")]
        {
            let w = wake_bundler::work::take();
            row["work"] = json!({"read":w.read_bytes,"parsed":w.parsed,"edges":w.parsed_edges,
                "linkQueries":w.link_lookups,"changedFactories":w.factory_bytes,"assembled":w.assembled_bytes,
                "copied":w.copied_bytes,"compile_ns":w.compile_ns,"publish_ns":w.publish_ns,
                "allocations":allocations,"live":live,"peak":peak});
        }
        // Force a single complete contiguous response and verify it independently.
        let mut response = Vec::with_capacity(code.len());
        if let Some(d) = &lazy {
            d.write_to(&mut response).unwrap();
        } else {
            response.extend_from_slice(code.as_bytes());
        }
        assert_eq!(code.as_bytes(), response);
        row["delivered"] = json!(response.len());
        println!("{row}");
        if step == 0 {
            old = Some((output, lazy, response.len()));
        } else if step == edits / 2 {
            old = None;
        }
    }
}
fn main() {
    let mut args = std::env::args().skip(1);
    let mut arg = |default| {
        args.next()
            .map(|s| s.parse::<usize>().unwrap())
            .unwrap_or(default)
    };
    let n = arg(1024);
    let bytes = arg(128);
    let edits = arg(25);
    for mode in [
        ExecutionMode::Dense,
        ExecutionMode::Sparse,
        ExecutionMode::Adaptive,
    ] {
        probe(mode, n, bytes, edits);
    }
}
