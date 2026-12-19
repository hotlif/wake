//! Standalone synthetic fan-out probe. Run allocation passes in a separate process.
use std::alloc::{GlobalAlloc, Layout, System};
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering::Relaxed};
use std::time::Instant;

use serde_json::json;
use wake_bundler::{BuildOptions, BuildRequest, BuildSession};
use wake_common::MemoryFileSystem;

struct Meter;
static ENABLED: AtomicBool = AtomicBool::new(false);
static REQUESTED: AtomicU64 = AtomicU64::new(0);

#[global_allocator]
static ALLOCATOR: Meter = Meter;

// SAFETY: Every allocation and matching deallocation uses System with the
// caller's unchanged layout. The counters neither allocate nor unwind.
unsafe impl GlobalAlloc for Meter {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        if ENABLED.load(Relaxed) {
            REQUESTED.fetch_add(layout.size() as u64, Relaxed);
        }
        // SAFETY: Forward the caller's GlobalAlloc contract unchanged.
        unsafe { System.alloc(layout) }
    }
    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        if ENABLED.load(Relaxed) {
            REQUESTED.fetch_add(layout.size() as u64, Relaxed);
        }
        // SAFETY: Forward the caller's GlobalAlloc contract unchanged.
        unsafe { System.alloc_zeroed(layout) }
    }
    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        // SAFETY: The pointer came from System and the layout is unchanged.
        unsafe { System.dealloc(ptr, layout) }
    }
    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, size: usize) -> *mut u8 {
        if ENABLED.load(Relaxed) {
            REQUESTED.fetch_add(size as u64, Relaxed);
        }
        // SAFETY: The original allocation, layout and new size are passed through.
        unsafe { System.realloc(ptr, layout, size) }
    }
}

fn source(id: usize, n: usize, revision: usize) -> String {
    let mut text = String::new();
    if id != n - 1 {
        text.push_str("import './shared.js';\n");
        for child in [2 * id + 1, 2 * id + 2] {
            if child < n - 1 {
                text.push_str(&format!("import './m{child}.js';\n"));
            }
        }
    }
    text.push_str(&format!("console.log('node-{id}-revision-{revision}');"));
    text
}

fn probe(n: usize, count: usize, allocations: bool) {
    let file = |id: usize| {
        if id == n - 1 {
            PathBuf::from("shared.js")
        } else {
            PathBuf::from(format!("m{id}.js"))
        }
    };
    let fs = Arc::new(MemoryFileSystem::from_files(
        (0..n).map(|id| (file(id), source(id, n, 0))),
    ));
    let mut session = BuildSession::new(fs.clone(), BuildOptions::default());
    for (case, id) in [
        ("cold", 0),
        ("entry", 0),
        ("leaf", n - 2),
        ("shared", n - 1),
        ("unchanged", n - 1),
    ] {
        let path = file(id);
        for revision in 1..=if case == "cold" { 1 } else { count } {
            if !matches!(case, "cold" | "unchanged") {
                fs.insert(&path, source(id, n, revision));
            }
            let req = BuildRequest::new("m0.js");
            let before = session.load_exec_count();
            REQUESTED.store(0, Relaxed);
            ENABLED.store(allocations, Relaxed);
            let start = Instant::now();
            if case != "cold" {
                session.invalidate_paths(std::slice::from_ref(&path), false);
            }
            let output = session.build_current_ref(req);
            let elapsed = start.elapsed().as_nanos();
            ENABLED.store(false, Relaxed);
            let requested = REQUESTED.load(Relaxed);
            assert!(!output.has_errors());
            assert_eq!(output.module_count, n);
            let version = match case {
                "cold" => 0,
                "unchanged" => count,
                _ => revision,
            };
            assert!(
                output
                    .bundle
                    .contains(&format!("node-{id}-revision-{version}"))
            );
            let updated = output.updated_module_count;
            let cached = output.cached_module_count;
            assert_eq!(updated + cached, n);
            if case == "unchanged" {
                assert_eq!(updated, 0);
            }
            let loads = session.load_exec_count() - before;
            let mut row = json!({"modules":n, "case":case, "iteration":revision, "updated":updated,
                "cached":cached, "loads":loads, "hitPercent":100.0*cached as f64/n as f64});
            if allocations {
                row["requestedBytes"] = json!(requested);
            } else {
                row["elapsedNs"] = json!(elapsed);
            }
            println!("{row}");
        }
    }
}

fn main() {
    let args: Vec<_> = std::env::args().collect();
    let n = args[1].parse().unwrap();
    let count = args[2].parse().unwrap();
    assert!((100..=50000).contains(&n) && (1..=500).contains(&count));
    probe(n, count, args.get(3).is_some_and(|s| s == "--allocations"));
}

#[test]
fn edits_keep_the_graph_reachable_and_expose_the_latest_value() {
    probe(100, 2, false);
    probe(100, 1, true);
}
