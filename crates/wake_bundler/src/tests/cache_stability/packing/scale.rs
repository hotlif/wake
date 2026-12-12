//! Isolated process measurements for the ADR 0094 P4 regression budget.
//! No time or memory thresholds are applied to the regular unit test run.
use super::*;
#[cfg(any(windows, target_os = "linux"))]
use std::time::Instant;

fn router(extra: bool) -> String {
    let mut imports = (0..200)
        .map(|i| format!("()=>import('./p{i}.js')"))
        .collect::<Vec<_>>();
    if extra {
        imports.push("()=>import('./added.js')".into());
    }
    format!(
        "globalThis.hits=[];globalThis.pages=[{}];",
        imports.join(",")
    )
}

fn workload() -> Arc<MemoryFileSystem> {
    let fs = Arc::new(MemoryFileSystem::new());
    fs.insert("app/entry.js", router(false));
    let mut references = 0;
    for i in 0..200 {
        // 23 shared static dependencies per page. The next dynamic boundary
        // stays in the package even where the page also needs its main export.
        let mut src = String::new();
        for j in 0..23 {
            src.push_str(&format!("import 'ui-{}';", (23 * i + j) % 450));
            references += 1;
        }
        if i < 10 {
            for j in 0..10 {
                let name = format!("helper-{i}-{j}");
                package(
                    &fs,
                    "app",
                    &name,
                    "1.0.0",
                    &format!("hits.push('leaf-{i}-{j}:baseline');"),
                );
                src.push_str(&format!("import '{name}';"));
                references += 1;
            }
        }
        if i == 0 {
            src.push_str("import 'ui-450';");
            references += 1;
        }
        src.push_str(&format!("export const more=()=>import('ui-{i}/more.js');"));
        references += 1;
        fs.insert(format!("app/p{i}.js"), src);
        fs.insert(
            format!("app/node_modules/ui-{i}/more.js"),
            format!("hits.push('nested:{i}');"),
        );
    }
    for i in 0..500 {
        let mut src = String::new();
        // A chain ending in a two-node SCC, plus a diamond at its head.
        if i >= 450 {
            let next = if i == 499 { 498 } else { i + 1 };
            src.push_str(&format!("import 'ui-{next}';"));
            references += 1;
            if i == 450 {
                src.push_str("import 'ui-452';");
                references += 1;
            }
            if (451..499).contains(&i) {
                src.push_str(&format!("import 'ui-{}';", i - 451));
                references += 1;
            }
        }
        src.push_str(&format!("hits.push('component:{i}!');"));
        package(&fs, "app", &format!("ui-{i}"), "1.0.0", &src);
    }
    assert_eq!(references, 5000);
    fs
}

fn change(fs: &MemoryFileSystem, case: &str) -> std::path::PathBuf {
    if case == "root" {
        fs.insert("app/added.js", "hits.push('added-page');");
        fs.insert("app/entry.js", router(true));
        "app/entry.js".into()
    } else {
        let path = "app/node_modules/helper-0-0/index.js";
        let value = match case {
            "leaf" => "revision".to_owned(),
            "split" => "x".repeat(10 * 1024),
            _ => unreachable!(),
        };
        fs.insert(path, format!("hits.push('leaf-0-0:{value}');"));
        path.into()
    }
}

// Dense ids are local to a scan. Read exactly the portable ids the loader
// checks during registration, so inserting a root cannot skew the comparison.
fn membership(out: &BuildOutput) -> BTreeMap<String, Vec<String>> {
    let data = out
        .entry()
        .code
        .rsplit_once(")({")
        .unwrap()
        .1
        .split_once(", function(__wake__)")
        .unwrap()
        .0;
    let config: Value = serde_json::from_str(&format!("{{{data}")).unwrap();
    let mut groups = BTreeMap::new();
    for rec in config["records"].as_object().unwrap().values() {
        let file = rec["file"].as_str().unwrap().to_owned();
        let ids = serde_json::from_value::<Vec<String>>(rec["expected"][1].clone()).unwrap();
        assert!(groups.insert(file, ids).is_none());
    }
    assert_eq!(groups.len() + 1, out.chunks.len());
    for c in out.chunks.iter().filter(|c| !c.is_entry) {
        assert_eq!(groups[&c.file_name].len(), c.module_ids.len());
    }
    assert_eq!(
        groups.values().flatten().collect::<BTreeSet<_>>().len() + 1,
        out.module_count
    );
    groups
}

