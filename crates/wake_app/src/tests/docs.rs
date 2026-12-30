use super::*;

#[test]
fn docs_production_chunks_own_their_extracted_styles() {
    let fs = wake_common::MemoryFileSystem::from_files([
        (
            "src/index.js",
            "export const lazy = () => import('./route.js');",
        ),
        (
            "src/route.js",
            "import './route.css'; export const page = 'route';",
        ),
        ("src/route.css", ".route { color: red; }"),
    ]);
    let mut session = BuildSession::new(
        Arc::new(fs),
        BundlerBuildOptions {
            extract_css: true,
            code_splitting: true,
            ..BundlerBuildOptions::default()
        },
    );
    let output = session.build(BuildRequest::new("src/index.js"));
    assert!(!output.has_errors(), "{:?}", output.diagnostics);
    assert!(
        output.chunks.len() > 1,
        "Docs production must retain route splitting"
    );
    assert!(output.entry().styles.is_empty());
    let route = output
        .chunks
        .iter()
        .find(|chunk| !chunk.is_entry && chunk.name == "route")
        .expect("route chunk");
    assert_eq!(route.styles.len(), 1);
    assert!(route.styles[0].ends_with(".css"));
    assert!(output.bundle.contains("__wake__.s"));
}

#[test]
fn docs_shared_aot_dom_preserves_default_imports_in_dynamic_chunks() {
    let fixture = Fixture::new("docs-shared-aot-interop");
    fixture.write(
        "package.json",
        r#"{"dependencies":{"@crab-dev/aot-dom":"0.1.58"}}"#,
    );
    fixture.write(
        "docs/navigation.toml",
        "[[group]]\nid = 'start'\ntitle = 'Start'\npages = ['index']\n",
    );
    fixture.write("docs/index.mdx", "# Home\n");
    let rendered =
        wake_docs::render_for_dev_server(&fixture.0, &wake_docs::DocsOptions::default(), None)
            .unwrap();
    let mut files = rendered
        .files
        .iter()
        .map(|(path, bytes)| {
            (
                format!(
                    "generated/{}",
                    path.as_path().to_string_lossy().replace('\\', "/")
                ),
                bytes.to_vec(),
            )
        })
        .collect::<Vec<_>>();
    files.push((
        "entry.js".into(),
        br#"
import Dom, { mount } from './generated/dev/shared/0.js';
import * as namespace from './generated/dev/shared/0.js';
const required = require('./generated/dev/shared/0.js');
export const identities = [Dom, namespace.default, required, mount];
export const load = () => import('./highlighter.js');
"#
        .to_vec(),
    ));
    files.push((
        "highlighter.js".into(),
        br#"
import Dom from './generated/dev/shared/0.js';
export const Highlighter = Dom.mount;
export const shared = Dom;
"#
        .to_vec(),
    ));
    for minify in [false, true] {
        for tree_shaking in [false, true] {
            let mut session = BuildSession::new(
                Arc::new(wake_common::MemoryFileSystem::from_files(files.clone())),
                BundlerBuildOptions {
                    resolve: ResolveOptions {
                        alias: vec![("@@wake/docs".into(), PathBuf::from("generated"))],
                        ..ResolveOptions::default()
                    },
                    platform: BuildPlatform::Node,
                    module_format: ModuleFormat::CommonJs,
                    code_splitting: true,
                    minify,
                    tree_shaking,
                    ..BundlerBuildOptions::default()
                },
            );
            let output = session.build(BuildRequest::new("entry.js"));
            assert!(!output.has_errors(), "{:?}", output.diagnostics);
            assert!(
                output.chunks.len() > 1,
                "the lazy consumer must remain split"
            );
            let outdir = format!("out-{minify}-{tree_shaking}");
            for chunk in &output.chunks {
                fixture.write(&format!("{outdir}/{}", chunk.file_name), &chunk.code);
            }
            let result = Command::new("node")
                .arg("-e")
                .arg(
                    r#"
const assert = require('node:assert/strict');
const Dom = { mount: () => {} };
globalThis[Symbol.for('wake.docs.development.v1')] = new Map([
  ['/', { shared: new Map([['@crab-dev/aot-dom', Dom]]) }],
]);
const entry = require(process.argv[1]);
entry.load().then(highlighter => {
  assert.equal(highlighter.Highlighter, Dom.mount);
  assert.equal(highlighter.shared, Dom);
  assert.deepEqual(entry.identities, [Dom, Dom, Dom, Dom.mount]);
}).catch(error => { console.error(error); process.exitCode = 1; });
"#,
                )
                .arg(fixture.0.join(&outdir).join(&output.entry().file_name))
                .output()
                .expect("Node must execute the generated Docs shared adapter");
            assert!(
                result.status.success(),
                "minify={minify} tree_shaking={tree_shaking}: {}",
                String::from_utf8_lossy(&result.stderr)
            );
        }
    }
}

