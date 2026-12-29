use super::*;

#[test]
fn candidate_generations_keep_stable_logical_entries_and_isolate_physical_inputs() {
    let fixture = Fixture::new("candidate-generation-isolation");
    let options = BuildOptions {
        project: fixture.project(),
        ..BuildOptions::default()
    };
    let first = prepare_build(&options).unwrap();
    let logical_entry = first.root.join(".wake/entry.tsx");
    assert_eq!(first.entry, logical_entry);
    let first_generation = first.generation.clone();
    let first_bytes = first_generation.file_system().read(&logical_entry).unwrap();
    assert_eq!(
        first
            .generation
            .file_system()
            .read_to_string(&logical_entry)
            .unwrap(),
        "import(\"@@/src/index.js\");\n"
    );

    fixture.write("src/other.js", "export const other = true;\n");
    fixture.write(
        wake_config::CONFIG_FILE,
        "[html]\nentry = \"src/other.js\"\n",
    );
    let second = prepare_build(&options).unwrap();
    assert_eq!(second.entry, logical_entry);
    assert!(!first_generation.is_same_generation(&second.generation));
    assert_eq!(
        first_generation.file_system().read(&logical_entry).unwrap(),
        first_bytes
    );
    assert_eq!(
        second
            .generation
            .file_system()
            .read_to_string(&logical_entry)
            .unwrap(),
        "import(\"@@/src/other.js\");\n"
    );
    assert!(
        !fixture.0.join(".wake").exists(),
        "isolated generations must not create a physical candidate tree"
    );
}

#[test]
fn generation_diff_reports_only_added_modified_and_removed_logical_files() {
    let fixture = Fixture::new("generation-logical-diff");
    let mut previous = GenerationDraft::new(&fixture.0);
    previous.write_file("same.js", b"same".as_slice()).unwrap();
    previous
        .write_file("modified.js", b"before".as_slice())
        .unwrap();
    previous
        .write_file("removed.js", b"removed".as_slice())
        .unwrap();
    let previous = previous.seal().unwrap();

    let mut next = GenerationDraft::new(&fixture.0);
    next.write_file("same.js", b"same".as_slice()).unwrap();
    next.write_file("modified.js", b"after".as_slice()).unwrap();
    next.write_file("added.js", b"added".as_slice()).unwrap();
    let next = next.seal().unwrap();

    assert_eq!(
        generation_changed_paths(&previous, &next),
        ["added.js", "modified.js", "removed.js"]
            .into_iter()
            .map(|path| fixture.0.join(".wake").join(path))
            .collect::<Vec<_>>()
    );
    assert!(!fixture.0.join(".wake").exists());
}

#[test]
fn build_candidate_probe_declares_coverage_before_generation_materialization() {
    let fixture = Fixture::new("candidate-probe-before-materialize");
    fixture.write("packages/external.js", "export const external = true;\n");
    fixture.write(
        wake_config::CONFIG_FILE,
        "[html]\nentry = \"src/index.js\"\n[alias]\nexternal = \"packages/external.js\"\n",
    );
    let options = BuildOptions {
        project: fixture.project(),
        ..BuildOptions::default()
    };

    let probe = probe_build_candidate(&options).unwrap();
    assert!(
        !fixture.0.join(".wake").exists(),
        "a watch probe must not allocate a generation"
    );
    let interests = probe_watch_interests(&probe);
    assert!(
        interests
            .iter()
            .any(|interest| interest.matches(&fixture.0.join("packages/external.js"))),
        "candidate source coverage must be available before materialization"
    );

    let materialized = materialize_build_probe(probe).unwrap();
    assert!(
        materialized
            .generation
            .logical_inventory()
            .contains(&materialized.entry)
    );
    assert_eq!(
        materialized
            .generation
            .file_system()
            .read_to_string(&materialized.entry)
            .unwrap(),
        "import(\"@@/src/index.js\");\n"
    );
    assert!(
        !fixture.0.join(".wake").exists(),
        "materialization must remain an owned in-memory operation"
    );
}

