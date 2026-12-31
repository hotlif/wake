//! Replay each edit against a fresh, cache-free build and independent invariants.
use std::{path::PathBuf, sync::Arc};
use wake_bundler::{BuildOptions, BuildOutput, BuildRequest, BuildSession};
use wake_common::MemoryFileSystem;

fn equivalent(hot: &BuildOutput, cold: &BuildOutput, step: usize) {
    let diag = |o: &BuildOutput| {
        o.diagnostics
            .iter()
            .map(|d| format!("{d:?}"))
            .collect::<Vec<_>>()
    };
    assert_eq!(diag(hot), diag(cold), "diagnostics at {step}");
    assert_eq!(hot.module_count, cold.module_count, "modules at {step}");
    assert_eq!(hot.bundle, cold.bundle, "entry at {step}");
    assert_eq!(hot.chunks.len(), cold.chunks.len(), "chunks at {step}");
    for (a, b) in hot.chunks.iter().zip(&cold.chunks) {
        assert_eq!(
            (&a.file_name, &a.code, &a.source_map),
            (&b.file_name, &b.code, &b.source_map),
            "chunk at {step}"
        );
    }
    assert_eq!(hot.assets.len(), cold.assets.len());
    for (a, b) in hot.assets.iter().zip(&cold.assets) {
        assert_eq!(
            (&a.file_name, &a.bytes),
            (&b.file_name, &b.bytes),
            "asset at {step}"
        );
    }
}

#[test]
fn star_collision_is_retracted_and_identical_origins_are_valid() {
    let fs = Arc::new(MemoryFileSystem::from_files([
        ("index.js", "import {x} from './barrel';console.log(x);"),
        ("barrel.js", "export * from './a';export * from './b';"),
        ("a.js", "export const x=1;"),
    ]));
    for plan in [
        Some(ExecutionMode::Dense),
        Some(ExecutionMode::Sparse),
        Some(ExecutionMode::Adaptive),
        None,
    ] {
        let options = BuildOptions::default();
        let req = BuildRequest::new("index.js");
        let mut session = BuildSession::new(fs.clone(), options.clone());
        for (step, (src, error)) in [
            ("export const y=2;", false),
            ("export const x=2;", true),
            ("export const y=2;", false),
            ("export {x} from './a';", false),
            ("import {x as y} from './a'; export {y as x};", false),
        ]
        .into_iter()
        .enumerate()
        {
            session.set_execution_mode(plan.unwrap_or(if step % 2 == 0 {
                ExecutionMode::Dense
            } else {
                ExecutionMode::Sparse
            }));
            fs.insert("b.js", src);
            session.invalidate_paths(&[PathBuf::from("b.js")], false);
            let hot = session.build_current_ref(req.clone());
            let cold = BuildSession::new(fs.clone(), options.clone()).build_current(req.clone());
            equivalent(hot, &cold, step);
            assert_eq!(hot.has_errors(), error, "step {step} {:?}", hot.diagnostics);
            if error {
                let d = hot.diagnostics.iter().find(|d| d.is_error()).unwrap();
                assert_eq!(d.code.as_deref(), Some("WAKE_AMBIGUOUS_EXPORT"));
                assert_eq!(d.path.as_deref(), Some("index.js"));
            }
        }
    }
}

#[test]
fn type_only_file_change_cannot_be_skipped() {
    let fs = Arc::new(MemoryFileSystem::from_files([
        (
            "index.ts",
            "import type {T} from './type';export const value:T=42;",
        ),
        ("type.ts", "export type T=number;"),
    ]));
    let mut session = BuildSession::new(fs.clone(), BuildOptions::default());
    let req = BuildRequest::new("index.ts");
    assert!(!session.build_current_ref(req.clone()).has_errors());
    fs.insert("type.ts", "export type T=string;");
    session.invalidate_paths(&["type.ts".into()], false);
    let hot = session.build_current_ref(req.clone());
    assert!(hot.has_errors(), "type-only signature edit missed");
    equivalent(
        hot,
        &BuildSession::new(fs, BuildOptions::default()).build_current(req),
        1,
    );
}

use wake_bundler::{ExecutionMode, PlanReason};
use wake_common::OsFileSystem;

