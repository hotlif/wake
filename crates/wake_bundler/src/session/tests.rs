use std::sync::Arc;

use wake_common::MemoryFileSystem;

use super::*;

#[test]
fn incremental_map_rebases_unchanged_modules_after_unicode_and_line_edits() {
    use crate::incremental::MAP_ALIGNMENTS;
    let fs = Arc::new(MemoryFileSystem::from_files([
        (
            "entry.js",
            "import './a.js'; import './b.js'; console.log('end');",
        ),
        ("a.js", "console.log(1);"),
        ("b.js", "const emoji = '😀'; console.log(emoji);"),
    ]));
    let mut options = BuildOptions {
        source_map: true,
        code_splitting: true,
        ..Default::default()
    };
    options.jsx.development = true;
    let req = BuildRequest::new("entry.js");
    let mut session = BuildSession::new(fs.clone(), options.clone());
    let initial = session.build_current(req.clone());
    assert!(!initial.has_errors());
    for source in [
        "console.log('中文😀');\r\nconsole.log(20);",
        "console.log(1);",
    ] {
        fs.insert("a.js", source);
        let before = MAP_ALIGNMENTS.get();
        session.invalidate_paths(&["a.js".into()], false);
        let hot = session.build_current(req.clone());
        let count = MAP_ALIGNMENTS.get() - before;
        let cold = BuildSession::new(fs.clone(), options.clone()).build_current(req.clone());
        assert_published_outputs_equal(&hot, &cold);
        assert!(hot.entry().source_map.is_some());
        assert_eq!(hot.entry().source_map, cold.entry().source_map);
        assert_eq!(
            count, 1,
            "only the rewritten fragment needs token alignment"
        );
    }
}

#[test]
fn map_fork_reuses_accepted_fragments_and_tracks_source_only_changes() {
    use crate::incremental::MAP_ALIGNMENTS;
    let project = |source: &'static str| {
        Arc::new(MemoryFileSystem::from_files([
            ("entry.js", "import './dep.js'; console.log(2);"),
            ("dep.js", source),
        ]))
    };
    let options = BuildOptions {
        source_map: true,
        ..Default::default()
    };
    let request = BuildRequest::new("entry.js");
    let mut accepted = BuildSession::new(project("console.log(1);"), options.clone());
    let initial = accepted.build_current(request.clone());
    assert!(!initial.has_errors());
    let candidate = project("// 😀 中文\r\nconsole.log(1);");
    let mut fork = accepted.fork(
        candidate.clone(),
        options.clone(),
        Some((&["dep.js".into()], false)),
    );
    let before = MAP_ALIGNMENTS.get();
    let hot = fork.build_current(request.clone());
    assert_eq!(MAP_ALIGNMENTS.get() - before, 1);
    let cold = BuildSession::new(candidate, options).build_current(request.clone());
    assert_published_outputs_equal(&hot, &cold);
    assert_ne!(initial.entry().source_map, hot.entry().source_map);
    assert_eq!(hot.entry().source_map, cold.entry().source_map);
    assert_published_outputs_equal(&accepted.build_current(request), &initial);
}

fn virtual_startup_options() -> BuildOptions {
    BuildOptions {
        minify: true,
        code_splitting: true,
        tree_shaking: true,
        dead_module_elimination: true,
        extract_css: true,
        source_map: true,
        browser_delivery: crate::BrowserDelivery {
            virtual_entry: true,
            ..Default::default()
        },
        ..Default::default()
    }
}

#[test]
fn virtual_startup_folds_only_the_generated_edge_and_replans_across_edits() {
    const APP: &str = "import './base.css'; globalThis.rendered = 'first';";
    let fs = Arc::new(MemoryFileSystem::from_files([
        ("entry.js", "import('./app.js')"),
        ("app.js", APP),
        ("base.css", "body { color: red }"),
        ("lazy.js", "globalThis.lazy = 'later'"),
    ]));
    let request = BuildRequest::new("entry.js");
    let cold =
        |options| BuildSession::new_one_shot(fs.clone(), options).build_once(request.clone());
    let options = virtual_startup_options();
    let mut session = BuildSession::new(fs.clone(), options.clone());
    let first = session.build_current(request.clone());
    assert!(!first.has_errors(), "{:?}", first.diagnostics);
    assert_eq!(first.chunks.len(), 1);
    assert!(first.entry().file_name.starts_with("entry."));
    assert_eq!(first.entry().styles.len(), 1);
    assert!(
        first
            .entry()
            .source_map
            .as_ref()
            .unwrap()
            .contains("app.js")
    );
    assert!(first.entry().dynamic_imports.is_empty());
    assert!(!first.bundle.contains("chunkPromises"));
    assert!(
        !first.bundle.contains("promiseResolve"),
        "unused virtual import helper"
    );
    assert_published_outputs_equal(&first, &cold(options.clone()));
    let (linked_output, ranges) = session.build_with_linked_modules(request.clone());
    assert_published_outputs_equal(&first, &linked_output);
    let app = ranges
        .iter()
        .find(|r| r.source.ends_with("app.js"))
        .unwrap();
    assert!(first.bundle[app.start..app.end].contains("first"));

    // Exactly the same expression in an explicit entry is user-owned.
    let explicit = cold(BuildOptions {
        browser_delivery: Default::default(),
        ..options.clone()
    });
    assert_eq!(explicit.chunks.len(), 2);
    for mode in [
        BuildOptions {
            minify: false,
            ..options.clone()
        },
        BuildOptions {
            experimental_isolated_chunks: true,
            ..options.clone()
        },
        BuildOptions {
            federation: FederationBuildPlan {
                remotes: vec!["catalog".to_owned()],
                ..Default::default()
            },
            ..options.clone()
        },
    ] {
        let output = cold(mode);
        assert!(!output.has_errors(), "{:?}", output.diagnostics);
        assert!(output.chunks.len() > 1);
    }

    fs.insert(
        "app.js",
        "import './base.css'; globalThis.open = () => import('./lazy.js');",
    );
    session.invalidate_paths(&["app.js".into()], false);
    let split = session.build_current(request.clone());
    assert_eq!(split.chunks.len(), 3);
    assert_published_outputs_equal(&split, &cold(options.clone()));
    fs.insert("app.js", APP);
    session.invalidate_paths(&["app.js".into()], false);
    let restored = session.build_current(request.clone());
    assert_published_outputs_equal(&first, &restored);
    fs.insert(
        "app.js",
        "import './base.css'; globalThis.rendered = 'second';",
    );
    session.invalidate_paths(&["app.js".into()], false);
    let edited = session.build_current(request.clone());
    assert_ne!(first.entry().file_name, edited.entry().file_name);
    assert_published_outputs_equal(&edited, &cold(options));
}

#[test]
fn virtual_startup_reopens_cached_bodies_across_layout_changes() {
    let directory = tempfile::tempdir().unwrap();
    let fs = Arc::new(MemoryFileSystem::from_files([
        ("entry.js", "import('./app.js')"),
        (
            "app.js",
            "import {label} from './label.js'; globalThis.show = label",
        ),
        ("label.js", "export const label = 'ready'"),
    ]));
    let build = |generated, cached| {
        let mut options = virtual_startup_options();
        options.browser_delivery.virtual_entry = generated;
        if cached {
            options.persistent_cache = Some(directory.path().join("bodies.bin"));
        }
        BuildSession::new(fs.clone(), options).build_entry(Path::new("entry.js"))
    };
    for generated in [false, true, true, false] {
        let restored = build(generated, true);
        assert!(!restored.has_errors(), "{:?}", restored.diagnostics);
        assert_eq!(restored.chunks.len(), if generated { 1 } else { 2 });
        assert_published_outputs_equal(&restored, &build(generated, false));
    }
}

#[test]
fn virtual_startup_preserves_deferred_execution_errors_and_top_level_await() {
    for (body, expected) in [
        (
            "globalThis.log.push('sync'); export const visible = 1;",
            "sync",
        ),
        ("await 0; globalThis.log.push('async');", "async"),
        (
            "export function then(resolve){globalThis.log.push('then');resolve()}",
            "then",
        ),
        (
            "Object.defineProperty(module.exports,'x',{enumerable:true,get(){globalThis.log.push('get')}})",
            "get",
        ),
        ("throw Error('rejected')", "rejected"),
    ] {
        let fs = Arc::new(MemoryFileSystem::from_files([
            ("entry.js", "import('./app.js')"),
            ("app.js", body),
        ]));
        let out = BuildSession::new_one_shot(fs, virtual_startup_options())
            .build_once(BuildRequest::new("entry.js"));
        assert!(!out.has_errors(), "{:?}", out.diagnostics);
        assert_eq!(out.chunks.len(), 1);
        let script = format!(
            r#"globalThis.log=[];
            process.on('unhandledRejection',error=>log.push(error.message));
            {}
            if(log.length || Object.keys(module.exports).length) throw Error('eager or exposed');
            setImmediate(()=>process.stdout.write(log.join(',')));"#,
            out.bundle
        );
        let result = match std::process::Command::new("node")
            .args(["-e", &script])
            .output()
        {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return,
            result => result.unwrap(),
        };
        assert!(
            result.status.success(),
            "{}",
            String::from_utf8_lossy(&result.stderr)
        );
        assert_eq!(String::from_utf8_lossy(&result.stdout), expected);
    }
}