#[test]
fn docs_candidate_probe_does_not_generate_docs() {
    let fixture = Fixture::new("docs-candidate-probe");
    fixture.write("docs/index.md", "# Docs\n");
    let options = DocsBuildOptions {
        project: fixture.project(),
        ..DocsBuildOptions::default()
    };

    let probe = probe_docs_candidate(&options, DocsMode::Site).unwrap();
    assert!(!fixture.0.join(".wake").exists());
    assert!(
        docs_probe_watch_interests(&probe)
            .iter()
            .any(|interest| interest.matches(&fixture.0.join("docs/index.md")))
    );
}

#[test]
fn control_discovery_tracks_nearest_ancestor_pnp_and_install_root_only() {
    let outer = tempfile::tempdir().unwrap();
    let install = outer.path().join("workspace");
    let root = install.join("packages/app");
    std::fs::create_dir_all(root.join("src")).unwrap();
    std::fs::write(install.join(".pnp.cjs"), "module.exports = {};").unwrap();
    std::fs::write(install.join(".pnp.data.json"), "{}").unwrap();
    std::fs::write(install.join("yarn.lock"), "lock").unwrap();
    std::fs::write(outer.path().join("package-lock.json"), "unrelated").unwrap();

    let paths = project_control_paths(&root, &root, None, &[]);
    for expected in [
        install.join(".pnp.cjs"),
        install.join(".pnp.data.json"),
        install.join("yarn.lock"),
    ] {
        assert!(paths.contains(&expected), "missing {}", expected.display());
    }
    assert!(!paths.contains(&outer.path().join("package-lock.json")));
    assert!(
        !paths
            .iter()
            .any(|path| path.starts_with(root.join(".wake")))
    );
    if let Some(volume_root) = root.ancestors().last()
        && !volume_root.join(".pnp.cjs").is_file()
    {
        assert!(!paths.contains(&volume_root.join(".pnp.cjs")));
    }
}

#[test]
fn control_discovery_follows_an_explicit_entry_outside_the_project() {
    let outer = tempfile::tempdir().unwrap();
    let root = outer.path().join("project");
    let external = outer.path().join("external-workspace");
    let entry = external.join("packages/app/index.js");
    std::fs::create_dir_all(&root).unwrap();
    std::fs::create_dir_all(entry.parent().unwrap()).unwrap();
    std::fs::write(external.join(".pnp.cjs"), "module.exports = {};").unwrap();
    std::fs::write(external.join(".pnp.data.json"), "{}").unwrap();
    std::fs::write(external.join("yarn.lock"), "lock").unwrap();

    let paths = project_control_paths(&root, &root, Some(&entry), &[]);
    assert!(paths.contains(&external.join(".pnp.cjs")));
    assert!(paths.contains(&external.join(".pnp.data.json")));
    assert!(paths.contains(&external.join("yarn.lock")));
}