#[test]
fn replay_resolves_missing_candidates_and_retracts_cycles() {
    use std::fs;
    for plan in [
        Some(ExecutionMode::Dense),
        Some(ExecutionMode::Sparse),
        Some(ExecutionMode::Adaptive),
        None,
    ] {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let main = root.join("main.js");
        let js = root.join("value.js");
        let ts = root.join("value.ts");
        let backup = root.join("other.ts");
        let entry = "import './value';import './a';";
        fs::write(&main, entry).unwrap();
        fs::write(&js, "console.log('low')").unwrap();
        fs::write(root.join("a.js"), "import './b';console.log('cycle-A')").unwrap();
        fs::write(root.join("b.js"), "import './a';console.log('cycle-B')").unwrap();
        let opts = BuildOptions {
            source_map: true,
            dead_module_elimination: true,
            tree_shaking: true,
            ..Default::default()
        };
        let mut session = BuildSession::new(Arc::new(OsFileSystem), opts.clone());
        for step in 0..8 {
            let mode = plan.unwrap_or(if step % 2 == 0 {
                ExecutionMode::Dense
            } else {
                ExecutionMode::Sparse
            });
            session.set_execution_mode(mode);
            match step {
                0 => {}
                1 | 3 => {
                    fs::write(&ts, "console.log('high')").unwrap();
                    session.invalidate_paths(std::slice::from_ref(&ts), true);
                }
                2 => {
                    fs::remove_file(&ts).unwrap();
                    session.invalidate_paths(std::slice::from_ref(&ts), true);
                }
                4 => {
                    fs::rename(&ts, &backup).unwrap();
                    session.invalidate_paths(&[ts.clone(), backup.clone()], true);
                }
                5 => {
                    fs::rename(&backup, &ts).unwrap();
                    session.invalidate_paths(&[backup.clone(), ts.clone()], true);
                }
                _ => {
                    fs::write(
                        &main,
                        if step == 6 {
                            "import './value';"
                        } else {
                            entry
                        },
                    )
                    .unwrap();
                    session.invalidate_paths(std::slice::from_ref(&main), false);
                }
            }
            let req = BuildRequest::new(&main);
            let cold =
                BuildSession::new(Arc::new(OsFileSystem), opts.clone()).build_current(req.clone());
            let out = session.build_current_ref(req);
            assert!(!out.has_errors(), "{step} {:?}", out.diagnostics);
            equivalent(out, &cold, step);
            assert_eq!(out.bundle.contains("high"), matches!(step, 1 | 3 | 5..=7));
            assert_eq!(out.bundle.contains("cycle-A"), step != 6);
            assert_eq!(out.bundle.contains("cycle-B"), step != 6);
            let report = session.last_execution();
            if step != 0 && mode != ExecutionMode::Adaptive {
                assert_eq!(report.selected, mode);
            }
        }
    }
}

#[test]
fn budget_makes_progress_and_planner_accounts_for_real_work() {
    let files = (0..96).map(|i| (format!("m{i}.js"), format!("console.log({i});")));
    let fs = Arc::new(MemoryFileSystem::from_files(files));
    fs.insert(
        "index.js",
        (0..96)
            .map(|i| format!("import './m{i}.js';"))
            .collect::<String>(),
    );
    let mut session = BuildSession::new(fs.clone(), BuildOptions::default());
    session.set_optimizer_budget(Some(1));
    let req = BuildRequest::new("index.js");
    let out = session.build_current_ref(req.clone());
    assert!(!out.has_errors());
    assert_eq!(session.last_execution().selected, ExecutionMode::Dense);
    assert_eq!(session.last_execution().largest_batch, 1);
    assert!(session.last_execution().oversized_tasks >= 97);
    fs.insert("m1.js", "console.log(101);");
    session.invalidate_paths(&["m1.js".into()], false);
    assert!(
        session
            .build_current_ref(req.clone())
            .bundle
            .contains("101")
    );
    let report = session.last_execution();
    assert_eq!(report.selected, ExecutionMode::Sparse);
    assert_eq!((report.loads, report.emitted), (1, 1));
    session.build_current_ref(req.clone());
    assert_eq!(session.last_execution().reason, PlanReason::Unchanged);
    assert_eq!(session.last_execution().loads, 0);
    let paths: Vec<_> = (0..96).map(|i| PathBuf::from(format!("m{i}.js"))).collect();
    let next = session.invalidate_paths(&paths, false);
    assert_eq!(session.last_execution().generation, next - 1);
    session.build_current_ref(req);
    assert_eq!(session.last_execution().generation, next);
    assert_eq!(session.last_execution().events, paths.len());
    assert_eq!(session.last_execution().selected, ExecutionMode::Sparse);
    assert_eq!(session.last_execution().resolutions, 0);
}

