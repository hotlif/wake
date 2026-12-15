//! Private development entry inventory; HTTP/build ownership stays with the application/server.
//!
//! Shared adapters are CommonJS modules (ADR 0046), including their loader dependency. ESM default,
//! named and namespace imports and CommonJS consumers must all observe the host's original object,
//! including consumers in dynamically imported chunks. ESM syntax in an adapter would incorrectly
//! advertise an ESM default export while `module.exports` actually returns the shared object.
use super::*;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DevModule {
    pub key: String,
    pub entry_relative: PathBuf,
    pub base_path: String,
}

pub const DEV_SHARED_REQUESTS: &[&str] = &[
    "@crab-dev/aot-dom",
    "@crab-dev/aot-dom/jsx-runtime",
    "@crab-dev/aot-dom/jsx-dev-runtime",
    "@@wake/docs/runtime/app.tsx",
];

pub fn dev_module_key(kind: &str, id: &str) -> String {
    let mut key = format!("{kind}-");
    for byte in id.as_bytes() {
        use std::fmt::Write;
        write!(key, "{byte:02x}").expect("string write");
    }
    key
}

/// Render a Site for a server-owned fixed lazy inventory. `None` discovers the initial inventory;
/// newly added entries outside `selected` keep ordinary imports until the server restarts.
pub fn render_for_dev_server(
    root: impl AsRef<Path>,
    options: &DocsOptions,
    selected: Option<&BTreeSet<String>>,
) -> Result<RenderedProject, DocsError> {
    render_prepared(
        prepare_render_inputs(root.as_ref(), options)?,
        options,
        BuildMode::Development,
        DocsMode::Site,
        Some(selected),
    )
}

pub(super) fn render_dev_entries(
    generation: &mut RenderedFileTreeBuilder,
    pages: &[(PathBuf, CompiledPage)],
    demos: &[DemoInfo],
    base_path: &str,
    selected: Option<&BTreeSet<String>>,
) -> Result<Vec<DevModule>, DocsError> {
    let mut entries = Vec::new();
    // Keep the same import boundary as production, including source-only requests.
    let mut register = |kind: &str, id: &str, request: &str| -> Result<(), DocsError> {
        let key = dev_module_key(kind, id);
        if selected.is_some_and(|selected| !selected.contains(&key)) {
            return Ok(());
        }
        let source = format!(
            "import * as value from {};\nimport {{ publishDevModule }} from '@@wake/docs/runtime/dev-loader.mjs';\npublishDevModule({}, {}, value);\n",
            js_string(request),
            js_string(base_path),
            js_string(&key),
        );
        insert_entry(generation, &mut entries, base_path, key, source)
    };
    for (_, page) in pages {
        register(
            "page",
            &page.route.id,
            &format!("@@wake/docs/{}", page.identity.generated_module),
        )?;
    }
    for demo in demos {
        register("demo", &demo.id, &demo.import_path)?;
        register(
            "source",
            &demo.id,
            &format!("@@wake/docs/demo-source/{}", demo.source_module),
        )?;
    }
    insert_generation_file(
        generation,
        PathBuf::from("runtime/dev-loader.mjs"),
        include_bytes!("../runtime/dev-loader.mjs"),
    )?;
    let mut host =
        String::from("import { docsDevContext } from '@@wake/docs/runtime/dev-loader.mjs';\n");
    for (index, request) in DEV_SHARED_REQUESTS.iter().enumerate() {
        host.push_str(&format!(
            "import * as shared{index} from {};\n",
            js_string(request)
        ));
    }
    host.push_str(&format!(
        "const context = docsDevContext({});\n",
        js_string(base_path)
    ));
    for (index, request) in DEV_SHARED_REQUESTS.iter().enumerate() {
        host.push_str(&format!(
            "context.shared.set({}, shared{index}.default || shared{index});\n",
            js_string(request)
        ));
        let shim = format!(
            "const {{ docsDevContext }} = require('@@wake/docs/runtime/dev-loader.mjs');\nmodule.exports = docsDevContext({}).shared.get({});\nif (!module.exports) throw new Error('Docs host shared module is unavailable');\n",
            js_string(base_path),
            js_string(request),
        );
        insert_generation_file(
            generation,
            PathBuf::from(format!("dev/shared/{index}.js")),
            shim.as_bytes(),
        )?;
    }
    insert_generation_file(generation, PathBuf::from("dev/host.ts"), host.as_bytes())?;
    Ok(entries)
}