#[test]
fn p6_linked_ranges_are_opt_in_and_stable_across_edits() {
    for isolated in [false, true] {
        let fs = Arc::new(MemoryFileSystem::from_files([
            ("app/index.js", "globalThis.open=()=>import('./page.js')"),
            ("app/page.js", "export const title='订单 A'"),
        ]));
        let mut session = BuildSession::new(
            fs.clone(),
            BuildOptions {
                project_root: Some("app".into()),
                code_splitting: true,
                content_hash: true,
                experimental_isolated_chunks: isolated,
                ..Default::default()
            },
        );
        let request = BuildRequest::new("app/index.js");
        let plain = session.build(request.clone());
        let (a, first) = session.build_with_linked_modules(request.clone());
        assert_published_outputs_equal(&plain, &a);
        assert_eq!(first.len(), 2);
        let read = |out: &BuildOutput, facts: &[crate::LinkedModule]| {
            let mut bodies = std::collections::BTreeMap::new();
            for fact in facts {
                let chunk = out
                    .chunks
                    .iter()
                    .find(|c| c.file_name == fact.file)
                    .unwrap();
                let text = &chunk.code[fact.start..fact.end];
                assert!(!text.contains("__wake_register__"));
                assert!(bodies.insert(fact.id.clone(), text.to_owned()).is_none());
            }
            bodies
        };
        let old = read(&a, &first);
        fs.insert("app/page.js", "export const title='订单 B'");
        session.invalidate_paths(&["app/page.js".into()], false);
        let (b, last) = session.build_with_linked_modules(request.clone());
        let new = read(&b, &last);
        let page = last.iter().find(|m| m.source == "page.js").unwrap();
        assert!(new[&page.id].contains("订单 B"));
        assert_ne!(old[&page.id], new[&page.id]);
        assert_eq!(old.keys().filter(|id| old[*id] != new[*id]).count(), 1);
        assert_published_outputs_equal(&b, &session.build(request));
    }
}

#[test]
fn session_reuses_the_incremental_pipeline() {
    let fs = MemoryFileSystem::from_files([(
        "src/index.js",
        "export const mode = process.env.NODE_ENV;",
    )]);
    let options = BuildOptions {
        define: vec![(
            "process.env.NODE_ENV".to_string(),
            "\"development\"".to_string(),
        )],
        ..BuildOptions::default()
    };
    let mut session = BuildSession::new(Arc::new(fs), options);

    let first = session.build(BuildRequest::new("src/index.js"));
    let second = session.build(BuildRequest::new("src/index.js"));

    assert!(!first.has_errors(), "{:?}", first.diagnostics);
    assert_eq!(first.bundle, second.bundle);
    assert!(first.bundle.contains("\"development\""));
}

#[test]
fn clean_notifications_reuse_the_committed_generation_without_linking() {
    let fs = Arc::new(MemoryFileSystem::from_files([
        ("entry.js", "import './dep.js';"),
        ("dep.js", "console.log(1)"),
        ("unused.js", "console.log('unrelated')"),
    ]));
    let mut session = BuildSession::new(fs.clone(), BuildOptions::default());
    let req = BuildRequest::new("entry.js");
    let initial = session.build_current(req.clone());
    assert!(!initial.has_errors());
    let loads = session.load_exec_count();
    for paths in [
        vec![],
        vec!["unused.js".into()],
        vec!["dep.js".into()],
        vec!["dep.js".into(), "entry.js".into()],
    ] {
        let generation = session.generation();
        assert_eq!(session.invalidate_paths(&paths, false), generation + 1);
        let out = session.build_current_ref(req.clone());
        assert_published_outputs_equal(out, &initial);
        assert_eq!(out.updated_module_count, 0);
        assert_eq!(out.cached_module_count, 2);
        assert_eq!(session.topology_reuse_count(), 0, "unnecessary graph walk");
        assert_eq!(session.link_plan_reuse_count(), 0, "unnecessary link");
    }
    assert_eq!(session.load_exec_count() - loads, 3);

    // A subsequent irrelevant notification must not hide pending edits.
    session.invalidate_paths(&["dep.js".into()], false);
    fs.insert("dep.js", "console.log(2)");
    session.invalidate_paths(&["unused.js".into()], false);
    let edited = session.build_current(req.clone());
    assert_ne!(edited.bundle, initial.bundle);
    let cold = BuildSession::new(fs.clone(), BuildOptions::default()).build_current(req.clone());
    assert_published_outputs_equal(&edited, &cold);
    session.invalidate_paths(&["dep.js".into()], false);
    fs.insert("dep.js", "const missing = ;");
    assert!(session.build_current(req.clone()).has_errors());
    fs.insert("dep.js", "console.log(3)");
    session.invalidate_paths(&["dep.js".into()], false);
    assert!(!session.build_current(req).has_errors());
}

#[test]
fn worker_only_edits_cannot_short_circuit_the_main_generation() {
    let fs = Arc::new(MemoryFileSystem::from_files([
        (
            "index.js",
            "new Worker(new URL('./worker.js', import.meta.url));",
        ),
        ("worker.js", "import './value.js';"),
        ("value.js", "self.postMessage(1);"),
    ]));
    let req = BuildRequest::new("index.js");
    let mut session = BuildSession::new(fs.clone(), BuildOptions::default());
    let first = session.build_current(req.clone());
    fs.insert("value.js", "self.postMessage(2);");
    session.invalidate_paths(&["value.js".into()], false);
    let hot = session.build_current(req.clone());
    let cold = BuildSession::new(fs, BuildOptions::default()).build_current(req);
    assert!(!hot.has_errors(), "{:?}", hot.diagnostics);
    assert_ne!(first.bundle, hot.bundle);
    assert_published_outputs_equal(&hot, &cold);
}

#[test]
fn deleted_source_is_not_a_repeated_notification() {
    let root = tempfile::tempdir().unwrap();
    let entry = root.path().join("index.js");
    std::fs::write(&entry, "console.log(1);").unwrap();
    let mut session =
        BuildSession::new(Arc::new(wake_common::OsFileSystem), BuildOptions::default());
    let req = BuildRequest::new(&entry);
    assert!(!session.build_current(req.clone()).has_errors());
    std::fs::remove_file(&entry).unwrap();
    session.invalidate_paths(std::slice::from_ref(&entry), false);
    assert!(session.build_current(req.clone()).has_errors());
    std::fs::write(&entry, "console.log(2);").unwrap();
    session.invalidate_paths(&[entry], true);
    assert!(!session.build_current(req).has_errors());
}

#[test]
fn stable_link_inputs_track_semantic_changes_and_isolate_forks() {
    let fs = Arc::new(MemoryFileSystem::from_files([
        (
            "entry.js",
            "import { a, b } from './dep.js'; console.log(a);",
        ),
        ("dep.js", "export const a = 1, b = 2;"),
    ]));
    let options = BuildOptions {
        minify: true,
        tree_shaking: true,
        source_map: true,
        ..Default::default()
    };
    let req = BuildRequest::new("entry.js");
    let mut session = BuildSession::new(fs.clone(), options.clone());
    let initial = session.build_current(req.clone());
    let candidate_fs = Arc::new(MemoryFileSystem::from_files([
        (
            "entry.js",
            "import { a, b } from './dep.js'; console.log(b);",
        ),
        ("dep.js", "export const a = 1, b = 2;"),
    ]));
    let mut fork = session.fork(
        candidate_fs.clone(),
        options.clone(),
        Some((&["entry.js".into()], false)),
    );
    let forked = fork.build_current(req.clone());
    let cold = BuildSession::new(candidate_fs, options.clone()).build_current(req.clone());
    assert_ne!(initial.bundle, forked.bundle);
    assert_published_outputs_equal(&forked, &cold);
    assert_eq!(fork.link_plan_reuse_count(), 0);
    use crate::incremental::{FULL_LINK_HASHES, NEW_LINK_INPUTS};
    let work = (FULL_LINK_HASHES.get(), NEW_LINK_INPUTS.get());
    let jobs = crate::incremental::OPTIMIZER_JOBS.get();
    fs.insert("dep.js", "export const a = 3, b = 2;");
    session.invalidate_paths(&["dep.js".into()], false);
    let edited = session.build_current(req.clone());
    assert_eq!(work, (FULL_LINK_HASHES.get(), NEW_LINK_INPUTS.get()));
    assert_eq!(crate::incremental::OPTIMIZER_JOBS.get() - jobs, 1);
    let cold = BuildSession::new(fs, options).build_current(req);
    assert_published_outputs_equal(&edited, &cold);
    assert_eq!(session.link_plan_reuse_count(), 1);
}

