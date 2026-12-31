use std::{path::Path, sync::Arc};
use wake_bundler::{BuildOptions, BuildSession};
use wake_common::MemoryFileSystem;

fn check(session: &mut BuildSession) -> Vec<String> {
    session
        .build_entry(Path::new("main.ts"))
        .diagnostics
        .iter()
        .filter(|d| d.is_error())
        .map(|d| d.code.as_deref().unwrap_or("").to_owned())
        .collect()
}

fn fresh(fs: &Arc<MemoryFileSystem>) -> BuildSession {
    BuildSession::new(fs.clone(), BuildOptions::default())
}

#[test]
fn acyclic_alias_chain_in_module_cycle_is_independent_of_erased_import_order() {
    let fs = Arc::new(MemoryFileSystem::from_files([
        (
            "a.ts",
            "import type {B1,B2,B3} from './b'; export type A1=string; export type A2=B1; export type A3=B2; export type A4=B3;",
        ),
        (
            "b.ts",
            "import type {A1,A2,A3,A4} from './a'; export type B1=A1; export type B2=A2; export type B3=A3; export type B4=A4;",
        ),
    ]));
    let mut session = fresh(&fs);
    for imports in [
        "import type {A4} from './a'; import type {B4} from './b';",
        "import type {B4} from './b'; import type {A4} from './a';",
    ] {
        fs.insert(
            "main.ts",
            format!("{imports} export const a:A4=42; export const b:B4=42;"),
        );
        for expected in ["string", "number", "string"] {
            fs.insert("a.ts", format!("import type {{B1,B2,B3}} from './b'; export type A1={expected}; export type A2=B1; export type A3=B2; export type A4=B3;"));
            let errors = if expected == "string" {
                vec!["TS2322"; 2]
            } else {
                vec![]
            };
            assert_eq!(check(&mut fresh(&fs)), errors);
            assert_eq!(check(&mut session), errors);
        }
    }
}

#[test]
fn direct_alias_cycles_are_invalid_but_guarded_recursion_is_legal() {
    let fs = Arc::new(MemoryFileSystem::from_files([
        (
            "main.ts",
            "import type {A} from './a'; export const x:A={};",
        ),
        ("a.ts", "import type {B} from './b'; export type A=B;"),
        ("b.ts", "import type {A} from './a'; export type B=A;"),
    ]));
    let mut session = fresh(&fs);
    assert_eq!(check(&mut session), ["TS2456", "TS2456"]);
    fs.insert(
        "b.ts",
        "import type {A} from './a'; export type B={next?:A};",
    );
    assert_eq!(check(&mut session), Vec::<String>::new());
    fs.insert("b.ts", "import type {A} from './a'; export type B=A;");
    assert_eq!(check(&mut session), ["TS2456", "TS2456"]);
    fs.insert("main.ts", "type T = T; export const unrelated=1;");
    assert_eq!(check(&mut session), ["TS2456"]);
    fs.insert(
        "main.ts",
        "type T = {v:number;next?:T}; export const node:T={v:0,next:{v:1}};",
    );
    assert_eq!(check(&mut session), Vec::<String>::new());
    fs.insert(
        "main.ts",
        "type T = {v:number;next?:T}; export const node:T={v:0,next:{v:'bad'}};",
    );
    assert_eq!(check(&mut session), ["TS2322"]);
}

#[test]
fn type_expansion_budget_never_publishes_an_unknown_as_success() {
    let source = format!(
        "type T0={}number{}; export const x:T0=42;",
        "Array<".repeat(40),
        ">".repeat(40)
    );
    let fs = Arc::new(MemoryFileSystem::from_files([("main.ts", source)]));
    let mut session = fresh(&fs);
    assert!(check(&mut session).iter().any(|code| code == "TS2589"));
    fs.insert("main.ts", "type T0=number; export const x:T0=42;");
    assert_eq!(check(&mut session), Vec::<String>::new());
}