fn insert_entry(
    generation: &mut RenderedFileTreeBuilder,
    entries: &mut Vec<DevModule>,
    base_path: &str,
    key: String,
    source: String,
) -> Result<(), DocsError> {
    let entry_relative = PathBuf::from(format!("dev/entries/{key}.ts"));
    insert_generation_file(generation, entry_relative.clone(), source.as_bytes())?;
    entries.push(DevModule {
        base_path: format!("{}/@wake/docs/{key}/", base_path.trim_end_matches('/')),
        key,
        entry_relative,
    });
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn headings_travel_with_the_page_and_search_does_not_import_pages() {
        let root = crate::tests::fixture();
        fs::write(
            root.join("docs/index.mdx"),
            "+++\ndescription = 'Lazy summary'\n+++\n# Home\n\n## Repeat\n\n#### Repeat\n",
        )
        .unwrap();
        fs::write(root.join("docs/other.mdx"), "# Other\n\n## Elsewhere\n").unwrap();
        crate::tests::write_fixture_navigation(&root);
        let options = DocsOptions::default();
        for project in [
            render_for_dev_server(&root, &options, None).unwrap(),
            render_with_mode(&root, &options, BuildMode::Development, DocsMode::Site).unwrap(),
            render_with_mode(&root, &options, BuildMode::Production, DocsMode::Site).unwrap(),
        ] {
            let snapshot = crate::tests::rendered_file_snapshot(&project);
            let text = |path: &str| std::str::from_utf8(&snapshot[path]).unwrap();
            let registry = text("registry.ts");
            assert!(!registry.contains(r#""headings""#));
            assert!(!registry.contains("Repeat"));
            assert!(!registry.contains("Lazy summary"));
            assert!(!registry.contains("docs/index.mdx"));
            assert!(!registry.contains("routePath"));
            let page = text("pages/index.tsx");
            let route = project.routes.iter().find(|r| r.id == "index").unwrap();
            assert_eq!(route.headings[2].id, "repeat-1");
            let meta = serde_json::to_string(route).unwrap();
            assert!(page.contains(&format!("export const __wakeMeta = {meta};")));
            assert!(!page.contains("Elsewhere"));
            let search = text("search-corpus.ts");
            let data = crate::tests::search_data(search);
            assert_eq!(data["/"]["description"], "Lazy summary");
            assert_eq!(
                data["/"]["sections"],
                json!([["Repeat", "repeat"], ["Repeat", "repeat-1"]])
            );
            assert_eq!(
                data["/other"]["sections"],
                json!([["Elsewhere", "elsewhere"]])
            );
            assert!(data["/"].get("file").is_none());
            assert!(!search.contains("import("));
        }
    }

    #[test]
    fn site_demos_keep_preview_and_source_independent_in_every_inventory() {
        let root = crate::tests::fixture();
        fs::write(
            root.join("docs/index.mdx"),
            "# Home\n\n<Demo src=\"./demos/basic.demo.tsx\" />\n",
        )
        .unwrap();
        crate::tests::write_fixture_navigation(&root);
        let options = DocsOptions::default();
        let id = "docs/demos/basic.demo.tsx";
        let preview = dev_module_key("demo", id);
        let source = dev_module_key("source", id);
        let partial = BTreeSet::from([preview.clone()]);
        let full = render_for_dev_server(&root, &options, None).unwrap();
        let snapshot = crate::tests::rendered_file_snapshot(&full);
        let preview_entry =
            std::str::from_utf8(&snapshot[&format!("dev/entries/{preview}.ts")]).unwrap();
        assert!(!preview_entry.contains("demo-source/"));
        let source_entry =
            std::str::from_utf8(&snapshot[&format!("dev/entries/{source}.ts")]).unwrap();
        assert!(source_entry.contains("demo-source/docs/demos/basic.demo.source.tsx"));
        assert!(!source_entry.contains("basic.demo.tsx"));
        for (project, lazy_preview, lazy_source) in [
            (full, true, true),
            (
                render_for_dev_server(&root, &options, Some(&partial)).unwrap(),
                true,
                false,
            ),
            (
                render_with_mode(&root, &options, BuildMode::Development, DocsMode::Site).unwrap(),
                false,
                false,
            ),
            (
                render_with_mode(&root, &options, BuildMode::Production, DocsMode::Site).unwrap(),
                false,
                false,
            ),
        ] {
            let files = crate::tests::rendered_file_snapshot(&project);
            let registry = std::str::from_utf8(&files["registry.ts"]).unwrap();
            let demos = registry
                .split_once("export const demos = [")
                .unwrap()
                .1
                .split_once("] as const;")
                .unwrap()
                .0;
            assert!(demos.contains(id) && demos.contains("Basic"));
            for field in ["group", "component", "controls", "warnings", "order"] {
                assert!(!demos.contains(field), "{demos}");
            }
            assert_eq!(demos.contains(&preview), lazy_preview);
            assert_eq!(demos.contains(&source), lazy_source);
            assert_eq!(demos.contains("basic.demo.source.tsx"), !lazy_source);
            assert_eq!(demos.contains("load: () => import("), !lazy_preview);
        }
    }

    #[test]
    fn demand_inventory_keeps_new_entries_eager_and_production_self_contained() {
        let root = crate::tests::fixture();
        fs::write(root.join("docs/index.mdx"), "# Home\n").unwrap();
        crate::tests::write_fixture_navigation(&root);
        let options = DocsOptions {
            base_path: "/docs/".into(),
            ..DocsOptions::default()
        };
        let first = render_for_dev_server(&root, &options, None).unwrap();
        let key = dev_module_key("page", "index");
        assert!(
            first.dev_modules.iter().any(|module| module.key == key
                && module.base_path == format!("/docs/@wake/docs/{key}/"))
        );
        let snapshot = crate::tests::rendered_file_snapshot(&first);
        let registry = std::str::from_utf8(&snapshot["registry.ts"]).unwrap();
        assert!(registry.contains("loadDevModule"));
        assert!(!registry.contains("import(\"@@wake/docs/pages/index.tsx\")"));
        let empty = BTreeSet::new();
        let fallback = render_for_dev_server(&root, &options, Some(&empty)).unwrap();
        let snapshot = crate::tests::rendered_file_snapshot(&fallback);
        assert!(
            std::str::from_utf8(&snapshot["registry.ts"])
                .unwrap()
                .contains("import(\"@@wake/docs/pages/index.tsx\")")
        );
        let production =
            render_with_mode(&root, &options, BuildMode::Production, DocsMode::Site).unwrap();
        assert!(production.dev_modules.is_empty());
        assert!(
            !production
                .files
                .inventory()
                .any(|path| path.as_path().starts_with("dev")
                    || path.as_path().ends_with("dev-loader.mjs"))
        );
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn demand_keys_preserve_unicode_and_kind_identity() {
        assert_ne!(dev_module_key("page", "a/b"), dev_module_key("page", "a-b"));
        assert_ne!(
            dev_module_key("page", "首页"),
            dev_module_key("demo", "首页")
        );
        assert_eq!(dev_module_key("page", "首页"), "page-e9a696e9a1b5");
    }
}
