use super::*;

#[test]
fn bundle_returns_cache_writer_warnings_and_reuses_the_next_successful_snapshot() {
    let fixture = Fixture::new("bundle-cache-commit");
    let mut entry = String::new();
    for id in 0..1024 {
        let file = format!("module-{id}.js");
        entry.push_str(&format!("import './{file}';"));
        fixture.write(&format!("src/{file}"), format!("console.log({id});"));
    }
    fixture.write("src/index.js", entry);
    let lock = fixture.0.join(".wake/bundle-cache.bin.lock");
    std::fs::create_dir_all(&lock).unwrap();
    let run = || {
        let result = bundle(
            BundleOptions {
                project: fixture.project(),
                entry: Some("src/index.js".into()),
                outfile: Some("dist/bundle.js".into()),
                cache: true,
                minify: true,
                ..BundleOptions::default()
            },
            &CancellationToken::default(),
        )
        .unwrap();
        assert_eq!(result.module_count, 1025);
        assert_eq!(
            std::fs::read_to_string(fixture.0.join("dist/bundle.js")).unwrap(),
            result.code
        );
        result
    };
    let failed_store = run();
    assert_eq!(failed_store.diagnostics.len(), 1);
    assert_eq!(
        failed_store.diagnostics[0].code.as_deref(),
        Some("WAKE_CACHE")
    );
    std::fs::remove_dir(&lock).unwrap();
    let cold = run();
    assert!(cold.diagnostics.is_empty());
    assert_eq!(cold.code, failed_store.code);
    assert!(fixture.0.join(".wake/bundle-cache.bin").is_file());
    let warm = run();
    assert_eq!(warm.updated_module_count, 0);
    assert!(warm.diagnostics.is_empty());
    assert_eq!(warm.code, cold.code);
}

#[test]
fn bundle_esm_executes_native_exports_with_affixes_and_maps() {
    let fixture = Fixture::new("bundle-esm-affixes");
    fixture.write("src/helper.js", "export const answer = 42;\n");
    fixture.write("src/index.js", "import { answer } from './helper.js';\nexport const value = answer;\nexport const top = this;\nexport function activate() { return value; }\nexport class Plugin { value() { return answer; } }\nexport default { activate };\n");
    for minify in [false, true] {
        for pass in 0..2 {
            let result = bundle(
                BundleOptions {
                    project: fixture.project(),
                    entry: Some("src/index.js".into()),
                    outfile: Some("dist/plugin.mjs".into()),
                    platform: Some(BuildPlatform::Node),
                    format: Some(ModuleFormat::Esm),
                    minify,
                    source_map: true,
                    cache: true,
                    banner: "globalThis.before = 1;\n// banner".into(),
                    footer: "globalThis.after = globalThis.before + 1;".into(),
                    ..BundleOptions::default()
                },
                &CancellationToken::default(),
            )
            .unwrap();
            let child = Command::new("node").current_dir(&fixture.0).args([
                "--input-type=module", "-e", "const m = await import('./dist/plugin.mjs'); if (m.top !== undefined || m.activate() !== 42 || m.value !== 42 || m.default.activate() !== 42 || new m.Plugin().value() !== 42 || globalThis.after !== 2 || '__wake_entry__' in globalThis) throw Error('invalid ESM exports'); console.log('ok');"
            ]).output().unwrap();
            assert!(
                child.status.success(),
                "{}",
                String::from_utf8_lossy(&child.stderr)
            );
            assert_eq!(String::from_utf8_lossy(&child.stdout).trim(), "ok");
            assert_eq!(
                std::fs::read_to_string(fixture.0.join("dist/plugin.mjs")).unwrap(),
                result.code
            );
            let map: serde_json::Value =
                serde_json::from_str(result.source_map.as_ref().unwrap()).unwrap();
            assert!(map["mappings"].as_str().unwrap().starts_with(";;"));
            if pass == 1 {
                assert!(
                    result.cached_module_count > 0,
                    "ESM persistent body cache was not exercised"
                );
            }
        }
    }
}