#[test]
fn a01_a02_edit_only_rechecks_linked_consumers_of_changed_signatures() {
    use wake_bundler::BuildRequest;
    let fs = Arc::new(MemoryFileSystem::from_files([
        (
            "main.ts",
            "import {value} from './leaf'; import type {T} from './types'; export const result:T=value();",
        ),
        ("leaf.ts", "export function value():number {return 1}"),
        (
            "types.ts",
            "export type T=number; export type Other=string;",
        ),
    ]));
    let request = BuildRequest::new("main.ts");
    let mut session = fresh(&fs);
    let cold = session.build_current(request.clone());
    assert!(!cold.has_errors(), "{:?}", cold.diagnostics);
    assert_eq!(session.last_execution().type_evaluations, 1);
    for (path, source, count, failed) in [
        (
            "leaf.ts",
            "export function value():number {return 2}",
            0,
            false,
        ),
        (
            "types.ts",
            "export type T=number; export type Other=boolean;",
            0,
            false,
        ),
        (
            "types.ts",
            "export type T=string; export type Other=boolean;",
            1,
            true,
        ),
        (
            "types.ts",
            "export type T=number; export type Other=boolean;",
            1,
            false,
        ),
    ] {
        fs.insert(path, source);
        session.invalidate_paths(&[path.into()], false);
        let out = session.build_current(request.clone());
        let clean = fresh(&fs).build_current(request.clone());
        assert_eq!(out.has_errors(), failed, "{source}: {:?}", out.diagnostics);
        assert_eq!(clean.has_errors(), failed);
        if !failed {
            assert_eq!(out.bundle, clean.bundle);
            assert_ne!(out.bundle, cold.bundle);
        } else {
            assert_eq!(out.diagnostics[0].code.as_deref(), Some("TS2322"));
        }
        assert_eq!(session.last_execution().type_evaluations, count, "{source}");
    }
}

#[test]
fn consuming_a_local_type_tracks_file_and_name_absence_in_both_directions() {
    use wake_bundler::BuildRequest;
    use wake_common::OsFileSystem;
    let dir = tempfile::tempdir().unwrap();
    let request = BuildRequest::new(dir.path().join("main.ts"));
    let types = dir.path().join("model.ts");
    std::fs::write(
        dir.path().join("main.ts"),
        "import type {Name as Label} from './model'; export const value:Label=1;",
    )
    .unwrap();
    let fresh = || BuildSession::new(Arc::new(OsFileSystem), BuildOptions::default());
    let mut session = fresh();
    for (contents, expected) in [
        (None, Some("TS2307")),
        (Some("export type Name=number;"), None),
        (Some("export type Other=number;"), Some("TS2305")),
        (Some("export type Name=number;"), None),
        (None, Some("TS2307")),
        (Some("export type Name=number;"), None),
    ] {
        match contents {
            Some(text) => std::fs::write(&types, text).unwrap(),
            None if types.exists() => std::fs::remove_file(&types).unwrap(),
            _ => {}
        }
        session.invalidate_paths(std::slice::from_ref(&types), true);
        for out in [
            session.build_current(request.clone()),
            fresh().build_current(request.clone()),
        ] {
            let errors: Vec<_> = out
                .diagnostics
                .iter()
                .filter(|d| d.is_error())
                .map(|d| d.code.as_deref())
                .collect();
            assert_eq!(
                errors,
                expected.into_iter().map(Some).collect::<Vec<_>>(),
                "{:?}",
                out.diagnostics
            );
        }
    }
}

#[test]
fn growing_inferred_object_cycle_fails_before_it_can_overflow_the_stack() {
    let fs = Arc::new(MemoryFileSystem::from_files([
        ("main.ts", "import {b} from './b'; export const a={back:b};"),
        ("b.ts", "import {a} from './main'; export const b={back:a};"),
    ]));
    let mut session = fresh(&fs);
    assert_eq!(check(&mut session), ["TS2589"]);
    fs.insert("b.ts", "export const b={back:0};");
    assert_eq!(check(&mut session), Vec::<String>::new());
}

