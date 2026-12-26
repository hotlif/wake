use std::path::PathBuf;
use std::sync::Arc;

use wake_bundler::{BuildOptions, BuildRequest, BuildSession};
use wake_common::MemoryFileSystem;

fn candidate_fixture(value: &str) -> Arc<MemoryFileSystem> {
    let mut files = vec![(
        "index.js".to_owned(),
        (0..128)
            .map(|id| format!("import './m{id}.js';\n"))
            .collect::<String>(),
    )];
    files.extend((0..128).map(|id| {
        (
            format!("m{id}.js"),
            format!(
                "console.log({id}, {});",
                if id == 127 { value } else { "0" }
            ),
        )
    }));
    Arc::new(MemoryFileSystem::from_files(files))
}

#[test]
fn locally_bound_require_does_not_load_a_second_bundled_runtime() {
    let sources = [
        "function local(require){return require('./missing.js')}console.log(local(x=>x));",
        "function local(){return require('./missing.js');var require;}console.log(local);",
        "{const require=x=>x;console.log((require)('./missing.js'));}",
        "try{throw x=>x}catch(require){console.log(require('./missing.js'));}",
        "function local({require}){return require('./missing.js')}console.log(local({require:x=>x}));",
    ];
    for source in sources {
        for minify in [false, true] {
            for tree_shaking in [false, true] {
                let fs = Arc::new(MemoryFileSystem::from_files([("index.js", source)]));
                let mut session = BuildSession::new(
                    fs,
                    BuildOptions {
                        minify,
                        tree_shaking,
                        ..BuildOptions::default()
                    },
                );
                let output = session.build_current(BuildRequest::new("index.js"));
                assert!(!output.has_errors(), "{source}: {:?}", output.diagnostics);
                assert_eq!(output.module_count, 1);
                assert_eq!(session.load_exec_count(), 1);
            }
        }
    }
}

#[test]
fn require_binding_edits_and_persistent_summaries_match_cold_builds() {
    let directory = tempfile::tempdir().unwrap();
    let fs = Arc::new(MemoryFileSystem::from_files([
        (
            "index.js",
            "function local(require){return require('./missing.js')}console.log(local(x=>x),require('./real.js'));",
        ),
        ("real.js", "module.exports=42;"),
    ]));
    let options = BuildOptions {
        persistent_cache: Some(directory.path().join("cache")),
        source_map: true,
        ..BuildOptions::default()
    };
    let request = BuildRequest::new("index.js");
    let first = BuildSession::new(fs.clone(), options.clone()).build_current(request.clone());
    assert!(!first.has_errors(), "{:?}", first.diagnostics);
    assert_eq!(first.module_count, 2);
    let mut reopened = BuildSession::new(fs.clone(), options.clone());
    let hot = reopened.build_current(request.clone());
    assert_same_output(&hot, &first);
    assert_eq!(
        hot.cached_module_count, 2,
        "fresh session must exercise persistent summaries"
    );

    fs.insert("index.js", "function local(){return require('./missing.js')}console.log(local(),require('./real.js'));");
    let changed = [PathBuf::from("index.js")];
    let mut edited = reopened.fork(fs.clone(), options.clone(), Some((&changed, false)));
    let failed = edited.build_current(request.clone());
    assert!(
        failed.has_errors(),
        "removing the binding must restore dependency resolution"
    );
    assert!(
        failed
            .diagnostics
            .iter()
            .any(|diagnostic| diagnostic.message.contains("./missing.js"))
    );
    fs.insert("missing.js", "module.exports=7;");
    let cold_options = BuildOptions {
        persistent_cache: None,
        ..options.clone()
    };
    let cold = BuildSession::new(fs.clone(), cold_options).build_current(request.clone());
    let mut recovered = reopened.fork(fs, options, None);
    assert_same_output(&recovered.build_current(request), &cold);
    assert_eq!(cold.module_count, 3);
}