#[test]
fn seeded_replay_with_binding_undo_redo_and_target_changes() {
    use wake_transform_ecma_env::{BrowserTarget, TargetEnv};
    let fs = Arc::new(MemoryFileSystem::from_files([(
        "dep.js",
        "module.exports={n:123};",
    )]));
    let mut options = BuildOptions {
        minify: true,
        tree_shaking: true,
        source_map: true,
        ..Default::default()
    };
    let req = BuildRequest::new("index.js");
    let mut session = BuildSession::new(fs.clone(), options.clone());
    let mut seed = 97u32;
    let mut history = Vec::new();
    let mut runner = String::new();
    for step in 0..96 {
        seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
        let value = match step % 6 {
            4 => history[step - 2], // undo
            5 => history[step - 2], // redo
            _ => seed % 100,
        };
        history.push(value);
        let body = "return require('./dep')?.n;";
        let shadow = value % 2 == 0;
        let text = if shadow {
            format!("function read(require){{{body}}}console.log(read(()=>({{n:{value}}})));")
        } else {
            format!("function read(){{{body}}} console.log(read()+{value});")
        };
        fs.insert("index.js", text);
        match step % 24 {
            0 => session = BuildSession::new(fs.clone(), options.clone()),
            7 | 17 => {
                options.target_env = if step % 24 == 7 {
                    TargetEnv::new(vec![BrowserTarget::new("chrome", "76")])
                } else {
                    TargetEnv::default()
                };
                session = session.fork(fs.clone(), options.clone(), None);
            }
            13 => {
                session.invalidate_filesystem();
            }
            _ => {
                session.invalidate_paths(&["index.js".into()], false);
            }
        }
        session.set_execution_mode(
            [
                ExecutionMode::Sparse,
                ExecutionMode::Dense,
                ExecutionMode::Adaptive,
            ][step % 3],
        );
        let fresh = BuildSession::new(fs.clone(), options.clone()).build_current(req.clone());
        let out = session.build_current_ref(req.clone());
        equivalent(out, &fresh, step);
        assert!(!out.has_errors(), "step {step} {:?}", out.diagnostics);
        assert_eq!(
            out.module_count,
            if shadow { 1 } else { 2 },
            "binding at {step}"
        );
        let expected = if shadow { value } else { 123 + value };
        let source = serde_json::to_string(&out.bundle).unwrap();
        runner += &format!(
            "{{const seen=[];new Function('console',{source})({{log:v=>seen.push(v)}});if(seen.length!==1 || seen[0]!=={expected})throw Error('step {step} got '+seen)}}\n"
        );
    }
    // One Node process checks runtime semantics of all generations, including lowered targets.
    if std::process::Command::new("node")
        .arg("--version")
        .output()
        .is_ok()
    {
        let dir = tempfile::tempdir().unwrap();
        let script = dir.path().join("replay.cjs");
        std::fs::write(&script, runner).unwrap();
        assert!(
            std::process::Command::new("node")
                .arg(script)
                .status()
                .unwrap()
                .success()
        );
    }
}

#[test]
fn production_split_tsx_matches_fresh_js_with_and_without_maps() {
    let fs = Arc::new(MemoryFileSystem::from_files([
        (
            "index.tsx",
            "const view=<span>ok</span>;console.log(view);export function load(){return import('./lazy')}",
        ),
        (
            "node_modules/@crab-dev/aot-dom/jsx-runtime.js",
            "exports.jsx=(type,props)=>({type,props});exports.jsxs=exports.jsx;",
        ),
    ]));
    let req = BuildRequest::new("index.tsx");
    let mut cases = Vec::new();
    for source_map in [false, true] {
        let options = BuildOptions {
            code_splitting: true,
            source_map,
            minify: true,
            tree_shaking: true,
            dead_module_elimination: true,
            ..Default::default()
        };
        let mut session = BuildSession::new(fs.clone(), options.clone());
        for step in 0..4 {
            fs.insert(
                "lazy.tsx",
                format!("export const child=<b>value{step}</b>;"),
            );
            session.invalidate_paths(&["lazy.tsx".into()], false);
            let output = session.build_current_ref(req.clone());
            let fresh = BuildSession::new(fs.clone(), options.clone()).build_current(req.clone());
            assert!(!output.has_errors(), "{:?}", output.diagnostics);
            equivalent(output, &fresh, step);
            assert!(output.chunks.len() > 1);
            let chunks = output
                .chunks
                .iter()
                .map(|c| c.code.clone())
                .collect::<Vec<_>>();
            if !source_map {
                cases.push(chunks);
            } else {
                assert_eq!(chunks, cases[step]);
            }
        }
    }
}

