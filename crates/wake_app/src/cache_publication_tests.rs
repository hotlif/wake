use super::*;
use serde_json::Value;
use std::collections::BTreeMap;
use std::fs;

fn app(root: &Path, text: &str, out: &str, maps: bool) -> Result<BuildResult, WakeError> {
    fs::write(
        root.join("wake.config.toml"),
        "[html]\nentry = \"index.js\"\n",
    )
    .unwrap();
    fs::write(root.join("index.js"), text).unwrap();
    build(
        BuildOptions {
            project: ProjectOptions {
                cwd: Some(root.to_owned()),
                config_path: None,
            },
            outdir: Some(out.into()),
            source_map: maps,
            ..Default::default()
        },
        &CancellationToken::default(),
    )
}

fn bytes(root: &Path) -> BTreeMap<String, Vec<u8>> {
    fs::read_dir(root)
        .unwrap()
        .map(|item| {
            let p = item.unwrap().path();
            (
                p.file_name().unwrap().to_str().unwrap().into(),
                fs::read(&p).unwrap(),
            )
        })
        .collect()
}

fn verify_digest(name: &str, bytes: &[u8]) {
    let full = ring::digest::digest(&SHA256, bytes)
        .as_ref()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect::<String>();
    assert!(
        name.contains(&format!(".{}.", &full[..32])),
        "{name} does not match {full}"
    );
}

#[test]
fn p1_single_bundle_keeps_its_mutable_name_and_legacy_map() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    fs::write(root.join("wake.config.toml"), "[html]\nentry='index.js'\n").unwrap();
    for n in [1, 2] {
        fs::write(root.join("index.js"), format!("globalThis.answer={n}")).unwrap();
        build(
            BuildOptions {
                project: ProjectOptions {
                    cwd: Some(root.to_owned()),
                    config_path: None,
                },
                entry: Some("index.js".into()),
                source_map: true,
                ..Default::default()
            },
            &CancellationToken::default(),
        )
        .unwrap();
    }
    let snapshot = bytes(&root.join("dist"));
    assert!(snapshot.contains_key("bundle.js.map"));
    assert!(String::from_utf8_lossy(&snapshot["bundle.js"]).contains("answer=2"));
    let manifest: Value = serde_json::from_slice(&snapshot["manifest.json"]).unwrap();
    assert!(manifest.get("sha256").is_none());
}

#[test]
fn p1_independent_maps_cover_comments_toggle_and_public_inventory() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let mut versions = Vec::new();
    for (comment, maps) in [("a", true), ("b", true), ("b", false)] {
        let src = format!("// rev {comment}\nglobalThis.marker=42;");
        let result = app(root, &src, "dist", maps).unwrap();
        let snapshot = bytes(&root.join("dist"));
        let manifest: Value = serde_json::from_slice(&snapshot["manifest.json"]).unwrap();
        let mut scripts = BTreeMap::new();
        let mut addresses = Vec::new();
        for file in manifest["chunks"].as_array().unwrap() {
            let js = file.as_str().unwrap();
            scripts.insert(js.to_string(), snapshot[js].clone());
            if maps {
                let address = manifest["sourceMaps"][js]
                    .as_str()
                    .expect("independent map URL");
                assert_ne!(address, format!("{js}.map"));
                let map: Value = serde_json::from_slice(&snapshot[address]).unwrap();
                assert_eq!(map["file"], js);
                verify_digest(address, &snapshot[address]);
                assert!(
                    result
                        .files
                        .iter()
                        .any(|file| file.path == address && file.bytes == snapshot[address].len())
                );
                if js.starts_with("index.") {
                    assert!(
                        map["sourcesContent"]
                            .to_string()
                            .contains(&format!("rev {comment}"))
                    );
                    addresses.push(address.to_owned());
                }
            } else {
                assert!(manifest.get("sourceMaps").is_none());
                assert!(snapshot.keys().all(|k| !k.ends_with(".map")));
            }
        }
        versions.push((scripts, addresses));
    }
    assert_eq!(versions[0].0, versions[1].0);
    assert_eq!(versions[1].0, versions[2].0);
    assert_eq!(versions[0].1.len(), 1);
    assert_ne!(versions[0].1, versions[1].1);
}

#[test]
fn p1_app_hashes_css_assets_and_js_from_deployed_bytes() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    fs::write(root.join("logo.png"), vec![3u8; 6000]).unwrap();
    fs::write(root.join("type.woff2"), vec![7u8; 6000]).unwrap();
    fs::write(
        root.join("page.css"),
        "@font-face{font-family:f;src:url('./type.woff2')}",
    )
    .unwrap();
    app(
        root,
        "import './page.css';import url from './logo.png';globalThis.logo=url;",
        "dist",
        false,
    )
    .unwrap();
    let snapshot = bytes(&root.join("dist"));
    for ext in [".js", ".css", ".png", ".woff2"] {
        let mut found = false;
        for (name, data) in snapshot.iter().filter(|(name, _)| name.ends_with(ext)) {
            verify_digest(name, data);
            found = true;
        }
        assert!(found, "{ext}");
    }
}