#[cfg(feature = "stage-profile")]
#[test]
fn trace_reports_the_consumption_boundary() {
    use wake_bundler::{
        BuildRequest,
        work::{CheckAction, trace_types},
    };
    let fs = Arc::new(MemoryFileSystem::from_files([
        (
            "main.ts",
            "import type {T} from './dep';export const n:T=1;",
        ),
        ("dep.ts", "export type T=number;export type Other=number;"),
    ]));
    let req = BuildRequest::new("main.ts");
    let mut session = fresh(&fs);
    assert!(!session.build_current(req.clone()).has_errors());
    for (ty, action) in [
        ("number", CheckAction::Reused),
        ("string", CheckAction::Evaluated),
    ] {
        fs.insert(
            "dep.ts",
            format!("export type T={ty};export type Other=boolean;"),
        );
        session.invalidate_paths(&["dep.ts".into()], false);
        let (_, trace) = trace_types(|| session.build_current(req.clone()));
        let consumer = trace
            .iter()
            .find(|item| item.path == Path::new("main.ts"))
            .unwrap();
        assert_eq!(consumer.action, action);
        assert_eq!(consumer.dependencies, [std::path::PathBuf::from("dep.ts")]);
    }
}

#[cfg(feature = "stage-profile")]
#[test]
fn implementation_edit_stops_at_the_provider_in_a_wide_graph() {
    use wake_bundler::{BuildRequest, work::trace_types};
    let fs = Arc::new(MemoryFileSystem::from_files([(
        "leaf.ts",
        "export function value():number{return 1}",
    )]));
    let mut imports = String::new();
    for i in 0..64 {
        imports.push_str(&format!("import './c{i}';"));
        fs.insert(
            format!("c{i}.ts"),
            "import {value} from './leaf';export const n:number=value();",
        );
    }
    fs.insert("main.ts", imports);
    let mut session = fresh(&fs);
    let req = BuildRequest::new("main.ts");
    assert!(!session.build_current(req.clone()).has_errors());
    fs.insert("leaf.ts", "export function value():number{return 2}");
    session.invalidate_paths(&["leaf.ts".into()], false);
    let (out, trace) = trace_types(|| session.build_current(req));
    assert!(!out.has_errors());
    assert_eq!(trace.len(), 1);
    assert_eq!(trace[0].path, Path::new("leaf.ts"));
}

#[test]
fn type_only_fanout_stops_before_rebuilding_unchanged_imports() {
    use wake_bundler::BuildRequest;
    let fs = Arc::new(MemoryFileSystem::from_files([(
        "types.ts",
        "export type T=number;export type U=number;export function unrelated(){return 1}",
    )]));
    let mut imports = String::new();
    for i in 0..64 {
        imports.push_str(&format!("import './c{i}';"));
        fs.insert(
            format!("c{i}.ts"),
            "import type {T} from './types';export const n:T=1;",
        );
    }
    fs.insert("main.ts", imports);
    let mut session = fresh(&fs);
    let req = BuildRequest::new("main.ts");
    assert!(!session.build_current(req.clone()).has_errors());
    let cold = session.last_execution();
    assert_eq!(
        (
            cold.type_nodes_visited,
            cold.type_edges_visited,
            cold.type_file_reads
        ),
        (66, 128, 1)
    );
    for source in [
        "export type T=number;export type U=number;export function unrelated(){return 2}",
        "export type T=number;export type U=string;export function unrelated(){return 2}",
    ] {
        fs.insert("types.ts", source);
        session.invalidate_paths(&["types.ts".into()], false);
        let out = session.build_current(req.clone());
        assert!(!out.has_errors(), "{:?}", out.diagnostics);
        let report = session.last_execution();
        assert_eq!(report.type_file_reads, 1);
        assert_eq!(report.type_evaluations, 0);
        assert_eq!(report.type_nodes_visited, 1);
        assert!(report.type_edges_visited <= 64);
    }
    fs.insert("types.ts", "export type T=string;");
    session.invalidate_paths(&["types.ts".into()], false);
    let out = session.build_current(req.clone());
    assert_eq!(out.diagnostics.len(), 64);
    assert_eq!(
        format!("{:?}", out.diagnostics),
        format!("{:?}", fresh(&fs).build_current(req).diagnostics)
    );
}