#[test]
fn current_generation_reuses_committed_output_without_tasks() {
    let fs = MemoryFileSystem::from_files([("src/index.js", "export const value = 1;")]);
    let mut session = BuildSession::new(Arc::new(fs), BuildOptions::default());
    let request = BuildRequest::new("src/index.js");

    let first = session.build_current(request.clone());
    let tasks = session.task_exec_count();
    let second = session.build_current(request);

    assert_eq!(second.bundle, first.bundle);
    assert_eq!(session.task_exec_count(), tasks);
    assert_eq!(session.generation(), 0);
}

#[test]
fn forced_build_commits_the_latest_output_for_build_current() {
    let fs = Arc::new(MemoryFileSystem::from_files([(
        "src/index.js",
        "export const value = 1;",
    )]));
    let mut session = BuildSession::new(fs.clone(), BuildOptions::default());
    let request = BuildRequest::new("src/index.js");

    let first = session.build_current(request.clone());
    assert!(!first.has_errors(), "{:?}", first.diagnostics);

    fs.insert("src/index.js", "export const value = 2;");
    let forced = session.build(request.clone());
    assert!(!forced.has_errors(), "{:?}", forced.diagnostics);
    assert_ne!(forced.bundle, first.bundle);
    let tasks = session.task_exec_count();

    let current = session.build_current(request);
    assert_eq!(current.bundle, forced.bundle);
    assert_eq!(session.task_exec_count(), tasks);
    assert_eq!(session.generation(), 1);
}

#[test]
fn invalidation_clears_cached_resolver_miss() {
    let fs = Arc::new(MemoryFileSystem::from_files([(
        "src/index.js",
        "import { value } from './created.js'; export { value };",
    )]));
    let mut session = BuildSession::new(fs.clone(), BuildOptions::default());

    let missing = session.build_current(BuildRequest::new("src/index.js"));
    assert!(missing.has_errors());
    let resolves = session.resolve_exec_count();

    fs.insert("src/created.js", "export const value = 42;");
    assert_eq!(session.invalidate_filesystem(), 1);
    let rebuilt = session.build_current(BuildRequest::new("src/index.js"));

    assert!(!rebuilt.has_errors(), "{:?}", rebuilt.diagnostics);
    assert_eq!(rebuilt.module_count, 2);
    assert_eq!(session.resolve_exec_count() - resolves, 1);
}

#[test]
fn content_edit_reloads_only_changed_module() {
    let fs = Arc::new(MemoryFileSystem::from_files([
        (
            "src/index.js",
            "import { value } from './dep.js'; export { value };",
        ),
        ("src/dep.js", "export const value = 1;"),
    ]));
    let mut session = BuildSession::new(fs.clone(), BuildOptions::default());
    let request = BuildRequest::new("src/index.js");
    let first = session.build_current(request.clone());
    assert!(!first.has_errors());
    assert_eq!(first.updated_module_count, first.module_count);
    assert_eq!(first.cached_module_count, 0);
    let loads = session.load_exec_count();
    let tasks = session.task_exec_count();
    let resolves = session.resolve_exec_count();
    let link_reuses = session.link_plan_reuse_count();
    assert_eq!(loads, 2);
    assert_eq!(resolves, 1);

    fs.insert("src/dep.js", "export const value = 2;");
    session.invalidate_paths(&[PathBuf::from("src/dep.js")], false);
    let rebuilt = session.build_current(request);

    assert!(!rebuilt.has_errors());
    assert_eq!(rebuilt.updated_module_count, 1);
    assert_eq!(rebuilt.cached_module_count, 1);
    assert_eq!(session.load_exec_count() - loads, 1);
    assert_eq!(
        session.task_exec_count() - tasks,
        3,
        "changed module reruns parse, optimize, and body emission only"
    );
    assert_eq!(
        session.resolve_exec_count(),
        resolves,
        "普通内容修改应复用稳定解析边"
    );
    assert_eq!(
        session.topology_reuse_count(),
        1,
        "依赖形状未变时应复用持久模块图"
    );
    assert_eq!(
        session.link_plan_reuse_count() - link_reuses,
        1,
        "绑定活跃性与依赖图未变时应复用 link/chunk 规划"
    );
    assert!(rebuilt.bundle.contains("2"));
}

#[test]
fn changed_import_adds_only_the_new_resolve_edge() {
    let fs = Arc::new(MemoryFileSystem::from_files([
        (
            "src/index.js",
            "import { value } from './a.js'; export { value };",
        ),
        ("src/a.js", "export const value = 1;"),
        ("src/b.js", "export const value = 2;"),
    ]));
    let mut session = BuildSession::new(fs.clone(), BuildOptions::default());
    let request = BuildRequest::new("src/index.js");
    let first = session.build_current(request.clone());
    assert!(!first.has_errors());
    let resolves = session.resolve_exec_count();
    let topology_reuses = session.topology_reuse_count();
    let link_reuses = session.link_plan_reuse_count();

    fs.insert(
        "src/index.js",
        "import { value } from './b.js'; export { value };",
    );
    session.invalidate_paths(&[PathBuf::from("src/index.js")], false);
    let rebuilt = session.build_current(request);

    assert!(!rebuilt.has_errors(), "{:?}", rebuilt.diagnostics);
    assert_eq!(rebuilt.module_count, 2);
    assert_eq!(session.resolve_exec_count() - resolves, 1);
    assert_eq!(
        session.topology_reuse_count(),
        topology_reuses,
        "specifier 改变必须回退全图扫描"
    );
    assert_eq!(
        session.link_plan_reuse_count(),
        link_reuses,
        "依赖图改变必须重算 link/chunk 规划"
    );
    assert!(rebuilt.bundle.contains("2"));
}

#[test]
fn removed_dependency_falls_back_and_drops_old_module() {
    let fs = Arc::new(MemoryFileSystem::from_files([
        (
            "src/index.js",
            "import { value } from './dep.js'; export default value;",
        ),
        ("src/dep.js", "export const value = 1;"),
    ]));
    let mut session = BuildSession::new(fs.clone(), BuildOptions::default());
    let request = BuildRequest::new("src/index.js");
    let first = session.build_current(request.clone());
    assert_eq!(first.module_count, 2);
    let topology_reuses = session.topology_reuse_count();

    fs.insert("src/index.js", "export default 7;");
    session.invalidate_paths(&[PathBuf::from("src/index.js")], false);
    let rebuilt = session.build_current(request);

    assert!(!rebuilt.has_errors(), "{:?}", rebuilt.diagnostics);
    assert_eq!(rebuilt.module_count, 1);
    assert!(rebuilt.bundle.contains("7"));
    assert_eq!(session.topology_reuse_count(), topology_reuses);
}

#[test]
fn structural_event_re_resolves_unchanged_import() {
    let fs = Arc::new(MemoryFileSystem::from_files([
        (
            "src/index.js",
            "import value from './dep'; export default value;",
        ),
        ("src/dep.js", "export default 1;"),
    ]));
    let mut session = BuildSession::new(fs.clone(), BuildOptions::default());
    let request = BuildRequest::new("src/index.js");
    let first = session.build_current(request.clone());
    assert!(!first.has_errors());
    assert!(first.bundle.contains("1"));
    let topology_reuses = session.topology_reuse_count();

    fs.insert("src/dep", "export default 2;");
    session.invalidate_paths(&[PathBuf::from("src/dep")], true);
    let rebuilt = session.build_current(request);

    assert!(!rebuilt.has_errors(), "{:?}", rebuilt.diagnostics);
    assert!(rebuilt.bundle.contains("2"));
    assert_eq!(session.topology_reuse_count(), topology_reuses);
}