#[test]
fn resident_estimate_tracks_distinct_strings_and_recovers_after_release() {
    let fs = Arc::new(MemoryFileSystem::default());
    let mut session = BuildSession::new(fs.clone(), BuildOptions::default());
    session.set_memory_budget(Some(2 << 20));
    let payload = "x".repeat(64 << 10);
    let mut baseline = 0;
    let mut releases = 0;
    for step in 0..20 {
        fs.insert("index.js", format!("console.log('{step:02}{payload}')"));
        session.invalidate_paths(&["index.js".into()], false);
        let out = session.build_current_ref(BuildRequest::new("index.js"));
        assert!(!out.has_errors());
        assert!(out.entry().code.contains(&format!("{step:02}xxx")));
        let report = session.last_execution();
        if step == 0 {
            assert!(!report.released_cache);
            baseline = report.estimated_bytes;
        } else if step == 1 {
            assert!(report.estimated_bytes >= baseline + payload.len());
        }
        if report.released_cache {
            assert!(report.estimated_bytes > 1536 << 10);
            releases += 1;
        }
    }
    assert!((1..10).contains(&releases), "releases: {releases}");
}

#[test]
fn resident_rotation_reuses_three_working_sets_after_warmup() {
    replay_working_sets(3);
}

#[test]
fn resident_rotation_reclaims_stale_entries_without_reloading_the_live_graph() {
    replay_working_sets(4);
}

#[test]
fn resident_rotation_keeps_small_working_sets_under_the_byte_allowance() {
    replay_working_sets(5);
    replay_working_sets(8);
}

#[test]
fn resident_rotation_charges_the_size_of_inactive_sources() {
    let fs = Arc::new(MemoryFileSystem::default());
    let mut session = BuildSession::new(fs.clone(), BuildOptions::default());
    let pad = " ".repeat(8192);
    for group in 0..5 {
        let mut entry = String::new();
        for i in group * 20..(group + 1) * 20 {
            fs.insert(
                format!("m{i}.js"),
                format!("{pad}console.log('large-{i}');"),
            );
            entry.push_str(&format!("import './m{i}.js';"));
        }
        fs.insert("index.js", entry);
        session.invalidate_paths(&["index.js".into()], false);
        let out = session.build_current_ref(BuildRequest::new("index.js"));
        assert!(!out.has_errors());
        if session.last_execution().released_cache {
            return;
        }
    }
    panic!("large inactive sources must trigger reclamation");
}

fn replay_working_sets(groups: usize) {
    let fs = Arc::new(MemoryFileSystem::default());
    let mut session = BuildSession::new(fs.clone(), BuildOptions::default());
    for i in 0..groups * 20 {
        fs.insert(format!("m{i}.js"), format!("console.log('value-{i}!');"));
    }
    let mut retired = 0;
    for step in 0..groups * 3 {
        let start = (step % groups) * 20;
        let entry = (start..start + 20)
            .map(|i| format!("import './m{i}.js';"))
            .collect::<String>();
        fs.insert("index.js", entry);
        session.invalidate_paths(&["index.js".into()], false);
        let out = session.build_current_ref(BuildRequest::new("index.js"));
        assert!(!out.has_errors());
        assert_eq!(out.module_count, 21);
        assert!(out.entry().code.contains(&format!("value-{start}!")));
        let report = session.last_execution();
        assert!(!report.released_cache);
        assert!(report.retired_parses <= 128);
        retired += report.retired_parses;
        if step >= groups {
            assert_eq!(report.loads, 1);
        }
    }
    assert_eq!(retired != 0, groups > 3);
}