fn assert_same_output(actual: &wake_bundler::BuildOutput, cold: &wake_bundler::BuildOutput) {
    assert!(!actual.has_errors(), "{:?}", actual.diagnostics);
    assert!(!cold.has_errors(), "{:?}", cold.diagnostics);
    assert_eq!(actual.bundle, cold.bundle);
    assert_eq!(actual.module_count, cold.module_count);
    assert_eq!(
        actual
            .chunks
            .iter()
            .map(|c| (&c.file_name, &c.code, &c.source_map))
            .collect::<Vec<_>>(),
        cold.chunks
            .iter()
            .map(|c| (&c.file_name, &c.code, &c.source_map))
            .collect::<Vec<_>>()
    );
    assert_eq!(
        actual
            .assets
            .iter()
            .map(|a| (&a.file_name, &a.bytes))
            .collect::<Vec<_>>(),
        cold.assets
            .iter()
            .map(|a| (&a.file_name, &a.bytes))
            .collect::<Vec<_>>()
    );
}

#[test]
fn crab_css_persistent_hits_only_restore_static_inputs_for_style_evaluation() {
    let directory = tempfile::tempdir().unwrap();
    let fs = Arc::new(MemoryFileSystem::from_files([
        (
            "index.js",
            "import { box } from './style'; import { plain } from './plain'; console.log(box, plain);",
        ),
        ("plain.js", "export const plain = 42;"),
        (
            "style.js",
            "import { css } from '@crab-dev/css';
             import { pad } from './bridge';
             export const box = css`padding: ${pad};`;
             export const load = () => import('./lazy');
             export const other = require('./other');",
        ),
        ("lazy.js", "export const lazy = 'lazy';"),
        ("other.js", "module.exports = 123;"),
        ("bridge.js", "export { space as pad } from './token';"),
        ("token.js", "export const space = '12px';"),
        (
            "node_modules/@crab-dev/css/package.json",
            r#"{"name":"@crab-dev/css","main":"index.js"}"#,
        ),
        (
            "node_modules/@crab-dev/css/index.js",
            "export function css() { throw Error('uncompiled') }",
        ),
    ]));
    let options = BuildOptions {
        persistent_cache: Some(directory.path().join("cache.bin")),
        css_in_js: true,
        extract_css: true,
        code_splitting: true,
        ..BuildOptions::default()
    };
    let request = BuildRequest::new("index.js");
    let cold = || {
        BuildSession::new(
            fs.clone(),
            BuildOptions {
                persistent_cache: None,
                ..options.clone()
            },
        )
        .build_current(request.clone())
    };
    let check_style = |out: &wake_bundler::BuildOutput, value: &str| {
        let css = out
            .assets
            .iter()
            .find(|asset| asset.is_css)
            .expect("extracted CSS");
        assert!(std::str::from_utf8(&css.bytes).unwrap().contains(value));
    };
    let first = BuildSession::new(fs.clone(), options.clone()).build_current(request.clone());
    assert_same_output(&first, &cold());
    check_style(&first, "12px");
    let mut reopened = BuildSession::new(fs.clone(), options.clone());
    let warm = reopened.build_current(request.clone());
    assert_same_output(&warm, &first);
    assert_eq!(warm.updated_module_count, 1, "only style.js needs new code");
    assert_eq!(warm.cached_module_count, first.module_count - 1);
    assert_eq!(reopened.load_exec_count(), 8, "read current sources");
    assert_eq!(
        reopened.task_exec_count(),
        6,
        "four static inputs, one optimization and one emission"
    );

    // The style source and the intermediate re-export are both unchanged.
    fs.insert("token.js", "export const space = '31px';");
    let changed = BuildSession::new(fs.clone(), options.clone()).build_current(request.clone());
    assert_same_output(&changed, &cold());
    check_style(&changed, "31px");
    assert_eq!(
        changed.updated_module_count, 2,
        "only token.js and style.js"
    );

    // Reuse the same disk entries for injected styles and a newly requested source map.
    let injected = BuildOptions {
        extract_css: false,
        source_map: true,
        ..options.clone()
    };
    let mapped = BuildSession::new(fs.clone(), injected.clone()).build_current(request.clone());
    let uncached = BuildSession::new(
        fs.clone(),
        BuildOptions {
            persistent_cache: None,
            ..injected
        },
    )
    .build_current(request.clone());
    assert_same_output(&mapped, &uncached);
    assert_eq!(mapped.updated_module_count, 1);
    assert!(mapped.bundle.contains("31px"));
    assert!(!mapped.assets.iter().any(|asset| asset.is_css));

    fs.insert("token.js", "export const space = compute();");
    let invalid = BuildSession::new(fs.clone(), options.clone()).build_current(request.clone());
    assert!(
        invalid
            .diagnostics
            .iter()
            .any(
                |diagnostic| diagnostic.code.as_deref() == Some("CRAB_CSS_STATIC_VALUE")
                    && diagnostic.is_error()
            )
    );
    fs.insert("token.js", "export const space = '31px';");
    let mut candidate = reopened.fork(fs.clone(), options, None);
    let rescanned = candidate.build_current(request);
    assert_same_output(&rescanned, &changed);
    check_style(&rescanned, "31px");
}