#[test]
fn coalesced_edits_only_read_changed_type_files_and_solve_the_join_once() {
    use wake_bundler::BuildRequest;
    let fs = Arc::new(MemoryFileSystem::from_files([
        (
            "main.ts",
            "import type {A} from './a';import type {B} from './b';import type {C} from './c';export const x:A=1;export const y:B=2;export const z:C=3;",
        ),
        ("a.ts", "export type A=number;"),
        ("b.ts", "export type B=number;"),
        ("c.ts", "export type C=number;"),
    ]));
    let req = BuildRequest::new("main.ts");
    let mut session = fresh(&fs);
    assert!(!session.build_current(req.clone()).has_errors());
    assert_eq!(session.last_execution().type_file_reads, 3);
    fs.insert("main.ts", "import type {A} from './a';import type {B} from './b';import type {C} from './c';export const x:A=4;export const y:B=2;export const z:C=3;");
    session.invalidate_paths(&["main.ts".into()], false);
    assert!(!session.build_current(req.clone()).has_errors());
    let report = session.last_execution();
    assert_eq!(
        (
            report.type_file_reads,
            report.type_nodes_visited,
            report.type_edges_visited
        ),
        (0, 1, 3)
    );

    fs.insert("a.ts", "export type A=string;");
    fs.insert("b.ts", "export type B=string;");
    for path in ["a.ts", "b.ts", "./a.ts"] {
        session.invalidate_paths(&[path.into()], false);
    }
    let out = session.build_current(req.clone());
    assert_eq!(out.diagnostics.len(), 2);
    assert_eq!(
        format!("{:?}", out.diagnostics),
        format!("{:?}", fresh(&fs).build_current(req.clone()).diagnostics)
    );
    let report = session.last_execution();
    assert_eq!(
        (
            report.type_file_reads,
            report.type_nodes_visited,
            report.type_evaluations
        ),
        (2, 3, 1)
    );
    fs.insert("a.ts", "export type A=number;");
    fs.insert("b.ts", "export type B=number;");
    session.invalidate_paths(&["a.ts".into(), "b.ts".into()], false);
    assert!(!session.build_current(req).has_errors());
    assert_eq!(session.last_execution().type_file_reads, 3);
}

#[test]
fn erased_edge_replacement_and_cycle_recovery_match_clean_builds() {
    use wake_bundler::BuildRequest;
    let fs = Arc::new(MemoryFileSystem::from_files([
        ("main.ts", "import type {A} from './a';export const x:A=1;"),
        ("a.ts", "export type A=number;"),
        ("b.ts", "import type {A} from './a';export type B=A;"),
        ("other.ts", "export type B=string;"),
    ]));
    let req = BuildRequest::new("main.ts");
    let mut session = fresh(&fs);
    assert!(!session.build_current(req.clone()).has_errors());
    for (source, errors) in [
        ("import type {B} from './b';export type A=B;", 2),
        ("export type A=number;", 0),
        ("import type {B} from './other';export type A=B;", 1),
        ("export type A=number;", 0),
        ("export type A=A;", 1),
        ("export type A=number;", 0),
    ] {
        fs.insert("a.ts", source);
        session.invalidate_paths(&["a.ts".into()], false);
        let out = session.build_current(req.clone());
        assert_eq!(out.diagnostics.len(), errors, "{:?}", out.diagnostics);
        assert_eq!(
            format!("{:?}", out.diagnostics),
            format!("{:?}", fresh(&fs).build_current(req.clone()).diagnostics)
        );
    }
}