#[test]
fn resident_oversized_graph_keeps_old_readers_without_repeated_resets() {
    let fs = Arc::new(MemoryFileSystem::default());
    let req = BuildRequest::new("index.js");
    let mut session = BuildSession::new(fs.clone(), BuildOptions::default());
    session.set_memory_budget(Some(1024));
    let mut readers = Vec::new();
    for step in 0..24 {
        fs.insert("index.js", format!("console.log('value-{step}!')"));
        session.invalidate_paths(&["index.js".into()], false);
        let out = session.build_files(req.clone());
        let report = session.last_execution();
        assert_eq!(report.released_cache, step == 0);
        if step < 16 {
            assert_eq!(report.reader_generations, step);
            readers.push(out);
        } else if step == 16 {
            for (i, old) in readers.drain(..).enumerate() {
                assert!(old.entry().code.contains(&format!("value-{i}!")));
            }
        }
    }
    assert_eq!(session.last_execution().reader_bytes, 0);
    assert_eq!(session.last_execution().reader_generations, 0);
}

#[test]
fn resident_retired_http_map_counts_only_the_materialized_reader() {
    let fs = Arc::new(MemoryFileSystem::default());
    let req = BuildRequest::new("index.js");
    let options = BuildOptions {
        source_map: true,
        module_hot: true,
        ..Default::default()
    };
    let mut session = BuildSession::new(fs.clone(), options);
    session.set_memory_budget(Some(64 << 20));
    let mut pinned = None;
    for step in 0..3 {
        fs.insert("index.js", format!("console.log('value-{step}!')"));
        session.invalidate_paths(&["index.js".into()], false);
        let (out, _, maps) = session.build_for_dev_server_lazy(req.clone());
        let id = out.entry().chunk_id;
        assert!(maps.contains(id));
        assert!(!maps.is_materialized(id));
        let report = session.last_execution();
        if step == 0 {
            pinned = Some(maps.get(id).unwrap());
        } else if step == 1 {
            let old = pinned.take().unwrap();
            assert_eq!(report.reader_bytes, old.capacity());
            assert!(old.contains("value-0!"));
        } else {
            assert_eq!(report.reader_bytes, 0);
        }
    }
}

#[test]
fn resident_source_estimate_follows_changed_and_erased_inputs() {
    let fs = Arc::new(MemoryFileSystem::default());
    let mut session = BuildSession::new(fs.clone(), BuildOptions::default());
    session.set_memory_budget(Some(64 << 20));
    let req = BuildRequest::new("index.ts");
    let mut baseline = 0;
    for (i, (runtime, erased)) in [(0, 0), (0, 100), (20, 100), (20, 0), (0, 0)]
        .into_iter()
        .enumerate()
    {
        fs.insert(
            "index.ts",
            format!(
                "import type {{T}} from './t';export const n:T=1;{}",
                " ".repeat(runtime)
            ),
        );
        fs.insert(
            "t.ts",
            format!("export type T=number;{}", " ".repeat(erased)),
        );
        session.invalidate_paths(&["t.ts".into(), "index.ts".into()], false);
        let out = session.build_current_ref(req.clone());
        assert!(!out.has_errors());
        let report = session.last_execution();
        let inputs = report.estimated_bytes - report.output_bytes - report.interner_bytes;
        if i == 0 {
            baseline = inputs;
        }
        assert_eq!(inputs, baseline + (runtime + erased) * 16);
    }
}

#[test]
fn over_budget_session_releases_memos_without_invalidating_readers() {
    let fs = Arc::new(MemoryFileSystem::from_files([(
        "index.js",
        "console.log('old')",
    )]));
    let req = BuildRequest::new("index.js");
    let mut session = BuildSession::new(fs.clone(), BuildOptions::default());
    session.set_memory_budget(Some(1024));
    let first = session.build_files(req.clone());
    assert!(session.last_execution().released_cache);
    let before = session.task_exec_count();
    assert!(Arc::ptr_eq(&first, &session.build_files(req.clone())));
    fs.insert("index.js", "console.log('new')");
    session.invalidate_paths(&["index.js".into()], false);
    let second = session.build_files(req);
    assert!(session.task_exec_count() > before);
    assert_eq!(session.last_execution().reason, PlanReason::MemoryPressure);
    assert!(first.entry().code.contains("old"));
    assert!(second.entry().code.contains("new"));
}

