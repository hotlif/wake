//! Generate the input first with `node fixtures/2k-modules/verify-project.mjs`.
//! See engineering/performance/NORTHSTAR-BASELINE.md for timing boundaries and the CI smoke test.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use criterion::{Criterion, criterion_group, criterion_main};
use wake_bundler::{BuildOptions, BuildRequest, BuildSession};
use wake_common::MemoryFileSystem;

const MODULES: usize = 2001;

fn sources(root: &Path, relative: &Path, files: &mut Vec<(PathBuf, String)>) {
    for entry in fs::read_dir(root.join(relative)).expect("generate Northstar first") {
        let entry = entry.unwrap();
        let path = relative.join(entry.file_name());
        if entry.file_type().unwrap().is_dir() {
            sources(root, &path, files);
        } else if path.extension().is_some_and(|ext| ext == "js") {
            files.push((
                Path::new("input").join(path),
                fs::read_to_string(entry.path()).unwrap(),
            ));
        }
    }
}

fn benchmark(c: &mut Criterion) {
    let root = std::env::var_os("WAKE_NORTHSTAR_INPUT").map_or_else(
        || Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/2k-modules/input"),
        PathBuf::from,
    );
    let mut files = Vec::new();
    sources(&root, Path::new("src"), &mut files);
    files.push((
        "input/entry.js".into(),
        fs::read_to_string(root.join("entry.js")).unwrap(),
    ));
    files.sort_unstable_by(|a, b| a.0.cmp(&b.0));
    assert_eq!(files.len(), MODULES);
    let production = BuildOptions {
        minify: true,
        tree_shaking: true,
        dead_module_elimination: true,
        ..Default::default()
    };
    // Keep the dev pair identical except for map generation. This measures the
    // bundler in isolation, without watcher coalescing or WebSocket delivery.
    let mut dev = BuildOptions {
        css_in_js: true,
        code_splitting: true,
        ..Default::default()
    };
    dev.jsx.development = true;
    let mapped = BuildOptions {
        source_map: true,
        ..dev.clone()
    };
    let request = BuildRequest::new("input/entry.js");
    let mut group = c.benchmark_group("northstar");
    group.sample_size(20);
    let mut dev_script = None;
    for (name, width, options) in [
        ("edit_config", 1, production.clone()),
        ("edit_16_operations", 16, production),
        ("dev_config", 1, dev),
        ("dev_config_map", 1, mapped),
    ] {
        let fs = Arc::new(MemoryFileSystem::from_files(files.clone()));
        let targets: Vec<_> = files
            .iter()
            .filter(|(path, _)| {
                if width == 1 {
                    path.ends_with("core/config.js")
                } else {
                    path.parent().is_some_and(|dir| dir.ends_with("api"))
                }
            })
            .take(width)
            .collect();
        assert_eq!(targets.len(), width);
        let paths: Vec<_> = targets.iter().map(|(path, _)| path.clone()).collect();
        let mut session = BuildSession::new(fs.clone(), options.clone());
        let initial = session.build_current(request.clone());
        assert!(initial.diagnostics.is_empty(), "{:?}", initial.diagnostics);
        assert_eq!(initial.module_count, MODULES);
        let mut revision = 0u64;
        let mut edit = |session: &mut BuildSession, restore: bool| {
            revision += 1;
            for (path, original) in &targets {
                let source = if restore {
                    original.clone()
                } else if width == 1 {
                    original.replace("2026.8", &format!("2026.{}", revision + 8))
                } else {
                    original.replace("/v1/", &format!("/v{:08}/", revision + 1))
                };
                fs.insert(path, source);
            }
            let loads = session.load_exec_count();
            let resolves = session.resolve_exec_count();
            let links = session.link_plan_reuse_count();
            let topology = session.topology_reuse_count();
            let req = request.clone();
            let start = Instant::now();
            session.invalidate_paths(&paths, false);
            let output = session.build_current_ref(req);
            let elapsed = start.elapsed();
            assert!(output.diagnostics.is_empty(), "{:?}", output.diagnostics);
            assert_eq!(output.updated_module_count, width);
            assert_eq!(output.cached_module_count, MODULES - width);
            assert_eq!(session.load_exec_count() - loads, width as u64);
            assert_eq!(session.resolve_exec_count(), resolves);
            assert_eq!(session.topology_reuse_count() - topology, 1);
            assert_eq!(session.link_plan_reuse_count() - links, 1);
            elapsed
        };
        // The first edit and the rollback must agree with independent builds.
        edit(&mut session, false);
        let cold = BuildSession::new(fs.clone(), options.clone()).build_current(request.clone());
        assert!(cold.diagnostics.is_empty());
        assert!(cold.bundle != initial.bundle);
        let hot = session.build_current_ref(request.clone());
        assert!(hot.bundle == cold.bundle);
        assert_eq!(hot.entry().source_map.is_some(), options.source_map);
        assert!(hot.entry().source_map == cold.entry().source_map);
        if options.jsx.development {
            if let Some(script) = dev_script.take() {
                assert!(hot.bundle == script, "maps changed the development script");
            } else {
                dev_script = Some(hot.bundle.clone());
            }
        }
        edit(&mut session, true);
        let restored = session.build_current_ref(request.clone());
        assert!(restored.bundle == initial.bundle);
        assert!(restored.entry().source_map == initial.entry().source_map);

        group.bench_function(name, |b| {
            b.iter_custom(|iterations| {
                (0..iterations)
                    .map(|_| edit(&mut session, false))
                    .sum::<Duration>()
            })
        });
    }
    group.finish();
}

criterion_group!(benches, benchmark);
criterion_main!(benches);
