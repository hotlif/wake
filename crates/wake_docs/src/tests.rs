use super::*;
use std::sync::{Arc, Barrier};

static NEXT_FIXTURE_ID: AtomicU64 = AtomicU64::new(0);

pub(super) fn search_data(module: &str) -> serde_json::Value {
    let (_, data) = module.split_once("export const searchBySlug = ").unwrap();
    serde_json::from_str(data.trim().strip_suffix(" as const;").unwrap()).unwrap()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct DecodedMapping {
    generated_column: i64,
    original: Option<(i64, i64)>,
}

fn decode_test_mappings(value: &str) -> Vec<Vec<DecodedMapping>> {
    let mut previous_source = 0;
    let mut previous_line = 0;
    let mut previous_column = 0;
    value
        .split(';')
        .map(|line| {
            let mut generated_column = 0;
            line.split(',')
                .filter(|segment| !segment.is_empty())
                .map(|segment| {
                    let values = decode_test_segment(segment);
                    generated_column += values[0];
                    let original = if values.len() >= 4 {
                        previous_source += values[1];
                        previous_line += values[2];
                        previous_column += values[3];
                        assert_eq!(previous_source, 0, "Docs pages have one source");
                        Some((previous_line, previous_column))
                    } else {
                        None
                    };
                    DecodedMapping {
                        generated_column,
                        original,
                    }
                })
                .collect()
        })
        .collect()
}

fn decode_test_segment(segment: &str) -> Vec<i64> {
    const BASE64: &str = "ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let bytes = segment.as_bytes();
    let mut index = 0;
    let mut values = Vec::new();
    while index < bytes.len() {
        let mut shift = 0;
        let mut encoded = 0u64;
        loop {
            let digit = BASE64
                .as_bytes()
                .iter()
                .position(|candidate| *candidate == bytes[index])
                .expect("valid base64 VLQ") as u64;
            index += 1;
            encoded |= (digit & 31) << shift;
            shift += 5;
            if digit & 32 == 0 {
                break;
            }
        }
        let magnitude = (encoded >> 1) as i64;
        values.push(if encoded & 1 == 1 {
            -magnitude
        } else {
            magnitude
        });
    }
    values
}

#[test]
fn docs_ui_is_an_explicit_site_input_and_preserves_preview() {
    let options = DocsOptions {
        ui: Some(PathBuf::from("site/ui.tsx")),
        preview: Some(PathBuf::from("docs/preview.tsx")),
        ..DocsOptions::default()
    };
    let config = render_config(Path::new("project"), &options, DocsMode::Site).unwrap();
    assert!(config.contains("@@wake/docs-project/site/ui.tsx"));
    assert!(config.contains("@@wake/docs-project/docs/preview.tsx"));
    assert!(config.contains("defineDocsUI"));
    assert!(render_config(Path::new("project"), &options, DocsMode::Components).is_err());
    let default = render_config(
        Path::new("project"),
        &DocsOptions::default(),
        DocsMode::Site,
    )
    .unwrap();
    assert!(!default.contains("@crab-dev/wake/docs"));
    assert!(default.contains("export const ui = {}"));
}

#[test]
fn docs_theme_boundaries_keep_custom_styles_and_inline_components_authoritative() {
    for style in [
        RUNTIME_STYLE,
        include_str!("../runtime/demo.css"),
        include_str!("../runtime/search-dialog.css"),
        include_str!("../runtime/api.css"),
    ] {
        assert!(style.contains("@layer wake-docs-defaults {"));
        assert!(
            style
                .contains("@scope ([data-wake-default]) to ([data-wake-custom], [data-wake-demo])")
        );
    }
    assert!(!RUNTIME_STYLE.contains(":root"));
    assert!(!RUNTIME_STYLE.contains("--token-semantic-"));
    assert!(!RUNTIME_SITE_ENTRY.contains("styles.css"));
    assert!(RUNTIME_DEFAULTS.starts_with("import \"./styles.css\";"));
    assert!(RUNTIME_UI.contains("data-wake-custom"));
}

#[test]
fn workbench_theme_keeps_its_existing_component_defaults() {
    assert!(RUNTIME_WORKBENCH_STYLE.contains("@layer wake-theme-fallback"));
    assert!(RUNTIME_WORKBENCH_STYLE.contains(":not(:where([data-wake-demo], [data-wake-demo] *))"));
    assert!(include_str!("../runtime/demo-frame.tsx").contains("data-wake-demo"));
    let fallback_root = RUNTIME_WORKBENCH_STYLE
        .split_once(":root {")
        .unwrap()
        .1
        .split_once('}')
        .unwrap()
        .0;
    for legacy in [
        "--token-semantic-color-feedback-error:",
        "--token-semantic-color-feedback-warning:",
        "--token-semantic-color-feedback-success:",
        "--token-semantic-color-feedback-info:",
        "--dropdown-container-box-shadow:",
        "--switch-handle-background-color:",
    ] {
        assert!(
            !fallback_root.contains(legacy),
            "legacy input leaks into an explicit component theme: {legacy}"
        );
    }
    assert!(RUNTIME_WORKBENCH_STYLE.contains(":is(.workbench-shell, .demo-frame-root) {"));
    let base = RUNTIME_COMPONENTS_ENTRY
        .find("import \"@@wake/docs/runtime/workbench-base.css\";")
        .unwrap();
    let app = RUNTIME_COMPONENTS_ENTRY.find("import { App }").unwrap();
    assert!(
        base < app,
        "base CSS must load before App imports the custom theme"
    );
    for line in RUNTIME_WORKBENCH_STYLE.lines() {
        if line.trim_start().starts_with(".mdx-content") {
            assert!(
                line.contains("data-wake-demo"),
                "unscoped prose rule: {line}"
            );
        }
    }
}

#[test]
fn component_preview_scopes_configured_accent_without_mutating_document_root() {
    assert!(
        RUNTIME_WORKBENCH_STYLE
            .contains(".workbench-shell { --wake-accent: var(--workbench-accent); }")
    );
    assert!(
        !RUNTIME_WORKBENCH_STYLE.contains(":root:has(.demo-frame-root)"),
        "Demo 不能在文档根节点重写语义颜色"
    );
    let demo_scope = RUNTIME_WORKBENCH_STYLE
        .split_once(".demo-frame-root {")
        .expect("Demo token scope")
        .1
        .split_once('}')
        .expect("Demo token scope end")
        .0;
    assert!(
        !demo_scope.contains("--wake-accent:"),
        "Demo 必须继承配置的 --wake-accent，不能重置为工作台中性色"
    );
    for expected in [
        "--token-semantic-color-background-hover-subtle: color-mix(in srgb, var(--wake-accent)",
        "--token-semantic-color-background-active-subtle: color-mix(in srgb, var(--wake-accent)",
        "--token-semantic-color-border-focus: var(--wake-accent);",
        "--token-semantic-color-brand-primary: var(--wake-accent);",
        "--token-semantic-color-brand-primary-hover: color-mix(in srgb, var(--wake-accent)",
        "--token-semantic-color-brand-primary-active: color-mix(in srgb, var(--wake-accent)",
        "--token-semantic-color-text-link: var(--wake-accent);",
        "--token-semantic-color-text-link-hover: color-mix(in srgb, var(--wake-accent)",
        "--token-semantic-shadow-focus-ring: 0 0 0 3px color-mix(in srgb, var(--wake-accent)",
    ] {
        assert!(
            demo_scope.contains(expected),
            "缺少 Demo 强调色映射: {expected}"
        );
    }
    for runtime in [RUNTIME_UI, RUNTIME_COMPONENTS] {
        assert!(
            runtime.contains("accentColor"),
            "Docs runtime 必须只在显式配置时写入强调色"
        );
    }
}

#[test]
fn embedded_components_runtime_only_renders_the_preview_surface() {
    assert!(RUNTIME_COMPONENTS.contains("siteConfig.presentation === \"embedded\""));
    assert!(RUNTIME_COMPONENTS.contains("workbench-embedded-preview"));
    assert!(RUNTIME_COMPONENT_STYLE.contains(".workbench-embedded-preview iframe"));
}

#[test]
fn slash_paths_strip_windows_verbatim_prefixes() {
    assert_eq!(
        slash_path(Path::new(r"\\?\C:\proj\docs\index.mdx")),
        "C:/proj/docs/index.mdx"
    );
    assert_eq!(
        slash_path(Path::new(r"\\?\UNC\server\share\docs\index.mdx")),
        "//server/share/docs/index.mdx"
    );
}

#[test]
fn concurrent_atomic_writes_do_not_share_staging_files() {
    let output = fixture().join(".wake/docs/generated/pages/shared.tsx");
    let workers = 16;
    let barrier = Arc::new(Barrier::new(workers));
    let handles: Vec<_> = (0..workers)
        .map(|worker| {
            let output = output.clone();
            let barrier = Arc::clone(&barrier);
            std::thread::spawn(move || {
                barrier.wait();
                for round in 0..16 {
                    let content = format!("worker={worker};round={round}");
                    atomic_write_if_changed(&output, content.as_bytes()).unwrap();
                }
            })
        })
        .collect();
    for handle in handles {
        handle.join().unwrap();
    }

    let content = fs::read_to_string(&output).unwrap();
    assert!(content.starts_with("worker="), "{content}");
    let leftovers: Vec<_> = fs::read_dir(output.parent().unwrap())
        .unwrap()
        .filter_map(Result::ok)
        .filter_map(|entry| entry.file_name().into_string().ok())
        .filter(|name| name != "shared.tsx")
        .collect();
    assert!(leftovers.is_empty(), "staging files leaked: {leftovers:?}");
}

pub(super) fn fixture() -> PathBuf {
    let root = loop {
        let id = NEXT_FIXTURE_ID.fetch_add(1, Ordering::Relaxed);
        let candidate = std::env::temp_dir().join(format!("wake-docs-{}-{id}", std::process::id()));
        match fs::create_dir(&candidate) {
            Ok(()) => break candidate,
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(error) => panic!("fixture root: {error}"),
        }
    };
    fs::create_dir_all(root.join("docs/demos")).expect("fixture docs");
    fs::create_dir_all(root.join("src")).expect("fixture src");
    fs::write(
        root.join("package.json"),
        r#"{"dependencies":{"@crab-dev/aot-dom":"workspace:*"}}"#,
    )
    .expect("fixture package");
    fs::write(root.join("src/button.tsx"), "export interface ButtonProps { /** Label. */ label: string; } export function Button({ label = \"Save\" }: ButtonProps) { return label; }").expect("props source");
    fs::write(root.join("docs/demos/basic.demo.tsx"), "export const meta = { title: \"Basic\" }; export default function Demo() { return <button>OK</button>; }").expect("demo");
    root
}

pub(super) fn write_fixture_navigation(root: &Path) {
    let docs = root.join("docs");
    let mut mdx_files = Vec::new();
    let mut demo_files = Vec::new();
    scan_files(&docs, &mut mdx_files, &mut demo_files).expect("scan fixture pages");
    let mut pages = mdx_files
        .into_iter()
        .map(|path| {
            slash_path(
                path.strip_prefix(&docs)
                    .expect("fixture page beneath docs")
                    .with_extension(""),
            )
        })
        .collect::<Vec<_>>();
    pages.sort();
    let pages = pages
        .iter()
        .map(|page| format!("\"{page}\""))
        .collect::<Vec<_>>()
        .join(", ");
    fs::write(
        docs.join("navigation.toml"),
        format!("[[group]]\nid = \"test\"\ntitle = \"Test\"\npages = [{pages}]\n"),
    )
    .expect("fixture navigation");
}

fn generate_fixture(
    root: &Path,
    options: &DocsOptions,
    mode: BuildMode,
) -> Result<GeneratedProject, DocsError> {
    write_fixture_navigation(root);
    generate(root, options, mode)
}

fn raw_file_snapshot(root: &Path) -> BTreeMap<String, Vec<u8>> {
    fn collect(root: &Path, directory: &Path, files: &mut BTreeMap<String, Vec<u8>>) {
        let mut entries = fs::read_dir(directory)
            .unwrap()
            .collect::<Result<Vec<_>, _>>()
            .unwrap();
        entries.sort_by_key(fs::DirEntry::file_name);
        for entry in entries {
            let path = entry.path();
            let metadata = fs::symlink_metadata(&path).unwrap();
            if metadata.is_dir() && !metadata_is_link_or_reparse_point(&metadata) {
                collect(root, &path, files);
            } else if metadata.is_file() {
                files.insert(
                    slash_path(path.strip_prefix(root).unwrap()),
                    fs::read(path).unwrap(),
                );
            }
        }
    }

    let mut files = BTreeMap::new();
    collect(root, root, &mut files);
    files
}

pub(super) fn rendered_file_snapshot(rendered: &RenderedProject) -> BTreeMap<String, Vec<u8>> {
    rendered
        .files
        .iter()
        .map(|(relative, content)| (slash_path(relative.as_path()), content.to_vec()))
        .collect()
}

#[test]
fn progress_pages_child() {
    if std::env::var_os("WAKE_PROGRESS_DOCS_CHILD").is_none() {
        return;
    }
    let root = fixture();
    fs::write(root.join("docs/index.mdx"), "# Home\n").unwrap();
    write_fixture_navigation(&root);
    let first = render_with_mode(
        &root,
        &DocsOptions::default(),
        BuildMode::Development,
        DocsMode::Site,
    )
    .unwrap();
    let baseline = rendered_file_snapshot(&first);
    wake_common::progress::enable();
    {
        let _progress = wake_common::progress::build("docs-demand", || "index.mdx".into());
        let observed = render_with_mode(
            &root,
            &DocsOptions::default(),
            BuildMode::Development,
            DocsMode::Site,
        )
        .unwrap();
        assert_eq!(baseline, rendered_file_snapshot(&observed));
    }
    {
        let _progress = wake_common::progress::build("docs-invalid", || "broken.mdx".into());
        fs::write(
            root.join("docs/broken.mdx"),
            "---\n: [broken\n---\n# Broken",
        )
        .unwrap();
        assert!(
            render_with_mode(
                &root,
                &DocsOptions::default(),
                BuildMode::Development,
                DocsMode::Site
            )
            .is_err()
        );
    }
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn progress_reports_page_paths_and_cleans_failed_render() {
    let output = std::process::Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "tests::progress_pages_child", "--nocapture"])
        .env_remove("WAKE_PROGRESS")
        .env("WAKE_PROGRESS_DOCS_CHILD", "1")
        .output()
        .unwrap();
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(output.status.success(), "{stderr}");
    for step in ["docs-page-compile", "docs-page-render"] {
        assert!(
            stderr.lines().any(|row| row.contains("slowest")
                && row.contains(step)
                && row.contains("index.mdx")),
            "{stderr}"
        );
    }
    assert!(
        stderr.contains("summary docs-invalid target=broken.mdx"),
        "{stderr}"
    );
    assert_eq!(stderr.matches("build ended").count(), 2, "{stderr}");
}