#[test]
fn bundle_affixes_preserve_original_exception_locations() {
    let fixture = Fixture::new("bundle-affix-map");
    fixture.write("src/index.js", "export function fail() {\n  const reason = 'mapped failure';\n  throw new Error(reason);\n}\nfail();\n");
    for format in [ModuleFormat::CommonJs, ModuleFormat::Esm] {
        for (minify, banner) in [
            (false, "// first line\n// second line"),
            (true, "// first line\r\n// second line"),
            (true, "// trailing CR\r"),
            (true, "// unicode\u{2028}// second\u{2029}"),
        ] {
            let file = if format == ModuleFormat::Esm {
                "dist/fail.mjs"
            } else {
                "dist/fail.cjs"
            };
            bundle(
                BundleOptions {
                    project: fixture.project(),
                    entry: Some("src/index.js".into()),
                    outfile: Some(file.into()),
                    platform: Some(BuildPlatform::Node),
                    format: Some(format),
                    minify,
                    source_map: true,
                    banner: banner.into(),
                    footer: "// footer".into(),
                    ..BundleOptions::default()
                },
                &CancellationToken::default(),
            )
            .unwrap();
            let child = Command::new("node")
                .current_dir(&fixture.0)
                .args(["--enable-source-maps", file])
                .output()
                .unwrap();
            let error = String::from_utf8_lossy(&child.stderr).replace('\\', "/");
            assert!(!child.status.success());
            assert!(
                error.contains("src/index.js:3:"),
                "{format:?} minify={minify}: {error}"
            );
        }
    }
}

#[test]
fn bundle_esm_rejects_unproven_semantics() {
    let fixture = Fixture::new("bundle-esm-reject");
    for source in [
        "export let value = 1; value++;",
        "export function value() {} value = () => 1;",
        "export function value() { value = () => 1; }",
        "const value = 1; export { value };",
        "export * from './helper.js';",
        "export const value = require('./helper.js');",
        "import fs from 'node:fs'; export default fs;",
        "export const value = await Promise.resolve(1);",
        "export const value = import.meta.url;",
        "export function value() { return eval('value = 1'); }",
        "const eval = globalThis.eval; export function value() { return eval('value = 1'); }",
        "module.exports = 1;",
        "export const value = arguments;",
        "export const value = __dirname;",
    ] {
        fixture.write("src/index.js", source);
        fixture.write("src/helper.js", "export const helper = 1;");
        let error = bundle(
            BundleOptions {
                project: fixture.project(),
                entry: Some("src/index.js".into()),
                platform: Some(BuildPlatform::Node),
                format: Some(ModuleFormat::Esm),
                ..BundleOptions::default()
            },
            &CancellationToken::default(),
        )
        .unwrap_err();
        assert!(
            error
                .diagnostics
                .iter()
                .any(|d| d.code.as_deref() == Some("WAKE0305")),
            "{source}: {error:?}"
        );
    }
}

#[test]
fn node_bundle_writes_only_the_requested_commonjs_file() {
    let fixture = Fixture::new("node-bundle");
    let output_dir = fixture.0.join("artifacts");
    std::fs::create_dir_all(&output_dir).unwrap();
    let sibling = output_dir.join("keep.txt");
    std::fs::write(&sibling, "keep").unwrap();
    std::fs::write(output_dir.join("extension.js"), "stale").unwrap();
    let result = bundle(
        BundleOptions {
            project: fixture.project(),
            entry: Some(PathBuf::from("src/index.js")),
            outfile: Some(PathBuf::from("artifacts/extension.js")),
            platform: Some(BuildPlatform::Node),
            format: None,
            target: Some("node20".to_string()),
            ..BundleOptions::default()
        },
        &CancellationToken::default(),
    )
    .unwrap();
    let outfile = output_dir.join("extension.js");
    assert_same_existing_file(
        result.output_file.as_deref().expect("bundle output path"),
        &outfile,
    );
    assert!(
        std::fs::read_to_string(&outfile)
            .unwrap()
            .contains("module.exports = __wake_entry__")
    );
    assert_eq!(std::fs::read_to_string(&sibling).unwrap(), "keep");
    assert!(!output_dir.join("index.html").exists());
    assert!(!output_dir.join("manifest.json").exists());
}

#[test]
fn browser_bundle_defaults_preserve_iife_and_css_runtime_behavior() {
    let fixture = Fixture::new("browser-bundle");
    fixture.write(
        "src/index.js",
        "import './theme.css'; export const value = 42;\n",
    );
    fixture.write("src/theme.css", "body { color: rebeccapurple; }\n");

    let result = bundle(
        BundleOptions {
            project: fixture.project(),
            entry: Some(PathBuf::from("src/index.js")),
            ..BundleOptions::default()
        },
        &CancellationToken::default(),
    )
    .unwrap();

    assert!(result.code.contains("rebeccapurple"), "{}", result.code);
    assert!(result.code.contains("__wake_entry__"), "{}", result.code);
    assert!(result.output_file.is_none());
}