#[test]
fn candidate_forks_reuse_compilation_and_isolate_failure() {
    let options = BuildOptions {
        source_map: true,
        code_splitting: true,
        css_in_js: true,
        ..BuildOptions::default()
    };
    let request = BuildRequest::new("index.js");
    let mut accepted = BuildSession::new(candidate_fixture("1"), options.clone());
    let first = accepted.build_current(request.clone());
    assert!(!first.has_errors());
    let mut rescan = accepted.fork(candidate_fixture("1"), options.clone(), None);
    let scanned = rescan.build_current(request.clone());
    assert_eq!(scanned.updated_module_count, 0);
    assert_eq!(scanned.cached_module_count, 129);
    assert_eq!(
        rescan.load_exec_count(),
        129,
        "Rescan must still reread authoritative inputs"
    );
    assert_same_output(&scanned, &first);

    let changed = [PathBuf::from("m127.js")];
    let mut edited = accepted.fork(
        candidate_fixture("2"),
        options.clone(),
        Some((&changed, false)),
    );
    let output = edited.build_current(request.clone());
    assert_eq!(output.updated_module_count, 1);
    assert_eq!(output.cached_module_count, 128);
    assert_eq!(edited.load_exec_count(), 1);
    let cold =
        BuildSession::new(candidate_fixture("2"), options.clone()).build_current(request.clone());
    assert_same_output(&output, &cold);
    assert_same_output(&accepted.build_current(request.clone()), &first);

    let mut broken = accepted.fork(
        candidate_fixture("("),
        options.clone(),
        Some((&changed, false)),
    );
    assert!(broken.build_current(request.clone()).has_errors());
    assert_same_output(&accepted.build_current(request.clone()), &first);
    let mut recovered = accepted.fork(candidate_fixture("3"), options.clone(), None);
    let output = recovered.build_current(request.clone());
    assert_eq!(output.updated_module_count, 1);
    let cold = BuildSession::new(candidate_fixture("3"), options).build_current(request);
    assert_same_output(&output, &cold);
}

#[test]
fn candidate_forks_revalidate_structure_and_changed_options() {
    let options = BuildOptions {
        code_splitting: true,
        source_map: true,
        ..BuildOptions::default()
    };
    let request = BuildRequest::new("index.js");
    let mut accepted = BuildSession::new(candidate_fixture("1"), options.clone());
    assert!(!accepted.build_current(request.clone()).has_errors());
    let fs = candidate_fixture("2");
    fs.insert("m127.js", "import('./added.js').then(console.log);");
    fs.insert("added.js", "export const added = 123;");
    let changed = [PathBuf::from("m127.js"), PathBuf::from("added.js")];
    let mut candidate = accepted.fork(fs.clone(), options.clone(), Some((&changed, true)));
    let output = candidate.build_current(request.clone());
    let cold = BuildSession::new(fs.clone(), options.clone()).build_current(request.clone());
    assert_same_output(&output, &cold);
    let removed = candidate_fixture("2");
    let mut without_chunk =
        candidate.fork(removed.clone(), options.clone(), Some((&changed, true)));
    let output = without_chunk.build_current(request.clone());
    let cold = BuildSession::new(removed, options.clone()).build_current(request.clone());
    assert_same_output(&output, &cold);
    let changed_options = BuildOptions {
        define: vec![("console.log".into(), "console.warn".into())],
        ..options
    };
    let mut reconfigured = accepted.fork(fs.clone(), changed_options.clone(), Some((&[], false)));
    let output = reconfigured.build_current(request.clone());
    assert_eq!(
        output.cached_module_count, 0,
        "changed semantic options must not inherit tasks"
    );
    let cold = BuildSession::new(fs, changed_options).build_current(request);
    assert_same_output(&output, &cold);
}