#[test]
fn p1_forced_candidate_collisions_are_rejected_before_writing() {
    for ext in ["js", "png", "woff2"] {
        let fs = wake_common::MemoryFileSystem::from_files([("index.js", "export const x=42;")]);
        let mut output = BuildSession::new_one_shot(Arc::new(fs), BundlerBuildOptions::default())
            .build_once(BuildRequest::new("index.js"));
        let file = format!("same.{}.{ext}", "0".repeat(32));
        if ext == "js" {
            output.chunks[0].file_name = file;
            let mut duplicate = output.chunks[0].clone();
            duplicate.code.push(' ');
            output.chunks.push(duplicate);
        } else {
            for value in [1u8, 2] {
                output.assets.push(wake_bundler::OutputAsset {
                    file_name: file.clone(),
                    bytes: vec![value],
                    is_css: false,
                    owner_module_ids: vec![],
                    unscoped_css_owner_module_ids: vec![],
                });
            }
        }
        let stage = tempfile::tempdir().unwrap();
        let error = cache_publication::Release::new(&output)
            .and_then(|release| {
                write_build_output(&std::sync::Arc::new(output), stage.path(), Some(&release))
            })
            .expect_err("same address with different bytes");
        assert_eq!(error.code, "WAKE_OUTPUT_COLLISION");
        assert!(bytes(stage.path()).is_empty());
    }
}

#[test]
fn p1_history_collision_preserves_the_previous_release_and_rollback() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let a = "globalThis.release='A';";
    let b = "globalThis.release='B';";
    app(root, a, "live", false).unwrap();
    app(root, b, "candidate", false).unwrap();
    let live = root.join("live");
    let original = bytes(&live);
    let candidate = bytes(&root.join("candidate"));
    let url = candidate
        .keys()
        .find(|name| name.starts_with("index.") && name.ends_with(".js"))
        .unwrap();
    // An older deployment already owns this URL with different bytes.
    fs::write(live.join(url), b"historical bytes").unwrap();
    let previous = bytes(&live);
    let error = app(root, b, "live", false).expect_err("historical URL overwritten");
    assert_eq!(error.code, "WAKE_OUTPUT_COLLISION");
    assert_eq!(previous, bytes(&live));
    app(root, "globalThis.release='C';", "live", false).unwrap();
    app(root, a, "live", false).unwrap();
    assert_eq!(original, bytes(&live));
}

#[test]
fn p1_append_only_host_keeps_old_resources_across_switch_failure_and_rollback() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let host = root.join("host");
    fs::create_dir(&host).unwrap();
    for label in ["A", "B", "C"] {
        app(root, &format!("globalThis.release='{label}';"), label, true).unwrap();
    }
    // The host retains all immutable URLs, while the local build directory
    // represents just one generation. Only switch the entry after all uploads.
    let switch = |label: &str| -> Result<(), WakeError> {
        let stage = root.join(label);
        let manifest: Value =
            serde_json::from_slice(&fs::read(stage.join("manifest.json")).unwrap()).unwrap();
        let release = cache_publication::Release {
            maps: serde_json::from_value(manifest["sourceMaps"].clone()).unwrap(),
            digests: serde_json::from_value(manifest["sha256"].clone()).unwrap(),
        };
        release.check_existing(&stage, &host)?;
        for name in release.digests.keys() {
            let path = host.join(name);
            if !path.exists() {
                use std::io::Write;
                fs::File::create_new(path)
                    .unwrap()
                    .write_all(&fs::read(stage.join(name)).unwrap())
                    .unwrap();
            }
        }
        atomic_write(
            &host.join("index.html"),
            &fs::read(stage.join("index.html")).unwrap(),
        )
    };
    switch("A").unwrap();
    let a = bytes(&host);
    switch("B").unwrap();
    let b = bytes(&host);
    assert_ne!(a["index.html"], b["index.html"]);
    assert!(
        a.iter()
            .all(|(name, data)| name == "index.html" || b.get(name) == Some(data))
    );
    let c = bytes(&root.join("C"));
    let address = c
        .keys()
        .find(|name| name.starts_with("index.") && name.ends_with(".js"))
        .unwrap();
    fs::write(host.join(address), b"old URL owner").unwrap();
    let previous = bytes(&host);
    assert_eq!(switch("C").unwrap_err().code, "WAKE_OUTPUT_COLLISION");
    assert_eq!(previous, bytes(&host));
    switch("A").unwrap();
    let restored = bytes(&host);
    assert!(
        a.iter()
            .all(|(name, data)| restored.get(name) == Some(data))
    );
    assert!(
        b.iter()
            .all(|(name, data)| name == "index.html" || restored.get(name) == Some(data))
    );
}