fn install_docs_dom(fixture: &Fixture) {
    let source = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../npm/aot-dom");
    fixture.write(
        "node_modules/@crab-dev/aot-dom/package.json",
        std::fs::read_to_string(source.join("package.json")).unwrap(),
    );
    for item in std::fs::read_dir(source.join("dist")).unwrap() {
        let path = item.unwrap().path();
        if path.extension().is_some_and(|ext| ext == "mjs") {
            fixture.write(
                &format!(
                    "node_modules/@crab-dev/aot-dom/dist/{}",
                    path.file_name().unwrap().to_string_lossy()
                ),
                std::fs::read_to_string(&path).unwrap(),
            );
        }
    }
}

#[test]
fn docs_routes_preload_only_their_static_assets_under_the_site_base() {
    let fixture = Fixture::new("docs-home-preloads");
    fixture.write(
        "package.json",
        r#"{"dependencies":{"@crab-dev/aot-dom":"0.1.58"}}"#,
    );
    install_docs_dom(&fixture);
    fixture.write(
        "docs/navigation.toml",
        "[[group]]\nid='start'\ntitle='Start'\npages=['index','other']\n",
    );
    for page in ["index", "other"] {
        fixture.write(
            &format!("docs/{page}.mdx"),
            format!("import {{ Shared }} from './shared.tsx'\n\n# {page}\n\n<Shared />\n"),
        );
    }
    fixture.write(
        "docs/shared.tsx",
        "import './common.css';export function Shared(){return <span>shared</span>}",
    );
    fixture.write("docs/common.css", ".shared {color: red}");
    fixture.write(
        "docs/sample.demo.tsx",
        "export default function Sample(){return <div>Demo</div>}",
    );
    build_docs(
        DocsBuildOptions {
            project: fixture.project(),
            base_path: Some("/guide/".into()),
            outdir: Some("docs-dist".into()),
            ..DocsBuildOptions::default()
        },
        &CancellationToken::default(),
    )
    .unwrap();
    let output = fixture.0.join("docs-dist");
    for (page, own) in [("index.html", "index."), ("other/index.html", "other.")] {
        let html = std::fs::read_to_string(output.join(page)).unwrap();
        let hints = html
            .lines()
            .filter(|line| line.contains("rel=\"preload\""))
            .collect::<Vec<_>>();
        assert_eq!(hints.len(), 3, "{html}");
        assert!(hints.iter().any(|line| line.contains("as=\"style\" href=\"/guide/") && line.contains(".css\"")), "{html}");
        for name in [own, "shared."] {
            assert!(
                hints
                    .iter()
                    .any(|line| line.contains(&format!("as=\"script\" href=\"/guide/{name}"))),
                "{html}"
            );
        }
    }
    for page in ["404.html", "__wake_demo.html"] {
        let shell = std::fs::read_to_string(output.join(page)).unwrap();
        assert!(!shell.contains("rel=\"preload\""), "{page}");
        assert!(shell.contains("src=\"/guide/entry."), "{page}");
    }
}