#[test]
fn render_is_independent_of_the_physical_generation_namespace() {
    let root = fixture();
    fs::write(root.join("docs/index.mdx"), "# Home\n").unwrap();
    write_fixture_navigation(&root);
    let wake_dir = root.join(".wake");

    let first = render_with_mode(
        &root,
        &DocsOptions::default(),
        BuildMode::Development,
        DocsMode::Site,
    )
    .unwrap();
    assert!(
        !wake_dir.exists(),
        "pure render created the publication root"
    );
    assert!(!first.files.is_empty());

    let generated_dir = wake_dir.join("docs/generated");
    fs::create_dir_all(&generated_dir).unwrap();
    fs::write(generated_dir.join("sentinel.txt"), "untouched").unwrap();
    fs::write(
        generated_dir.join("manifest.json"),
        b"not a valid generation manifest",
    )
    .unwrap();
    let before = raw_file_snapshot(&generated_dir);
    let second = render_with_mode(
        &root,
        &DocsOptions::default(),
        BuildMode::Development,
        DocsMode::Site,
    )
    .unwrap();

    assert_eq!(
        rendered_file_snapshot(&second),
        rendered_file_snapshot(&first)
    );
    assert_eq!(raw_file_snapshot(&generated_dir), before);
    let _ = fs::remove_dir_all(root);
}

#[test]
fn rendered_project_matches_legacy_physical_generation_and_metadata() {
    let root = fixture();
    fs::write(root.join("docs/index.mdx"), "# Home\n\nBody.\n").unwrap();
    write_fixture_navigation(&root);
    let rendered = render_with_mode(
        &root,
        &DocsOptions::default(),
        BuildMode::Development,
        DocsMode::Site,
    )
    .unwrap();
    let generated = generate_with_mode(
        &root,
        &DocsOptions::default(),
        BuildMode::Development,
        DocsMode::Site,
    )
    .unwrap();

    assert_eq!(
        raw_file_snapshot(&generated.generated_dir),
        rendered_file_snapshot(&rendered)
    );
    assert_eq!(generated.root, rendered.root);
    assert_eq!(
        generated.entry,
        generated
            .generated_dir
            .join(rendered.entry_relative.as_path())
    );
    assert_eq!(generated.watch_roots, rendered.watch_roots);
    assert_eq!(generated.routes, rendered.routes);
    assert_eq!(generated.mode, rendered.mode);
    assert_eq!(generated.demos, rendered.demos);
    assert_eq!(generated.warnings, rendered.warnings);

    let _ = fs::remove_dir_all(root);
}

#[test]
fn failed_render_leaves_the_previous_physical_generation_untouched() {
    let root = fixture();
    let page = root.join("docs/index.mdx");
    fs::write(&page, "# Accepted\n").unwrap();
    let generated =
        generate_fixture(&root, &DocsOptions::default(), BuildMode::Development).unwrap();
    let before = raw_file_snapshot(&generated.generated_dir);

    fs::write(&page, "+++\ntitle = [\n+++\n# Broken\n").unwrap();
    let error = render_with_mode(
        &root,
        &DocsOptions::default(),
        BuildMode::Development,
        DocsMode::Site,
    )
    .unwrap_err();

    assert!(matches!(error, DocsError::Frontmatter(_, _)), "{error}");
    assert_eq!(raw_file_snapshot(&generated.generated_dir), before);
    let _ = fs::remove_dir_all(root);
}

#[test]
fn custom_generation_directory_rejects_user_and_external_trees_before_writing() {
    let root = fixture();
    write_fixture_navigation(&root);
    let sentinel = root.join("src/sentinel.txt");
    fs::write(&sentinel, "keep").unwrap();
    let external = root.with_extension("outside");
    let _ = fs::remove_dir_all(&external);

    for generated_dir in [&root, &root.join("src"), &external] {
        let error = generate_with_mode_in(
            &root,
            generated_dir,
            &DocsOptions::default(),
            BuildMode::Development,
            DocsMode::Site,
        )
        .unwrap_err();
        assert!(matches!(error, DocsError::InvalidConfig(_)), "{error}");
        assert_eq!(fs::read_to_string(&sentinel).unwrap(), "keep");
        assert!(!generated_dir.join("registry.ts").exists());
    }

    let _ = fs::remove_dir_all(root);
    let _ = fs::remove_dir_all(external);
}

#[test]
fn nested_generated_docs_namespace_is_rejected_before_writing() {
    let root = fixture();
    let outer = root.join(".wake/docs/generated");
    let nested = outer.join("candidate/docs/generated");

    let error = generate_with_mode_in(
        &root,
        &nested,
        &DocsOptions::default(),
        BuildMode::Development,
        DocsMode::Site,
    )
    .unwrap_err();

    assert!(matches!(error, DocsError::InvalidConfig(_)), "{error}");
    assert!(!outer.exists());
    let _ = fs::remove_dir_all(root);
}

#[test]
fn concurrent_first_generation_directory_creation_is_idempotent() {
    let root = fixture();
    let wake_root = root.join(".wake");
    let barrier = Arc::new(Barrier::new(16));
    let workers = (0..16)
        .map(|_| {
            let root = root.clone();
            let wake_root = wake_root.clone();
            let barrier = Arc::clone(&barrier);
            thread::spawn(move || {
                barrier.wait();
                ensure_physical_generation_directory(&root, &wake_root)
            })
        })
        .collect::<Vec<_>>();

    for worker in workers {
        worker.join().unwrap().unwrap();
    }
    let metadata = fs::symlink_metadata(&wake_root).unwrap();
    assert!(metadata.is_dir());
    assert!(!metadata_is_link_or_reparse_point(&metadata));
    let _ = fs::remove_dir_all(root);
}

#[test]
fn legacy_generation_validates_the_target_before_rendering_sources() {
    let root = fixture();
    fs::write(
        root.join("docs/index.mdx"),
        "+++\ntitle = [\n+++\n# Broken\n",
    )
    .unwrap();

    let error = generate_with_mode_in(
        &root,
        root.join("src"),
        &DocsOptions::default(),
        BuildMode::Development,
        DocsMode::Site,
    )
    .unwrap_err();

    assert!(matches!(error, DocsError::InvalidConfig(_)), "{error}");
    let _ = fs::remove_dir_all(root);
}

#[cfg(windows)]
#[test]
fn generation_namespace_uses_windows_path_identity_without_allowing_ads() {
    let root = Path::new(r"C:\Project");
    assert!(
        validate_generation_namespace(
            root,
            Path::new(r"\\?\c:\PROJECT\.WAKE\candidate\DOCS\GENERATED"),
        )
        .is_ok()
    );
    assert!(
        validate_generation_namespace(
            root,
            Path::new(r"C:\Project\.wake\candidate:stream\docs\generated"),
        )
        .is_err()
    );
    assert!(
        validate_generation_namespace(root, Path::new(r"C:\Project-other\.wake\docs\generated"),)
            .is_err()
    );
}

#[test]
fn invalid_manifest_leaves_the_previous_generation_byte_identical() {
    let root = fixture();
    let generated = root.join(".wake/docs/generated");
    fs::create_dir_all(&generated).unwrap();
    let stale = generated.join("stale.ts");
    fs::write(&stale, "keep until validation succeeds").unwrap();
    fs::write(
        generated.join("manifest.json"),
        r#"{"files":["stale.ts","../../outside.txt"]}"#,
    )
    .unwrap();
    let before = raw_file_snapshot(&generated);

    let error =
        generate_fixture(&root, &DocsOptions::default(), BuildMode::Development).unwrap_err();
    assert!(matches!(error, DocsError::InvalidConfig(_)), "{error}");
    assert_eq!(raw_file_snapshot(&generated), before);
    assert_eq!(
        fs::read_to_string(stale).unwrap(),
        "keep until validation succeeds"
    );
    let parent_entries = fs::read_dir(generated.parent().unwrap())
        .unwrap()
        .collect::<Result<Vec<_>, _>>()
        .unwrap();
    let parent_names = parent_entries
        .iter()
        .map(|entry| entry.file_name().to_string_lossy().into_owned())
        .collect::<BTreeSet<_>>();
    assert_eq!(
        parent_names,
        BTreeSet::from(["generated".to_string()]),
        "unexpected generated Docs transaction sibling"
    );
    assert!(
        root.join(".wake")
            .join(GENERATION_COMMIT_LOCK_FILE)
            .is_file()
    );

    let _ = fs::remove_dir_all(root);
}