#[test]
fn browser_exact_outfile_inlines_assets_instead_of_emitting_siblings() {
    let fixture = Fixture::new("browser-exact-outfile");
    fixture.write(
        "src/index.js",
        "import image from './large.png'; export default image;\n",
    );
    fixture.write("src/large.png", vec![b'X'; 8 * 1024]);

    let result = bundle(
        BundleOptions {
            project: fixture.project(),
            entry: Some(PathBuf::from("src/index.js")),
            outfile: Some(PathBuf::from("artifacts/browser.js")),
            ..BundleOptions::default()
        },
        &CancellationToken::default(),
    )
    .unwrap();

    assert!(result.code.contains("data:image/png;base64,"));
    assert_eq!(result.files.len(), 1);
    assert_eq!(
        std::fs::read_dir(fixture.0.join("artifacts"))
            .unwrap()
            .filter_map(Result::ok)
            .count(),
        1
    );
}

#[test]
fn bundle_source_map_is_returned_and_written_next_to_exact_outfile() {
    let fixture = Fixture::new("bundle-source-map");
    let memory = bundle(
        BundleOptions {
            project: fixture.project(),
            entry: Some(PathBuf::from("src/index.js")),
            source_map: true,
            ..BundleOptions::default()
        },
        &CancellationToken::default(),
    )
    .unwrap();
    assert!(memory.source_map.is_some());
    assert!(memory.source_map_file.is_none());
    assert!(!memory.code.contains("sourceMappingURL="));
    assert!(
        memory
            .files
            .iter()
            .any(|file| file.kind == OutputFileKind::SourceMap)
    );

    let written = bundle(
        BundleOptions {
            project: fixture.project(),
            entry: Some(PathBuf::from("src/index.js")),
            outfile: Some(PathBuf::from("artifacts/extension.js")),
            source_map: true,
            ..BundleOptions::default()
        },
        &CancellationToken::default(),
    )
    .unwrap();
    let outfile = fixture.0.join("artifacts/extension.js");
    let mapfile = fixture.0.join("artifacts/extension.js.map");
    assert_same_existing_file(
        written
            .source_map_file
            .as_deref()
            .expect("bundle source map path"),
        &mapfile,
    );
    let disk_map = std::fs::read_to_string(&mapfile).unwrap();
    assert_eq!(written.source_map.as_deref(), Some(disk_map.as_str()));
    assert_eq!(
        serde_json::from_str::<serde_json::Value>(&disk_map).unwrap()["file"],
        "extension.js"
    );
    let code = std::fs::read_to_string(outfile).unwrap();
    assert_eq!(written.code, code);
    assert!(code.ends_with("//# sourceMappingURL=extension.js.map\n"));
}

#[test]
fn bundle_rejects_exact_output_over_entry_or_transitive_input() {
    let fixture = Fixture::new("bundle-input-collision");
    fixture.write(
        "src/index.js",
        "import { value } from './dep.js'; export { value };\n",
    );
    fixture.write("src/dep.js", "export const value = 42;\n");
    fixture.write("sentinel.txt", "outside");

    for outfile in ["src/index.js", "src/dep.js"] {
        let before = std::fs::read(fixture.0.join(outfile)).unwrap();
        let error = bundle(
            BundleOptions {
                project: fixture.project(),
                entry: Some(PathBuf::from("src/index.js")),
                outfile: Some(PathBuf::from(outfile)),
                ..BundleOptions::default()
            },
            &CancellationToken::default(),
        )
        .unwrap_err();

        assert_eq!(error.code, "WAKE_OUTPUT_COLLISION", "{outfile}");
        assert_eq!(std::fs::read(fixture.0.join(outfile)).unwrap(), before);
        assert_eq!(
            std::fs::read_to_string(fixture.0.join("sentinel.txt")).unwrap(),
            "outside"
        );
    }
}

#[test]
fn bundle_rejects_output_inside_the_owned_generation_namespace() {
    let fixture = Fixture::new("bundle-owned-generation-output");
    let error = bundle(
        BundleOptions {
            project: fixture.project(),
            outfile: Some(PathBuf::from(".wake/entry.tsx")),
            ..BundleOptions::default()
        },
        &CancellationToken::default(),
    )
    .unwrap_err();

    assert_eq!(error.code, "WAKE_CONFIG");
    assert!(error.message.contains("reserved `.wake`"));
    assert!(!fixture.0.join(".wake").exists());
}