#[test]
fn docs_site_uses_versioned_route_preloads_and_scoped_cache() {
    let fixture = Fixture::new("docs-cache");
    fixture.write("public/logo.svg", "<svg/>");
    fixture.write(
        "wake.config.toml",
        "[html]\nservice_worker=true\n[browserCache]\nmaxSize='8MiB'",
    );
    fixture.write(
        "package.json",
        r#"{"dependencies":{"@crab-dev/aot-dom":"0.1.58"}}"#,
    );
    install_docs_dom(&fixture);
    fixture.write(
        "docs/navigation.toml",
        "[[group]]\nid='start'\ntitle='Start'\npages=['index']\n",
    );
    fixture.write(
        "docs/index.mdx",
        "import { Shared } from './shared.tsx'\n\n# Home\n\n<Shared />\n",
    );
    fixture.write(
        "docs/shared.tsx",
        "import './common.css';export function Shared(){return <span>shared</span>}",
    );
    fixture.write("docs/common.css", ".shared {color: red}");
    build_docs(
        DocsBuildOptions {
            project: fixture.project(),
            base_path: Some("/guide/".into()),
            outdir: Some("docs-dist".into()),
            ..Default::default()
        },
        &CancellationToken::default(),
    )
    .unwrap();
    let out = fixture.0.join("docs-dist");
    let html = std::fs::read_to_string(out.join("index.html")).unwrap();
    assert!(out.join("logo.svg").is_file());
    assert!(out.join("assets/chunks/public").is_dir());
    assert!(html.contains("/guide/assets/startup/entry.js?wake="));
    assert!(!out.join("manifest.json").exists());
    assert!(
        std::fs::read_to_string(out.join("wake-sw.js"))
            .unwrap()
            .contains("MAX_CACHE_BYTES = 8388608;")
    );
    let mut kinds = std::collections::BTreeSet::new();
    for line in html.lines().filter(|line| line.contains("rel=\"preload\"")) {
        let url = line
            .split_once("href=\"/guide/")
            .unwrap()
            .1
            .split('"')
            .next()
            .unwrap();
        let (file, version) = url.split_once("?wake=").unwrap();
        let kind = if file.ends_with(".css") {
            "style"
        } else {
            "script"
        };
        assert!(line.contains(&format!("as=\"{kind}\"")));
        assert_eq!(
            version,
            crate::asset_delivery::version(&std::fs::read(out.join(file)).unwrap())
        );
        kinds.insert(kind);
    }
    assert_eq!(kinds.len(), 2);
}

#[test]
fn docs_leaf_publishes_routes_and_public_assets_in_one_owned_inventory() {
    let fixture = Fixture::new("docs-owned-output");
    fixture.write("docs/index.mdx", "+++\ntitle = \"Home\"\n+++\n\n# Home\n");
    fixture.write(
        "docs/navigation.toml",
        "[[group]]\nid = \"start\"\ntitle = \"Start\"\npages = [\"index\"]\n",
    );
    fixture.write(
        "package.json",
        r#"{"dependencies":{"@crab-dev/aot-dom":"0.1.58"}}"#,
    );
    install_docs_dom(&fixture);
    fixture.write("public/robots.txt", "User-agent: *\n");
    fixture.write("index.html", "<html><head></head><body data-shell=\"DOCS_TEMPLATE\"><div id=\"root\"></div></body></html>");

    let result = build_docs(
        DocsBuildOptions {
            project: fixture.project(),
            outdir: Some(PathBuf::from("docs-dist")),
            ..DocsBuildOptions::default()
        },
        &CancellationToken::default(),
    )
    .unwrap();

    let output = fixture.0.join("docs-dist");
    assert!(
        std::fs::read_to_string(output.join("index.html"))
            .unwrap()
            .contains("DOCS_TEMPLATE")
    );
    let ownership: OutputOwnership =
        serde_json::from_slice(&std::fs::read(output.join(OUTPUT_OWNERSHIP_FILE)).unwrap())
            .unwrap();
    assert_eq!(
        ownership,
        OutputOwnership::wake(OutputProduct::Documentation)
    );
    let reported = result
        .build
        .files
        .iter()
        .map(|file| file.path.as_str())
        .collect::<BTreeSet<_>>();
    let actual = collect_output_tree_files(&output, "documentation", false)
        .unwrap()
        .into_iter()
        .filter(|path| path != Path::new(OUTPUT_OWNERSHIP_FILE))
        .map(|path| path.to_string_lossy().replace('\\', "/"))
        .collect::<BTreeSet<_>>();
    assert_eq!(
        reported,
        actual.iter().map(String::as_str).collect::<BTreeSet<_>>()
    );
    assert!(reported.contains("robots.txt"));
    assert!(reported.contains("index.html"));
}