fn check_change(a: &BuildOutput, b: &BuildOutput, case: &str, packed: bool) -> usize {
    let before = membership(a);
    let after = membership(b);
    assert_eq!(a.module_count, 1001);
    assert_eq!(b.module_count, 1001 + usize::from(case == "root"));
    assert_eq!(a.chunks.len(), if packed { 910 } else { 1000 });
    assert_eq!(
        chunk(a, "component:498!").file_name,
        chunk(a, "component:499!").file_name
    );
    let group = chunk(a, "leaf-0-0:");
    assert_eq!(group.module_ids.len(), if packed { 10 } else { 1 });
    let affected = if case == "root" {
        None
    } else {
        Some(group.chunk_id)
    };
    let mut unrelated = b
        .chunks
        .iter()
        .filter(|c| !c.is_entry)
        .map(|c| (c.file_name.as_str(), c))
        .collect::<BTreeMap<_, _>>();
    let changed = a
        .chunks
        .iter()
        .filter(|old| !old.is_entry && Some(old.chunk_id) != affected)
        .filter(|old| {
            let Some(new) = unrelated.remove(old.file_name.as_str()) else {
                return true;
            };
            old.code != new.code || before[&old.file_name] != after[&new.file_name]
        })
        .map(|c| &c.file_name)
        .collect::<Vec<_>>();
    assert!(changed.is_empty(), "unrelated group changes: {changed:?}");
    if case == "root" {
        assert_eq!(unrelated.len(), 1);
        assert!(
            unrelated
                .values()
                .next()
                .unwrap()
                .code
                .contains("added-page")
        );
    } else {
        let expected = before[&group.file_name].iter().collect::<BTreeSet<_>>();
        let actual = unrelated
            .values()
            .flat_map(|c| after[&c.file_name].iter())
            .collect::<BTreeSet<_>>();
        assert_eq!(expected, actual);
        assert_eq!(unrelated.len() > 1, packed && case == "split");
        assert!(!unrelated.contains_key(group.file_name.as_str()));
    }
    assert_ne!(a.entry().file_name, b.entry().file_name);
    assert_eq!(a.assets.len(), b.assets.len());
    for (x, y) in a.assets.iter().zip(&b.assets) {
        assert!(x.file_name == y.file_name && x.bytes == y.bytes);
    }
    changed.len()
}

fn check_graph(out: &BuildOutput) {
    let by_file = out
        .chunks
        .iter()
        .map(|c| (&c.file_name, c))
        .collect::<BTreeMap<_, _>>();
    let mut reachable = BTreeSet::new();
    let mut pending = vec![&out.entry().file_name];
    while let Some(file) = pending.pop() {
        if reachable.insert(file) {
            let c = by_file[file];
            pending.extend(c.imports.iter().chain(&c.dynamic_imports));
        }
    }
    assert_eq!(reachable.len(), out.chunks.len());
    let mut degree = vec![0; out.chunks.len()];
    for c in &out.chunks {
        for name in &c.imports {
            degree[by_file[name].chunk_id as usize] += 1;
        }
    }
    let mut ready = out
        .chunks
        .iter()
        .filter(|c| degree[c.chunk_id as usize] == 0)
        .collect::<Vec<_>>();
    let mut visited = 0;
    while let Some(c) = ready.pop() {
        visited += 1;
        for name in &c.imports {
            let child = by_file[name];
            let n = &mut degree[child.chunk_id as usize];
            *n -= 1;
            if *n == 0 {
                ready.push(child);
            }
        }
    }
    assert_eq!(visited, out.chunks.len(), "static chunk cycle");
}

#[test]
fn p4_stress_graph_locality() {
    let fs = workload();
    let mut b = compiler(fs.clone(), "app", 4);
    let a = build(&mut b, "app");
    let path = change(&fs, "split");
    b.invalidate_paths(&[path], false);
    let hot = build(&mut b, "app");
    check_graph(&a);
    check_graph(&hot);
    check_change(&a, &hot, "split", true);
    compare(&hot, &build(&mut compiler(fs, "app", 1), "app"));
}

