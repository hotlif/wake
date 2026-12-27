//! Release probe for checker changes. Run the identical file on both revisions.
//! Rows are wall-clock microseconds. The final hash covers all emitted bundles,
//! including warm-ups. Hashing and filesystem edits are outside the timed region.
use std::{
    hash::{DefaultHasher, Hash, Hasher},
    path::PathBuf,
    sync::Arc,
    time::Instant,
};
use wake_bundler::{BuildOptions, BuildRequest, BuildSession};
use wake_common::MemoryFileSystem;
fn source(n: usize, mode: &str) -> String {
    let seed = if n.is_multiple_of(2) { 1 } else { 2 };
    let ty = if n.is_multiple_of(2) {
        "number"
    } else {
        "number | string"
    };
    let extra = if mode == "unused" { ty } else { "number" };
    let ty = if mode == "signature" { ty } else { "number" };
    format!(
        "export function id<T>(x:T):T{{return x}} export const seed:{ty}={seed};export const unrelated:{extra}=1;"
    )
}
fn main() {
    let mut files = vec![("model.ts".to_owned(), source(0, "cold"))];
    let mut entry = String::new();
    for i in 0..128 {
        files.push((format!("item{i}.ts"),format!("import {{id,seed}} from './model'; interface Item {{value:number|string}} const item:Item={{value:seed}}; export const v{i}:number|string=id(item.value);")));
        entry.push_str(&format!("export {{v{i}}} from './item{i}';\n"));
    }
    files.push(("index.ts".to_owned(), entry));
    let request = BuildRequest::new("index.ts");
    let fs = Arc::new(MemoryFileSystem::from_files(files));
    let mut options = BuildOptions::default();
    options.jsx.script.no_check = std::env::args().nth(1).as_deref() == Some("off");
    let mut hash = DefaultHasher::new();
    for mode in ["cold", "edit", "unused", "signature"] {
        fs.insert("model.ts", source(0, mode));
        let mut session = BuildSession::new(fs.clone(), options.clone());
        let _ = session.build_current_ref(request.clone());
        let mut prev = String::new();
        for n in 1..=26 {
            if mode != "cold" {
                fs.insert("model.ts", source(n, mode));
            }
            let start = Instant::now();
            let mut fresh;
            let out = if mode == "cold" {
                fresh = BuildSession::new(fs.clone(), options.clone());
                fresh.build_current_ref(request.clone())
            } else {
                session.invalidate_paths(&[PathBuf::from("model.ts")], false);
                session.build_current_ref(request.clone())
            };
            let us = start.elapsed().as_micros();
            assert!(!out.has_errors(), "{:?}", out.diagnostics);
            assert_eq!(out.module_count, 130);
            if mode != "cold" {
                assert_ne!(prev, out.bundle);
            }
            prev.clone_from(&out.bundle);
            out.bundle.hash(&mut hash);
            if n > 5 {
                println!("{mode} {us}");
            }
        }
    }
    println!("hash {}", hash.finish());
}
