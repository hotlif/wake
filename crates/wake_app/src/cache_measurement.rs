//! ADR 0094 P6. One test process per strategy / version pair / repetition.
//! The controller supplies a fresh copy of the fixture, never a user's build directory.
use super::*;
use serde_json::{Value, json};

#[cfg(windows)]
fn peak() -> u64 {
    let out = std::process::Command::new("powershell.exe")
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
    assert!(out.status.success());
    std::str::from_utf8(&out.stdout)
        .unwrap()
        .trim()
        .parse()
        .unwrap()
}

#[cfg(target_os = "linux")]
fn peak() -> u64 {
    let status = std::fs::read_to_string("/proc/self/status").unwrap();
    let kb = status
        .lines()
        .find_map(|s| s.strip_prefix("VmHWM:"))
        .unwrap()
        .split_whitespace()
        .next()
        .unwrap();
    kb.parse::<u64>().unwrap() * 1024
}

fn stats(output: &BuildOutput, start: Instant) -> Value {
    let ms = start.elapsed().as_secs_f64() * 1000.;
    assert!(!output.has_errors(), "{:?}", output.diagnostics);
    json!({"ms":ms, "peak":peak(), "modules":output.module_count, "recomputed":output.updated_module_count, "cached":output.cached_module_count})
}

#[test]
#[ignore = "run via benchmarks/browser-cache/run.mjs using a fresh fixture"]
fn p6_worker() {
    let base = PathBuf::from(std::env::var_os("WAKE_P6_DIR").expect("missing isolated sample"));
    assert_eq!(
        std::fs::read_to_string(base.join("fixture")).unwrap(),
        "wake.p6"
    );
    // The repository's PnP resolver would shadow the fixture's nested packages.
    // Only edit a private copy outside the checkout, never caller-owned inputs.
    fn copy_fixture(from: &Path, to: &Path) {
        for entry in std::fs::read_dir(from).unwrap() {
            let entry = entry.unwrap();
            let kind = entry.file_type().unwrap();
            let dest = to.join(entry.file_name());
            if kind.is_dir() {
                std::fs::create_dir(&dest).unwrap();
                copy_fixture(&entry.path(), &dest);
            } else {
                assert!(kind.is_file());
                std::fs::copy(entry.path(), dest).unwrap();
            }
        }
    }
    let project = tempfile::tempdir().unwrap();
    let root = project.path().to_owned();
    copy_fixture(&base.join("app"), &root);
    assert!(!root.join(".wake").exists());
    let isolated = match std::env::var("WAKE_P6_STRATEGY").unwrap().as_str() {
        "candidate" => true,
        "control" => false,
        _ => panic!("invalid strategy"),
    };
    let change = match std::env::var("WAKE_P6_PAIR").unwrap().as_str() {
        "orders" => "src/orders.js",
        "button" => "node_modules/rc-button/index.js",
        _ => panic!("invalid pair"),
    };
    let options = BuildOptions {
        project: ProjectOptions {
            cwd: Some(root),
            config_path: None,
        },
        cache: true,
        ..Default::default()
    };
    let prepared = prepare_build(&options).unwrap();
    let file = prepared.root.join(change);
    let original = std::fs::read_to_string(&file).unwrap();
    let edited = original.replace("revision-A", "revision-B");
    assert_ne!(edited, original);
    assert!(!prepared.config.federation.enabled);
    let mut policy = application_bundler_options(&prepared, &options, true).unwrap();
    policy.experimental_isolated_chunks = isolated;
    let request = BuildRequest::new(&prepared.entry);
    let source = prepared.generation.file_system();
    let start = Instant::now();
    let mut generation = BuildGeneration::new(source.clone());
    let mut session = generation.retained_session(policy.clone());
    let a = session.build_current(request.clone());
    let cold = stats(&a, start);

    std::fs::write(&file, edited).unwrap();
    let start = Instant::now();
    generation.advance_generation();
    // Use the production project session's watcher invalidation contract.
    session.invalidate_paths(std::slice::from_ref(&file), true);
    let b = session.build_current(request.clone());
    let edit = stats(&b, start);
    assert!(b.updated_module_count > 0, "edit not observed at {file:?}");
    drop(session);
    drop(generation);
    let start = Instant::now();
    let mut fresh = BuildSession::new(source.clone(), policy.clone());
    let restored = fresh.build_current(request.clone());
    let restore = stats(&restored, start);
    assert!(restored.cached_module_count > 0);
    drop(fresh);
    std::fs::write(
        base.join("build.json"),
        json!({ "cold":cold,"edit":edit,"restore":restore }).to_string(),
    )
    .unwrap();

    // Output materialisation and the evidence pass are outside the measured intervals.
    let emit = |key: &str, out: BuildOutput| {
        let dir = base.join(key);
        std::fs::create_dir(&dir).unwrap();
        let app = prepare_application_output(
            &prepared,
            &options,
            Arc::new(out),
            0.,
            Default::default(),
            source.as_ref(),
            isolated,
        )
        .unwrap();
        write_application_output(&prepared, &app, &dir).unwrap();
    };
    emit("plain-a", a);
    emit("plain-b", b);
    emit("restore", restored);
    policy.persistent_cache = None;
    for key in ["b", "a"] {
        if key == "a" {
            std::fs::write(&file, &original).unwrap();
        }
        let mut observed = BuildSession::new(source.clone(), policy.clone());
        let (out, linked) = observed.build_with_linked_modules(request.clone());
        assert!(!linked.is_empty());
        let mut evidence = std::collections::BTreeMap::new();
        for chunk in &out.chunks {
            let bodies = linked
                .iter()
                .filter(|m| m.file == chunk.file_name)
                .map(|m| json!({"id":m.id,"source":m.source,"start":m.start,"end":m.end}))
                .collect::<Vec<_>>();
            assert_eq!(bodies.len(), chunk.module_ids.len());
            evidence.insert(
                chunk.file_name.clone(),
                json!({
                    "kind":if chunk.is_entry {"entry"} else {"js"},
                    "group":if chunk.is_entry {"entry"} else {&chunk.name},
                    "modules":bodies
                }),
            );
        }
        if let Some(startup) = &out.browser_startup {
            evidence.insert(
                startup.runtime.clone(),
                json!({"kind":"runtime","group":"runtime","modules":[]}),
            );
            for layer in &startup.layers {
                evidence.insert(
                    layer.clone(),
                    json!({"kind":"mapping","group":"bindings","modules":[]}),
                );
            }
        }
        std::fs::write(
            base.join(format!("{key}.json")),
            serde_json::to_vec(&evidence).unwrap(),
        )
        .unwrap();
        emit(key, out);
    }
}