#[test]
fn candidate_css_token_changes_match_cold_output() {
    fn fixture(color: &str) -> Arc<MemoryFileSystem> {
        Arc::new(MemoryFileSystem::from_files([
            ("node_modules/@crab-dev/css/package.json".to_owned(),
                r#"{"name":"@crab-dev/css","version":"0.1.32","main":"index.js"}"#.to_owned()),
            ("node_modules/@crab-dev/css/index.js".to_owned(), "export const css = () => {};".to_owned()),
            ("tokens.js".to_owned(), format!("export const color = '{color}';")),
            ("index.js".to_owned(), "import { css } from '@crab-dev/css'; import { color } from './tokens.js'; export const box = css`color: ${color};`;".to_owned()),
        ]))
    }
    for extract_css in [false, true] {
        let options = BuildOptions {
            css_in_js: true,
            extract_css,
            source_map: true,
            ..BuildOptions::default()
        };
        let request = BuildRequest::new("index.js");
        let mut accepted = BuildSession::new(fixture("red"), options.clone());
        let first = accepted.build_current(request.clone());
        assert!(!first.has_errors());
        let mut rescan = accepted.fork(fixture("red"), options.clone(), None);
        let scanned = rescan.build_current(request.clone());
        assert_same_output(&scanned, &first);
        assert_eq!(scanned.updated_module_count, 0);
        let changed = [PathBuf::from("tokens.js")];
        let mut candidate =
            accepted.fork(fixture("blue"), options.clone(), Some((&changed, false)));
        let output = candidate.build_current(request.clone());
        let cold = BuildSession::new(fixture("blue"), options).build_current(request.clone());
        assert_same_output(&output, &cold);
        assert_same_output(&accepted.build_current(request), &first);
        let css = if extract_css {
            String::from_utf8(
                output
                    .assets
                    .iter()
                    .find(|asset| asset.is_css)
                    .unwrap()
                    .bytes
                    .clone(),
            )
            .unwrap()
        } else {
            output.bundle
        };
        assert!(css.contains("color: blue"), "{css}");
        assert!(!css.contains("color: red"), "{css}");
    }
}

/// Stable work-count gate for the edit-one path. This intentionally asserts architectural work
/// avoidance rather than wall-clock milliseconds, which are too noisy on shared CI runners.
#[test]
fn edit_one_keeps_scan_link_and_codegen_work_local() {
    const MODULES: usize = 2_000;
    let mut files = Vec::with_capacity(MODULES);
    for id in 0..MODULES {
        let left = id * 2 + 1;
        let right = id * 2 + 2;
        let mut source = String::new();
        if left < MODULES {
            source.push_str(&format!("import './m{left}.js';\n"));
        }
        if right < MODULES {
            source.push_str(&format!("import './m{right}.js';\n"));
        }
        source.push_str(&format!("export const value = {id};\n"));
        files.push((format!("m{id}.js"), source));
    }

    let fs = Arc::new(MemoryFileSystem::from_files(files));
    let mut session = BuildSession::new(
        fs.clone(),
        BuildOptions {
            tree_shaking: true,
            code_splitting: true,
            ..BuildOptions::default()
        },
    );
    let request = BuildRequest::new("m0.js");
    let first = session.build_current(request.clone());
    assert!(!first.has_errors(), "{:?}", first.diagnostics);
    assert_eq!(first.module_count, MODULES);

    let loads = session.load_exec_count();
    let resolves = session.resolve_exec_count();
    let topology_reuses = session.topology_reuse_count();
    let link_reuses = session.link_plan_reuse_count();
    let changed = PathBuf::from(format!("m{}.js", MODULES - 1));
    fs.insert(&changed, "export const value = 9999;\n");
    session.invalidate_paths(std::slice::from_ref(&changed), false);
    let rebuilt = session.build_current(request);

    assert!(!rebuilt.has_errors(), "{:?}", rebuilt.diagnostics);
    assert_eq!(rebuilt.updated_module_count, 1);
    assert_eq!(rebuilt.cached_module_count, MODULES - 1);
    assert_eq!(session.load_exec_count() - loads, 1);
    assert_eq!(session.resolve_exec_count(), resolves);
    assert_eq!(session.topology_reuse_count() - topology_reuses, 1);
    assert_eq!(session.link_plan_reuse_count() - link_reuses, 1);
}

#[test]
fn long_session_recovers_from_errors_and_matches_cold_chunks() {
    let edits = std::env::var("WAKE_STRESS_EDITS")
        .map(|count| count.parse::<usize>().expect("edit count"))
        .unwrap_or(40);
    let fs = Arc::new(MemoryFileSystem::from_files([
        (
            "entry.js",
            "import {v} from './value.js'; console.log(v); import('./lazy.js');",
        ),
        (
            "lazy.js",
            "import {v} from './value.js'; console.log('lazy', v);",
        ),
        ("value.js", "export const v = 'initial';"),
    ]));
    let options = BuildOptions {
        module_hot: true,
        source_map: true,
        code_splitting: true,
        tree_shaking: true,
        ..BuildOptions::default()
    };
    let request = BuildRequest::new("entry.js");
    let mut session = BuildSession::new(fs.clone(), options.clone());
    let changed = [PathBuf::from("value.js")];
    let initial = session.build_current_ref(request.clone());
    assert!(initial.chunks.len() >= 2, "{:?}", initial.diagnostics);
    for i in 0..edits {
        let recover = i % 19 == 18;
        if recover {
            fs.insert("value.js", "export const v = ;");
            session.invalidate_paths(&changed, false);
            assert!(session.build_current_ref(request.clone()).has_errors());
        }
        let marker = format!("edit_{i}_ok");
        fs.insert("value.js", format!("export const v = '{marker}';"));
        session.invalidate_paths(&changed, false);
        let output = session.build_current_ref(request.clone());
        assert!(!output.has_errors(), "{:?}", output.diagnostics);
        assert_eq!(output.module_count, 3);
        assert!(output.chunks.iter().any(|c| c.code.contains(&marker)));
        if recover || i + 1 == edits {
            let cold =
                BuildSession::new(fs.clone(), options.clone()).build_current(request.clone());
            assert_same_output(output, &cold);
        }
    }
}

#[test]
fn large_hot_fork_keeps_wrapper_names_and_invalidates_on_split() {
    let fs = Arc::new(MemoryFileSystem::default());
    let mut entry = String::new();
    for i in 0..1024 {
        let path = format!("dep-{i}.js");
        entry.push_str(&format!("import './{path}';"));
        fs.insert(path, format!("console.log({i})"));
    }
    fs.insert("entry.js", entry);
    // A free reference can force a collision-free factory parameter.
    fs.insert("dep-0.js", "console.log(__wake_require__, 'original');");
    let options = BuildOptions {
        module_hot: true,
        source_map: true,
        tree_shaking: true,
        code_splitting: true,
        ..BuildOptions::default()
    };
    let request = BuildRequest::new("entry.js");
    let mut accepted = BuildSession::new(fs.clone(), options.clone());
    let original = accepted.build_current(request.clone());
    assert!(!original.has_errors(), "{:?}", original.diagnostics);
    fs.insert("dep-0.js", "console.log(__wake_require__, '更新');");
    let mut candidate = accepted.fork(
        fs.clone(),
        options.clone(),
        Some((&["dep-0.js".into()], false)),
    );
    let changed = candidate.build_current(request.clone());
    assert_eq!(changed.updated_module_count, 1);
    let reference = BuildSession::new(fs.clone(), options.clone()).build_current(request.clone());
    assert_same_output(&changed, &reference);
    let prior = original.hot.as_ref().unwrap();
    let replacement = changed.hot.as_ref().unwrap().replacement(prior).unwrap();
    assert!(replacement.1.contains("更新"));
    assert_eq!(
        Some(replacement),
        reference.hot.as_ref().unwrap().replacement(prior)
    );

    fs.insert("lazy.js", "console.log('lazy');");
    fs.insert("dep-63.js", "import('./lazy.js');");
    candidate.invalidate_paths(&["dep-63.js".into(), "lazy.js".into()], true);
    let split = candidate.build_current(request.clone());
    assert!(split.chunks.len() > 1, "{:?}", split.diagnostics);
    assert_same_output(
        &split,
        &BuildSession::new(fs.clone(), options.clone()).build_current(request.clone()),
    );

    // An unchanged entry can reuse its factories, but the registry must
    // still reflect edits that only change an asynchronous chunk.
    fs.insert("lazy.js", "console.log('new lazy value');");
    candidate.invalidate_paths(&["lazy.js".into()], false);
    let lazy_edit = candidate.build_current(request.clone());
    assert_ne!(
        lazy_edit.hot.as_ref().unwrap().token,
        split.hot.as_ref().unwrap().token
    );
    assert_same_output(
        &lazy_edit,
        &BuildSession::new(fs, options).build_current(request),
    );
}

#[test]
fn development_defers_large_synchronous_and_lazy_factories_per_generation() {
    for lazy in [false, true] {
        let fs = Arc::new(MemoryFileSystem::default());
        let mut imports = String::new();
        for i in 0..1024 {
            imports.push_str(&format!("import './f{i}.js';"));
            fs.insert(format!("f{i}.js"), format!("console.log('列 {i}');"));
        }
        fs.insert("app.js", imports);
        fs.insert(
            "root.js",
            if lazy {
                "import('./app.js');"
            } else {
                "import './app.js';"
            },
        );
        let options = BuildOptions {
            module_hot: true,
            source_map: true,
            code_splitting: true,
            tree_shaking: true,
            ..BuildOptions::default()
        };
        let mut session = BuildSession::new(fs.clone(), options.clone());
        let req = BuildRequest::new("root.js");
        let (initial, old) = session.build_for_dev(req.clone());
        let old = old.unwrap();
        let hot = initial.hot.clone().unwrap();
        assert!(!old.is_materialized());
        fs.insert("f75.js", "console.log('changed 😀');");
        session.invalidate_paths(&["f75.js".into()], false);
        let (next, pending) = session.build_for_dev(req.clone());
        let pending = pending.unwrap();
        assert_eq!(next.updated_module_count, 1);
        assert!(next.hot.as_ref().unwrap().replacement(&hot).is_some());
        assert!(!pending.is_materialized());
        assert_ne!(pending.id() == 0, lazy);
        let cold = BuildSession::new(fs.clone(), options.clone()).build_current(req.clone());
        let chunk = cold
            .chunks
            .iter()
            .find(|c| c.chunk_id == pending.id())
            .unwrap();
        assert_eq!(pending.code(), chunk.code);
        assert!(pending.is_materialized());
        assert!(old.code().contains("列 75"));
        assert_same_output(session.build_current_ref(req.clone()), &cold);

        let mut edits = Vec::new();
        for i in (0..960).step_by(3) {
            let path = format!("f{i}.js");
            fs.insert(path.clone(), format!("console.log('批量 {i}');"));
            edits.push(path.into());
        }
        session.invalidate_paths(&edits, false);
        let (batch, deferred) = session.build_for_dev(req.clone());
        assert_eq!(batch.updated_module_count, edits.len());
        assert!(!deferred.unwrap().is_materialized());
        let cold = BuildSession::new(fs, options).build_current(req.clone());
        assert_same_output(session.build_current_ref(req), &cold);
        assert!(pending.code().contains("changed 😀"));
    }
}

#[test]
fn retained_full_output_patches_pages_without_reallocating_unchanged_bytes() {
    let fs = Arc::new(MemoryFileSystem::default());
    let mut imports = String::new();
    for i in 0..1024 {
        imports.push_str(&format!("import './f{i}.js';"));
        fs.insert(format!("f{i}.js"), format!("console.log('old {i}');"));
    }
    fs.insert("main.js", imports);
    let options = BuildOptions {
        module_hot: true,
        source_map: true,
        code_splitting: true,
        tree_shaking: true,
        ..Default::default()
    };
    let req = BuildRequest::new("main.js");
    let mut session = BuildSession::new(fs.clone(), options.clone());
    let initial = session.build_current_ref(req.clone());
    let bundle = initial.bundle.as_ptr();
    let entry = initial.entry().code.as_ptr();
    let snapshot = initial.clone();
    assert!(initial.bundle.capacity() >= initial.bundle.len() + 1024);
    assert!(initial.entry().code.capacity() >= initial.bundle.len() + 1024);
    for text in ["new 75", "longer 😀 value", "短"] {
        fs.insert("f75.js", format!("console.log('{text}');"));
        session.invalidate_paths(&["f75.js".into()], false);
        let output = session.build_current_ref(req.clone());
        assert_eq!(bundle, output.bundle.as_ptr());
        assert_eq!(entry, output.entry().code.as_ptr());
        let cold = BuildSession::new(fs.clone(), options.clone()).build_current(req.clone());
        assert_same_output(output, &cold);
        assert!(snapshot.bundle.contains("old 75"));
        assert_eq!(output.updated_module_count, 1);
    }

    let mut changed = Vec::new();
    for (id, value) in [(1, "longer first"), (402, "new 402"), (1001, "小")] {
        let path = format!("f{id}.js");
        fs.insert(path.clone(), format!("console.log('{value}');"));
        changed.push(path.into());
    }
    session.invalidate_paths(&changed, false);
    let output = session.build_current_ref(req.clone());
    let cold = BuildSession::new(fs.clone(), options.clone()).build_current(req.clone());
    assert_same_output(output, &cold);
    assert_eq!(output.updated_module_count, 3);
}

#[test]
fn parallel_candidates_publish_only_their_own_generation() {
    let options = BuildOptions {
        source_map: true,
        code_splitting: true,
        ..BuildOptions::default()
    };
    let request = BuildRequest::new("index.js");
    let mut parent = BuildSession::new(candidate_fixture("1"), options.clone());
    let original = parent.build_current(request.clone());
    let candidates: Vec<_> = ["2", "3", "4", "5"]
        .into_iter()
        .map(|value| {
            let fs = candidate_fixture(value);
            let child = parent.fork(
                fs.clone(),
                options.clone(),
                Some((&["m127.js".into()], false)),
            );
            (child, fs)
        })
        .collect();
    std::thread::scope(|scope| {
        let builds: Vec<_> = candidates
            .into_iter()
            .map(|(mut child, fs)| {
                let request = request.clone();
                (scope.spawn(move || child.build_current(request)), fs)
            })
            .collect();
        for (child, fs) in builds {
            let output = child.join().unwrap();
            assert_eq!(
                (output.updated_module_count, output.cached_module_count),
                (1, 128)
            );
            let cold = BuildSession::new(fs, options.clone()).build_current(request.clone());
            assert_same_output(&output, &cold);
        }
    });
    assert_same_output(&parent.build_current(request), &original);
}

#[test]
fn file_publication_shares_one_snapshot_and_preserves_previous_bytes() {
    for split in [false, true] {
        let fs = candidate_fixture("1");
        if split {
            fs.insert("index.js", "import('./m127.js');");
        }
        let opts = BuildOptions {
            code_splitting: split,
            source_map: true,
            ..Default::default()
        };
        let request = BuildRequest::new("index.js");
        let mut session = BuildSession::new(fs.clone(), opts.clone());
        let old = session.build_files(request.clone());
        let same = session.build_files(request.clone());
        assert!(Arc::ptr_eq(&old, &same));
        assert!(old.bundle.is_empty());
        let complete = session.build_current_ref(request.clone());
        assert_eq!(complete.bundle, old.entry().code);
        let one =
            wake_bundler::BuildGeneration::new(fs.clone()).build_files_once(opts, request.clone());
        assert!(one.bundle.is_empty());
        assert_eq!(one.chunks.len(), old.chunks.len());
        for (x, y) in old.chunks.iter().zip(&one.chunks) {
            assert_eq!(x.file_name, y.file_name);
            assert_eq!(x.code, y.code);
            assert_eq!(x.source_map, y.source_map);
        }
        fs.insert("m127.js", "console.log('修改后的文件');");
        session.invalidate_paths(&["m127.js".into()], false);
        let next = session.build_files(request.clone());
        assert!(next.chunks.iter().any(|c| c.code.contains("修改后的文件")));
        assert!(old.chunks.iter().all(|c| !c.code.contains("修改后的文件")));
        assert_eq!(session.build_current(request).bundle, next.entry().code);
    }
}

#[test]
fn plain_mapped_pages_match_one_shot_after_batch_and_graph_changes() {
    let fs = Arc::new(MemoryFileSystem::default());
    let mut imports = String::new();
    for id in 0..1100 {
        imports.push_str(&format!("import './p{id}.js';\n"));
        fs.insert(format!("p{id}.js"), format!("console.log({id});"));
    }
    fs.insert("entry.js", imports);
    let opts = BuildOptions {
        source_map: true,
        tree_shaking: true,
        ..Default::default()
    };
    let mut session = BuildSession::new(fs.clone(), opts.clone());
    let request = BuildRequest::new("entry.js");
    let compare = |session: &mut BuildSession| {
        let next = session.build_files(request.clone());
        let cold = wake_bundler::BuildGeneration::new(fs.clone())
            .build_files_once(opts.clone(), request.clone());
        assert!(next.hot.is_none());
        assert!(next.entry().source_map.is_some());
        assert_same_output(&next, &cold);
        next.updated_module_count
    };
    assert_eq!(compare(&mut session), 1101);
    fs.insert("p0.js", "console.log('多行');\nconsole.log(12345);");
    fs.insert("p1099.js", "console.log('end');");
    session.invalidate_paths(&["p0.js".into(), "p1099.js".into()], false);
    assert_eq!(compare(&mut session), 2);
    fs.insert("extra.js", "console.log('added');");
    fs.insert("p7.js", "import './extra.js';");
    session.invalidate_paths(&["p7.js".into(), "extra.js".into()], true);
    compare(&mut session);
    fs.insert("p7.js", "console.log('restored');");
    session.invalidate_paths(&["p7.js".into()], false);
    compare(&mut session);
}

#[test]
fn file_pages_patch_unique_buffers_but_never_mutate_pinned_snapshots() {
    let fs = Arc::new(MemoryFileSystem::default());
    let mut entry = String::new();
    for i in 0..1300 {
        entry.push_str(&format!("import './f{i}.js';"));
        fs.insert(format!("f{i}.js"), format!("console.log({i});"));
    }
    fs.insert("index.js", entry);
    let options = BuildOptions {
        source_map: true,
        ..Default::default()
    };
    let mut session = BuildSession::new(fs.clone(), options.clone());
    let req = BuildRequest::new("index.js");
    let initial = session.build_files(req.clone());
    let ptr = initial.entry().code.as_ptr();
    drop(initial);
    for value in ["2", "'变化后的文本'", "3"] {
        fs.insert("f1.js", format!("console.log({value});"));
        session.invalidate_paths(&["f1.js".into()], false);
        let next = session.build_files(req.clone());
        assert_eq!(next.entry().code.as_ptr(), ptr);
        let cold = wake_bundler::BuildGeneration::new(fs.clone())
            .build_files_once(options.clone(), req.clone());
        assert_same_output(&next, &cold);
    }
    let pinned = session.build_files(req.clone());
    let original = pinned.entry().code.clone();
    let mut paths = Vec::new();
    for i in 0..400 {
        let path = format!("f{i}.js");
        fs.insert(path.clone(), format!("console.log('batch-{i}');"));
        paths.push(path.into());
    }
    session.invalidate_paths(&paths, false);
    let next = session.build_files(req.clone());
    assert_eq!(pinned.entry().code, original);
    assert_eq!(next.updated_module_count, 400);
    assert_same_output(
        &next,
        &wake_bundler::BuildGeneration::new(fs.clone())
            .build_files_once(options.clone(), req.clone()),
    );
    let next_ptr = next.entry().code.as_ptr();
    drop(next);

    // Non-contiguous module IDs, unchanged inputs and a normal optimizer
    // fallback in the same batch must not shift the assignment of results.
    let mut scattered = Vec::new();
    for i in (0..1200).step_by(3).rev() {
        let path = format!("f{i}.js");
        if i % 12 != 0 {
            let text = if i == 3 {
                " ".repeat(17000)
            } else {
                String::new()
            };
            fs.insert(path.clone(), format!("{text}console.log('edit-{i}');"));
        }
        scattered.push(path.into());
    }
    session.invalidate_paths(&scattered, false);
    let edited = session.build_files(req.clone());
    assert_eq!(edited.updated_module_count, 300);
    assert_eq!(edited.entry().code.as_ptr(), next_ptr);
    assert_same_output(
        &edited,
        &wake_bundler::BuildGeneration::new(fs.clone())
            .build_files_once(options.clone(), req.clone()),
    );

    // A late shape change must fall back before dispatching work.
    fs.insert("extra.js", "console.log('extra');");
    for i in 0..399 {
        fs.insert(format!("f{i}.js"), format!("console.log('again-{i}');"));
    }
    fs.insert("f399.js", "import './extra.js';");
    session.invalidate_paths(&paths, false);
    let next = session.build_files(req.clone());
    assert_eq!(next.module_count, 1302);
    assert_eq!(pinned.entry().code, original);
    assert_same_output(
        &next,
        &wake_bundler::BuildGeneration::new(fs).build_files_once(options, req),
    );
}
