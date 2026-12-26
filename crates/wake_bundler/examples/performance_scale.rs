//! Standalone synthetic fan-out probe. Run allocation passes in a separate process.
use std::alloc::{GlobalAlloc, Layout, System};
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering::Relaxed};
use std::time::Instant;

use serde_json::json;
use wake_bundler::{BuildOptions, BuildRequest, BuildSession};
use wake_common::MemoryFileSystem;

#[cfg(all(feature = "stage-profile", target_os = "linux"))]
#[path = "performance_scale/profile.rs"]
mod profile;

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
            #[cfg(all(feature = "stage-profile", target_os = "linux"))]
            profile::allocation(layout.size());
        }
        // SAFETY: Forward the caller's GlobalAlloc contract unchanged.
        unsafe { System.alloc(layout) }
    }
    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        if ENABLED.load(Relaxed) {
            REQUESTED.fetch_add(layout.size() as u64, Relaxed);
            #[cfg(all(feature = "stage-profile", target_os = "linux"))]
            profile::allocation(layout.size());
        }
        // SAFETY: Forward the caller's GlobalAlloc contract unchanged.
        unsafe { System.alloc_zeroed(layout) }
    }
    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        #[cfg(all(feature = "stage-profile", target_os = "linux"))]
        if ENABLED.load(Relaxed) {
            profile::release(layout.size());
        }
        // SAFETY: The pointer came from System and the layout is unchanged.
        unsafe { System.dealloc(ptr, layout) }
    }
    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, size: usize) -> *mut u8 {
        if ENABLED.load(Relaxed) {
            REQUESTED.fetch_add(size as u64, Relaxed);
            #[cfg(all(feature = "stage-profile", target_os = "linux"))]
            profile::allocation(size);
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

fn probe(n: usize, count: usize, allocations: bool, hot: bool, bulk: bool, defer: bool) {
    // Compare the directory writer's old owned snapshot with shared files.
    let files = std::env::args().any(|s| s == "--files");
    let owned = std::env::args().any(|s| s == "--owned");
    assert!(!(files && owned) && !(defer && (files || owned)));
    let measure = std::env::args().any(|s| s == "--probe");
    let signal = |tag: &str| {
        if measure {
            use std::io::Write;
            println!("{tag}");
            std::io::stdout().flush().unwrap();
            assert!(std::io::stdin().read_line(&mut String::new()).unwrap() > 0);
        }
    };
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
    let mut session = BuildSession::new(
        fs.clone(),
        BuildOptions {
            module_hot: hot,
            code_splitting: hot,
            tree_shaking: hot,
            ..BuildOptions::default()
        },
    );
    let cases = [
        ("cold", 0),
        ("entry", 0),
        ("leaf", n - 2),
        ("shared", n - 1),
        ("unchanged", n - 1),
        ("batch", n - 1),
    ];
    for (case, id) in cases.into_iter().chain(bulk.then_some(("bulk", 1))) {
        let path = file(id);
        for revision in 1..=if case == "cold" { 1 } else { count } {
            let mut changed = Vec::new();
            if case == "bulk" {
                for i in 1..=n / 4 {
                    let path = file(i);
                    fs.insert(&path, source(i, n, revision));
                    changed.push(path);
                }
            } else if !matches!(case, "cold" | "unchanged" | "batch") {
                fs.insert(&path, source(id, n, revision));
            }
            let req = BuildRequest::new("m0.js");
            let before = session.load_exec_count();
            REQUESTED.store(0, Relaxed);
            ENABLED.store(allocations, Relaxed);
            signal("ready");
            let start = Instant::now();
            if case == "bulk" {
                session.invalidate_paths(&changed, false);
            } else if case == "batch" {
                session.invalidate_paths(&[path.clone(), file(n - 2)], false);
            } else if case != "cold" {
                session.invalidate_paths(std::slice::from_ref(&path), false);
            }
            let shared;
            let cloned;
            let (output, lazy) = if files {
                shared = session.build_files(req);
                (&*shared, None)
            } else if owned {
                cloned = session.build_current(req);
                (&cloned, None)
            } else if defer {
                session.build_for_dev(req)
            } else {
                (session.build_current_ref(req), None)
            };
            let elapsed = start.elapsed().as_nanos();
            ENABLED.store(false, Relaxed);
            signal("done");
            #[cfg(all(feature = "stage-profile", target_os = "linux"))]
            if allocations {
                profile::report(case, revision);
            }
            let requested = REQUESTED.load(Relaxed);
            assert!(!output.has_errors());
            assert_eq!(output.module_count, n);
            assert_eq!(output.hot.is_some(), hot);
            let deferred = lazy.as_ref().is_some_and(|chunk| !chunk.is_materialized());
            let code = if let Some(pending) = &lazy {
                // Unchanged inputs can reuse the last verified, already read snapshot.
                if !matches!(case, "unchanged" | "batch") {
                    assert!(!pending.is_materialized());
                }
                pending.code()
            } else {
                if files {
                    output.entry().code.as_str()
                } else {
                    output.bundle.as_str()
                }
            };
            let version = match case {
                "cold" => 0,
                "unchanged" | "batch" => count,
                _ => revision,
            };
            assert!(code.contains(&format!("node-{id}-revision-{version}")));
            let updated = output.updated_module_count;
            let cached = output.cached_module_count;
            assert_eq!(updated + cached, n);
            if case == "bulk" {
                assert_eq!(updated, changed.len());
                assert!(code.contains(&format!("node-{}-revision-{revision}", n / 4)));
            }
            if matches!(case, "unchanged" | "batch") {
                assert_eq!(updated, 0);
            }
            let digest = measure.then(|| {
                use sha2::{Digest, Sha256};
                Sha256::digest(code.as_bytes())
                    .iter()
                    .map(|b| format!("{b:02x}"))
                    .collect::<String>()
            });
            let loads = session.load_exec_count() - before;
            let mut row = json!({"modules":n, "case":case, "iteration":revision, "updated":updated,
                "cached":cached, "loads":loads, "hitPercent":100.0*cached as f64/n as f64});
            if defer {
                row["deferred"] = json!(deferred);
            }
            if allocations {
                row["requestedBytes"] = json!(requested);
            } else {
                row["elapsedNs"] = json!(elapsed);
            }
            if let Some(hash) = digest {
                row["sha256"] = json!(hash);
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
    #[cfg(all(feature = "stage-profile", target_os = "linux"))]
    if args.iter().any(|s| s == "--allocations") {
        profile::install();
    }
    let defer = args.iter().any(|s| s == "--dev");
    probe(
        n,
        count,
        args.iter().any(|s| s == "--allocations"),
        defer || args.iter().any(|s| s == "--hot"),
        args.iter().any(|s| s == "--bulk"),
        defer,
    );
}

#[test]
fn edits_keep_the_graph_reachable_and_expose_the_latest_value() {
    probe(100, 2, false, false, false, false);
    probe(100, 2, false, true, true, false);
    probe(1024, 1, false, true, true, true);
    probe(100, 1, true, false, false, false);
}