#[test]
fn empty_precreated_generation_directory_is_a_compatible_placeholder() {
    let root = fixture();
    let generated = root.join(".wake/docs/generated");
    fs::create_dir_all(&generated).unwrap();
    fs::write(root.join("docs/index.mdx"), "# Home\n").unwrap();

    let result = generate_fixture(&root, &DocsOptions::default(), BuildMode::Development).unwrap();
    assert_eq!(
        result.generated_dir,
        wake_common::fs::resolve_existing_prefix(&generated)
    );
    assert!(generated.join("manifest.json").is_file());
    assert!(generated.join("pages/index.tsx").is_file());

    let _ = fs::remove_dir_all(root);
}

#[test]
fn manifest_schema_order_paths_and_physical_set_are_strict() {
    let directory = Path::new(".wake/docs/generated");
    let invalid = [
        (
            BTreeMap::from([(
                PathBuf::from("manifest.json"),
                br#"{"files":[],"owner":"user"}"#.to_vec(),
            )]),
            "unknown field",
        ),
        (
            BTreeMap::from([
                (PathBuf::from("a.ts"), b"a".to_vec()),
                (
                    PathBuf::from("manifest.json"),
                    br#"{"files":["z.ts","a.ts"]}"#.to_vec(),
                ),
                (PathBuf::from("z.ts"), b"z".to_vec()),
            ]),
            "sorted and unique",
        ),
        (
            BTreeMap::from([
                (PathBuf::from("a.ts"), b"a".to_vec()),
                (
                    PathBuf::from("manifest.json"),
                    br#"{"files":["a.ts","a.ts"]}"#.to_vec(),
                ),
            ]),
            "sorted and unique",
        ),
        (
            BTreeMap::from([
                (PathBuf::from("A.ts"), b"A".to_vec()),
                (PathBuf::from("a.ts"), b"a".to_vec()),
                (
                    PathBuf::from("manifest.json"),
                    br#"{"files":["A.ts","a.ts"]}"#.to_vec(),
                ),
            ]),
            "case-equivalent",
        ),
        (
            BTreeMap::from([(
                PathBuf::from("manifest.json"),
                br#"{"files":["stream.ts:payload"]}"#.to_vec(),
            )]),
            "unsafe path",
        ),
    ];
    for (files, expected) in invalid {
        let error = validate_generation_files(directory, &files).unwrap_err();
        assert!(
            error.to_string().contains(expected),
            "expected `{expected}` diagnostic, got: {error}"
        );
    }

    let extra = BTreeMap::from([
        (PathBuf::from("extra.ts"), b"extra".to_vec()),
        (PathBuf::from("manifest.json"), br#"{"files":[]}"#.to_vec()),
    ]);
    assert!(validate_generation_files(directory, &extra).is_err());
}

#[cfg(unix)]
fn generated_test_file_identity(path: &Path) -> (u64, u64) {
    use std::os::unix::fs::MetadataExt as _;
    let metadata = fs::metadata(path).unwrap();
    (metadata.dev(), metadata.ino())
}

#[cfg(windows)]
fn generated_test_file_identity(path: &Path) -> (u32, u64) {
    use std::os::windows::io::AsRawHandle as _;
    use windows_sys::Win32::Storage::FileSystem::{
        BY_HANDLE_FILE_INFORMATION, GetFileInformationByHandle,
    };

    let file = fs::File::open(path).unwrap();
    let mut information = BY_HANDLE_FILE_INFORMATION::default();
    // SAFETY: the fixture handle stays open and the output pointer is valid for the call.
    assert_ne!(
        unsafe { GetFileInformationByHandle(file.as_raw_handle(), &mut information) },
        0
    );
    (
        information.dwVolumeSerialNumber,
        (u64::from(information.nFileIndexHigh) << 32) | u64::from(information.nFileIndexLow),
    )
}

#[test]
fn identical_generation_is_a_true_no_op_without_a_directory_swap() {
    let root = fixture();
    fs::write(root.join("docs/index.mdx"), "# Home\n").unwrap();
    let first = generate_fixture(&root, &DocsOptions::default(), BuildMode::Development).unwrap();
    let tracked = first.generated_dir.join("registry.ts");
    let identity = generated_test_file_identity(&tracked);
    let second = generate_fixture(&root, &DocsOptions::default(), BuildMode::Development).unwrap();

    assert!(second.changed_files.is_empty());
    assert_eq!(generated_test_file_identity(&tracked), identity);
    assert_eq!(second.generated_dir, first.generated_dir);

    let _ = fs::remove_dir_all(root);
}

#[test]
fn publishing_a_new_generation_retires_stale_files_and_reports_logical_paths() {
    let root = fixture();
    let stale_source = root.join("docs/stale.mdx");
    fs::write(&stale_source, "# Stale\n").unwrap();
    let first = generate_fixture(&root, &DocsOptions::default(), BuildMode::Development).unwrap();
    let stale_module = first.generated_dir.join("pages/stale.tsx");
    let stale_map = first.generated_dir.join("pages/stale.tsx.map");
    assert!(stale_module.is_file());
    assert!(stale_map.is_file());

    fs::remove_file(stale_source).unwrap();
    let second = generate_fixture(&root, &DocsOptions::default(), BuildMode::Development).unwrap();
    assert!(!stale_module.exists());
    assert!(!stale_map.exists());
    assert!(second.changed_files.contains(&stale_module));
    assert!(second.changed_files.contains(&stale_map));
    assert!(
        second
            .changed_files
            .iter()
            .all(|path| path.starts_with(&first.generated_dir)),
        "physical transaction names leaked into changed_files: {:?}",
        second.changed_files
    );
    let manifest = fs::read_to_string(first.generated_dir.join("manifest.json")).unwrap();
    assert!(!manifest.contains("stale"));

    let _ = fs::remove_dir_all(root);
}

#[test]
fn generated_docs_publication_waits_for_a_separate_process_commit_lock() {
    const PARENT_ENV: &str = "WAKE_TEST_DOCS_GENERATION_LOCK_PARENT";
    const READY_ENV: &str = "WAKE_TEST_DOCS_GENERATION_LOCK_READY";
    const RELEASE_ENV: &str = "WAKE_TEST_DOCS_GENERATION_LOCK_RELEASE";

    let root = fixture();
    let source = root.join("docs/index.mdx");
    fs::write(&source, "# Before\n").unwrap();
    let first = generate_fixture(&root, &DocsOptions::default(), BuildMode::Development).unwrap();
    let lock_root = root.join(".wake");
    let ready = root.join("generation-lock-ready");
    let release = root.join("generation-lock-release");

    let mut child = std::process::Command::new(std::env::current_exe().unwrap())
        .args([
            "--ignored",
            "--exact",
            "tests::generation_commit_lock_process_helper",
        ])
        .env(PARENT_ENV, &lock_root)
        .env(READY_ENV, &ready)
        .env(RELEASE_ENV, &release)
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
        .unwrap();
    let deadline = Instant::now() + Duration::from_secs(10);
    while !ready.is_file() && Instant::now() < deadline {
        if let Some(status) = child.try_wait().unwrap() {
            panic!("generated Docs lock helper exited before acquiring its lock: {status}");
        }
        thread::sleep(Duration::from_millis(10));
    }
    if !ready.is_file() {
        let _ = child.kill();
        let _ = child.wait();
        panic!("generated Docs lock helper did not acquire its lock");
    }

    // Prove that this is an operating-system lock rather than only the in-process mutex.
    let contender = fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open(lock_root.join(GENERATION_COMMIT_LOCK_FILE))
        .unwrap();
    let lock_error: std::io::Error = contender.try_lock().unwrap_err().into();
    assert_eq!(lock_error.kind(), std::io::ErrorKind::WouldBlock);

    fs::write(source, "# After\n").unwrap();
    // The initial build wrote navigation.toml. Both publishers must read the same inputs.
    let writer_root = root.clone();
    let (completed_tx, completed_rx) = std::sync::mpsc::channel();
    let writer = thread::spawn(move || {
        let result = generate(
            &writer_root,
            &DocsOptions::default(),
            BuildMode::Development,
        );
        completed_tx.send(()).unwrap();
        result
    });
    let sibling_writer_root = root.clone();
    let sibling_target = root.join(".wake/candidate/docs/generated");
    let (sibling_completed_tx, sibling_completed_rx) = std::sync::mpsc::channel();
    let sibling_writer = thread::spawn(move || {
        let result = generate_with_mode_in(
            &sibling_writer_root,
            &sibling_target,
            &DocsOptions::default(),
            BuildMode::Development,
            DocsMode::Site,
        );
        sibling_completed_tx.send(()).unwrap();
        result
    });
    let publication_blocked = matches!(
        completed_rx.recv_timeout(Duration::from_millis(250)),
        Err(std::sync::mpsc::RecvTimeoutError::Timeout)
    );
    let sibling_publication_blocked = matches!(
        sibling_completed_rx.recv_timeout(Duration::from_millis(250)),
        Err(std::sync::mpsc::RecvTimeoutError::Timeout)
    );

    fs::write(&release, "release").unwrap();
    let helper_status = child.wait().unwrap();
    let second = writer.join().unwrap().unwrap();
    let sibling = sibling_writer.join().unwrap().unwrap();
    assert!(helper_status.success(), "generated Docs lock helper failed");
    assert!(
        publication_blocked,
        "generated Docs publication bypassed the separate-process commit lock"
    );
    assert!(
        sibling_publication_blocked,
        "a sibling generated Docs publication bypassed the project commit lock"
    );
    assert!(!second.changed_files.is_empty());
    assert_eq!(second.generated_dir, first.generated_dir);
    assert!(sibling.generated_dir.ends_with("docs/generated"));

    let _ = fs::remove_dir_all(root);
}

#[cfg(any(unix, windows))]
#[test]
fn generated_docs_rejects_a_symbolic_commit_lock() {
    let root = fixture();
    let lock_root = root.join(".wake");
    fs::create_dir_all(&lock_root).unwrap();
    let external = root.join("external-lock-target");
    fs::write(&external, "sentinel").unwrap();
    let lock_path = lock_root.join(GENERATION_COMMIT_LOCK_FILE);
    #[cfg(unix)]
    let link_result = std::os::unix::fs::symlink(&external, &lock_path);
    #[cfg(windows)]
    let link_result = std::os::windows::fs::symlink_file(&external, &lock_path);
    if link_result.is_err() {
        let _ = fs::remove_dir_all(root);
        return;
    }

    let error =
        generate_fixture(&root, &DocsOptions::default(), BuildMode::Development).unwrap_err();
    assert!(matches!(error, DocsError::InvalidConfig(_)), "{error}");
    assert_eq!(fs::read_to_string(external).unwrap(), "sentinel");
    assert!(!root.join(".wake/docs/generated").exists());

    let _ = fs::remove_dir_all(root);
}

#[test]
#[ignore = "invoked as a child process by the generated Docs commit lock regression"]
fn generation_commit_lock_process_helper() {
    const PARENT_ENV: &str = "WAKE_TEST_DOCS_GENERATION_LOCK_PARENT";
    const READY_ENV: &str = "WAKE_TEST_DOCS_GENERATION_LOCK_READY";
    const RELEASE_ENV: &str = "WAKE_TEST_DOCS_GENERATION_LOCK_RELEASE";
    let Some(parent) = std::env::var_os(PARENT_ENV).map(PathBuf::from) else {
        return;
    };
    let ready = PathBuf::from(std::env::var_os(READY_ENV).expect("missing ready path"));
    let release = PathBuf::from(std::env::var_os(RELEASE_ENV).expect("missing release path"));
    let _lock = acquire_generation_commit_lock(&parent).unwrap();
    fs::write(ready, "ready").unwrap();
    let deadline = Instant::now() + Duration::from_secs(30);
    while !release.is_file() && Instant::now() < deadline {
        thread::sleep(Duration::from_millis(10));
    }
    assert!(release.is_file(), "generated Docs lock helper timed out");
}

#[test]
fn hardlinked_generated_file_is_rejected_without_touching_its_other_name() {
    let root = fixture();
    fs::write(root.join("docs/index.mdx"), "# Home\n").unwrap();
    let generated =
        generate_fixture(&root, &DocsOptions::default(), BuildMode::Development).unwrap();
    let external = root.join("external-sentinel.txt");
    fs::write(&external, "external sentinel").unwrap();
    let tracked = generated.generated_dir.join("registry.ts");
    fs::remove_file(&tracked).unwrap();
    fs::hard_link(&external, &tracked).unwrap();

    let error =
        generate_fixture(&root, &DocsOptions::default(), BuildMode::Development).unwrap_err();
    assert!(matches!(error, DocsError::InvalidConfig(_)), "{error}");
    assert_eq!(fs::read_to_string(&external).unwrap(), "external sentinel");
    assert_eq!(fs::read_to_string(&tracked).unwrap(), "external sentinel");

    let _ = fs::remove_dir_all(root);
}

#[cfg(any(unix, windows))]
#[test]
fn symlinked_generated_file_is_rejected_without_touching_its_target() {
    let root = fixture();
    fs::write(root.join("docs/index.mdx"), "# Home\n").unwrap();
    let generated =
        generate_fixture(&root, &DocsOptions::default(), BuildMode::Development).unwrap();
    let external = root.join("external-symlink-sentinel.txt");
    fs::write(&external, "external sentinel").unwrap();
    let tracked = generated.generated_dir.join("registry.ts");
    fs::remove_file(&tracked).unwrap();
    #[cfg(unix)]
    let link_result = std::os::unix::fs::symlink(&external, &tracked);
    #[cfg(windows)]
    let link_result = std::os::windows::fs::symlink_file(&external, &tracked);
    if let Err(error) = link_result {
        #[cfg(windows)]
        {
            let _ = error;
            let _ = fs::remove_dir_all(root);
            return;
        }
        #[cfg(unix)]
        panic!("create fixture symlink: {error}");
    }

    let error =
        generate_fixture(&root, &DocsOptions::default(), BuildMode::Development).unwrap_err();
    assert!(matches!(error, DocsError::InvalidConfig(_)), "{error}");
    assert_eq!(fs::read_to_string(external).unwrap(), "external sentinel");

    let _ = fs::remove_dir_all(root);
}

#[test]
fn failed_generation_install_restores_the_previous_tree() {
    struct FailSecondRename {
        calls: std::sync::atomic::AtomicUsize,
    }

    impl GenerationTransactionOps for FailSecondRename {
        fn rename(&self, source: &Path, destination: &Path) -> std::io::Result<()> {
            let call = self.calls.fetch_add(1, Ordering::Relaxed) + 1;
            if call == 2 {
                return Err(std::io::Error::other("injected install failure"));
            }
            fs::rename(source, destination)
        }

        fn remove_tree(&self, path: &Path) -> std::io::Result<()> {
            fs::remove_dir_all(path)
        }
    }

    let root = fixture();
    fs::write(root.join("docs/index.mdx"), "# Home\n").unwrap();
    let generated =
        generate_fixture(&root, &DocsOptions::default(), BuildMode::Development).unwrap();
    let before = raw_file_snapshot(&generated.generated_dir);
    let mut next = inspect_generation_tree(&generated.generated_dir)
        .unwrap()
        .unwrap()
        .files;
    next.insert(
        PathBuf::from("registry.ts"),
        b"export const injected = true;\n".to_vec(),
    );
    let ops = FailSecondRename {
        calls: std::sync::atomic::AtomicUsize::new(0),
    };

    let error = publish_generation_with_ops(&generated.root, &generated.generated_dir, &next, &ops)
        .unwrap_err();
    assert!(matches!(error, DocsError::Io(_, _)), "{error}");
    assert_eq!(raw_file_snapshot(&generated.generated_dir), before);
    assert_eq!(
        ops.calls.load(Ordering::Relaxed),
        3,
        "restore was not attempted"
    );
    let leaked = fs::read_dir(generated.generated_dir.parent().unwrap())
        .unwrap()
        .filter_map(Result::ok)
        .filter_map(|entry| entry.file_name().into_string().ok())
        .filter(|name| {
            name.starts_with(".wake-docs-next-") || name.starts_with(".wake-docs-previous-")
        })
        .collect::<Vec<_>>();
    assert!(leaked.is_empty(), "transaction siblings leaked: {leaked:?}");

    let _ = fs::remove_dir_all(root);
}

#[test]
fn cleanup_failure_after_commit_does_not_report_a_failed_generation() {
    struct FailCleanup;

    impl GenerationTransactionOps for FailCleanup {
        fn rename(&self, source: &Path, destination: &Path) -> std::io::Result<()> {
            fs::rename(source, destination)
        }

        fn remove_tree(&self, _path: &Path) -> std::io::Result<()> {
            Err(std::io::Error::other("injected cleanup failure"))
        }
    }

    let root = fixture();
    fs::write(root.join("docs/index.mdx"), "# Home\n").unwrap();
    let generated =
        generate_fixture(&root, &DocsOptions::default(), BuildMode::Development).unwrap();
    let mut next = inspect_generation_tree(&generated.generated_dir)
        .unwrap()
        .unwrap()
        .files;
    next.insert(
        PathBuf::from("registry.ts"),
        b"export const committed = true;\n".to_vec(),
    );

    let changed = publish_generation_with_ops(
        &generated.root,
        &generated.generated_dir,
        &next,
        &FailCleanup,
    )
    .unwrap();
    assert_eq!(
        fs::read(generated.generated_dir.join("registry.ts")).unwrap(),
        b"export const committed = true;\n"
    );
    assert_eq!(changed, vec![generated.generated_dir.join("registry.ts")]);
    for entry in fs::read_dir(generated.generated_dir.parent().unwrap()).unwrap() {
        let entry = entry.unwrap();
        if entry
            .file_name()
            .to_string_lossy()
            .starts_with(".wake-docs-previous-")
        {
            fs::remove_dir_all(entry.path()).unwrap();
        }
    }

    let _ = fs::remove_dir_all(root);
}

#[test]
fn leaves_imports_inside_fenced_code_as_documentation_text() {
    let root = fixture();
    fs::write(
        root.join("docs/index.mdx"),
        "# Home\n\n```tsx\nimport \"./styles.css\";\nexport default function Example() {}\n```\n",
    )
    .unwrap();
    let generated =
        generate_fixture(&root, &DocsOptions::default(), BuildMode::Development).unwrap();
    let page = fs::read_to_string(generated.generated_dir.join("pages/index.tsx")).unwrap();
    assert!(page.contains(r#"import \"./styles.css\";"#));
    assert!(!page.contains("@@wake/docs-project/docs/styles.css"));
}

#[test]
fn mdx_esm_rewrites_only_typed_module_specifiers() {
    let root = fixture();
    fs::write(
        root.join("docs/index.mdx"),
        r#"import {
  "../src/badge.tsx" as Badge,
} from /* source boundary */ "../src/badge.tsx"

import /* side-effect boundary */ "../src/side-effect.css"

import data from "../src/data.json" with { type: "../src/data.json" }

export {
  "../src/button.tsx" as Button,
} from /* export boundary */ "../src/button.tsx"

export const lazy = () => import(
  /* dynamic boundary */
  "../src/lazy.tsx",
  { with: { type: "../src/lazy.tsx" } }
)

export const computed = (name) => import("../src/" + name)
export const ordinary = "../src/not-a-module.ts"
export const template = `../src/not-a-template.ts`
export const commented = /* "../src/not-a-comment.ts" */ Badge

# Home

Body.
"#,
    )
    .unwrap();

    let generated =
        generate_fixture(&root, &DocsOptions::default(), BuildMode::Development).unwrap();
    let page = fs::read_to_string(generated.generated_dir.join("pages/index.tsx")).unwrap();

    for rewritten in [
        "@@wake/docs-project/src/badge.tsx",
        "@@wake/docs-project/src/side-effect.css",
        "@@wake/docs-project/src/data.json",
        "@@wake/docs-project/src/button.tsx",
        "@@wake/docs-project/src/lazy.tsx",
    ] {
        assert!(
            page.contains(rewritten),
            "missing rewrite: {rewritten}\n{page}"
        );
    }
    for untouched in [
        "../src/",
        "../src/not-a-module.ts",
        "../src/not-a-template.ts",
        "../src/not-a-comment.ts",
    ] {
        assert!(
            page.contains(untouched),
            "ordinary JavaScript changed: {untouched}\n{page}"
        );
    }
    for bait in [
        r#""../src/badge.tsx" as Badge"#,
        r#"type: "../src/data.json""#,
        r#""../src/button.tsx" as Button"#,
        r#"type: "../src/lazy.tsx""#,
    ] {
        assert!(
            page.contains(bait),
            "same-value bait changed: {bait}\n{page}"
        );
    }
    assert!(
        page.contains("<h1"),
        "Markdown after multiline ESM was lost: {page}"
    );
}

#[test]
fn duplicate_heading_metadata_matches_rendered_ids() {
    let root = fixture();
    fs::write(
        root.join("docs/index.mdx"),
        "# Home\n\n## Repeat\n\nFirst.\n\n## Repeat\n\nSecond.\n",
    )
    .unwrap();

    let generated =
        generate_fixture(&root, &DocsOptions::default(), BuildMode::Development).unwrap();
    let route = &generated.routes[0];
    assert_eq!(
        route
            .headings
            .iter()
            .map(|heading| heading.id.as_str())
            .collect::<Vec<_>>(),
        vec!["home", "repeat", "repeat-1"]
    );
    let page = fs::read_to_string(generated.generated_dir.join("pages/index.tsx")).unwrap();
    for id in ["home", "repeat", "repeat-1"] {
        assert!(
            page.contains(&format!("id={{\"{id}\"}}")),
            "missing DOM id {id}"
        );
    }
}

#[test]
fn unicode_space_hash_and_percent_routes_have_one_canonical_identity() {
    let root = fixture();
    let file_name = "100% # 中文.mdx";
    fs::write(root.join("docs").join(file_name), "# Encoded route\n").unwrap();

    let generated =
        generate_fixture(&root, &DocsOptions::default(), BuildMode::Development).unwrap();
    let route = &generated.routes[0];
    let encoded = "/100%25%20%23%20%E4%B8%AD%E6%96%87";
    assert_eq!(route.slug, encoded);
    let registry = fs::read_to_string(generated.generated_dir.join("registry.ts")).unwrap();
    assert_eq!(registry.matches(encoded).count(), 1);
    assert!(!registry.contains("routePath"));
    let corpus = fs::read_to_string(generated.generated_dir.join("search-corpus.ts")).unwrap();
    assert!(search_data(&corpus).get(encoded).is_some());
    assert!(RUNTIME_APP.contains("routePathFromLocation"));

    let outdir = root.join("dist");
    fs::create_dir_all(&outdir).unwrap();
    write_route_shells(
        &outdir,
        &generated.routes,
        "<!doctype html><html><head><title>Docs</title></head><body></body></html>",
        "Docs",
        "Description",
        "en",
    )
    .unwrap();
    assert!(outdir.join("100% # 中文/index.html").is_file());
    assert!(
        !outdir
            .join("100%25%20%23%20%E4%B8%AD%E6%96%87/index.html")
            .exists()
    );
}

#[test]
fn route_codec_is_segment_safe_uppercase_and_not_double_encoded() {
    let route = RoutePath::from_page_relative(
        Path::new("100% # 中文.mdx"),
        Path::new("docs/100% # 中文.mdx"),
    )
    .unwrap();
    assert_eq!(route.decoded, "/100% # 中文");
    assert_eq!(route.encoded, "/100%25%20%23%20%E4%B8%AD%E6%96%87");
    assert_eq!(
        RoutePath::from_canonical_encoded(&route.encoded).unwrap(),
        route
    );

    let literal_percent =
        RoutePath::from_page_relative(Path::new("100%25.mdx"), Path::new("docs/100%25.mdx"))
            .unwrap();
    assert_eq!(literal_percent.encoded, "/100%2525");
    assert_eq!(
        RoutePath::from_canonical_encoded(&literal_percent.encoded).unwrap(),
        literal_percent
    );

    for invalid in ["/%", "/%2f", "/%2F", "/%5C", "/../x", "/a//b"] {
        assert!(
            RoutePath::from_canonical_encoded(invalid).is_err(),
            "unsafe or non-canonical route was accepted: {invalid}"
        );
    }
}

#[test]
fn backslash_never_becomes_a_lossy_identity_or_unmatchable_route_segment() {
    assert!(
        checked_identity_segment(OsStr::new(r"bad\name"), Path::new("docs/page.mdx")).is_err(),
        "a normal path component containing a backslash must be rejected"
    );

    match RoutePath::from_page_relative(Path::new(r"bad\name.mdx"), Path::new(r"docs/bad\name.mdx"))
    {
        Ok(route) => {
            assert_eq!(route.decoded, "/bad/name");
            assert_eq!(route.encoded, "/bad/name");
        }
        Err(DocsError::InvalidPagePath(_, message)) => {
            assert!(message.contains("separator"));
        }
        Err(error) => panic!("unexpected route error: {error}"),
    }

    match checked_slash_path(Path::new(r"bad\name.mdx"), Path::new(r"docs/bad\name.mdx")) {
        Ok(identity) => assert_eq!(identity, "bad/name.mdx"),
        Err(DocsError::InvalidPagePath(_, message)) => {
            assert!(message.contains("separator"));
        }
        Err(error) => panic!("unexpected identity error: {error}"),
    }
}

#[cfg(windows)]
#[test]
fn non_utf8_page_segments_are_diagnosed_instead_of_lossily_colliding() {
    use std::ffi::OsString;
    use std::os::windows::ffi::OsStringExt;

    let root = PathBuf::from("project");
    let source_dir = root.join("docs");
    let invalid =
        OsString::from_wide(&[0xD800, b'.' as u16, b'm' as u16, b'd' as u16, b'x' as u16]);
    let error = PageIdentity::from_paths(&root, &source_dir, &source_dir.join(invalid))
        .expect_err("non-UTF-8 page path must be rejected");
    assert!(matches!(error, DocsError::InvalidPagePath(_, message) if message.contains("UTF-8")));
}

#[cfg(unix)]
#[test]
fn non_utf8_page_segments_are_diagnosed_instead_of_lossily_colliding() {
    use std::ffi::OsString;
    use std::os::unix::ffi::OsStringExt;

    let root = PathBuf::from("project");
    let source_dir = root.join("docs");
    let invalid = OsString::from_vec(vec![0xff, b'.', b'm', b'd', b'x']);
    let error = PageIdentity::from_paths(&root, &source_dir, &source_dir.join(invalid))
        .expect_err("non-UTF-8 page path must be rejected");
    assert!(matches!(error, DocsError::InvalidPagePath(_, message) if message.contains("UTF-8")));
}

#[test]
fn page_source_maps_are_relative_deterministic_and_honest() {
    let source = "import Badge from \"../src/badge.tsx\"\n\n# Home\n\nBody.\n";
    let build = |root: &Path| {
        fs::write(root.join("docs/index.mdx"), source).unwrap();
        let generated =
            generate_fixture(root, &DocsOptions::default(), BuildMode::Development).unwrap();
        let page = fs::read_to_string(generated.generated_dir.join("pages/index.tsx")).unwrap();
        let map = fs::read_to_string(generated.generated_dir.join("pages/index.tsx.map")).unwrap();
        let registry = fs::read_to_string(generated.generated_dir.join("registry.ts")).unwrap();
        (page, map, registry)
    };
    let first_root = fixture();
    let second_root = fixture();
    let first = build(&first_root);
    let second = build(&second_root);
    assert_eq!(first, second, "generated docs depend on checkout root");

    let map: serde_json::Value = serde_json::from_str(&first.1).unwrap();
    assert_eq!(map["file"], "pages/index.tsx");
    assert_eq!(map["sources"], json!(["docs/index.mdx"]));
    assert!(!first.1.contains(&slash_path(&first_root)));
    assert!(!first.1.contains(&slash_path(&second_root)));

    let lines = first.0.lines().collect::<Vec<_>>();
    let mappings = map["mappings"]
        .as_str()
        .unwrap()
        .split(';')
        .collect::<Vec<_>>();
    let decoded = decode_test_mappings(map["mappings"].as_str().unwrap());
    assert_eq!(mappings.len(), lines.len());
    assert!(
        mappings[0].is_empty(),
        "synthetic runtime import was mapped"
    );
    assert!(
        mappings.last().is_some_and(|mapping| mapping.is_empty()),
        "synthetic sourceMappingURL/trailing newline must stay unmapped"
    );
    let esm_line = lines
        .iter()
        .position(|line| line.contains("src/badge.tsx"))
        .unwrap();
    assert!(
        !mappings[esm_line].is_empty(),
        "copied ESM has no source mapping"
    );
    assert_eq!(
        decoded[esm_line].first().copied(),
        Some(DecodedMapping {
            generated_column: 0,
            original: Some((0, 0)),
        }),
        "ESM must point to its actual MDX token"
    );
    let generated_specifier = lines[esm_line].find('"').unwrap() as i64;
    let original_specifier = source.find('"').unwrap() as i64;
    assert_eq!(
        decoded[esm_line]
            .iter()
            .find(|mapping| mapping.generated_column == generated_specifier)
            .and_then(|mapping| mapping.original),
        Some((0, original_specifier)),
        "rewritten module specifier must map to the original string token"
    );
    let metadata_line = lines
        .iter()
        .position(|line| line.starts_with("export const __wakeMeta"))
        .unwrap();
    assert!(
        mappings[metadata_line].is_empty(),
        "synthetic metadata was mapped"
    );
    let heading_line = lines.iter().position(|line| line.contains("<h1")).unwrap();
    assert!(
        mappings[heading_line].contains(','),
        "derived heading line must terminate with a generated-only segment"
    );
    assert_eq!(decoded[heading_line][0].generated_column, 4);
    assert_eq!(decoded[heading_line][0].original, Some((2, 0)));
    assert_eq!(
        decoded[heading_line].last().unwrap().original,
        None,
        "the synthetic remainder of a rendered node must not inherit its source"
    );
}

#[test]
fn unicode_and_long_final_metadata_keep_source_maps_aligned() {
    let root = fixture();
    let description = "跨语言路线🚀".repeat(2_048);
    let source = format!(
        "+++\ntitle = \"最终页面🧭\"\ndescription = \"{description}\"\n+++\n# 标题🙂\n\n正文。\n"
    );
    fs::write(root.join("docs/index.mdx"), &source).unwrap();

    let generated =
        generate_fixture(&root, &DocsOptions::default(), BuildMode::Development).unwrap();
    let page = fs::read_to_string(generated.generated_dir.join("pages/index.tsx")).unwrap();
    let raw_map = fs::read_to_string(generated.generated_dir.join("pages/index.tsx.map")).unwrap();
    let map: serde_json::Value = serde_json::from_str(&raw_map).unwrap();
    let mappings = map["mappings"]
        .as_str()
        .unwrap()
        .split(';')
        .collect::<Vec<_>>();
    let decoded = decode_test_mappings(map["mappings"].as_str().unwrap());
    let lines = page.lines().collect::<Vec<_>>();
    let metadata_line = lines
        .iter()
        .position(|line| line.starts_with("export const __wakeMeta"))
        .unwrap();
    let heading_line = lines.iter().position(|line| line.contains("<h1")).unwrap();
    let original_heading_line = source.lines().position(|line| line == "# 标题🙂").unwrap() as i64;

    assert_eq!(map["sourcesContent"], json!([source]));
    assert_eq!(mappings.len(), lines.len());
    assert!(mappings[metadata_line].is_empty());
    assert_eq!(
        decoded[heading_line]
            .first()
            .and_then(|mapping| mapping.original),
        Some((original_heading_line, 0))
    );
    assert!(lines[metadata_line].contains(&description));
}

#[test]
fn lazy_search_corpus_comes_from_visible_markdown_ast_nodes() {
    let root = fixture();
    let page_path = root.join("docs/index.mdx");
    fs::write(
        &page_path,
        r#"+++
title = "Search"
description = "frontmatter-only-marker"
+++

import { Button as InvisibleImportMarker } from "../src/button.tsx"

# Search heading

Visible **body copy** with `--minify`.

```bash
wake build --release
```

<span>JSX visible text</span>

{invisibleExpressionMarker}
"#,
    )
    .unwrap();

    let compiled = compile_page(&root, &root.join("docs"), &page_path).unwrap();
    for expected in [
        "Search heading",
        "Visible",
        "body copy",
        "--minify",
        "wake build --release",
        "JSX visible text",
    ] {
        assert!(
            compiled.search_text.contains(expected),
            "missing search text fragment: {expected}"
        );
    }
    for excluded in [
        "frontmatter-only-marker",
        "InvisibleImportMarker",
        "invisibleExpressionMarker",
    ] {
        assert!(
            !compiled.search_text.contains(excluded),
            "non-visible AST content leaked into search text: {excluded}"
        );
    }
    assert!(
        !serde_json::to_string(&compiled.route)
            .unwrap()
            .contains("searchText")
    );

    let generated =
        generate_fixture(&root, &DocsOptions::default(), BuildMode::Development).unwrap();
    let registry = fs::read_to_string(generated.generated_dir.join("registry.ts")).unwrap();
    let corpus = fs::read_to_string(generated.generated_dir.join("search-corpus.ts")).unwrap();
    assert!(!registry.contains("searchText:"));
    assert!(!registry.contains("--minify"));
    assert!(!registry.contains("frontmatter-only-marker"));
    assert!(corpus.contains("frontmatter-only-marker"));
    assert!(corpus.contains("--minify"));
    assert_eq!(
        fs::read_to_string(generated.generated_dir.join("runtime/search.mjs")).unwrap(),
        RUNTIME_SEARCH
    );
}

#[test]
fn aot_dom_is_the_only_docs_renderer() {
    let root = fixture();
    fs::write(
        root.join("package.json"),
        r#"{"dependencies":{"@crab-dev/aot-dom":"workspace:*"}}"#,
    )
    .unwrap();
    fs::write(root.join("docs/index.mdx"), "# Home\n").unwrap();
    let generated =
        generate_fixture(&root, &DocsOptions::default(), BuildMode::Development).unwrap();
    let config = fs::read_to_string(generated.generated_dir.join("config.tsx")).unwrap();
    assert!(config.contains("@crab-dev/aot-dom"));
    for entry in [RUNTIME_SITE_ENTRY, RUNTIME_COMPONENTS_ENTRY] {
        assert!(entry.contains("mount(root,"));
        assert!(entry.contains("@crab-dev/aot-dom"));
    }
    for source in [
        RUNTIME_APP,
        RUNTIME_DEFAULTS,
        RUNTIME_UI,
        RUNTIME_COMPONENTS,
        &config,
    ] {
        assert!(source.contains("@crab-dev/aot-dom"));
    }
    assert_eq!(
        dev::DEV_SHARED_REQUESTS,
        &[
            "@crab-dev/aot-dom",
            "@crab-dev/aot-dom/jsx-runtime",
            "@crab-dev/aot-dom/jsx-dev-runtime",
            "@@wake/docs/runtime/app.tsx",
        ]
    );
}

#[test]
fn only_demo_pages_import_the_card_runtime() {
    let root = fixture();
    for (name, body) in [
        (
            "index",
            "```mdx\n<Demo src=\"./demos/basic.demo.tsx\" />\n```",
        ),
        (
            "single",
            "<div>\n<Demo src=\"./demos/basic.demo.tsx\" />\n</div>",
        ),
        ("multiple", "<Demos glob=\"./demos/*.demo.tsx\" />"),
    ] {
        fs::write(
            root.join(format!("docs/{name}.mdx")),
            format!("# {name}\n\n{body}\n"),
        )
        .unwrap();
    }
    write_fixture_navigation(&root);
    let options = DocsOptions::default();
    for project in [
        render_for_dev_server(&root, &options, None).unwrap(),
        render_with_mode(&root, &options, BuildMode::Production, DocsMode::Site).unwrap(),
    ] {
        let files = rendered_file_snapshot(&project);
        let text = |name: &str| std::str::from_utf8(&files[name]).unwrap();
        for name in ["pages/single.tsx", "pages/multiple.tsx"] {
            assert!(
                text(name).contains("@@wake/docs/runtime/demo.tsx"),
                "{name}"
            );
        }
        for name in [
            "pages/index.tsx",
            "runtime/app.tsx",
            "runtime/site-entry.tsx",
        ] {
            assert!(!text(name).contains("runtime/demo.tsx"), "{name}");
        }
        assert!(text("runtime/demo.tsx").contains("function DemoCard("));
        assert!(!text("runtime/app.tsx").contains("function DemoCard("));
        assert!(!text("pages/index.tsx").contains("runtime/api.tsx"));
    }
}

#[test]
fn site_and_workbench_supply_the_lazy_modules_used_by_the_shared_app() {
    let root = fixture();
    fs::write(root.join("docs/index.mdx"), "# Home\n").unwrap();
    write_fixture_navigation(&root);
    for mode in [DocsMode::Site, DocsMode::Components] {
        let project =
            render_with_mode(&root, &DocsOptions::default(), BuildMode::Production, mode).unwrap();
        let files = rendered_file_snapshot(&project);
        let text = |name: &str| std::str::from_utf8(&files[name]).unwrap();
        for name in ["demo-frame.tsx", "search-dialog.tsx", "search.mjs"] {
            assert!(text("runtime/app.tsx").contains(&format!("import(\"./{name}\")")));
            assert!(!text(&format!("runtime/{name}")).is_empty());
        }
        assert!(text("search-corpus.ts").contains("./api-data.ts"));
        assert!(text("api-data.ts").contains("apiDocs"));
        assert!(!text("runtime/app.tsx").contains("function DemoFrame("));
        assert!(!text("runtime/defaults.tsx").contains("function DefaultApiTable("));
        assert!(!text("runtime/defaults.tsx").contains("wake-search-results"));
    }
}

#[test]
fn compiles_gfm_mdx_esm_macros_and_frontmatter() {
    let root = fixture();
    fs::write(
        root.join("docs/button.mdx"),
        r#"+++
title = "Button"
description = "Actions"
kind = "guide"
status = "stable"
+++

import Badge from "../src/badge.tsx"

# Button

| State | Meaning |
| --- | --- |
| stable | Ready |

<Badge>{1 + 1}</Badge>
<Demo src="./demos/basic.demo.tsx" />
<Demos glob="./demos/*.demo.tsx" columns={2} />
<API source="../src/button.tsx" symbol="ButtonProps" component="Button" />
"#,
    )
    .expect("mdx");
    fs::write(root.join("src/badge.tsx"), "export default () => null").expect("badge");
    let generated =
        generate_fixture(&root, &DocsOptions::default(), BuildMode::Development).unwrap();
    assert_eq!(generated.routes.len(), 1);
    assert_eq!(generated.routes[0].slug, "/button");
    let page = fs::read_to_string(generated.generated_dir.join("pages/button.tsx")).unwrap();
    assert!(page.contains("@@wake/docs-project/src/badge.tsx"));
    assert!(page.contains("<table>"));
    assert!(page.contains("<Badge>{1 + 1}</Badge>"));
    assert!(page.contains("__wakePage"));
    assert!(page.contains("sourceMappingURL=button.tsx.map"));
    let registry = fs::read_to_string(generated.generated_dir.join("registry.ts")).unwrap();
    assert!(registry.contains("basic.demo.tsx"));
    assert!(page.contains("@@wake/docs/runtime/api.tsx"));
    assert!(!registry.contains("ButtonProps"));
    let api = fs::read_to_string(generated.generated_dir.join("api-data.ts")).unwrap();
    assert!(api.contains("ButtonProps"));
    let corpus = fs::read_to_string(generated.generated_dir.join("search-corpus.ts")).unwrap();
    assert_eq!(search_data(&corpus)["/button"]["file"], "docs/button.mdx");
    assert!(!registry.contains(&root.to_string_lossy().to_string()));
}

#[test]
fn lifts_block_jsx_out_of_markdown_paragraphs() {
    let root = fixture();
    fs::write(
        root.join("docs/index.mdx"),
        r#"# Blocks

<div className="cards">
  <div className="card">One</div>
  <div className="card">Two</div>
</div>

<div className="callout"><strong>Title</strong> Content</div>

<section>
Text <em>inline</em>

<div className="mixed-block">Block</div>

Tail
</section>
"#,
    )
    .unwrap();
    let generated =
        generate_fixture(&root, &DocsOptions::default(), BuildMode::Development).unwrap();
    let page = fs::read_to_string(generated.generated_dir.join("pages/index.tsx")).unwrap();

    assert!(page.contains(r#"<div className={"cards"}><div className={"card"}>"#));
    assert!(page.contains(r#"<div className={"callout"}><strong>"#));
    assert!(page.contains(r#"<section><p>"#));
    assert!(page.contains(r#"</p><div className={"mixed-block"}>"#));
    for invalid in ["<p><div", "<p><section", "<p><article"] {
        assert!(
            !page.contains(invalid),
            "generated invalid JSX: {invalid}\n{page}"
        );
    }
}

#[test]
fn keeps_markdown_children_but_lifts_standalone_components_and_fragments() {
    let root = fixture();
    fs::write(
        root.join("docs/index.mdx"),
        r#"# Components

<Panel>

Markdown **strong**.

</Panel>

<Card />

<>
  <div>One</div>
  <article>Two</article>
</>

Inline <Badge>status</Badge> text.
"#,
    )
    .unwrap();
    let generated =
        generate_fixture(&root, &DocsOptions::default(), BuildMode::Development).unwrap();
    let page = fs::read_to_string(generated.generated_dir.join("pages/index.tsx")).unwrap();

    assert!(page.contains("<Panel><p>"), "{page}");
    assert!(page.contains("<Card />"), "{page}");
    assert!(!page.contains("<p><Card />"), "{page}");
    assert!(page.contains("<><div>"), "{page}");
    assert!(!page.contains("<p><div"), "{page}");
    assert!(page.contains("<p>{\"Inline \"}<Badge>"), "{page}");
}

#[test]
fn keeps_jsx_blocks_valid_next_to_markdown_flow_nodes() {
    let root = fixture();
    fs::write(
        root.join("docs/index.mdx"),
        r#"# Adjacent

> Quote

<div>After quote</div>

- Item

<section>After list</section>

| A | B |
| --- | --- |
| 1 | 2 |

<article>After table</article>
"#,
    )
    .unwrap();
    let generated =
        generate_fixture(&root, &DocsOptions::default(), BuildMode::Development).unwrap();
    let page = fs::read_to_string(generated.generated_dir.join("pages/index.tsx")).unwrap();

    assert!(page.contains("</blockquote>\n    <div>"), "{page}");
    assert!(page.contains("</ul>\n    <section>"), "{page}");
    assert!(page.contains("</div>\n    <article>"), "{page}");
    assert!(!page.contains("<p><div"), "{page}");
    assert!(!page.contains("<p><section"), "{page}");
    assert!(!page.contains("<p><article"), "{page}");
}

#[test]
fn highlights_fenced_code_and_renders_semantic_tables() {
    let root = fixture();
    fs::write(
        root.join("docs/index.mdx"),
        r####"# Code

## Example

```tsx title="button.tsx" {2}
import { useState } from "@crab-dev/aot-dom"
const count: number = 2
// Comment
```

| Name | Type |
| --- | --- |
| count | number |
"####,
    )
    .unwrap();
    let generated =
        generate_fixture(&root, &DocsOptions::default(), BuildMode::Development).unwrap();
    let page = fs::read_to_string(generated.generated_dir.join("pages/index.tsx")).unwrap();
    assert!(page.contains("<CodeBlock"));
    assert!(page.contains("syntax-keyword"));
    assert!(page.contains("syntax-number"));
    assert!(page.contains("syntax-comment"));
    assert!(page.contains("code-line is-highlighted"));
    assert!(page.contains("button.tsx"));
    assert!(page.contains("heading-anchor"));
    assert!(page.contains("aria-label={\"Example\"}"));
    assert!(page.contains("<thead><tr><th>"));

    let windows_lines = highlight_code("const first = 1;\r\nconst second = 2;", "tsx");
    assert!(windows_lines.iter().all(|line| !line.contains('\r')));
    assert!(highlight_code("Get-ChildItem # Files", "powershell")[0].contains("syntax-comment"));
    assert!(highlight_code("SELECT * FROM docs -- Pages", "sql")[0].contains("syntax-keyword"));
    assert_eq!(
        code_highlighted_lines(Some("{1-999999}"), 2),
        BTreeSet::from([1, 2])
    );
}

#[test]
fn renders_task_lists_with_stable_runtime_hooks() {
    let root = fixture();
    fs::write(
        root.join("docs/index.mdx"),
        "# Checklist\n\n- [ ] Pending\n- [x] Complete\n",
    )
    .unwrap();
    let generated =
        generate_fixture(&root, &DocsOptions::default(), BuildMode::Development).unwrap();
    let page = fs::read_to_string(generated.generated_dir.join("pages/index.tsx")).unwrap();
    assert!(page.contains("<ul className=\"task-list\">"));
    assert!(page.contains("<li className=\"task-list-item\">"));
    assert!(page.contains("checked={false} disabled"));
    assert!(page.contains("checked={true} disabled"));
}

#[test]
fn rejects_dynamic_compile_time_attributes_with_location() {
    let root = fixture();
    fs::write(
        root.join("docs/index.mdx"),
        "# Home\n\n<Demo src={chooseDemo()} />\n",
    )
    .expect("mdx");
    let error =
        generate_fixture(&root, &DocsOptions::default(), BuildMode::Development).unwrap_err();
    assert!(matches!(error, DocsError::InvalidMacro { line: 3, .. }));
}

#[test]
fn derives_routes_from_paths_and_excludes_production_drafts() {
    let root = fixture();
    fs::write(root.join("docs/a.mdx"), "# A").unwrap();
    fs::write(root.join("docs/b.mdx"), "+++\ndraft = true\n+++\n# B").unwrap();
    let development =
        generate_fixture(&root, &DocsOptions::default(), BuildMode::Development).unwrap();
    let registry = fs::read_to_string(development.generated_dir.join("registry.ts")).unwrap();
    assert_eq!(registry.matches("draft: true").count(), 1);
    assert_eq!(
        development
            .routes
            .iter()
            .map(|route| route.slug.as_str())
            .collect::<Vec<_>>(),
        vec!["/a", "/b"]
    );
    let generated =
        generate_fixture(&root, &DocsOptions::default(), BuildMode::Production).unwrap();
    assert_eq!(generated.routes.len(), 1);
    assert_eq!(generated.routes[0].slug, "/a");
}

#[test]
fn navigation_manifest_controls_group_section_and_page_order() {
    let root = fixture();
    fs::write(
        root.join("docs/install.mdx"),
        "+++\ntitle = \"安装\"\n+++\n# Install\n",
    )
    .expect("install");
    fs::write(
        root.join("docs/build.mdx"),
        "+++\ntitle = \"构建\"\n+++\n# Build\n",
    )
    .expect("build");
    fs::write(
        root.join("docs/navigation.toml"),
        r#"[[group]]
id = "app"
title = "应用开发"
pages = ["install"]

[[group.section]]
id = "release"
title = "构建与发布"
pages = ["build"]
"#,
    )
    .expect("navigation");
    let generated = generate(&root, &DocsOptions::default(), BuildMode::Development).unwrap();
    assert_eq!(
        generated
            .routes
            .iter()
            .map(|route| (
                route.title.as_str(),
                route.group.as_str(),
                route.section.as_str()
            ))
            .collect::<Vec<_>>(),
        vec![("安装", "应用开发", ""), ("构建", "应用开发", "构建与发布")]
    );
    let build_page = fs::read_to_string(generated.generated_dir.join("pages/build.tsx")).unwrap();
    assert!(build_page.contains(r#""group":"应用开发""#));
    assert!(build_page.contains(r#""section":"构建与发布""#));
}

#[test]
fn compiled_page_defers_module_render_until_navigation_is_final() {
    let root = fixture();
    let page_path = root.join("docs/index.mdx");
    let source = "+++\ntitle = \"首页\"\n+++\n# Home\n";
    fs::write(&page_path, source).unwrap();
    fs::write(
        root.join("docs/navigation.toml"),
        "[[group]]\nid = \"guide\"\ntitle = \"最终导航\"\npages = [\"index\"]\n",
    )
    .unwrap();

    let page = compile_page(&root, &root.join("docs"), &page_path).unwrap();
    assert_eq!(page.route.group, "");
    assert_eq!(page.module_plan.source, source);
    let pre_navigation_metadata = serde_json::to_string(&page.route).unwrap();
    let mut pages = vec![(page_path, page)];

    apply_navigation(&root.join("docs"), &mut pages).unwrap();
    let final_route = pages[0].1.route.clone();
    let rendered = pages[0].1.render_module();
    let registry = render_registry(&pages, &[], DocsMode::Site, None);
    let routes = pages
        .iter()
        .map(|(_, page)| page.route.clone())
        .collect::<Vec<_>>();
    let metadata = serde_json::to_string(&final_route).unwrap();

    assert_eq!(routes, vec![final_route]);
    assert!(
        rendered
            .code
            .contains(&format!("export const __wakeMeta = {metadata};"))
    );
    assert!(!rendered.code.contains(&format!(
        "export const __wakeMeta = {pre_navigation_metadata};"
    )));
    assert!(registry.contains("最终导航"));
    assert!(registry.contains("首页"));
    assert!(!registry.contains("docs/index.mdx"));
    assert!(metadata.contains(r#""group":"最终导航""#));
}

#[test]
fn registry_shares_navigation_and_keeps_only_non_default_flags() {
    let root = fixture();
    for name in ["a", "b", "c", "d"] {
        fs::write(root.join(format!("docs/{name}.mdx")), format!("# {name}\n")).unwrap();
    }
    fs::write(
        root.join("docs/b.mdx"),
        "+++\nstatus = 'experimental'\nkind = 'tutorial'\n+++\n# b\n",
    )
    .unwrap();
    fs::write(
        root.join("docs/navigation.toml"),
        r#"
[[group]]
id = "one"
title = "First group"
pages = ["a"]
[[group.section]]
id = "same"
title = "Shared section"
pages = ["b", "c"]
[[group]]
id = "two"
title = "Second group"
[[group.section]]
id = "same"
title = "Other section"
pages = ["d"]
"#,
    )
    .unwrap();
    let generated = generate(&root, &DocsOptions::default(), BuildMode::Production).unwrap();
    let registry = fs::read_to_string(generated.generated_dir.join("registry.ts")).unwrap();
    let (header, items) = registry.split_once("export const pages = [").unwrap();
    let entries = items.split_once("] as const;").unwrap().0;
    for label in [
        "First group",
        "Shared section",
        "Second group",
        "Other section",
    ] {
        assert_eq!(header.matches(label).count(), 1);
        assert!(!entries.contains(label));
    }
    assert_eq!(header.matches("function page(").count(), 1);
    assert_eq!(entries.matches("page(").count(), 4);
    assert!(entries.contains(r#"page("/a", "a", g0, () => import("@@wake/docs/pages/a.tsx"))"#));
    assert!(entries.contains(
        r#"page("/b", "b", s0, () => import("@@wake/docs/pages/b.tsx"), "experimental")"#
    ));
    assert!(entries.contains(r#"page("/c", "c", s0,"#));
    assert!(entries.contains(r#"page("/d", "d", s1,"#));
    for marker in [
        "nav:",
        "status:",
        "stable",
        "draft",
        "hidden",
        "tutorial",
        "kind",
        "section_id",
        "description",
        "routePath",
        "docs/a.mdx",
        "id:",
        "\"id\"",
    ] {
        assert!(
            !entries.contains(marker),
            "unexpected {marker} in {entries}"
        );
    }
    assert_eq!(generated.routes[1].kind, "tutorial");
    assert_eq!(generated.routes[3].group_id, "two");
}

#[test]
fn user_esm_that_contains_the_metadata_prefix_is_never_rewritten() {
    let root = fixture();
    let marker = "export const __wakeMeta = {\"owner\":\"user\"};\n";
    fs::write(
        root.join("docs/index.mdx"),
        format!("export const userTemplate = `{marker}`;\n\n# Home\n"),
    )
    .unwrap();

    let generated =
        generate_fixture(&root, &DocsOptions::default(), BuildMode::Development).unwrap();
    let page = fs::read_to_string(generated.generated_dir.join("pages/index.tsx")).unwrap();
    let route_metadata = serde_json::to_string(&generated.routes[0]).unwrap();

    assert!(page.contains(&format!("export const userTemplate = `{marker}`;")));
    assert!(page.contains(&format!("export const __wakeMeta = {route_metadata};")));
    assert_eq!(page.matches("export const __wakeMeta = ").count(), 2);
}

#[test]
fn rejects_retired_frontmatter_fields() {
    let root = fixture();
    fs::write(
        root.join("docs/index.mdx"),
        "+++\ntitle = \"Home\"\nslug = \"/legacy\"\n+++\n# Home\n",
    )
    .unwrap();
    let error =
        generate_fixture(&root, &DocsOptions::default(), BuildMode::Development).unwrap_err();
    assert!(
        matches!(error, DocsError::Frontmatter(_, message) if message.contains("unknown field `slug`"))
    );
}

#[test]
fn navigation_rejects_missing_duplicate_and_unlisted_pages() {
    let root = fixture();
    fs::write(root.join("docs/a.mdx"), "# A").unwrap();
    fs::write(root.join("docs/b.mdx"), "# B").unwrap();
    fs::write(
        root.join("docs/navigation.toml"),
        "[[group]]\nid = \"test\"\ntitle = \"Test\"\npages = [\"a\", \"a\", \"missing\"]\n",
    )
    .unwrap();
    let error = generate(&root, &DocsOptions::default(), BuildMode::Development).unwrap_err();
    assert!(
        matches!(error, DocsError::Navigation(_, message) if message.contains("appears more than once"))
    );

    fs::write(
        root.join("docs/navigation.toml"),
        "[[group]]\nid = \"test\"\ntitle = \"Test\"\npages = [\"a\", \"missing\"]\n",
    )
    .unwrap();
    let error = generate(&root, &DocsOptions::default(), BuildMode::Development).unwrap_err();
    assert!(
        matches!(error, DocsError::Navigation(_, message) if message.contains("missing page `missing`"))
    );

    fs::write(
        root.join("docs/navigation.toml"),
        "[[group]]\nid = \"test\"\ntitle = \"Test\"\npages = [\"a\"]\n",
    )
    .unwrap();
    let error = generate(&root, &DocsOptions::default(), BuildMode::Development).unwrap_err();
    assert!(
        matches!(error, DocsError::Navigation(_, message) if message.contains("page `b` is not listed"))
    );
}

#[test]
fn hidden_pages_do_not_need_navigation_entries() {
    let root = fixture();
    fs::write(root.join("docs/a.mdx"), "# A").unwrap();
    fs::write(
        root.join("docs/hidden.mdx"),
        "+++\nhidden = true\n+++\n# Hidden\n\n## Private section\n",
    )
    .unwrap();
    fs::write(
        root.join("docs/navigation.toml"),
        "[[group]]\nid = \"test\"\ntitle = \"Test\"\npages = [\"a\"]\n",
    )
    .unwrap();
    let generated = generate(&root, &DocsOptions::default(), BuildMode::Development).unwrap();
    assert_eq!(generated.routes.len(), 2);
    assert!(generated.routes.iter().any(|route| route.hidden));
    let registry = fs::read_to_string(generated.generated_dir.join("registry.ts")).unwrap();
    assert_eq!(registry.matches("hidden: true").count(), 1);
    let corpus = fs::read_to_string(generated.generated_dir.join("search-corpus.ts")).unwrap();
    assert!(!corpus.contains("Hidden"));
    assert!(!corpus.contains("Private section"));
}

#[test]
fn sidebar_keeps_status_in_the_page_header_instead_of_navigation_items() {
    let runtime = RUNTIME_DEFAULTS;
    let sidebar = include_str!("../runtime/navigation.tsx");

    assert!(!sidebar.contains("StatusBadge"));
    assert!(sidebar.contains("aria-current={page.slug === current ? 'page' : undefined}"));
    assert!(runtime.contains("className=\"breadcrumbs\""));
    assert!(runtime.contains("<StatusBadge status={meta.status} />"));
    assert!(RUNTIME_APP.contains("sessionStorage"));
    assert!(RUNTIME_APP.contains("wake-docs-user-expanded-sections"));
    assert!(!runtime.contains("wake-docs-expanded-sections"));
    assert!(!runtime.contains("setExpanded((current) => current.has(activeKey)"));
}

#[test]
fn page_edit_rewrites_the_page_source_map_and_lazy_search_corpus() {
    check_page_edit(
        "# Home\n\nFirst paragraph.\n",
        "# Home\n\nSecond paragraph.\n",
    );
}

#[test]
fn section_edit_does_not_rewrite_the_registry() {
    check_page_edit("# Home\n\n## First section\n", "# Home\n\n## New section\n");
}

#[test]
fn description_edit_does_not_rewrite_the_registry() {
    check_page_edit(
        "+++\ndescription = 'First'\n+++\n# Home\n",
        "+++\ndescription = 'Other'\n+++\n# Home\n",
    );
}

fn check_page_edit(before: &str, after: &str) {
    let root = fixture();
    let page = root.join("docs/index.mdx");
    fs::write(&page, before).unwrap();
    let first = generate_fixture(&root, &DocsOptions::default(), BuildMode::Development).unwrap();
    let unchanged =
        generate_fixture(&root, &DocsOptions::default(), BuildMode::Development).unwrap();
    assert!(unchanged.changed_files.is_empty());

    fs::write(&page, after).unwrap();
    let changed = generate_fixture(&root, &DocsOptions::default(), BuildMode::Development).unwrap();
    let relative: BTreeSet<_> = changed
        .changed_files
        .iter()
        .filter_map(|path| path.strip_prefix(&first.generated_dir).ok())
        .map(slash_path)
        .collect();
    assert_eq!(
        relative,
        BTreeSet::from([
            "pages/index.tsx".to_string(),
            "pages/index.tsx.map".to_string(),
            "search-corpus.ts".to_string(),
        ])
    );
}

#[test]
fn demo_edit_only_rewrites_its_lazy_source_module() {
    let root = fixture();
    fs::write(root.join("docs/index.mdx"), "# Home\n").unwrap();
    let first = generate_fixture(&root, &DocsOptions::default(), BuildMode::Development).unwrap();
    fs::write(
        root.join("docs/demos/basic.demo.tsx"),
        "export default function Demo() { return <button>Changed</button>; }",
    )
    .unwrap();
    let changed = generate_fixture(&root, &DocsOptions::default(), BuildMode::Development).unwrap();
    let relative: BTreeSet<_> = changed
        .changed_files
        .iter()
        .filter_map(|path| path.strip_prefix(&first.generated_dir).ok())
        .map(slash_path)
        .collect();
    assert_eq!(
        relative,
        BTreeSet::from(["demo-source/docs/demos/basic.demo.source.tsx".to_string()])
    );
    let source_module = fs::read_to_string(
        first
            .generated_dir
            .join("demo-source/docs/demos/basic.demo.source.tsx"),
    )
    .unwrap();
    assert!(source_module.contains("export const language = \"tsx\""));
    assert!(source_module.contains("export const highlighted = <>"));
    assert!(source_module.contains("syntax-keyword"));
    let registry = fs::read_to_string(first.generated_dir.join("registry.ts")).unwrap();
    assert!(registry.contains("loadSource"));
    assert!(!registry.contains("Changed</button>"));
}

#[test]
fn static_route_shells_include_page_metadata_and_locale() {
    let root = fixture();
    let outdir = root.join("dist");
    let shell = "<!doctype html><html lang=\"en-US\"><head><title>wake app</title></head><body></body></html>";
    let route = |title: &str, description: &str, slug: &str| RouteInfo {
        id: slug.to_string(),
        file: format!("docs/{}.mdx", slug.trim_matches('/')),
        title: title.to_string(),
        description: description.to_string(),
        kind: "guide".to_string(),
        group: "指南".to_string(),
        group_id: "guide".to_string(),
        section: String::new(),
        section_id: String::new(),
        slug: slug.to_string(),
        status: "stable".to_string(),
        draft: false,
        hidden: false,
        headings: Vec::new(),
    };
    let routes = vec![
        route("Wake & Docs", "中文 <首页>", "/"),
        route(
            "创建 AOT DOM 应用",
            "使用 \"Wake\" 构建",
            "/start/create-aot-app",
        ),
    ];

    write_route_shells(&outdir, &routes, shell, "Wake & Docs", "默认描述", "zh-CN").unwrap();

    let root_html = fs::read_to_string(outdir.join("index.html")).unwrap();
    assert!(root_html.contains("<html lang=\"zh-CN\">"));
    assert!(root_html.contains("<title>Wake &amp; Docs</title>"));
    assert!(root_html.contains("content=\"中文 &lt;首页&gt;\""));
    let guide_html = fs::read_to_string(outdir.join("start/create-aot-app/index.html")).unwrap();
    assert!(guide_html.contains("<title>创建 AOT DOM 应用 · Wake &amp; Docs</title>"));
    assert!(guide_html.contains("content=\"使用 &quot;Wake&quot; 构建\""));
    let not_found_html = fs::read_to_string(outdir.join("404.html")).unwrap();
    assert!(not_found_html.contains("<title>404 · Wake &amp; Docs</title>"));
    assert!(not_found_html.contains("找不到请求的文档页面。"));
}

#[test]
fn public_logo_follows_the_configured_base_path() {
    let root = fixture();
    fs::write(root.join("docs/index.mdx"), "# Home\n").unwrap();
    let options = DocsOptions {
        base_path: "/crab/".to_string(),
        logo: Some("/logo.svg".to_string()),
        ..DocsOptions::default()
    };
    let generated = generate_fixture(&root, &options, BuildMode::Production).unwrap();
    let config = fs::read_to_string(generated.generated_dir.join("config.tsx")).unwrap();
    assert!(config.contains(r#""basePath":"/crab/""#));
    assert!(config.contains(r#""logo":"/crab/logo.svg""#));
    assert!(config.contains(r#""locale":"zh-CN""#));
    assert_eq!(
        public_asset_url("/crab/", "https://cdn.example/logo.svg"),
        "https://cdn.example/logo.svg"
    );
}

#[test]
fn docs_options_default_to_chinese_and_allow_explicit_english() {
    assert_eq!(DocsOptions::default().locale, "zh-CN");
    assert_eq!(
        DocsOptions::default().presentation,
        DocsPresentation::Standalone
    );

    let options = DocsOptions {
        locale: "en-US".to_string(),
        ..DocsOptions::default()
    };
    let config = render_config(Path::new("."), &options, DocsMode::Site).unwrap();
    assert!(config.contains(r#""locale":"en-US""#));
    assert!(config.contains(r#""presentation":"standalone""#));

    let embedded = render_config(
        Path::new("."),
        &DocsOptions {
            presentation: DocsPresentation::Embedded,
            ..DocsOptions::default()
        },
        DocsMode::Components,
    )
    .unwrap();
    assert!(embedded.contains(r#""presentation":"embedded""#));
}

#[test]
fn default_preview_centers_demos_while_explicit_preview_owns_layout() {
    for docs_mode in [DocsMode::Site, DocsMode::Components] {
        let config =
            render_config(Path::new("project"), &DocsOptions::default(), docs_mode).unwrap();
        assert!(config.contains("function Preview({ children }"));
        assert!(config.contains("demo-default-preview"));
        assert!(config.contains("@crab-dev/aot-dom"));
    }

    let explicit = render_config(
        Path::new("project"),
        &DocsOptions {
            preview: Some(PathBuf::from("docs/preview.tsx")),
            ..DocsOptions::default()
        },
        DocsMode::Components,
    )
    .unwrap();
    assert!(
        explicit.contains(
            r#"export { default as Preview } from "@@wake/docs-project/docs/preview.tsx";"#
        )
    );
    assert!(!explicit.contains("demo-default-preview"));
}

#[test]
fn default_preview_safely_centers_runtime_content() {
    let default_preview = RUNTIME_STYLE
        .split_once(".demo-default-preview {")
        .expect("default Preview style")
        .1
        .split_once('}')
        .expect("default Preview style end")
        .0;
    assert!(default_preview.contains("display: grid;"));
    assert!(default_preview.contains("place-content: safe center;"));
    assert!(default_preview.contains("place-items: safe center;"));
}

#[test]
fn accent_color_is_optional_and_serializes_explicit_overrides() {
    let default_config =
        render_config(Path::new("."), &DocsOptions::default(), DocsMode::Site).unwrap();
    assert!(default_config.contains(r#""accentColor":null"#));

    let options = DocsOptions {
        accent_color: Some("#7c3aed".to_string()),
        ..DocsOptions::default()
    };
    let explicit_config = render_config(Path::new("."), &options, DocsMode::Site).unwrap();
    assert!(explicit_config.contains(r##""accentColor":"#7c3aed""##));

    let invalid = DocsOptions {
        accent_color: Some("purple".to_string()),
        ..DocsOptions::default()
    };
    assert!(matches!(
        validate_options(&invalid),
        Err(DocsError::InvalidConfig(message))
            if message == "accent_color must be a six-digit hex color"
    ));
}

#[test]
fn component_mode_builds_a_typed_demo_catalog_without_mdx() {
    let root = fixture();
    fs::write(
        root.join("docs/demos/basic.demo.tsx"),
        r#"
                import type { ButtonProps } from "../../src/button";
                export const meta = {
                    title: "Editable",
                    group: "Actions",
                    component: "Button",
                    order: 7,
                    args: { label: "Create" },
                };
                export default function Demo(props: ButtonProps) {
                    return <button>{props.label}</button>;
                }
            "#,
    )
    .unwrap();

    let generated = generate_with_mode(
        &root,
        &DocsOptions::default(),
        BuildMode::Development,
        DocsMode::Components,
    )
    .unwrap();

    assert_eq!(generated.mode, DocsMode::Components);
    assert!(generated.routes.is_empty());
    assert!(generated.warnings.is_empty());
    assert_eq!(generated.demos.len(), 1);
    let demo = &generated.demos[0];
    assert_eq!(demo.title, "Editable");
    assert_eq!(demo.group, "Actions");
    assert_eq!(demo.component, "Button");
    assert_eq!(demo.order, 7);
    assert_eq!(demo.control_count, 1);

    let registry = fs::read_to_string(generated.generated_dir.join("registry.ts")).unwrap();
    assert!(registry.contains(r#""kind":"string""#));
    assert!(registry.contains(r#""name":"label""#));
    let config = fs::read_to_string(generated.generated_dir.join("config.tsx")).unwrap();
    assert!(config.contains(r#""mode":"components""#));
    assert!(
        generated
            .generated_dir
            .join("runtime/components.tsx")
            .is_file()
    );
    let components_runtime =
        fs::read_to_string(generated.generated_dir.join("runtime/components.tsx")).unwrap();
    assert!(components_runtime.contains("@crab-dev/wake/internal/components-runtime"));
    assert!(!components_runtime.contains("from \"@crab-dev/rc-"));
    assert!(
        generated
            .generated_dir
            .join("runtime/components-state.mjs")
            .is_file()
    );
    assert_eq!(
        fs::read_to_string(generated.generated_dir.join("runtime/search.mjs")).unwrap(),
        RUNTIME_SEARCH
    );
    assert!(generated.entry.ends_with("runtime/components-entry.tsx"));
    assert!(
        !generated
            .generated_dir
            .join("runtime/site-entry.tsx")
            .exists()
    );
}

#[test]
fn site_mode_emits_only_the_site_runtime_surface() {
    let root = fixture();
    fs::write(root.join("docs/index.mdx"), "# Home\n").unwrap();

    let generated =
        generate_fixture(&root, &DocsOptions::default(), BuildMode::Production).unwrap();

    assert!(generated.entry.ends_with("runtime/site-entry.tsx"));
    let entry = fs::read_to_string(&generated.entry).unwrap();
    assert!(entry.contains("runtime/app.tsx"));
    assert!(!entry.contains("ComponentsApp"));
    assert!(!entry.contains("components.css"));
    assert_eq!(
        fs::read_to_string(generated.generated_dir.join("runtime/search.mjs")).unwrap(),
        RUNTIME_SEARCH
    );
    assert!(
        !generated
            .generated_dir
            .join("runtime/components.tsx")
            .exists()
    );
    assert!(
        !generated
            .generated_dir
            .join("runtime/components.css")
            .exists()
    );
    assert!(
        !generated
            .generated_dir
            .join("runtime/components-state.mjs")
            .exists()
    );
}

#[test]
fn component_mode_warns_and_ignores_dynamic_meta_args() {
    let root = fixture();
    fs::write(
        root.join("docs/demos/basic.demo.tsx"),
        r#"
                import type { ButtonProps } from "../../src/button";
                const dynamicLabel = () => "Create";
                export const meta = { args: { label: dynamicLabel() } };
                export default function Demo(props: ButtonProps) {
                    return <button>{props.label}</button>;
                }
            "#,
    )
    .unwrap();

    let generated = generate_with_mode(
        &root,
        &DocsOptions::default(),
        BuildMode::Production,
        DocsMode::Components,
    )
    .unwrap();
    assert_eq!(generated.demos.len(), 1);
    assert!(
        generated
            .warnings
            .iter()
            .any(|warning| warning.contains("meta.args"))
    );
    assert_eq!(generated.demos[0].warnings, generated.warnings);
}

#[test]
fn required_ui_slots_only_omit_explicit_fallbacks() {
    let root = fixture();
    fs::write(root.join("docs/index.mdx"), "# Home\n").unwrap();
    fs::write(
        root.join("ui.tsx"),
        "export default { Header: () => null };",
    )
    .unwrap();
    let mut options = DocsOptions {
        required_ui_slots: vec!["Header".into()],
        ..DocsOptions::default()
    };
    assert!(render_config(&root, &options, DocsMode::Site).is_err());
    options.ui = Some("ui.tsx".into());
    let generated = generate_fixture(&root, &options, BuildMode::Development).unwrap();
    let read = |name: &str| fs::read_to_string(generated.generated_dir.join(name)).unwrap();
    assert!(!read("runtime/header.tsx").contains("ThemeButton"));
    assert!(read("runtime/navigation.tsx").contains("nav-section-toggle"));
    assert!(read("config.tsx").contains("Missing required Docs UI slot"));
    options.required_ui_slots = vec!["Typo".into()];
    assert!(render_config(&root, &options, DocsMode::Site).is_err());
}