#[cfg(windows)]
fn peak_bytes() -> u64 {
    // Query the worker itself. The short-lived observer is outside its RSS
    // and both timed intervals, and PeakWorkingSet64 includes short peaks.
    let out = Command::new("powershell.exe")
        .args([
            "-NoProfile",
            "-NonInteractive",
            "-Command",
            &format!(
                "[Diagnostics.Process]::GetProcessById({}).PeakWorkingSet64",
                std::process::id()
            ),
        ])
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    std::str::from_utf8(&out.stdout)
        .unwrap()
        .trim()
        .parse()
        .unwrap()
}

#[cfg(target_os = "linux")]
fn peak_bytes() -> u64 {
    let status = std::fs::read_to_string("/proc/self/status").unwrap();
    let value = status
        .lines()
        .find_map(|line| line.strip_prefix("VmHWM:"))
        .unwrap();
    value
        .split_whitespace()
        .next()
        .unwrap()
        .parse::<u64>()
        .unwrap()
        * 1024
}

#[cfg(any(windows, target_os = "linux"))]
fn measure(case: &str, packed: bool) -> Value {
    let fs = workload();
    let mut b = compiler(fs.clone(), "app", 4);
    b.p3_reference = !packed;
    let start = Instant::now();
    let a = build(&mut b, "app");
    let cold = start.elapsed();
    let path = change(&fs, case);
    let start = Instant::now();
    b.invalidate_paths(&[path], false);
    let hot = build(&mut b, "app");
    let rebuild = start.elapsed();
    let peak = peak_bytes();
    assert!(peak > 0);
    let unrelated = check_change(&a, &hot, case, packed);
    json!({"cold_us":cold.as_micros(),"hot_us":rebuild.as_micros(),"peak":peak,
        "before":a.chunks.len(),"after":hot.chunks.len(),"assets":hot.assets.len(),
        "candidates":hot.module_count,"cold_codegen":a.updated_module_count,
        "hot_codegen":hot.updated_module_count,"unrelated":unrelated})
}

#[cfg(any(windows, target_os = "linux"))]
#[test]
#[ignore = "30 fresh-process builds; run explicitly on an idle machine"]
fn p4_build_budget() {
    const WORKER: &str = "WAKE_TEST_P4_MEASUREMENT";
    if let Ok(spec) = std::env::var(WORKER) {
        let (case, mode) = spec.split_once('/').unwrap();
        println!("P4_SAMPLE {}", measure(case, mode == "P4"));
        return;
    }
    for case in ["leaf", "root", "split"] {
        let mut trials = [Vec::new(), Vec::new()];
        for run in 0..5 {
            for index in [run % 2, 1 - run % 2] {
                let mode = ["P3", "P4"][index];
                let out = Command::new(std::env::current_exe().unwrap())
                    .args([
                        "--ignored",
                        "--nocapture",
                        "--exact",
                        "tests::cache_stability::packing::scale::p4_build_budget",
                    ])
                    .env(WORKER, format!("{case}/{mode}"))
                    .output()
                    .unwrap();
                let log = String::from_utf8(out.stdout).unwrap();
                assert!(
                    out.status.success(),
                    "{case}/{mode} {log} {}",
                    String::from_utf8_lossy(&out.stderr)
                );
                let data = log
                    .lines()
                    .find_map(|line| line.strip_prefix("P4_SAMPLE "))
                    .expect("missing worker sample");
                let sample: Value = serde_json::from_str(data).unwrap();
                eprintln!("P4 {case} {mode} run {run}: {sample}");
                trials[index].push(sample);
            }
        }
        let median = |n: usize, field: &str| {
            let mut v = trials[n]
                .iter()
                .map(|s| s[field].as_u64().unwrap())
                .collect::<Vec<_>>();
            v.sort_unstable();
            v[2]
        };
        for (old, new) in trials[0].iter().zip(&trials[1]) {
            assert_eq!(old["candidates"], new["candidates"]);
            for key in ["cold_codegen", "hot_codegen"] {
                assert!(
                    new[key].as_u64().unwrap() <= old[key].as_u64().unwrap(),
                    "{case}/{key}: {old} vs {new}"
                );
            }
        }
        for key in ["cold_us", "hot_us", "peak"] {
            let (a, b) = (median(0, key), median(1, key));
            let limit = if key == "peak" {
                a * 115 / 100 + 8 * 1024 * 1024
            } else {
                a * 125 / 100 + 10000
            };
            eprintln!("P4 median {case} {key}: P3={a} P4={b} limit={limit}");
            assert!(b <= limit, "budget exceeded: {case}/{key}");
        }
    }
}