fn docs_entry_style(port: u16) -> String {
    let html = http_get(port, "/");
    let style = html
        .split_once("href=\"/")
        .and_then(|(_, tail)| tail.split_once(".css\""))
        .expect("Docs development HTML links its entry stylesheet")
        .0;
    http_get(port, &format!("/{style}.css"))
}

#[test]
fn docs_dev_does_not_compile_unvisited_page_dependencies() {
    let fixture = Fixture::new("docs-demand-startup");
    fixture.write(
        "docs/navigation.toml",
        "[[group]]\nid = \"start\"\ntitle = \"Start\"\npages = [\"index\", \"other\"]\n",
    );
    let page = "import { value } from '@@/src/a.js'\nimport '@@/src/b.js'\n\n# Home\n\n{value}\n\nFirst paragraph.\n";
    fixture.write("docs/index.mdx", page);
    fixture.write(
        "docs/other.mdx",
        "import './broken.js'\n\n# Other\n\nUnchanged page.\n",
    );
    fixture.write("src/a.js", "export const value = 'accepted';\n");
    fixture.write("src/b.js", "console.log('before');\n");
    fixture.write(
        "package.json",
        r#"{"dependencies":{"@crab-dev/aot-dom":"0.1.58"}}"#,
    );
    install_docs_dom(&fixture);
    fixture.write("docs/broken.js", "export const broken = (;\n");
    let reservation = TcpListener::bind(("127.0.0.1", 0)).unwrap();
    let port = reservation.local_addr().unwrap().port();
    drop(reservation);
    let server = start_docs_dev_server(DevServerOptions {
        project: fixture.project(),
        port: Some(port),
        open: Some(false),
        ..DevServerOptions::default()
    })
    .unwrap();
    struct Close<'a>(&'a DevServer);
    impl Drop for Close<'_> {
        fn drop(&mut self) {
            let _ = self.0.close();
        }
    }
    let _close = Close(&server);
    let shell = http_get(port, "/bundle.js");
    assert!(shell.starts_with("HTTP/1.1 200"), "{shell}");
    let css = docs_entry_style(port);
    assert!(css.contains("--wake-docs-surface"));
    assert!(!css.contains(".demo-card {"));
    assert!(!css.contains(".search-backdrop"));
    assert!(!shell.contains("--wake-docs-surface:"));
    for deferred in [
        "function DemoFrame(",
        "function DefaultApiTable(",
        "function rankEntry(",
        "wake-search-results",
    ] {
        assert!(
            !shell.contains(deferred),
            "{deferred} leaked into the shell"
        );
    }
    assert!(!shell.contains("Unchanged page."));
    assert!(!shell.contains("First paragraph."));
    let home = http_get(port, "/@wake/docs/page-696e646578/bundle.js");
    assert!(home.starts_with("HTTP/1.1 200"), "{home}");
    let broken = http_get(port, "/@wake/docs/page-6f74686572/bundle.js");
    assert!(broken.starts_with("HTTP/1.1 503"), "{broken}");
    assert!(
        http_get(port, "/bundle.js")
            .split_once("\r\n\r\n")
            .unwrap()
            .1
            == shell.split_once("\r\n\r\n").unwrap().1,
        "a failed page must not replace the shell"
    );
    fixture.write("docs/broken.js", "console.log('recovered-demand-page');\n");
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(15);
    loop {
        let response = http_get(port, "/@wake/docs/page-6f74686572/bundle.js");
        if response.starts_with("HTTP/1.1 200") {
            break;
        }
        assert!(std::time::Instant::now() < deadline, "page did not recover");
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    server.close().unwrap();
    fixture.write("wake.config.toml", "[docs]\npreview = 'src/preview.tsx'\n");
    fixture.write(
        "src/preview.tsx",
        "export default function Preview({ children }) { return children; }\n",
    );
    let preview_server = start_docs_dev_server(DevServerOptions {
        project: fixture.project(),
        port: Some(port),
        open: Some(false),
        ..DevServerOptions::default()
    })
    .unwrap();
    let preview_bundle = http_get(port, "/bundle.js");
    preview_server.close().unwrap();
    assert!(
        !preview_bundle.contains("wake.docs.development.v1"),
        "custom Preview must retain a single graph for arbitrary shared Context modules"
    );
    fixture.write("wake.config.toml", "[docs]\nui = 'site/ui.tsx'\n");
    fixture.write(
        "node_modules/@crab-dev/wake/package.json",
        r#"{"name":"@crab-dev/wake","type":"module","exports":{"./docs":"./docs.mjs"}}"#,
    );
    fixture.write(
        "node_modules/@crab-dev/wake/docs.mjs",
        include_str!("../../../../npm/wake/dist/docs.mjs"),
    );
    fixture.write(
        "site/ui.tsx",
        "import './colors.css'; export default { Header: () => 'ui-original' };\n",
    );
    fixture.write("site/colors.css", ".custom { --live-color: tomato; }");
    let ui_server = start_docs_dev_server(DevServerOptions {
        project: fixture.project(),
        port: Some(port),
        open: Some(false),
        ..DevServerOptions::default()
    })
    .unwrap();
    let _ui_close = Close(&ui_server);
    let original = http_get(port, "/bundle.js");
    assert!(original.contains("ui-original"));
    assert!(!original.contains("--live-color"));
    assert!(docs_entry_style(port).contains("tomato"));
    fixture.write("site/colors.css", ".custom { --live-color: skyblue; }");
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(15);
    while !docs_entry_style(port).contains("skyblue") {
        assert!(
            std::time::Instant::now() < deadline,
            "stylesheet did not refresh"
        );
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    assert!(!original.contains("wake.docs.development.v1"));
    fixture.write(
        "site/ui.tsx",
        "export default { Header: () => 'ui-updated' };\n",
    );
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(15);
    let updated = loop {
        let response = http_get(port, "/bundle.js");
        if response.contains("ui-updated") {
            break response;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "UI edit did not rebuild"
        );
        std::thread::sleep(std::time::Duration::from_millis(20));
    };
    ui_server.drain_events();
    fixture.write("site/ui.tsx", "export default { Header: (;\n");
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(15);
    loop {
        if ui_server
            .drain_events()
            .iter()
            .any(|event| matches!(event, DevServerEvent::Diagnostic { .. }))
        {
            break;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "UI failure was not reported"
        );
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    assert_eq!(
        http_get(port, "/bundle.js")
            .split_once("\r\n\r\n")
            .unwrap()
            .1,
        updated.split_once("\r\n\r\n").unwrap().1
    );
    fixture.write(
        "site/ui.tsx",
        "export default { Header: () => 'ui-recovered' };\n",
    );
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(15);
    while !http_get(port, "/bundle.js").contains("ui-recovered") {
        assert!(
            std::time::Instant::now() < deadline,
            "UI edit did not recover"
        );
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
}
#[test]
fn docs_dev_candidates_reuse_compilation_and_retry_all_uncommitted_sources() {
    let fixture = Fixture::new("docs-incremental-candidates");
    fixture.write(
        "docs/navigation.toml",
        "[[group]]\nid = \"start\"\ntitle = \"Start\"\npages = [\"index\", \"other\"]\n",
    );
    let page = "import { value } from '@@/src/a.js'\nimport '@@/src/b.js'\n\n# Home\n\n{value}\n\nFirst paragraph.\n";
    fixture.write("docs/index.mdx", page);
    fixture.write("docs/other.mdx", "# Other\n\nUnchanged page.\n");
    fixture.write("src/a.js", "export const value = 'accepted';\n");
    fixture.write("src/b.js", "console.log('before');\n");
    fixture.write(
        "package.json",
        r#"{"dependencies":{"@crab-dev/aot-dom":"0.1.58"}}"#,
    );
    install_docs_dom(&fixture);
    let reservation = TcpListener::bind(("127.0.0.1", 0)).unwrap();
    let port = reservation.local_addr().unwrap().port();
    drop(reservation);
    let server = start_docs_dev_server(DevServerOptions {
        project: fixture.project(),
        port: Some(port),
        open: Some(false),
        ..DevServerOptions::default()
    })
    .unwrap();
    struct Close<'a>(&'a DevServer);
    impl Drop for Close<'_> {
        fn drop(&mut self) {
            let _ = self.0.close();
        }
    }
    let _close = Close(&server);
    let initial = server
        .drain_events()
        .into_iter()
        .filter_map(|event| match event {
            DevServerEvent::Rebuilt {
                updated_modules,
                cached_modules,
                ..
            } => Some((updated_modules, cached_modules)),
            _ => None,
        })
        .collect::<Vec<_>>();
    assert_eq!(initial.len(), 2);
    assert!(initial[0].0 > 10);
    assert_eq!(initial[1], (0, initial[0].0));
    assert!(http_get(port, "/@wake/docs/page-696e646578/bundle.js").starts_with("HTTP/1.1 200"));
    let target_modules = server
        .drain_events()
        .into_iter()
        .find_map(|event| match event {
            DevServerEvent::Rebuilt {
                modules,
                workspace: Some(workspace),
                ..
            } if workspace == "docs:page-696e646578" => Some(modules),
            _ => None,
        })
        .expect("first page build");
    fn next_result(server: &DevServer) -> DevServerEvent {
        let receiver = server.events.lock().unwrap();
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(15);
        loop {
            let event = receiver
                .recv_timeout(deadline.saturating_duration_since(std::time::Instant::now()))
                .unwrap();
            if matches!(&event, DevServerEvent::Diagnostic { .. })
                || matches!(
                    &event, DevServerEvent::Rebuilt { workspace: Some(workspace), .. }
                        if workspace == "docs:page-696e646578"
                )
            {
                return event;
            }
        }
    }
    fixture.write(
        "docs/index.mdx",
        page.replace("First paragraph", "Edited paragraph"),
    );
    match next_result(&server) {
        DevServerEvent::Rebuilt {
            updated_modules,
            cached_modules,
            ..
        } => {
            assert!(
                updated_modules > 0 && updated_modules <= 4,
                "{updated_modules} modules updated"
            );
            assert!(cached_modules >= target_modules - 4);
        }
        event => panic!("expected incremental page build, got {event:?}"),
    }
    fixture.write("src/a.js", "export const value = (;\n");
    assert!(matches!(
        next_result(&server),
        DevServerEvent::Diagnostic { .. }
    ));
    // A second event omits a.js. A failed candidate must not make its broken source disappear
    // by reusing the accepted loader snapshot on this unrelated edit.
    fixture.write("src/b.js", "console.log('after');\n");
    assert!(matches!(
        next_result(&server),
        DevServerEvent::Diagnostic { .. }
    ));
    fixture.write("src/a.js", "export const value = 'recovered';\n");
    assert!(matches!(
        next_result(&server),
        DevServerEvent::Rebuilt { .. }
    ));
    assert!(!fixture.0.join(".wake").exists());
}

#[test]
fn docs_workspace_discovery_is_direct_stable_and_base_prefixed() {
    let fixture = Fixture::new("docs-workspaces");
    fixture.write(
        wake_config::CONFIG_FILE,
        r#"[docs]
base_path = "/docs/"

[[docs.workspace]]
root = "components"
include = ["rc-*"]
base_path = "/components/{name}/workbench/"
"#,
    );
    for name in ["rc-zeta", "ignored", "rc-alpha"] {
        fixture.write(&format!("components/{name}/wake.config.toml"), "");
    }
    fixture.write("components/rc-nested/child/wake.config.toml", "");

    let workspaces = discover_docs_workspaces(&DocsBuildOptions {
        project: fixture.project(),
        ..DocsBuildOptions::default()
    })
    .unwrap();
    assert_eq!(
        workspaces
            .iter()
            .map(|workspace| workspace.name.as_str())
            .collect::<Vec<_>>(),
        ["rc-alpha", "rc-zeta"]
    );
    assert_eq!(
        workspaces[0].base_path,
        "/docs/components/rc-alpha/workbench/"
    );
    assert_eq!(
        workspaces[0].presentation,
        wake_config::DocsWorkspacePresentation::Embedded
    );
    assert_eq!(
        workspaces[0].dev_loading,
        wake_config::DocsWorkspaceDevLoading::Lazy
    );
}

#[test]
fn aggregated_lazy_docs_materialize_only_the_requested_workspace() {
    let directory = tempfile::Builder::new()
        .prefix("wake-app-aggregated-lazy-docs-")
        .tempdir_in(env!("CARGO_MANIFEST_DIR"))
        .unwrap();
    let root = directory.path();
    let write = |relative: &str, contents: &str| {
        let path = root.join(relative);
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).unwrap();
        }
        std::fs::write(path, contents).unwrap();
    };
    write(
        wake_config::CONFIG_FILE,
        r#"[docs]
base_path = "/docs/"

[[docs.workspace]]
root = "components"
include = ["rc-*"]
base_path = "/components/{name}/workbench/"
dev_loading = "lazy"
"#,
    );
    write("docs/index.mdx", "# Site\n");
    write(
        "docs/navigation.toml",
        "[[group]]\nid = \"main\"\ntitle = \"Main\"\npages = [\"index\"]\n",
    );
    write(
        "package.json",
        r#"{"dependencies":{"@crab-dev/aot-dom":"0.1.58"}}"#,
    );
    for name in ["rc-alpha", "rc-beta"] {
        write(&format!("components/{name}/wake.config.toml"), "");
        write(
            &format!("components/{name}/docs/index.mdx"),
            "# Component\n",
        );
        write(
            &format!("components/{name}/docs/navigation.toml"),
            "[[group]]\nid = \"main\"\ntitle = \"Main\"\npages = [\"index\"]\n",
        );
        write(
            &format!("components/{name}/package.json"),
            r#"{"dependencies":{"@crab-dev/aot-dom":"0.1.58"}}"#,
        );
    }
    let reservation = TcpListener::bind(("127.0.0.1", 0)).unwrap();
    let port = reservation.local_addr().unwrap().port();
    drop(reservation);

    let server = start_docs_dev_server(DevServerOptions {
        project: ProjectOptions {
            cwd: Some(root.to_path_buf()),
            config_path: None,
        },
        port: Some(port),
        open: Some(false),
        ..DevServerOptions::default()
    })
    .unwrap();
    let alpha = root.join("components/rc-alpha");
    let beta = root.join("components/rc-beta");
    let package_queries = |root: &Path| {
        PACKAGE_WATCH_QUERIES
            .lock()
            .unwrap()
            .get(&canonical_project_root(root).unwrap())
            .copied()
            .unwrap_or(0)
    };
    assert_eq!(
        package_queries(&alpha),
        0,
        "unvisited workspace enumerated package watches"
    );
    assert_eq!(package_queries(&beta), 0);
    assert_eq!(generation_seal_count(&alpha), 0);
    assert_eq!(generation_seal_count(&beta), 0);

    let response = http_get(port, "/docs/components/rc-alpha/workbench/bundle.js");
    assert!(response.starts_with("HTTP/1.1 200"), "{response}");
    assert_eq!(generation_seal_count(&alpha), 1);
    assert!(package_queries(&alpha) > 0);
    assert_eq!(package_queries(&beta), 0);
    assert_eq!(generation_seal_count(&beta), 0);
    assert!(!alpha.join(".wake").exists());
    assert!(!beta.join(".wake").exists());
    server.close().unwrap();
}

#[test]
fn docs_workspace_rules_reject_ambiguous_paths_and_patterns() {
    assert!(wildcard_name_match("rc-grid", "rc-*"));
    assert!(wildcard_name_match("rc-a", "rc-?"));
    assert!(!wildcard_name_match("RC-grid", "rc-*"));
    assert!(
        effective_workspace_base("/docs/", "/components/{other}/", "rc-grid")
            .unwrap_err()
            .message
            .contains("placeholder")
    );
    assert!(effective_workspace_base("/../", "/components/{name}/", "rc-grid").is_err());
    assert!(effective_workspace_base("/", "/components/../{name}/", "rc-grid").is_err());
}