#[test]
fn bundle_rejects_exact_output_over_the_loaded_project_configuration() {
    let fixture = Fixture::new("bundle-config-collision");
    fixture.write("sentinel.txt", "outside");
    let config = fixture.0.join(wake_config::CONFIG_FILE);
    let before = std::fs::read(&config).unwrap();

    let error = bundle(
        BundleOptions {
            project: fixture.project(),
            outfile: Some(PathBuf::from(wake_config::CONFIG_FILE)),
            ..BundleOptions::default()
        },
        &CancellationToken::default(),
    )
    .unwrap_err();

    assert_eq!(error.code, "WAKE_OUTPUT_COLLISION");
    assert_eq!(std::fs::read(config).unwrap(), before);
    assert_eq!(
        std::fs::read_to_string(fixture.0.join("sentinel.txt")).unwrap(),
        "outside"
    );
}

#[test]
fn bundle_rejects_source_map_companion_over_a_read_input() {
    let fixture = Fixture::new("bundle-map-input-collision");
    fixture.write(
        "artifacts/result.js.map",
        "export const sourceValue = 42;\n",
    );
    fixture.write("sentinel.txt", "outside");
    let before = std::fs::read(fixture.0.join("artifacts/result.js.map")).unwrap();

    let error = bundle(
        BundleOptions {
            project: fixture.project(),
            entry: Some(PathBuf::from("artifacts/result.js.map")),
            outfile: Some(PathBuf::from("artifacts/result.js")),
            source_map: true,
            ..BundleOptions::default()
        },
        &CancellationToken::default(),
    )
    .unwrap_err();

    assert_eq!(error.code, "WAKE_OUTPUT_COLLISION");
    assert_eq!(
        std::fs::read(fixture.0.join("artifacts/result.js.map")).unwrap(),
        before
    );
    assert!(!fixture.0.join("artifacts/result.js").exists());
    assert_eq!(
        std::fs::read_to_string(fixture.0.join("sentinel.txt")).unwrap(),
        "outside"
    );
}

#[test]
fn bundle_replaces_code_but_preserves_an_unowned_stale_map() {
    let fixture = Fixture::new("bundle-stale-map");
    let outfile = fixture.0.join("artifacts/extension.js");
    let mapfile = fixture.0.join("artifacts/extension.js.map");
    let with_map = bundle(
        BundleOptions {
            project: fixture.project(),
            outfile: Some(PathBuf::from("artifacts/extension.js")),
            source_map: true,
            ..BundleOptions::default()
        },
        &CancellationToken::default(),
    )
    .unwrap();
    assert!(mapfile.is_file());
    assert_eq!(with_map.files.len(), 2);
    let previous_map = std::fs::read(&mapfile).unwrap();

    fixture.write("src/index.js", "export const value = 84;\n");
    let without_map = bundle(
        BundleOptions {
            project: fixture.project(),
            outfile: Some(PathBuf::from("artifacts/extension.js")),
            source_map: false,
            ..BundleOptions::default()
        },
        &CancellationToken::default(),
    )
    .unwrap();

    assert!(mapfile.exists());
    assert_eq!(std::fs::read(&mapfile).unwrap(), previous_map);
    assert_eq!(std::fs::read_to_string(&outfile).unwrap(), without_map.code);
    assert_eq!(without_map.files.len(), 1);
    assert_same_existing_file(&without_map.files[0].path, &outfile);
    assert_eq!(
        without_map.files[0].bytes,
        std::fs::read(&outfile).unwrap().len()
    );
    assert!(without_map.source_map.is_none());
    assert!(without_map.source_map_file.is_none());
}

#[cfg(windows)]
#[test]
fn bundle_locked_map_failure_preserves_the_previous_code_map_pair() {
    use std::os::windows::fs::OpenOptionsExt as _;

    let fixture = Fixture::new("bundle-locked-map");
    let outfile = fixture.0.join("artifacts/extension.js");
    let mapfile = fixture.0.join("artifacts/extension.js.map");
    std::fs::create_dir_all(outfile.parent().unwrap()).unwrap();
    std::fs::write(&outfile, "old-code").unwrap();
    std::fs::write(&mapfile, "old-map").unwrap();
    fixture.write("sentinel.txt", "outside");
    let _locked = std::fs::OpenOptions::new()
        .read(true)
        .share_mode(0x0000_0001)
        .open(&mapfile)
        .unwrap();

    let error = bundle(
        BundleOptions {
            project: fixture.project(),
            outfile: Some(PathBuf::from("artifacts/extension.js")),
            source_map: true,
            ..BundleOptions::default()
        },
        &CancellationToken::default(),
    )
    .unwrap_err();

    assert_eq!(error.code, "WAKE_IO");
    assert_eq!(std::fs::read_to_string(outfile).unwrap(), "old-code");
    assert_eq!(std::fs::read_to_string(mapfile).unwrap(), "old-map");
    assert_eq!(
        std::fs::read_to_string(fixture.0.join("sentinel.txt")).unwrap(),
        "outside"
    );
}

