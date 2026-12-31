//! Keep this probe source-compatible with the pre-V2 baseline.
use std::{hint::black_box, sync::Arc, time::Instant};
use wake_bundler::{BuildOptions, BuildRequest, BuildSession};
use wake_common::{Interner, MemoryFileSystem};
use wake_ecma_ast::SourceType;
use wake_ecma_parser::{ParseOptions, parse, parse_with};

fn measure(name: &str, n: usize, mut operation: impl FnMut() -> usize) {
    for iteration in 0..12 {
        let start = Instant::now();
        let value = black_box(operation());
        let ns = start.elapsed().as_nanos();
        if iteration >= 3 {
            println!("{name} {n} {ns} {value}")
        }
    }
}

fn main() {
    for scale in [1, 2, 4, 8] {
        let i = Interner::default();
        let n = 512 * scale;
        let text = format!("const v=<>{}</>;", "<i/>".repeat(n));
        measure("jsx", n, || {
            let result = parse_with(
                &text,
                &i,
                SourceType::Tsx,
                ParseOptions {
                    jsx_dev: true,
                    file_name: "v.tsx",
                    ..Default::default()
                },
            );
            assert!(!result.has_errors());
            black_box(result);
            text.len()
        });
        let d = 16 * scale;
        let text = format!(
            "const x=1;{}{}{}",
            "{".repeat(d),
            "x;".repeat(1024),
            "}".repeat(d)
        );
        let parsed = parse(&text, &i, SourceType::Module);
        assert!(!parsed.has_errors());
        measure("scope", d, || {
            parsed.module.with_ast(|a| {
                let sem = black_box(wake_ecma_semantic::analyze(a, &i));
                assert!(sem.references.iter().all(|r| r.resolved.is_some()));
                sem.references.len()
            })
        });
        let n = 128 * scale;
        let files = (0..n).map(|id| (format!("m{id}.js"), format!("console.log({id});")));
        let fs = Arc::new(MemoryFileSystem::from_files(files));
        fs.insert(
            "index.js",
            (0..n)
                .map(|id| format!("import './m{id}.js';\n"))
                .collect::<String>(),
        );
        let req = BuildRequest::new("index.js");
        let temp = tempfile::tempdir().unwrap();
        let opts = BuildOptions {
            persistent_cache: Some(temp.path().join("cache")),
            ..Default::default()
        };
        let mut initial = BuildSession::new(fs.clone(), opts.clone());
        assert!(!initial.build_current_ref(req.clone()).has_errors());
        drop(initial);
        measure("restore", n, || {
            let mut s = BuildSession::new(fs.clone(), opts.clone());
            let out = s.build_current_ref(req.clone());
            assert!(!out.has_errors() && out.cached_module_count > 0);
            out.bundle.len()
        });
        let mut s = BuildSession::new(fs.clone(), BuildOptions::default());
        let mut on = false;
        measure("config", n, || {
            on = !on;
            s = s.fork(
                fs.clone(),
                BuildOptions {
                    source_map: on,
                    ..Default::default()
                },
                None,
            );
            let out = s.build_current_ref(req.clone());
            assert!(!out.has_errors());
            assert_eq!(out.entry().source_map.is_some(), on);
            out.bundle.len()
        });
        let mut s = BuildSession::new(fs.clone(), BuildOptions::default());
        s.build_current_ref(req.clone());
        measure("clean", n, || s.build_current_ref(req.clone()).bundle.len());
    }
}