#[test]
fn fork_honors_validation_policy_and_keeps_previous_generation() {
    let fs = Arc::new(MemoryFileSystem::from_files([
        ("index.js", "import './leaf';"),
        ("leaf.js", "console.log('old')"),
    ]));
    let req = BuildRequest::new("index.js");
    let mut base = BuildSession::new(fs, BuildOptions::default());
    assert!(base.build_current_ref(req.clone()).bundle.contains("old"));
    for mode in [ExecutionMode::Dense, ExecutionMode::Sparse] {
        let fs = Arc::new(MemoryFileSystem::from_files([
            ("index.js", "import './leaf';"),
            ("leaf.js", "console.log('new')"),
        ]));
        let mut candidate = base.fork(
            fs,
            BuildOptions::default(),
            Some((&["leaf.js".into()], false)),
        );
        candidate.set_execution_mode(mode);
        assert!(
            candidate
                .build_current_ref(req.clone())
                .bundle
                .contains("new")
        );
        let r = candidate.last_execution();
        assert_eq!(r.selected, mode);
        assert_eq!(r.loads, if mode == ExecutionMode::Dense { 2 } else { 1 });
        assert_eq!(r.events, 1);
        assert!(base.build_current_ref(req.clone()).bundle.contains("old"));
    }
}

#[test]
fn missing_name_in_closed_star_surface_recovers_with_an_edit() {
    let fs = Arc::new(MemoryFileSystem::from_files([
        ("index.js", "import {x} from './barrel';console.log(x)"),
        ("barrel.js", "export * from './a';"),
    ]));
    let mut session = BuildSession::new(fs.clone(), BuildOptions::default());
    for (step, name) in ["missing", "x", "missing", "x"].into_iter().enumerate() {
        fs.insert("a.js", format!("export const {name}=42;"));
        session.invalidate_paths(&["a.js".into()], false);
        let req = BuildRequest::new("index.js");
        let hot = session.build_current_ref(req.clone());
        let cold = BuildSession::new(fs.clone(), BuildOptions::default()).build_current(req);
        equivalent(hot, &cold, step);
        assert_eq!(
            hot.diagnostics
                .iter()
                .any(|d| d.code.as_deref() == Some("WAKE_MISSING_EXPORT")),
            name == "missing"
        );
    }
}

#[test]
fn reexport_cycle_uses_a_finite_forwarding_path() {
    let fs = Arc::new(MemoryFileSystem::from_files([
        ("index.js", "import {x} from './a';console.log(x);"),
        ("a.js", "export * from './b'; export * from './leaf';"),
        ("leaf.js", "export const x=42;"),
    ]));
    let mut session = BuildSession::new(fs.clone(), BuildOptions::default());
    for body in [
        "export * from './a';",
        "export * from './a';export * from './leaf';",
    ] {
        fs.insert("b.js", body);
        session.invalidate_paths(&["b.js".into()], false);
        let out = session.build_current_ref(BuildRequest::new("index.js"));
        assert!(!out.has_errors(), "{:?}", out.diagnostics);
        if let Ok(result) = std::process::Command::new("node")
            .args(["-e", &out.bundle])
            .output()
        {
            assert!(
                result.status.success(),
                "{}",
                String::from_utf8_lossy(&result.stderr)
            );
            assert_eq!(String::from_utf8(result.stdout).unwrap().trim(), "42");
        }
    }
}

#[test]
fn rotating_dependencies_retire_unused_tasks_and_preserve_snapshots() {
    let fs = Arc::new(MemoryFileSystem::from_files([(
        "index.js",
        "import './m0';",
    )]));
    for i in 0..128 {
        fs.insert(format!("m{i}.js"), format!("console.log('value-{i}!');"));
    }
    let req = BuildRequest::new("index.js");
    let options = BuildOptions {
        source_map: true,
        ..Default::default()
    };
    let mut session = BuildSession::new(fs.clone(), options.clone());
    let first = session.build_files(req.clone());
    let mut releases = 0;
    let mut revalidate = false;
    for i in 1..=128 {
        let dep = i % 128;
        fs.insert("index.js", format!("import './m{dep}';"));
        session.invalidate_paths(&["index.js".into()], false);
        let before = session.task_exec_count();
        let out = session.build_files(req.clone());
        let report = session.last_execution();
        assert!(!out.has_errors());
        assert!(out.entry().code.contains(&format!("value-{dep}!")));
        assert!(session.task_exec_count() > before);
        if revalidate {
            assert_eq!(report.reason, PlanReason::MemoryPressure);
            let cold = BuildSession::new(fs.clone(), options.clone()).build_files(req.clone());
            equivalent(&out, &cold, i);
        }
        revalidate = report.released_cache;
        if revalidate {
            releases += 1;
            assert!(Arc::ptr_eq(&out, &session.build_files(req.clone())));
        }
    }
    assert!((1..=4).contains(&releases), "cache releases: {releases}");
    assert!(first.entry().code.contains("value-0!"));
    equivalent(&first, &session.build_files(req), 128);
}