#[test]
fn bundle_minify_with_source_map_is_returned_and_written() {
    let fixture = Fixture::new("bundle-minified-source-map");
    fixture.write(
            "src/index.js",
            "function compute(descriptiveParameter) { const foldedValue = 1 + 2; return descriptiveParameter + foldedValue; } export const value = compute(4);",
        );

    let memory = bundle(
        BundleOptions {
            project: fixture.project(),
            entry: Some(PathBuf::from("src/index.js")),
            minify: true,
            source_map: true,
            ..BundleOptions::default()
        },
        &CancellationToken::default(),
    )
    .unwrap();
    assert!(memory.source_map.is_some());
    assert!(
        !memory.code.contains("descriptiveParameter"),
        "{}",
        memory.code
    );
    assert!(!memory.code.contains("sourceMappingURL="));

    let written = bundle(
        BundleOptions {
            project: fixture.project(),
            entry: Some(PathBuf::from("src/index.js")),
            outfile: Some(PathBuf::from("artifacts/minified.js")),
            minify: true,
            source_map: true,
            ..BundleOptions::default()
        },
        &CancellationToken::default(),
    )
    .unwrap();
    assert!(written.source_map.is_some());
    assert!(
        written
            .code
            .ends_with("//# sourceMappingURL=minified.js.map\n")
    );
    assert!(fixture.0.join("artifacts/minified.js.map").is_file());
}

#[test]
fn bundle_option_validation_is_owned_by_the_application_layer() {
    let fixture = Fixture::new("bundle-validation");
    let invalid_pair = bundle(
        BundleOptions {
            project: fixture.project(),
            platform: Some(BuildPlatform::Node),
            format: Some(ModuleFormat::Iife),
            ..BundleOptions::default()
        },
        &CancellationToken::default(),
    )
    .unwrap_err();
    assert_eq!(invalid_pair.code, "WAKE_CONFIG");

    for external in ["./local", "pkg/*", "pkg name", "@scope", "pkg/subpath"] {
        let error = bundle(
            BundleOptions {
                project: fixture.project(),
                external: vec![external.to_string()],
                ..BundleOptions::default()
            },
            &CancellationToken::default(),
        )
        .unwrap_err();
        assert_eq!(error.code, "WAKE_CONFIG", "{external}");
    }
}

#[test]
fn project_tsconfig_controls_type_diagnostics_and_classic_jsx() {
    let fixture = Fixture::new("tsconfig-transform");
    fixture.write(
        "src/index.tsx",
        "const value: string = 123; globalThis.view = <b>{value}</b>;",
    );
    let run = || {
        bundle(
            BundleOptions {
                project: fixture.project(),
                entry: Some("src/index.tsx".into()),
                ..BundleOptions::default()
            },
            &CancellationToken::default(),
        )
    };
    fixture.write(
        "tsconfig.json",
        r#"{"compilerOptions":{"jsx":"react","jsxFactory":"h"}}"#,
    );
    let error = run().unwrap_err();
    assert!(
        error
            .diagnostics
            .iter()
            .any(|d| d.code.as_deref() == Some("TS2322")),
        "{error:?}"
    );
    fixture.write(
        "tsconfig.json",
        r#"{"compilerOptions":{"jsx":"react","jsxFactory":"h","noCheck":true}}"#,
    );
    let output = run().unwrap();
    assert!(
        output.code.contains("h(") && !output.code.contains("jsx-runtime"),
        "{}",
        output.code
    );
}

#[test]
fn browser_bundle_applies_auto_import_style_configuration() {
    let fixture = Fixture::new("auto-import-style");
    fixture.write("src/index.js", "import '../button/esm/index.mjs';");
    fixture.write("button/package.json", r#"{"name":"@example/ui-button"}"#);
    fixture.write("button/esm/index.mjs", "globalThis.button = true;");
    fixture.write("button/dist/theme.css", ".button { color: rebeccapurple; }");
    let run = || {
        bundle(
            BundleOptions {
                project: fixture.project(),
                entry: Some("src/index.js".into()),
                ..BundleOptions::default()
            },
            &CancellationToken::default(),
        )
        .unwrap()
        .code
    };
    assert!(!run().contains("rebeccapurple"));
    fixture.write(
        "wake.config.toml",
        r#"[[transform.auto_import_style]]
package = "@example/ui-*"
style = "dist/theme.css"
"#,
    );
    assert!(run().contains("rebeccapurple"));
    fixture.write("wake.config.toml", "[transform]\nauto_import_style = []");
    assert!(!run().contains("rebeccapurple"));
}