#[test]
fn materialized_build_keeps_the_probe_owned_control_snapshot() {
    let fixture = Fixture::new("probe-owned-control-snapshot");
    let options = BuildOptions {
        project: fixture.project(),
        ..BuildOptions::default()
    };
    let probe = probe_build_candidate(&options).unwrap();
    let probed_identity = build_probe_identity(&probe);

    fixture.write("package-lock.json", r#"{"lockfileVersion":3}"#);
    let prepared = materialize_build_probe(probe).unwrap();
    assert_eq!(
        build_probe_identity(&build_probe_from_prepared(&prepared)),
        probed_identity
    );
    assert_ne!(
        build_control_fingerprints(
            &prepared.config_dir,
            &prepared.root,
            prepared.explicit_entry.as_deref(),
            &prepared.config.typescript.inherited_configs,
        ),
        probed_identity.controls
    );
}

#[test]
fn federation_lock_events_compare_content_and_allow_restoration() {
    let fixture = Fixture::new("federation-lock-fingerprint");
    let lock = fixture.0.join("wake-federation.lock");
    fixture.write("wake-federation.lock", "accepted");
    let accepted = control_file_fingerprint(&lock);
    let interest = WatchInterest::exact_file(&lock).resolve_against(&fixture.0);
    let changed = vec![lock.clone()];

    fixture.write("wake-federation.lock", "accepted");
    assert!(!federation_lock_changed(
        &changed, false, &interest, &lock, &accepted
    ));
    fixture.write("wake-federation.lock", "changed");
    assert!(federation_lock_changed(
        &changed, false, &interest, &lock, &accepted
    ));
    fixture.write("wake-federation.lock", "accepted");
    assert!(!federation_lock_changed(
        &[],
        true,
        &interest,
        &lock,
        &accepted
    ));
}

#[test]
fn project_watch_plan_includes_controls_aliases_and_federation_exposes_outside_src() {
    let fixture = Fixture::new("typed-project-watch-plan");
    fixture.write(
        "packages/Button.tsx",
        "export default function Button() {}\n",
    );
    fixture.write(
        wake_config::CONFIG_FILE,
        r#"[html]
entry = "src/index.js"

[alias]
external = "packages/external.dotted"

[federation]
enabled = true
name = "shell"

[federation.exposes."./Button"]
entry = "packages/Button.tsx"
"#,
    );
    let prepared = prepare_build(&BuildOptions {
        project: fixture.project(),
        ..BuildOptions::default()
    })
    .unwrap();
    let interests = project_watch_interests(&prepared);
    let alias = fixture.0.join("packages/external.dotted");
    let expose = fixture.0.join("packages/Button.tsx");
    let config = fixture.0.join(wake_config::CONFIG_FILE);

    assert!(interests.iter().any(|interest| interest.matches(&alias)));
    assert!(interests.iter().any(|interest| interest.matches(&expose)));
    assert!(
        interests
            .iter()
            .any(|interest| interest.matches_exact_file(&config))
    );
    assert!(!interests.iter().any(|interest| {
        interest.matches_exact_file(&fixture.0.join("nested/wake.config.toml"))
    }));
}

#[cfg(not(feature = "experimental-isolated-chunks"))]
#[test]
fn production_automatically_packs_shared_css_across_cached_builds() {
    let fixture = Fixture::new("css-splitting");
    fixture.write(
        "src/index.js",
        "globalThis.pages=[()=>import('./a.js'),()=>import('./b.js'),()=>import('./c.js')];",
    );
    fixture.write(
        "src/a.js",
        "import './one.module.css';import './two.module.css';export default 1",
    );
    fixture.write("src/b.js", "import './one.module.css';export default 2");
    fixture.write("src/c.js", "import './two.module.css';export default 3");
    fixture.write("src/one.module.css", ".one {color:red}");
    fixture.write("src/two.module.css", ".two {color:blue}");
    let out = fixture.0.join("dist");
    let mut previous = None;
    for _ in 0..2 {
        let result = build(
            BuildOptions {
                project: fixture.project(),
                cache: true,
                outdir: Some("dist".into()),
                ..Default::default()
            },
            &CancellationToken::default(),
        )
        .unwrap();
        let css = result
            .files
            .into_iter()
            .filter(|f| f.kind == OutputFileKind::Css)
            .map(|f| f.path)
            .collect::<Vec<_>>();
        assert_eq!(css.len(), 1, "{css:?}");
        let html = std::fs::read_to_string(out.join("index.html")).unwrap();

        for name in &css {
            assert!(out.join(name).is_file());
            assert!(!html.contains(name), "{html}");
            let text = std::fs::read_to_string(out.join(name)).unwrap();
            assert!(text.contains(".one_") && text.contains(".two_"), "{text}");
            if let Some(old) = previous.replace(name.clone()) {
                assert_eq!(&old, name);
            }
        }
    }
}
