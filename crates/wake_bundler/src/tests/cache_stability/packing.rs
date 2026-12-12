//! ADR 0094 P4. Exercise final production factories, including module and
//! request identities. Numbers in this fixture are not grouping parameters.
use super::*;
use std::collections::BTreeSet;

fn chunk<'a>(out: &'a BuildOutput, marker: &str) -> &'a crate::OutputChunk {
    let mut hits = out
        .chunks
        .iter()
        .filter(|c| !c.is_entry && c.code.contains(marker));
    let found = hits.next().unwrap_or_else(|| panic!("missing {marker}"));
    assert!(hits.next().is_none(), "duplicated {marker}");
    found
}

#[test]
fn p4_large_package_and_local_modules_split_without_crossing_cycles() {
    let fs = Arc::new(MemoryFileSystem::new());
    fs.insert(
        "app/entry.js",
        "globalThis.result=import('./page.js').then(m=>m.read());",
    );
    let mut expected = Vec::new();
    for (path, label) in [("app", "local"), ("app/node_modules/lib", "library")] {
        let mut imports = String::new();
        for i in 0..12 {
            let value = format!("{label}_{i:02}_{}", "a".repeat(1150));
            expected.push(value.clone());
            fs.insert(
                format!("{path}/item{i}.js"),
                format!("export const x='{value}';"),
            );
            imports.push_str(&format!("import {{x as v{i}}} from './item{i}.js';"));
        }
        let list = (0..12)
            .map(|i| format!("v{i}"))
            .collect::<Vec<_>>()
            .join(",");
        if label == "local" {
            fs.insert("app/page.js",format!("{imports}import {{values}} from 'lib';export function read(){{return [{list},...values]}}"));
        } else {
            package(
                &fs,
                "app",
                "lib",
                "1.0.0",
                &format!(
                    "{imports}import {{check}} from './cycle.js';export const values=[{list}];globalThis.parentMarker='cycle-parent';export const result=check;"
                ),
            );
            fs.insert(format!("{path}/cycle.js"),"import {values} from './index.js';export function check(){return 'cycle-marker'+values.length}globalThis.probe=check;");
        }
    }
    let a = build(&mut compiler(fs.clone(), "app", 1), "app");
    assert_eq!(execute(&a), json!(expected));
    for label in ["local", "library"] {
        let groups = (0..12)
            .map(|i| chunk(&a, &format!("{label}_{i:02}_")).chunk_id)
            .collect::<BTreeSet<_>>();
        assert!(groups.len() > 1, "oversized {label} group must split");
    }
    let cycle = chunk(&a, "cycle-marker");
    assert_eq!(cycle.chunk_id, chunk(&a, "cycle-parent").chunk_id);
    compare(&a, &build(&mut compiler(fs, "app", 4), "app"));
}

#[test]
fn p4_closed_siblings_only_and_restored_placement() {
    let fs = Arc::new(MemoryFileSystem::new());
    fs.insert(
        "app/entry.js",
        "globalThis.events=[];globalThis.result=import('main').then(m=>m.read());",
    );
    let mut imports = String::new();
    for name in [
        "tiny-a",
        "tiny-b",
        "tiny-c",
        "tiny-d",
        "styled",
        "delayed",
        "shared",
        "also-lazy",
        "required",
    ] {
        let prefix = match name {
            "styled" => "import './style.css';",
            "delayed" => "await Promise.resolve();",
            _ => "",
        };
        package(
            &fs,
            "app",
            name,
            "1.0.0",
            &format!("{prefix}events.push('seen:{name}');"),
        );
        if name == "required" {
            imports.push_str("require('required');");
        } else {
            imports.push_str(&format!("import '{name}';"));
        }
    }
    fs.insert("app/node_modules/styled/style.css", "body{color:blue}");
    package(
        &fs,
        "app",
        "other",
        "1.0.0",
        "import 'shared';events.push('other-root');",
    );
    package(
        &fs,
        "app",
        "main",
        "1.0.0",
        &format!(
            "{imports}export function read(){{return events}}export const lazy=()=>[import('other'),import('also-lazy')];"
        ),
    );
    let cache = tempfile::tempdir().unwrap();
    let mut b = compiler(fs.clone(), "app", 1);
    b.enable_persistent_cache(cache.path().join("p4"));
    let a = build(&mut b, "app");
    let group = chunk(&a, "seen:tiny-a");
    assert_eq!(group.module_ids.len(), 4);
    for key in ["tiny-b", "tiny-c", "tiny-d"] {
        assert_eq!(chunk(&a, &format!("seen:{key}")).chunk_id, group.chunk_id);
    }
    for key in ["styled", "delayed", "shared", "also-lazy", "required"] {
        assert_ne!(chunk(&a, &format!("seen:{key}")).chunk_id, group.chunk_id);
    }
    assert!(!group.code.contains("other-root") && group.styles.is_empty());
    let path = "app/node_modules/tiny-c/index.js";
    fs.insert(
        path,
        format!("events.push('seen:tiny-c{}');", "x".repeat(10 * 1024)),
    );
    b.invalidate_paths(&[path.into()], false);
    let hot = build(&mut b, "app");
    assert_eq!(chunk(&hot, "seen:tiny-c").module_ids.len(), 1);
    assert_eq!(
        chunk(&hot, "seen:styled").styles,
        chunk(&a, "seen:styled").styles
    );
    let mut restored = compiler(fs.clone(), "app", 2);
    restored.enable_persistent_cache(cache.path().join("p4"));
    let from_cache = build(&mut restored, "app");
    assert!(from_cache.cached_module_count > 0);
    compare(&hot, &from_cache);
    compare(&hot, &build(&mut compiler(fs, "app", 4), "app"));
}

mod scale;