#[test]
fn package_json_modify_invalidates_resolution_topology() {
    let fs = Arc::new(MemoryFileSystem::from_files([
        (
            "src/index.js",
            "import value from './pkg'; export default value;",
        ),
        ("src/pkg/package.json", r#"{"main":"a.js"}"#),
        ("src/pkg/a.js", "export default 1;"),
        ("src/pkg/b.js", "export default 2;"),
    ]));
    let mut session = BuildSession::new(fs.clone(), BuildOptions::default());
    let request = BuildRequest::new("src/index.js");
    let first = session.build_current(request.clone());
    assert!(!first.has_errors(), "{:?}", first.diagnostics);
    assert!(first.bundle.contains("1"));
    let topology_reuses = session.topology_reuse_count();

    fs.insert("src/pkg/package.json", r#"{"main":"b.js"}"#);
    session.invalidate_paths(&[PathBuf::from("src/pkg/package.json")], false);
    let rebuilt = session.build_current(request);

    assert!(!rebuilt.has_errors(), "{:?}", rebuilt.diagnostics);
    assert!(rebuilt.bundle.contains("2"));
    assert_eq!(session.topology_reuse_count(), topology_reuses);
}

#[test]
fn error_build_does_not_poison_stable_graph() {
    let fs = Arc::new(MemoryFileSystem::from_files([
        (
            "src/index.js",
            "import { value } from './dep.js'; export default value;",
        ),
        ("src/dep.js", "export const value = 1;"),
    ]));
    let mut session = BuildSession::new(fs.clone(), BuildOptions::default());
    let request = BuildRequest::new("src/index.js");
    assert!(!session.build_current(request.clone()).has_errors());

    fs.insert("src/dep.js", "export const value = ;");
    session.invalidate_paths(&[PathBuf::from("src/dep.js")], false);
    assert!(session.build_current(request.clone()).has_errors());

    fs.insert("src/dep.js", "export const value = 3;");
    session.invalidate_paths(&[PathBuf::from("src/dep.js")], false);
    let recovered = session.build_current(request);
    assert!(!recovered.has_errors(), "{:?}", recovered.diagnostics);
    assert!(recovered.bundle.contains("3"));
}

#[test]
fn stable_graph_replays_side_outputs() {
    let fs = Arc::new(MemoryFileSystem::new());
    fs.insert(
        "src/index.js",
        "import logo from './logo.png'; export default logo + 'a';",
    );
    fs.insert("src/logo.png", vec![0_u8, 1, 2, 3]);
    let options = BuildOptions {
        asset_inline_limit: 0,
        ..BuildOptions::default()
    };
    let mut session = BuildSession::new(fs.clone(), options);
    let request = BuildRequest::new("src/index.js");
    let first = session.build_current(request.clone());
    assert!(!first.has_errors(), "{:?}", first.diagnostics);
    assert_eq!(first.assets.len(), 1);
    let asset_name = first.assets[0].file_name.clone();
    let asset_bytes = first.assets[0].bytes.clone();
    let asset_owners = first.assets[0].owner_module_ids.clone();
    assert!(first.assets[0].unscoped_css_owner_module_ids.is_empty());

    fs.insert(
        "src/index.js",
        "import logo from './logo.png'; export default logo + 'b';",
    );
    session.invalidate_paths(&[PathBuf::from("src/index.js")], false);
    let rebuilt = session.build_current(request);

    assert!(!rebuilt.has_errors(), "{:?}", rebuilt.diagnostics);
    assert_eq!(session.topology_reuse_count(), 1);
    assert_eq!(rebuilt.assets.len(), 1);
    assert_eq!(rebuilt.assets[0].file_name, asset_name);
    assert_eq!(rebuilt.assets[0].bytes, asset_bytes);
    assert_eq!(rebuilt.assets[0].owner_module_ids, asset_owners);
    assert!(rebuilt.assets[0].unscoped_css_owner_module_ids.is_empty());
}

#[test]
fn stable_graph_replays_unscoped_css_ownership() {
    let fs = Arc::new(MemoryFileSystem::from_files([
        (
            "src/index.js",
            "import './global.css'; export default 'first';",
        ),
        ("src/global.css", "body { color: rebeccapurple; }"),
    ]));
    let options = BuildOptions {
        extract_css: true,
        ..BuildOptions::default()
    };
    let mut session = BuildSession::new(fs.clone(), options);
    let request = BuildRequest::new("src/index.js");
    let first = session.build_current(request.clone());
    assert!(!first.has_errors(), "{:?}", first.diagnostics);
    let first_css = first
        .assets
        .iter()
        .find(|asset| asset.is_css)
        .expect("extracted CSS");
    assert_eq!(
        first_css.unscoped_css_owner_module_ids,
        first_css.owner_module_ids
    );
    assert!(!first_css.owner_module_ids.is_empty());
    let first_owners = first_css.owner_module_ids.clone();

    fs.insert(
        "src/index.js",
        "import './global.css'; export default 'second';",
    );
    session.invalidate_paths(&[PathBuf::from("src/index.js")], false);
    let rebuilt = session.build_current(request);
    assert!(!rebuilt.has_errors(), "{:?}", rebuilt.diagnostics);
    assert_eq!(session.topology_reuse_count(), 1);
    let rebuilt_css = rebuilt
        .assets
        .iter()
        .find(|asset| asset.is_css)
        .expect("replayed extracted CSS");
    assert_eq!(rebuilt_css.owner_module_ids, first_owners);
    assert_eq!(
        rebuilt_css.unscoped_css_owner_module_ids,
        rebuilt_css.owner_module_ids
    );
}

#[test]
fn layout_only_edit_reuses_topology_and_matches_fresh_sourcemap() {
    let fs = Arc::new(MemoryFileSystem::from_files([
        (
            "src/index.js",
            "import { value } from './dep.js'; export default value;",
        ),
        ("src/dep.js", "export const value = 1;"),
    ]));
    let options = BuildOptions {
        source_map: true,
        ..BuildOptions::default()
    };
    let mut session = BuildSession::new(fs.clone(), options.clone());
    let request = BuildRequest::new("src/index.js");
    assert!(!session.build_current(request.clone()).has_errors());

    fs.insert(
        "src/index.js",
        "// span shift\n\nimport { value } from './dep.js';\nexport default value;",
    );
    session.invalidate_paths(&[PathBuf::from("src/index.js")], false);
    let incremental = session.build_current(request.clone()).clone();
    assert_eq!(session.topology_reuse_count(), 1);

    let mut fresh = BuildSession::new(fs, options);
    let cold = fresh.build_current(request);
    assert!(!incremental.has_errors(), "{:?}", incremental.diagnostics);
    assert!(!cold.has_errors(), "{:?}", cold.diagnostics);
    assert_eq!(incremental.bundle, cold.bundle);
    assert_eq!(incremental.module_count, cold.module_count);
    assert_eq!(
        incremental.chunks[incremental.entry_chunk].source_map,
        cold.chunks[cold.entry_chunk].source_map
    );
}

fn assert_build_outputs_equal(left: &BuildOutput, right: &BuildOutput) {
    assert_eq!(left.updated_module_count, right.updated_module_count);
    assert_eq!(left.cached_module_count, right.cached_module_count);
    assert_published_outputs_equal(left, right);
}

fn assert_published_outputs_equal(left: &BuildOutput, right: &BuildOutput) {
    assert_eq!(left.browser_startup, right.browser_startup);
    assert_eq!(left.bundle, right.bundle);
    assert_eq!(left.module_count, right.module_count);
    assert_eq!(left.entry_chunk, right.entry_chunk);
    assert_eq!(
        format!("{:?}", left.diagnostics),
        format!("{:?}", right.diagnostics)
    );

    assert_eq!(left.chunks.len(), right.chunks.len());
    for (left, right) in left.chunks.iter().zip(&right.chunks) {
        assert_eq!(left.name, right.name);
        assert_eq!(left.file_name, right.file_name);
        assert_eq!(left.code, right.code);
        assert_eq!(left.kind, right.kind);
        assert_eq!(left.is_entry, right.is_entry);
        assert_eq!(left.chunk_id, right.chunk_id);
        assert_eq!(left.module_ids, right.module_ids);
        assert_eq!(left.imports, right.imports);
        assert_eq!(left.dynamic_imports, right.dynamic_imports);
        assert_eq!(left.styles, right.styles);
        assert_eq!(left.source_map, right.source_map);
    }

    assert_eq!(left.assets.len(), right.assets.len());
    for (left, right) in left.assets.iter().zip(&right.assets) {
        assert_eq!(left.file_name, right.file_name);
        assert_eq!(left.bytes, right.bytes);
        assert_eq!(left.is_css, right.is_css);
        assert_eq!(left.owner_module_ids, right.owner_module_ids);
        assert_eq!(
            left.unscoped_css_owner_module_ids,
            right.unscoped_css_owner_module_ids
        );
    }
}

#[test]
fn worker_artifact_rescan_validates_dependencies_and_replays_for_current_owners() {
    const OWNER: &str = "new Worker(new URL('./worker.js',import.meta.url));";
    let fs = Arc::new(MemoryFileSystem::from_files([
        ("src/index.js", "import './a.js'; import './b.js';"),
        ("src/a.js", OWNER),
        ("src/b.js", OWNER),
        (
            "src/worker.js",
            "import value from './dep.js';self.postMessage([value,new URL('./logo.svg',import.meta.url)]);",
        ),
        ("src/dep.js", "export default 'before';"),
        ("src/logo.svg", "<svg/>"),
    ]));
    let options = BuildOptions::default();
    let request = BuildRequest::new("src/index.js");
    let mut accepted = BuildSession::new(fs.clone(), options.clone());
    let start = ONE_SHOT_BUILDS.get();
    let initial = accepted.build_current(request.clone());
    assert!(!initial.has_errors(), "{:?}", initial.diagnostics);
    assert_eq!(ONE_SHOT_BUILDS.get() - start, 1);
    assert_eq!(initial.assets.len(), 2);
    assert!(
        initial
            .assets
            .iter()
            .all(|asset| asset.owner_module_ids.len() == 2)
    );

    let mut rescanned = accepted.fork(fs.clone(), options.clone(), None);
    let unchanged = rescanned.build_current(request.clone());
    assert_published_outputs_equal(&initial, &unchanged);
    assert_eq!(
        ONE_SHOT_BUILDS.get() - start,
        1,
        "unchanged startup rescan reuses Worker"
    );

    fs.insert("src/index.js", "import './b.js';");
    let mut one_owner = rescanned.fork(fs.clone(), options.clone(), None);
    let reassigned = one_owner.build_current(request.clone());
    assert_eq!(ONE_SHOT_BUILDS.get() - start, 1);
    assert_eq!(reassigned.assets.len(), 2);
    assert!(
        reassigned
            .assets
            .iter()
            .all(|asset| asset.owner_module_ids.len() == 1)
    );
    let cold = BuildSession::new(fs.clone(), options.clone()).build_current(request.clone());
    assert_published_outputs_equal(&reassigned, &cold);

    fs.insert("src/dep.js", "export default 'after';");
    let before_edit = ONE_SHOT_BUILDS.get();
    let mut edited = one_owner.fork(fs.clone(), options.clone(), None);
    let changed = edited.build_current(request.clone());
    assert!(!changed.has_errors(), "{:?}", changed.diagnostics);
    assert_ne!(changed.bundle, reassigned.bundle);
    assert_eq!(ONE_SHOT_BUILDS.get() - before_edit, 1);
    let cold = BuildSession::new(fs, options).build_current(request);
    assert_published_outputs_equal(&changed, &cold);
}

fn worker_disk_project(dep: Option<(&str, &str)>) -> Arc<MemoryFileSystem> {
    let fs = Arc::new(MemoryFileSystem::from_files([
        (
            "app/index.js",
            "new Worker(new URL('./worker.js',import.meta.url));",
        ),
        ("app/worker.js", "import './message.js';"),
        (
            "app/message.js",
            "import value from './dep';self.postMessage([value,MODE]);",
        ),
    ]));
    if let Some((path, source)) = dep {
        fs.insert(path, source);
    }
    fs
}

fn worker_disk_build(fs: Arc<MemoryFileSystem>, options: &BuildOptions) -> (BuildOutput, usize) {
    let before = ONE_SHOT_BODY_EMISSIONS.get();
    let output = BuildSession::new(fs, options.clone()).build_entry(Path::new("app/index.js"));
    (output, ONE_SHOT_BODY_EMISSIONS.get() - before)
}

#[test]
fn worker_disk_cache_fresh_sessions_reuse_bodies_and_validate_current_inputs_and_options() {
    let directory = tempfile::tempdir().unwrap();
    let mut options = BuildOptions {
        worker_cache_dir: Some(directory.path().join("workers")),
        ..BuildOptions::default()
    };
    options.define.push(("MODE".into(), "'first'".into()));
    let fs = worker_disk_project(Some(("app/dep.js", "export default 'old';")));
    let (initial, cold_emits) = worker_disk_build(fs.clone(), &options);
    assert!(!initial.has_errors(), "{:?}", initial.diagnostics);
    assert_eq!(cold_emits, 3);
    let (warm, warm_emits) = worker_disk_build(fs.clone(), &options);
    assert_build_outputs_equal(&initial, &warm);
    assert_eq!(
        warm_emits, 0,
        "unchanged child module bodies should come from disk"
    );

    fs.insert("app/dep.js", "export default 'new';");
    let (changed, changed_emits) = worker_disk_build(fs.clone(), &options);
    assert!(changed_emits > 0 && changed_emits < cold_emits);
    assert_ne!(changed.bundle, initial.bundle);
    let uncached = |fs, options: &BuildOptions| {
        worker_disk_build(
            fs,
            &BuildOptions {
                worker_cache_dir: None,
                ..options.clone()
            },
        )
        .0
    };
    assert_build_outputs_equal(&changed, &uncached(fs.clone(), &options));

    fs.insert("app/dep", "export default 'higher';");
    let (rerouted, _) = worker_disk_build(fs.clone(), &options);
    assert_ne!(changed.bundle, rerouted.bundle);
    assert_build_outputs_equal(&rerouted, &uncached(fs.clone(), &options));
    options.define.last_mut().unwrap().1 = "'other'".into();
    let (reconfigured, _) = worker_disk_build(fs.clone(), &options);
    assert_ne!(rerouted.bundle, reconfigured.bundle);
    assert_build_outputs_equal(&reconfigured, &uncached(fs.clone(), &options));

    let missing = worker_disk_project(None);
    let (failed, _) = worker_disk_build(missing.clone(), &options);
    assert!(failed.has_errors());
    assert_build_outputs_equal(&failed, &uncached(missing, &options));
    let (restored, restored_emits) = worker_disk_build(fs, &options);
    assert_build_outputs_equal(&restored, &reconfigured);
    assert_eq!(restored_emits, 0);
}

fn worker_snapshots(path: &Path) -> Vec<PathBuf> {
    std::fs::read_dir(path)
        .unwrap()
        .map(|file| file.unwrap().path())
        .filter(|file| file.extension().is_some_and(|ext| ext == "bin"))
        .collect()
}

#[test]
fn worker_disk_cache_isolates_top_level_entries_and_defaults_off() {
    let directory = tempfile::tempdir().unwrap();
    let workers = directory.path().join("workers");
    let options = BuildOptions {
        persistent_cache: Some(directory.path().join("main.bin")),
        ..BuildOptions::default()
    };
    let fs = Arc::new(MemoryFileSystem::from_files([
        (
            "app/index.js",
            "new Worker(new URL('./a/entry.js',import.meta.url));new Worker(new URL('./b/entry.js',import.meta.url));",
        ),
        (
            "app/a/entry.js",
            "new Worker(new URL('./nested.js',import.meta.url));",
        ),
        ("app/a/nested.js", "self.postMessage(1);"),
        ("app/b/entry.js", "self.postMessage(2);"),
    ]));
    let (initial, initial_emits) = worker_disk_build(fs.clone(), &options);
    assert!(!initial.has_errors(), "{:?}", initial.diagnostics);
    assert_eq!(initial_emits, 3);
    assert_eq!(worker_disk_build(fs.clone(), &options).1, initial_emits);
    assert_eq!(
        worker_snapshots(directory.path()),
        [directory.path().join("main.bin")]
    );
    assert!(!workers.exists());
    let options = BuildOptions {
        worker_cache_dir: Some(workers.clone()),
        ..options
    };
    let (filled, filled_emits) = worker_disk_build(fs.clone(), &options);
    assert_published_outputs_equal(&filled, &initial);
    assert_eq!(filled_emits, initial_emits);
    assert_eq!(worker_snapshots(&workers).len(), 2);
    let (restarted, restarted_emits) = worker_disk_build(fs, &options);
    assert_published_outputs_equal(&restarted, &initial);
    assert_eq!(
        restarted_emits, 1,
        "nested Worker stays one-shot and outside the disk cache"
    );
}

#[test]
fn worker_disk_cache_corruption_recovers_and_warning_is_local_to_the_attempt() {
    let directory = tempfile::tempdir().unwrap();
    let options = BuildOptions {
        worker_cache_dir: Some(directory.path().to_owned()),
        ..BuildOptions::default()
    };
    let fs = worker_disk_project(Some(("app/dep.js", "export default 'old';")));
    let (cold, _) = worker_disk_build(fs.clone(), &options);
    assert!(!cold.has_errors(), "{:?}", cold.diagnostics);
    let snapshots = worker_snapshots(directory.path());
    assert_eq!(snapshots.len(), 1);
    std::fs::write(&snapshots[0], b"broken snapshot").unwrap();
    let mut retained = BuildSession::new(fs.clone(), options.clone());
    let mut repaired = retained.build_entry(Path::new("app/index.js"));
    assert_eq!(repaired.diagnostics.len(), 1);
    let warning = repaired.diagnostics.remove(0);
    assert_eq!(warning.code.as_deref(), Some("WAKE_CACHE"));
    assert_eq!(warning.path.as_deref(), snapshots[0].to_str());
    assert_published_outputs_equal(&cold, &repaired);
    let before = ONE_SHOT_BUILDS.get();
    let replayed = retained.build_entry(Path::new("app/index.js"));
    assert_published_outputs_equal(&cold, &replayed);
    assert_eq!(ONE_SHOT_BUILDS.get(), before);
    let (warm, emits) = worker_disk_build(fs, &options);
    assert_eq!(emits, 0);
    assert_build_outputs_equal(&cold, &warm);
}

#[test]
fn worker_disk_cache_io_failure_is_nonfatal_for_multiple_workers() {
    let directory = tempfile::tempdir().unwrap();
    let blocked = directory.path().join("blocked");
    std::fs::write(&blocked, "keep this file").unwrap();
    let fs = Arc::new(MemoryFileSystem::from_files([
        (
            "app/index.js",
            "new Worker(new URL('./a.js',import.meta.url));new Worker(new URL('./b.js',import.meta.url));",
        ),
        ("app/a.js", "self.postMessage('a');"),
        ("app/b.js", "self.postMessage('b');"),
    ]));
    let options = BuildOptions {
        worker_cache_dir: Some(blocked.clone()),
        ..BuildOptions::default()
    };
    let (mut output, _) = worker_disk_build(fs.clone(), &options);
    assert!(!output.has_errors(), "{:?}", output.diagnostics);
    assert_eq!(output.diagnostics.len(), 1, "aggregate both cache attempts");
    let warning = output.diagnostics.remove(0);
    assert_eq!(warning.code.as_deref(), Some("WAKE_CACHE"));
    assert!(warning.notes.iter().any(|note| note.contains(".bin")));
    assert!(
        warning
            .notes
            .iter()
            .any(|note| note.contains("Worker 模块缓存"))
    );
    assert!(
        warning
            .notes
            .iter()
            .all(|note| !note.contains("内存缓存保持待写"))
    );
    let (cold, _) = worker_disk_build(fs, &BuildOptions::default());
    assert_build_outputs_equal(&cold, &output);
    assert_eq!(std::fs::read_to_string(blocked).unwrap(), "keep this file");
}

#[test]
fn worker_artifact_failed_candidate_does_not_replace_accepted_inputs() {
    const ORIGINAL: &str = "self.postMessage('accepted');";
    let fs = Arc::new(MemoryFileSystem::from_files([
        (
            "src/index.js",
            "new Worker(new URL('./worker.js',import.meta.url));",
        ),
        ("src/worker.js", ORIGINAL),
    ]));
    let options = BuildOptions::default();
    let request = BuildRequest::new("src/index.js");
    let mut accepted = BuildSession::new(fs.clone(), options.clone());
    let first = accepted.build_current(request.clone());
    assert!(!first.has_errors(), "{:?}", first.diagnostics);

    fs.insert("src/worker.js", "import './missing.js';");
    let start = ONE_SHOT_BUILDS.get();
    let mut candidate = accepted.fork(fs.clone(), options.clone(), None);
    let failed = candidate.build_current(request.clone());
    assert!(failed.has_errors());
    assert_eq!(ONE_SHOT_BUILDS.get() - start, 1);
    let cold = BuildSession::new(fs.clone(), options.clone()).build_current(request.clone());
    assert_published_outputs_equal(&failed, &cold);
    drop(candidate);

    fs.insert("src/worker.js", ORIGINAL);
    let start = ONE_SHOT_BUILDS.get();
    let mut recovered = accepted.fork(fs, options, None);
    assert_published_outputs_equal(&first, &recovered.build_current(request));
    assert_eq!(
        ONE_SHOT_BUILDS.get() - start,
        0,
        "accepted Worker survived candidate failure"
    );
}

#[test]
fn worker_artifact_nested_worker_resolves_new_higher_priority_dependency() {
    let fs = Arc::new(MemoryFileSystem::from_files([
        (
            "src/index.js",
            "new Worker(new URL('./outer.js',import.meta.url));",
        ),
        (
            "src/outer.js",
            "new Worker(new URL('./inner.js',import.meta.url));",
        ),
        (
            "src/inner.js",
            "import value from './dep';self.postMessage(value);",
        ),
        ("src/dep.js", "export default 'old';"),
    ]));
    let options = BuildOptions::default();
    let request = BuildRequest::new("src/index.js");
    let mut accepted = BuildSession::new(fs.clone(), options.clone());
    let start = ONE_SHOT_BUILDS.get();
    let initial = accepted.build_current(request.clone());
    assert!(!initial.has_errors(), "{:?}", initial.diagnostics);
    assert_eq!(ONE_SHOT_BUILDS.get() - start, 2);

    let mut rescanned = accepted.fork(fs.clone(), options.clone(), None);
    assert_published_outputs_equal(&initial, &rescanned.build_current(request.clone()));
    assert_eq!(
        ONE_SHOT_BUILDS.get() - start,
        2,
        "outer hit skips both one-shot builds"
    );

    fs.insert("src/dep", "export default 'new';");
    let changes = [PathBuf::from("src/dep")];
    let mut changed = rescanned.fork(fs.clone(), options.clone(), Some((&changes, true)));
    let updated = changed.build_current(request.clone());
    assert!(!updated.has_errors(), "{:?}", updated.diagnostics);
    assert_eq!(ONE_SHOT_BUILDS.get() - start, 4);
    assert_ne!(updated.bundle, initial.bundle);
    let cold = BuildSession::new(fs, options).build_current(request);
    assert_published_outputs_equal(&updated, &cold);
}

#[test]
fn worker_artifact_option_change_rebuilds_worker_and_matches_cold() {
    let fs = Arc::new(MemoryFileSystem::from_files([
        (
            "src/index.js",
            "new Worker(new URL('./worker.js',import.meta.url));",
        ),
        (
            "src/worker.js",
            "self.postMessage(new URL('./logo.svg',import.meta.url));",
        ),
        ("src/logo.svg", "<svg/>"),
    ]));
    let mut retained = IncrementalBundler::new(fs.clone());
    retained.enable_load_cache();
    let entry = Path::new("src/index.js");
    let initial = retained.build(entry);
    assert!(!initial.has_errors(), "{:?}", initial.diagnostics);

    let start = ONE_SHOT_BUILDS.get();
    assert_published_outputs_equal(&initial, &retained.build(entry));
    assert_eq!(ONE_SHOT_BUILDS.get(), start);
    let changed = retained.set_public_path("/updated/").build(entry);
    assert_eq!(ONE_SHOT_BUILDS.get() - start, 1);
    let worker_name = |output: &BuildOutput| {
        output
            .assets
            .iter()
            .find(|asset| asset.file_name.ends_with(".js"))
            .unwrap()
            .file_name
            .clone()
    };
    assert_ne!(worker_name(&initial), worker_name(&changed));
    let cold = IncrementalBundler::new(fs)
        .set_public_path("/updated/")
        .build(entry);
    assert_published_outputs_equal(&changed, &cold);
}

#[test]
fn one_shot_and_retained_sessions_produce_identical_complete_outputs() {
    for isolated in [false, true] {
        compare_split_session_outputs(isolated);
    }
}

fn compare_split_session_outputs(isolated: bool) {
    let fs = Arc::new(MemoryFileSystem::new());
    fs.insert(
            "src/index.js",
            "import './global.css';import logo from './logo.png';export {logo};export const load=()=>import('./lazy.js');",
        );
    fs.insert(
        "src/lazy.js",
        "export const value='lazy';export const deeper=()=>import('./deeper.js');",
    );
    fs.insert("src/deeper.js", "export const value='deeper';");
    fs.insert("src/global.css", "body { color: rebeccapurple; }");
    fs.insert("src/logo.png", vec![0_u8, 1, 2, 3]);
    let options = BuildOptions {
        extract_css: true,
        asset_inline_limit: 0,
        minify: true,
        dead_module_elimination: true,
        source_map: true,
        tree_shaking: true,
        code_splitting: true,
        experimental_isolated_chunks: isolated,
        entry_chunk_name: Some("application".to_string()),
        ..BuildOptions::default()
    };
    let request = BuildRequest::new("src/index.js");

    let mut retained = BuildSession::new(fs.clone(), options.clone());
    let retained_output = retained.build_current(request.clone());
    let one_shot_output = BuildSession::new_one_shot(fs, options).build_once(request.clone());

    assert!(
        !retained_output.has_errors(),
        "{:?}",
        retained_output.diagnostics
    );
    assert!(
        !one_shot_output.has_errors(),
        "{:?}",
        one_shot_output.diagnostics
    );
    assert_build_outputs_equal(&retained_output, &one_shot_output);
    assert!(retained_output.chunks.len() > 1);
    for chunk in &retained_output.chunks {
        assert_eq!(
            chunk.code.contains("__wake_register__"),
            isolated && !chunk.is_entry
        );
        assert_eq!(
            chunk.code.contains("__wake_start__"),
            isolated && chunk.is_entry
        );
        let map: serde_json::Value =
            serde_json::from_str(chunk.source_map.as_ref().unwrap()).unwrap();
        assert_eq!(map["file"], chunk.file_name);
        assert!(!map["mappings"].as_str().unwrap().is_empty());
    }
}

#[test]
fn p2_delivery_policy_replans_without_changing_factories() {
    let fs = Arc::new(MemoryFileSystem::from_files([
        (
            "app.js",
            "import './base.css';globalThis.show=()=>import('./lazy.js');",
        ),
        ("base.css", "body { color: red }"),
        ("lazy.js", "export const value = 42;"),
    ]));
    let options = BuildOptions {
        code_splitting: true,
        extract_css: true,
        experimental_isolated_chunks: true,
        ..BuildOptions::default()
    };
    let request = BuildRequest::new("app.js");
    let mut session = BuildSession::new(fs.clone(), options.clone());
    let a = session.build_current(request.clone());
    let secure = BuildOptions {
        browser_delivery: crate::BrowserDelivery {
            integrity: true,
            layered: true,
            credentials: true,
            ..Default::default()
        },
        ..options
    };
    let b = BuildSession::new_one_shot(fs.clone(), secure.clone()).build_once(request.clone());
    let mut retained = BuildSession::new(fs, secure);
    let c = retained.build_current(request);
    assert_published_outputs_equal(&b, &c);
    let start = b.browser_startup.as_ref().unwrap();
    assert_eq!(start.runtime, a.browser_startup.as_ref().unwrap().runtime);
    assert!(
        start.preloads.is_empty(),
        "explicit dynamic imports must stay lazy"
    );
    assert_eq!(start.layers.len(), 1);
    assert_eq!(start.cross_origin, Some("use-credentials"));
    for file in [&b.entry().file_name, &b.entry().styles[0], &start.runtime] {
        assert!(start.integrity[file].starts_with("sha256-"));
    }
    assert_ne!(a.entry().file_name, b.entry().file_name);
    assert_eq!(a.chunks[1].file_name, b.chunks[1].file_name);
    assert_eq!(a.chunks[1].code, b.chunks[1].code);
}

#[test]
fn one_shot_session_owns_jsx_options_and_skips_retained_load_cache() {
    let fs = Arc::new(MemoryFileSystem::from_files([(
        "src/index.jsx",
        "export const view=<section>hello</section>;",
    )]));
    let options = BuildOptions {
        external_packages: vec!["@example/jsx".to_string()],
        jsx: JsxOptions {
            development: true,
            script: Default::default(),
            import_source: String::from("@example/jsx"),
        },
        entry_chunk_name: Some("client".to_string()),
        single_chunk_content_hash: true,
        ..BuildOptions::default()
    };
    let retained = BuildSession::new(fs.clone(), options.clone());
    assert!(retained.bundler.load_cache_enabled_for_test());

    let one_shot = BuildSession::new_one_shot(fs, options);
    assert_eq!(one_shot.lifetime, SessionLifetime::OneShot);
    assert!(!one_shot.bundler.load_cache_enabled_for_test());
    let output = one_shot.build_once(BuildRequest::new("src/index.jsx"));

    assert!(!output.has_errors(), "{:?}", output.diagnostics);
    assert!(output.bundle.contains("@example/jsx/jsx-dev-runtime"));
    assert!(output.bundle.contains("jsxDEV"));
    assert!(output.entry().file_name.starts_with("client."));
    assert!(output.entry().file_name.ends_with(".js"));
}

#[test]
#[should_panic(expected = "one-shot sessions must be consumed with BuildSession::build_once")]
fn one_shot_session_rejects_retained_build_api() {
    let fs = Arc::new(MemoryFileSystem::from_files([(
        "src/index.js",
        "export const value=1;",
    )]));
    let mut session = BuildSession::new_one_shot(fs, BuildOptions::default());
    let _ = session.build(BuildRequest::new("src/index.js"));
}

#[test]
fn federation_build_plan_applies_every_bundler_scoped_input() {
    let fs = MemoryFileSystem::from_files([
        (
            "src/index.js",
            "export const fallback=()=>import('./fallback.js');export const app=()=>import('./app.js');",
        ),
        (
            "src/fallback.js",
            "import {value} from 'shared-a';export {value};",
        ),
        (
            "src/app.js",
            "import {value} from 'shared-a';export {value};export const remote=()=>import('catalog/Other');",
        ),
        (
            "node_modules/shared-a/package.json",
            r#"{"name":"shared-a","version":"1.0.0","main":"index.js"}"#,
        ),
        (
            "node_modules/shared-a/index.js",
            "export const value='shared';",
        ),
    ]);
    let options = BuildOptions {
        code_splitting: true,
        experimental_isolated_chunks: true,
        federation: FederationBuildPlan {
            remotes: vec!["catalog".to_string()],
            shared: vec![(
                "shared-a".to_string(),
                "shared-a".to_string(),
                "group".to_string(),
            )],
            shared_fallback_roots: vec![PathBuf::from("src/fallback.js")],
            entry_export: Some(FederationEntryExport::build_scoped(
                "shell",
                "./__wake_container__",
            )),
            expose_roots: vec![("app".to_string(), "./Widget".to_string())],
        },
        ..BuildOptions::default()
    };

    let output = BuildSession::new_one_shot(Arc::new(fs), options)
        .build_once(BuildRequest::new("src/index.js"));

    assert!(!output.has_errors(), "{:?}", output.diagnostics);
    let fallback = output
        .chunks
        .iter()
        .find(|chunk| chunk.name == "fallback")
        .expect("shared fallback chunk");
    assert!(!fallback.code.contains("__wake_require__.shared("));
    let app = output
        .chunks
        .iter()
        .find(|chunk| chunk.name == "app")
        .expect("expose application chunk");
    assert!(
        app.code
            .contains("__wake_require__.shared(\"shared-a\", \"group\")"),
        "{}",
        app.code
    );
    assert!(
        app.code
            .contains("runtimeImport(\"catalog/Other\", \"./Widget\")")
            || app
                .code
                .contains("runtimeImport(\"catalog/Other\",\"./Widget\")"),
        "{}",
        app.code
    );
    assert!(output.entry().code.contains("loadFederatedAsset"));
    assert!(
        output
            .entry()
            .code
            .contains("__wake_federation_asset_context__.buildId")
    );
}

#[test]
fn mixed_batch_reads_each_input_once_and_matches_cold() {
    let fs = Arc::new(MemoryFileSystem::from_files([
        ("entry.js", "import './a.js'; import './b.js';"),
        ("a.js", "console.log('a');"),
        ("b.js", "console.log('b');"),
    ]));
    let mut session = BuildSession::new(fs.clone(), BuildOptions::default());
    let req = BuildRequest::new("entry.js");
    assert!(!session.build_current_ref(req.clone()).has_errors());
    for text in [
        "console.log('new');",
        "import './a.js'; console.log('new');",
    ] {
        let before = session.load_exec_count();
        session.invalidate_paths(&["a.js".into(), "b.js".into(), "a.js".into()], false);
        fs.insert("b.js", text);
        let next = session.build_current(req.clone());
        assert_eq!(session.load_exec_count() - before, 2);
        let cold =
            BuildSession::new(fs.clone(), BuildOptions::default()).build_current(req.clone());
        assert_published_outputs_equal(&next, &cold);
    }
}

#[test]
fn registration_rescan_rereads_sources_and_reuses_verified_optimizer_jobs() {
    use crate::incremental::OPTIMIZER_JOBS;
    let fs = Arc::new(MemoryFileSystem::from_files([
        ("entry.js", "import './dep.js';"),
        ("dep.js", "console.log('old');"),
    ]));
    let mut session = BuildSession::new(fs.clone(), BuildOptions::default());
    let req = BuildRequest::new("entry.js");
    let first = session.build_current(req.clone());
    let loads = session.load_exec_count();
    let jobs = OPTIMIZER_JOBS.get();
    session.invalidate_filesystem();
    let same = session.build_current(req.clone());
    assert_published_outputs_equal(&first, &same);
    assert_eq!(session.load_exec_count() - loads, 2);
    assert_eq!(OPTIMIZER_JOBS.get() - jobs, 0);
    fs.insert("dep.js", "console.log('new');");
    session.invalidate_filesystem();
    let edited = session.build_current(req.clone());
    assert_eq!(OPTIMIZER_JOBS.get() - jobs, 1);
    assert_ne!(edited.bundle, first.bundle);
    let cold = BuildSession::new(fs, BuildOptions::default()).build_current(req);
    assert_published_outputs_equal(&edited, &cold);
}

#[test]
fn moving_an_import_preserves_hot_linkage_and_refreshes_source_positions() {
    let fs = Arc::new(MemoryFileSystem::from_files([
        ("entry.js", "import './field.js';"),
        ("field.js", "import './dep.js'; console.log(1);"),
        ("dep.js", "console.log('dependency');"),
    ]));
    let options = BuildOptions {
        source_map: true,
        module_hot: true,
        code_splitting: true,
        tree_shaking: true,
        ..Default::default()
    };
    let req = BuildRequest::new("entry.js");
    let mut session = BuildSession::new(fs.clone(), options.clone());
    let previous = session.build_current(req.clone());
    let reused = session.link_plan_reuse_count();
    fs.insert(
        "field.js",
        "// 移动位置 😀\nimport './dep.js'; console.log(2);",
    );
    session.invalidate_paths(&["field.js".into()], false);
    let changed = session.build_current(req.clone());
    let cold = BuildSession::new(fs, options).build_current(req);
    assert_published_outputs_equal(&changed, &cold);
    assert_eq!(changed.entry().source_map, cold.entry().source_map);
    assert_eq!(changed.updated_module_count, 1);
    assert_eq!(session.link_plan_reuse_count(), reused + 1);
    let old = previous.hot.as_ref().unwrap();
    for output in [&changed, &cold] {
        let (_, factory) = output.hot.as_ref().unwrap().replacement(old).unwrap();
        assert!(factory.contains("console.log(2)"));
    }
}

#[test]
fn static_edit_only_requests_changed_body_and_keeps_hot_maps() {
    use crate::incremental::BODY_REQUESTS;
    let fs = Arc::new(MemoryFileSystem::from_files([
        ("entry.js", "import './a.js'; import './b.js';"),
        ("a.js", "console.log(0)"),
        ("b.js", "console.log('unchanged')"),
    ]));
    let options = BuildOptions {
        source_map: true,
        module_hot: true,
        tree_shaking: true,
        code_splitting: true,
        ..Default::default()
    };
    let req = BuildRequest::new("entry.js");
    let mut session = BuildSession::new(fs.clone(), options.clone());
    let mut prior = session.build_current(req.clone());
    for value in ["one", "two", "三"] {
        fs.insert("a.js", format!("console.log('{value}')"));
        session.invalidate_paths(&["a.js".into()], false);
        let before = BODY_REQUESTS.get();
        let next = session.build_current(req.clone());
        assert_eq!(BODY_REQUESTS.get() - before, 1);
        let cold = BuildSession::new(fs.clone(), options.clone()).build_current(req.clone());
        assert_published_outputs_equal(&next, &cold);
        assert_eq!(next.entry().source_map, cold.entry().source_map);
        assert!(
            next.hot
                .as_ref()
                .unwrap()
                .replacement(prior.hot.as_ref().unwrap())
                .is_some()
        );
        prior = next;
    }
    fs.insert("a.js", "await Promise.resolve(1)");
    session.invalidate_paths(&["a.js".into()], false);
    let next = session.build_current(req.clone());
    let cold = BuildSession::new(fs, options).build_current(req);
    assert_published_outputs_equal(&next, &cold);
    assert!(
        next.hot
            .unwrap()
            .replacement(prior.hot.as_ref().unwrap())
            .is_none()
    );
}

#[test]
fn dense_session_moves_entry_ids_only_while_layout_is_stable() {
    let fs = Arc::new(MemoryFileSystem::default());
    let mut entry = String::new();
    for id in 0..1024 {
        entry.push_str(&format!("import './m{id}.js';"));
        fs.insert(format!("m{id}.js"), format!("console.log({id});"));
    }
    fs.insert("entry.js", entry);
    let options = BuildOptions {
        module_hot: true,
        entry_chunk_name: Some("application".to_string()),
        tree_shaking: true,
        code_splitting: true,
        ..Default::default()
    };
    let req = BuildRequest::new("entry.js");
    let mut session = BuildSession::new(fs.clone(), options.clone());
    let ptr = session
        .build_current_ref(req.clone())
        .entry()
        .module_ids
        .as_ptr();
    fs.insert("m999.js", "console.log('new');");
    session.invalidate_paths(&["m999.js".into()], false);
    let out = session.build_current_ref(req.clone());
    assert_eq!(out.entry().module_ids.as_ptr(), ptr);
    assert!(out.entry().module_ids.iter().copied().eq(0..1025));
    for value in ["x", "longer text 🦀", "edited text 🦀", "z"] {
        fs.insert("m999.js", format!("console.log('{value}');"));
        session.invalidate_paths(&["m999.js".into()], false);
        let out = session.build_current_ref(req.clone());
        let hash = xxhash_rust::xxh3::xxh3_64(out.bundle.as_bytes()) as u32;
        assert_eq!(out.entry().file_name, format!("application.{hash:08x}.js"));
        assert_eq!(out.entry().code, out.bundle);
    }
    // Two deferred publications can reuse IDs, but their immutable text
    // snapshots must remain independent, even across a later eager edit.
    let mut previous = None;
    for rev in [1, 2] {
        fs.insert("m999.js", format!("console.log('dev-{rev}');"));
        session.invalidate_paths(&["m999.js".into()], false);
        let (out, snapshot) = session.build_for_dev(req.clone());
        assert_eq!(out.entry().module_ids.as_ptr(), ptr);
        let snapshot = snapshot.unwrap();
        assert!(!snapshot.is_materialized());
        if let Some(old) = previous.replace(snapshot) {
            assert!(old.code().contains("dev-1"));
        }
    }
    fs.insert("m999.js", "console.log('eager');");
    session.invalidate_paths(&["m999.js".into()], false);
    let eager = session.build_current_ref(req.clone());
    assert!(eager.bundle.contains("eager"));
    assert!(previous.unwrap().code().contains("dev-2"));
    fs.insert("m999.js", "import('./extra.js');");
    fs.insert("extra.js", "console.log('extra');");
    session.invalidate_paths(&["m999.js".into()], false);
    let next = session.build_current_ref(req.clone());
    let cold = BuildSession::new(fs, options).build_current(req);
    assert_published_outputs_equal(next, &cold);
}

#[test]
fn fixed_output_session_skips_unused_mappings_but_mapped_fork_rebuilds_them() {
    use wake_compiler_core::MapMode;
    let fs = Arc::new(MemoryFileSystem::from_files([
        ("entry.js", "import './leaf.js';"),
        ("leaf.js", "console.log('leaf');"),
    ]));
    let mut plain = BuildSession::new(fs.clone(), BuildOptions::default());
    assert_eq!(plain.bundler.direct_map_mode(), MapMode::None);
    let req = BuildRequest::new("entry.js");
    let output = plain.build_files(req.clone());
    assert!(!output.has_errors());
    assert!(output.entry().source_map.is_none());
    let options = BuildOptions {
        source_map: true,
        ..Default::default()
    };
    let mut fork = plain.fork(fs.clone(), options.clone(), Some((&[], false)));
    assert_eq!(fork.bundler.direct_map_mode(), MapMode::SourceMap);
    let mapped = fork.build_files(req.clone());
    let cold = BuildSession::new(fs, options).build_files(req);
    assert!(!mapped.has_errors());
    assert!(mapped.entry().source_map.is_some());
    assert_eq!(mapped.entry().source_map, cold.entry().source_map);
    assert_eq!(mapped.entry().code, output.entry().code);
}