#[test]
fn fixed_ts_session_fuses_static_bodies_and_rechecks_erased_edits() {
    let fs = Arc::new(MemoryFileSystem::default());
    let mut entry = String::new();
    for i in 0..128 {
        fs.insert(
            format!("m{i}.ts"),
            format!("import type {{T}} from './t'; export const v{i}:T={i};"),
        );
        entry.push_str(&format!("export {{v{i}}} from './m{i}';\n"));
    }
    fs.insert("index.ts", entry);
    fs.insert("t.ts", "export type T=number;");
    let req = BuildRequest::new("index.ts");
    let options = BuildOptions {
        source_map: true,
        ..Default::default()
    };
    let mut session = BuildSession::new(fs.clone(), options.clone());
    for (step, edit) in [
        None,
        Some(("t.ts", "export type T=string;")),
        Some(("t.ts", "export type T=number;")),
        Some((
            "m0.ts",
            "import type {T} from './t'; export const v0:T=500;",
        )),
    ]
    .into_iter()
    .enumerate()
    {
        if let Some((path, code)) = edit {
            fs.insert(path, code);
            session.invalidate_paths(&[path.into()], false);
        }
        let out = session.build_current_ref(req.clone());
        let reference =
            BuildSession::new_one_shot(fs.clone(), options.clone()).build_once(req.clone());
        equivalent(out, &reference, step);
        assert_eq!(out.has_errors(), step == 1);
        match step {
            0 => assert_eq!(session.last_execution().tasks, 129),
            1 => assert_eq!(out.diagnostics.len(), 128),
            3 => assert_eq!(out.updated_module_count, 1),
            _ => {}
        }
    }
}

#[test]
fn retired_map_counts_snapshot_and_late_json_without_retaining_them() {
    let fs = Arc::new(MemoryFileSystem::default());
    let mut s = BuildSession::new(
        fs.clone(),
        BuildOptions {
            source_map: true,
            module_hot: true,
            ..Default::default()
        },
    );
    s.set_memory_budget(Some(64 << 20));
    let next = |s: &mut BuildSession, n| {
        fs.insert("index.js", format!("console.log('{n}');"));
        s.invalidate_paths(&["index.js".into()], false);
        s.build_for_dev_server_lazy(BuildRequest::new("index.js"))
    };
    let (out, _, old) = next(&mut s, 0);
    let id = out.entry().chunk_id;
    drop(out);
    drop(next(&mut s, 1));
    assert!(!old.is_materialized(id));
    assert!(s.last_execution().reader_bytes > 0);
    let text = old.get(id).unwrap();
    drop(old);
    drop(next(&mut s, 2));
    assert_eq!(s.last_execution().reader_bytes, text.capacity());
    assert!(text.contains("console.log('0')"));
    drop(text);
    drop(next(&mut s, 3));
    assert_eq!(s.last_execution().reader_bytes, 0);
}

#[test]
fn duplicate_notification_does_not_hide_a_pinned_file() {
    let fs = Arc::new(MemoryFileSystem::from_files([(
        "index.js",
        "console.log('old');",
    )]));
    let mut s = BuildSession::new(fs.clone(), Default::default());
    s.set_memory_budget(Some(64 << 20));
    let old = s.build_files(BuildRequest::new("index.js"));
    s.invalidate_paths(&["index.js".into()], false);
    let out = s.build_files(BuildRequest::new("index.js"));
    assert_eq!(out.updated_module_count, 0);
    assert_eq!(s.last_execution().reader_generations, 1);
    assert!(s.last_execution().reader_bytes >= old.entry().code.len());
    drop(out);
    fs.insert("index.js", "console.log('new');");
    s.invalidate_paths(&["index.js".into()], false);
    drop(s.build_files(BuildRequest::new("index.js")));
    assert!(s.last_execution().reader_bytes >= old.entry().code.len());
}
