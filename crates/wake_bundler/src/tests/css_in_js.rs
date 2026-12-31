use super::*;

fn crab_css_fixture(source: &'static str) -> MemoryFileSystem {
    MemoryFileSystem::from_files([
        ("node_modules/@crab-dev/css/package.json", CRAB_CSS_PKG_JSON),
        ("node_modules/@crab-dev/css/index.js", CRAB_CSS_INDEX),
        ("src/index.tsx", source),
    ])
}

/// 跨模块传递可安全复制的 design token，并由组件模块做静态插值。
fn crab_css_token_fixture() -> MemoryFileSystem {
    MemoryFileSystem::from_files([
        ("node_modules/@crab-dev/css/package.json", CRAB_CSS_PKG_JSON),
        ("node_modules/@crab-dev/css/index.js", CRAB_CSS_INDEX),
        (
            "src/index.tsx",
            "import { css } from '@crab-dev/css';\n\
             import { padding } from './token.js';\n\
             const box = css`\n\
             \x20 display: flex;\n\
             \x20 padding: ${padding};\n\
             \x20 &:hover { color: red; }\n\
             `;\n\
             export default box;",
        ),
        (
            "src/token.js",
            "export const padding = 'var(--c-pad, 24px)';",
        ),
    ])
}

#[test]
fn css_in_js_extracts_styles_and_replaces_with_class() {
    let mut b = IncrementalBundler::new(Arc::new(crab_css_token_fixture()));
    b.enable_css_in_js();
    b.enable_css_extraction();
    let out = b.build(Path::new("src/index.tsx"));
    assert!(!out.has_errors(), "{:?}", out.diagnostics);

    // 1) 产出了 CSS 资源
    let css_asset = out
        .assets
        .iter()
        .find(|a| a.is_css)
        .expect("应产出抽取的 CSS");
    let css = String::from_utf8(css_asset.bytes.clone()).unwrap();

    // 2) 跨模块 token 求值成功（`var(--c-pad, 24px)`）
    assert!(
        css.contains("padding: var(--c-pad, 24px)"),
        "跨模块 design token 应被求值: {css}"
    );
    assert!(css.contains("display: flex"), "{css}");

    // 3) 嵌套被展开为独立规则
    assert!(css.contains(":hover{color: red;}"), "嵌套未展开: {css}");

    // 4) bundle 里标签模板已被类名字符串替换，不再有 css`` 调用
    assert!(
        !out.bundle.contains("css`"),
        "标签模板应已在构建期消解: {}",
        &out.bundle[..out.bundle.len().min(600)]
    );
    // 类名以变量名 box 为前缀，且 CSS 与 JS 用的是同一个类名
    let cls = css
        .split('{')
        .next()
        .unwrap()
        .trim_start_matches('.')
        .to_string();
    assert!(cls.starts_with("box_"), "类名应含变量名前缀: {cls}");
    assert!(
        out.bundle.contains(&format!("\"{cls}\"")),
        "bundle 应引用同一类名 {cls}"
    );
}

#[test]
fn minified_css_in_js_replacement_maps_to_the_original_tag_without_changing_js() {
    let source = "import { css } from '@crab-dev/css';\n\
                  const box = css`color:red;`;\n\
                  export default box;";

    let build = |with_map: bool| {
        let mut bundler = IncrementalBundler::new(Arc::new(crab_css_fixture(source)));
        bundler
            .enable_css_in_js()
            .enable_css_extraction()
            .enable_minify();
        if with_map {
            bundler.enable_sourcemap();
        }
        bundler.build(Path::new("src/index.tsx"))
    };

    let plain = build(false);
    let mapped = build(true);
    assert!(!plain.has_errors(), "{:?}", plain.diagnostics);
    assert!(!mapped.has_errors(), "{:?}", mapped.diagnostics);
    assert_eq!(
        plain.bundle, mapped.bundle,
        "collecting a CSS replacement mapping must not change minified JavaScript"
    );

    let css = mapped
        .assets
        .iter()
        .find(|asset| asset.is_css)
        .and_then(|asset| String::from_utf8(asset.bytes.clone()).ok())
        .expect("CSS extraction must produce one UTF-8 asset");
    let class_name = css
        .split('{')
        .next()
        .expect("CSS rule")
        .trim_start_matches('.');
    let generated_literal = format!("{class_name:?}");
    let generated_offset = mapped.bundle.find(&generated_literal).unwrap_or_else(|| {
        panic!(
            "generated class literal {generated_literal} missing: {}",
            mapped.bundle
        )
    });
    let generated_prefix = &mapped.bundle[..generated_offset];
    let generated_line = generated_prefix
        .bytes()
        .filter(|byte| *byte == b'\n')
        .count() as u32;
    let generated_col = generated_prefix
        .rsplit_once('\n')
        .map_or(generated_prefix, |(_, line)| line)
        .encode_utf16()
        .count() as u32;

    let map: serde_json::Value = serde_json::from_str(
        mapped
            .entry()
            .source_map
            .as_deref()
            .expect("mapped CSS build must emit a source map"),
    )
    .expect("valid source map JSON");
    let sources = map["sources"].as_array().expect("sources array");
    let source_index = sources
        .iter()
        .position(|entry| {
            entry
                .as_str()
                .is_some_and(|name| name.ends_with("src/index.tsx"))
        })
        .expect("source map must contain the CSS-in-JS module") as u32;
    let tag_offset = source.find("css`color:red;`").expect("tagged template");
    let tag_prefix = &source[..tag_offset];
    let source_line = tag_prefix.bytes().filter(|byte| *byte == b'\n').count() as u32;
    let source_col = tag_prefix
        .rsplit_once('\n')
        .map_or(tag_prefix, |(_, line)| line)
        .encode_utf16()
        .count() as u32;
    let decoded = decode_mappings(map["mappings"].as_str().expect("mappings string"));

    assert!(
        decoded.iter().any(|mapping| {
            mapping.0 == generated_line
                && mapping.1 == generated_col
                && mapping.2 == source_index
                && mapping.3 == source_line
                && mapping.4 == source_col
        }),
        "generated CSS class at ({generated_line},{generated_col}) must map to the original tag at ({source_line},{source_col}): {decoded:?}"
    );
}

#[test]
fn crab_css_cx_preserves_bindings_in_executed_bundles() {
    for minify in [false, true] {
        for tree_shaking in [false, true] {
            let fs = MemoryFileSystem::from_files([
                ("node_modules/@crab-dev/css/package.json", CRAB_CSS_PKG_JSON),
                (
                    "node_modules/@crab-dev/css/index.js",
                    include_str!("../../../../npm/css/dist/index.mjs"),
                ),
                ("src/imported.js", "export const imported = 'imported';"),
                (
                    "src/index.tsx",
                    r#"import { css, cx as merge } from '@crab-dev/css';
import { imported } from './imported.js';
export const base = css`color:red;`;
const local = css`background:blue;`;
const outer = 'outer';
function render(enabled) { return merge(base, enabled && imported); }
function renderLocal(enabled) { return merge(local, enabled && 'active'); }
function shadow(outer) { return merge(outer); }
function own(merge) { return merge('own'); }
function booleanShadow(Boolean) { return merge('literal', false, null); }
function nested() { return merge(css`padding:8px;`); }
const events = [];
function effect(value) { events.push(value); return value; }
export const values = [
  render(true), render(false), shadow(['first', { second: true }]),
  booleanShadow(() => false), merge(effect('one'), effect('two')),
  merge('head', merge('tail')), nested(), outer, renderLocal(true), own(value => 'own:' + value)
];
export const order = events.join(',');
export let tdz = false;
try { merge(late); } catch (error) { tdz = error instanceof ReferenceError; }
const late = 'late';
"#,
                ),
            ]);
            let mut bundler = IncrementalBundler::new(Arc::new(fs));
            bundler.enable_css_in_js();
            bundler.enable_css_extraction();
            bundler.enable_dead_module_elimination();
            if minify {
                bundler.enable_minify();
            }
            if tree_shaking {
                bundler.enable_tree_shaking();
            }
            let output = bundler.build(Path::new("src/index.tsx"));
            assert!(!output.has_errors(), "{:?}", output.diagnostics);
            let retained = bundler.build(Path::new("src/index.tsx"));
            assert_eq!(output.bundle, retained.bundle);
            let directory = tempfile::tempdir().unwrap();
            let bundle_path = directory.path().join("bundle.cjs");
            std::fs::write(&bundle_path, &output.bundle).unwrap();
            let script = format!(
                r#"const assert = require('node:assert/strict');
const result = require({:?});
assert.deepEqual(result.values.slice(0, 6), [result.base + ' imported', result.base,
  'first second', 'literal', 'one two', 'head tail']);
assert.match(result.values[6], /^[a-zA-Z_]+_[a-zA-Z0-9]+$/);
assert.equal(result.values[7], 'outer');
assert.match(result.values[8], /^local_[a-zA-Z0-9]+ active$/);
assert.equal(result.values[9], 'own:own');
assert.equal(result.order, 'one,two');
assert.equal(result.tdz, true);
process.stdout.write('OK');"#,
                bundle_path.to_string_lossy()
            );
            let executed = std::process::Command::new("node")
                .args(["-e", &script])
                .output()
                .expect("Node is required to execute the cx binding regression");
            assert!(
                executed.status.success() && executed.stdout == b"OK",
                "minify={minify} tree_shaking={tree_shaking}: {}\n{}",
                String::from_utf8_lossy(&executed.stderr),
                output.bundle
            );
            let css = output
                .assets
                .iter()
                .filter(|asset| asset.is_css)
                .map(|asset| String::from_utf8_lossy(&asset.bytes).into_owned())
                .collect::<String>();
            assert!(
                css.contains("color:red")
                    && css.contains("padding:8px")
                    && css.contains("background:blue"),
                "{css}"
            );
        }
    }
}

#[test]
fn crab_css_folds_literal_cx_and_eliminates_runtime_module() {
    let fs = MemoryFileSystem::from_files([
        ("node_modules/@crab-dev/css/package.json", CRAB_CSS_PKG_JSON),
        ("node_modules/@crab-dev/css/index.js", CRAB_CSS_INDEX),
        (
            "src/index.tsx",
            "import { css, cx as merge } from '@crab-dev/css';\n\
             export const base = css`color:red;`;\n\
             export const active = css`font-weight:bold;`;\n\
             export const className = merge('ready', false, 'active');",
        ),
    ]);
    let mut b = IncrementalBundler::new(Arc::new(fs));
    b.enable_css_in_js();
    b.enable_css_extraction();
    b.enable_dead_module_elimination();
    b.enable_minify();
    let out = b.build(Path::new("src/index.tsx"));
    assert!(!out.has_errors(), "{:?}", out.diagnostics);
    assert!(
        !out.bundle.contains("css should be compiled away"),
        "已完全消解的 @crab-dev/css 不应进入产物: {}",
        out.bundle
    );
    assert!(!out.bundle.contains("@crab-dev/css"), "{}", out.bundle);
    assert!(out.bundle.contains("ready active"), "{}", out.bundle);
    assert!(!out.bundle.contains("filter(Boolean)"));
    assert_eq!(out.module_count, 1, "Crab CSS 运行时模块应被 DME 删除");
}

#[test]
fn css_in_js_dev_injects_style_tag() {
    // dev（不开抽取）：CSS 随模块体以 <style> 注入，不产 .css 资源
    let mut b = IncrementalBundler::new(Arc::new(crab_css_token_fixture()));
    b.enable_css_in_js();
    let out = b.build(Path::new("src/index.tsx"));
    assert!(!out.has_errors(), "{:?}", out.diagnostics);

    assert!(
        out.assets.iter().all(|a| !a.is_css),
        "dev 不应产出 .css 资源"
    );
    assert!(
        out.bundle.contains("createElement(\"style\")"),
        "dev 应注入 <style>"
    );
    assert!(
        out.bundle.contains("var(--c-pad, 24px)"),
        "注入的样式应含求值结果"
    );
}

#[test]
fn crab_css_dev_empty_style_emits_removal_only_after_a_successful_rebuild() {
    let fs = Arc::new(crab_css_fixture(
        "import { globalStyle } from '@crab-dev/css';\n\
         globalStyle`body { color: rebeccapurple; }`;\n\
         export const answer = 42;",
    ));
    let mut bundler = IncrementalBundler::new(fs.clone());
    bundler.enable_css_in_js();

    let first = bundler.build(Path::new("src/index.tsx"));
    assert!(!first.has_errors(), "{:?}", first.diagnostics);
    assert!(first.bundle.contains("createElement(\"style\")"));
    assert!(first.bundle.contains("color: rebeccapurple"));
    let style_id = |bundle: &str| {
        let start = bundle.find("\"crab-css-").expect("style registry id") + 1;
        let tail = &bundle[start..];
        tail[..tail.find('"').expect("closing style registry id quote")].to_string()
    };
    let first_style_id = style_id(&first.bundle);

    fs.insert(
        "src/index.tsx",
        "import { globalStyle } from '@crab-dev/css';\n\
         globalStyle`body { color: ${compute()}; }`;\n\
         export const answer = 42;",
    );
    let failed = bundler.build(Path::new("src/index.tsx"));
    assert!(failed.has_errors(), "{:?}", failed.diagnostics);
    assert!(
        !failed.bundle.contains("document.__wake_css_styles__"),
        "a failed rebuild must not carry any style update: {}",
        failed.bundle
    );

    fs.insert(
        "src/index.tsx",
        "import { globalStyle } from '@crab-dev/css';\n\
         globalStyle``;\n\
         export const answer = 42;",
    );
    let empty = bundler.build(Path::new("src/index.tsx"));
    assert!(!empty.has_errors(), "{:?}", empty.diagnostics);
    assert!(
        empty.bundle.contains("delete __wake_cij_registry__"),
        "a successful empty style must remove the module's stable style slot: {}",
        empty.bundle
    );
    assert!(!empty.bundle.contains("createElement(\"style\")"));
    assert_eq!(
        style_id(&empty.bundle),
        first_style_id,
        "the removal tombstone must target the previous successful style slot"
    );
    assert_eq!(
        empty.bundle.matches("var __wake_cij_owners__").count(),
        1,
        "only the direct marker module may emit a style update"
    );
}

#[test]
fn crab_css_dev_runtime_only_module_does_not_emit_a_style_update() {
    let mut bundler = IncrementalBundler::new(Arc::new(crab_css_fixture(
        "import { createVar } from '@crab-dev/css';\n\
         const accent = createVar('tomato');\n\
         export const style = { [accent]: 'rebeccapurple' };",
    )));
    bundler.enable_css_in_js();

    let output = bundler.build(Path::new("src/index.tsx"));
    assert!(!output.has_errors(), "{:?}", output.diagnostics);
    assert!(
        output.bundle.contains("--crab-css-accent_"),
        "{}",
        output.bundle
    );
    assert!(
        !output.bundle.contains("document.__wake_css_styles__"),
        "a module without a style-producing template must not touch the registry: {}",
        output.bundle
    );
}

#[test]
fn css_in_js_disabled_leaves_source_untouched() {
    let out = IncrementalBundler::new(Arc::new(crab_css_token_fixture()))
        .build(Path::new("src/index.tsx"));
    assert!(!out.has_errors(), "{:?}", out.diagnostics);
    assert!(out.assets.iter().all(|a| !a.is_css));
    // 未启用时不应有类名替换发生
    assert!(
        !out.bundle.contains("box_"),
        "未启用 CSS-in-JS 时不应生成类名"
    );
}

#[test]
fn crab_css_extracts_extended_api_and_eliminates_static_runtime() {
    let mut bundler = IncrementalBundler::new(Arc::new(crab_css_fixture(
        "import { css, cx, keyframes, globalStyle, createVar } from '@crab-dev/css';\n\
         const accent = createVar('tomato');\n\
         const spin = keyframes`from { opacity: 0; } to { opacity: 1; }`;\n\
         globalStyle`:root { color-scheme: light dark; }`;\n\
         const box = css`color: ${accent}; animation: ${spin} 1s;`;\n\
         export default [box, cx('ready')];",
    )));
    bundler.enable_css_in_js();
    bundler.enable_css_extraction();
    bundler.enable_dead_module_elimination();
    bundler.enable_minify();
    let out = bundler.build(Path::new("src/index.tsx"));
    assert!(!out.has_errors(), "{:?}", out.diagnostics);
    let css = out
        .assets
        .iter()
        .find(|asset| asset.is_css)
        .map(|asset| String::from_utf8(asset.bytes.clone()).unwrap())
        .expect("Crab CSS should be extracted");
    assert!(css.contains("@keyframes spin_"), "{css}");
    // The compatibility transform can insert scheme variables before the declaration.
    let (_, root) = css.split_once(":root{").expect("global root rule");
    let (declarations, _) = root.split_once('}').expect("closed root rule");
    assert!(
        declarations
            .split(';')
            .any(|d| d == "color-scheme: light dark"),
        "{css}"
    );
    assert!(css.contains("@media (prefers-color-scheme: dark)"), "{css}");
    assert!(css.contains("var(--crab-css-accent_"), "{css}");
    assert!(!out.bundle.contains("css should be compiled away"));
    assert!(!out.bundle.contains("runtime-var"));
    assert_eq!(out.module_count, 1, "static runtime should be removed");
}

#[test]
fn crab_css_unsafe_interpolation_is_a_build_error() {
    let mut bundler = IncrementalBundler::new(Arc::new(crab_css_fixture(
        "import { css } from '@crab-dev/css';\n\
         export const box = css`color: red; width: ${compute()};`;",
    )));
    bundler.enable_css_in_js();
    bundler.enable_css_extraction();
    bundler.enable_tree_shaking();
    let out = bundler.build(Path::new("src/index.tsx"));
    assert!(out.has_errors(), "{:?}", out.diagnostics);
    assert!(
        out.diagnostics.iter().any(|diagnostic| {
            diagnostic.code.as_deref() == Some("CRAB_CSS_STATIC_VALUE")
                && diagnostic.path.as_deref() == Some("src/index.tsx")
        }),
        "{:?}",
        out.diagnostics
    );
}

#[test]
fn crab_css_dev_is_deterministic_and_runtime_scopes_style_registry_slots() {
    let mut bundler = IncrementalBundler::new(Arc::new(crab_css_fixture(
        "import { css } from '@crab-dev/css';\n\
         export const box = css`color: rebeccapurple;`;",
    )));
    bundler.enable_css_in_js();
    let out = bundler.build(Path::new("src/index.tsx"));
    assert!(!out.has_errors(), "{:?}", out.diagnostics);
    assert!(out.bundle.contains("document.__wake_css_styles__"));
    assert!(out.bundle.contains("crab-css-"));
    assert!(out.bundle.contains("if (!__wake_cij__)"));
    assert_eq!(out.bundle.matches("createElement(\"style\")").count(), 1);
    assert_eq!(
        out.bundle.matches("var __wake_cij_registry__").count(),
        1,
        "only the module that imports Crab CSS should carry the dev registry code"
    );

    let style_id = |bundle: &str| {
        let start = bundle.find("\"crab-css-").expect("style registry id") + 1;
        let tail = &bundle[start..];
        tail[..tail.find('"').expect("closing style registry id quote")].to_string()
    };
    let first_id = style_id(&out.bundle);
    let rebuilt = bundler.build(Path::new("src/index.tsx"));
    assert_eq!(
        style_id(&rebuilt.bundle),
        first_id,
        "one retained bundler must keep the same development style registry slot"
    );

    let mut same_input = IncrementalBundler::new(Arc::new(crab_css_fixture(
        "import { css } from '@crab-dev/css';\n\
         export const box = css`color: rebeccapurple;`;",
    )));
    same_input.enable_css_in_js();
    let same_input = same_input.build(Path::new("src/index.tsx"));
    assert_eq!(
        same_input.bundle, out.bundle,
        "fresh development builds with identical inputs must be byte-for-byte deterministic"
    );

    let mut independent = IncrementalBundler::new(Arc::new(crab_css_fixture(
        "import { css } from '@crab-dev/css';\n\
         export const box = css`color: tomato;`;",
    )));
    independent.enable_css_in_js();
    let independent = independent.build(Path::new("src/index.tsx"));
    assert_eq!(
        style_id(&independent.bundle),
        first_id,
        "stable module identity, rather than a build nonce, must own the emitted style id"
    );

    if std::process::Command::new("node")
        .arg("--version")
        .output()
        .is_err()
    {
        eprintln!("node unavailable; skipping Crab CSS runtime-owner execution");
        return;
    }
    let dir = std::env::temp_dir().join(format!(
        "wake_crab_css_runtime_owner_{}",
        std::process::id()
    ));
    std::fs::create_dir_all(&dir).unwrap();
    let first_path = dir.join("first.cjs");
    let second_path = dir.join("second.cjs");
    std::fs::write(&first_path, &out.bundle).unwrap();
    std::fs::write(&second_path, &independent.bundle).unwrap();
    let script = format!(
        "const styles = [];\n\
         global.document = {{\n\
           head: {{ appendChild(el) {{ styles.push(el); }} }},\n\
           createElement() {{ return {{ textContent: '', remove() {{}} }}; }}\n\
         }};\n\
         require({:?});\n\
         require({:?});\n\
         if (styles.length !== 2) {{ console.error('count=', styles.length); process.exit(2); }}\n\
         if (!styles[0].textContent.includes('rebeccapurple')) process.exit(3);\n\
         if (!styles[1].textContent.includes('tomato')) process.exit(4);\n\
         process.stdout.write('OK');",
        first_path.to_string_lossy(),
        second_path.to_string_lossy()
    );
    let executed = std::process::Command::new("node")
        .arg("-e")
        .arg(script)
        .output()
        .unwrap();
    assert!(
        executed.status.success() && executed.stdout == b"OK",
        "independent bundle runtimes must not share a style registry slot: {}",
        String::from_utf8_lossy(&executed.stderr)
    );
}

#[test]
fn crab_css_inline_key_survives_tree_shaking() {
    let mut bundler = IncrementalBundler::new(Arc::new(crab_css_fixture(
        "import { css, createVar } from '@crab-dev/css';\n\
         const accent = createVar('tomato');\n\
         export const box = css`color: ${accent};`;\n\
         export const style = { [accent]: 'tomato' };",
    )));
    bundler.enable_css_in_js();
    bundler.enable_css_extraction();
    bundler.enable_tree_shaking();
    let out = bundler.build(Path::new("src/index.tsx"));
    assert!(!out.has_errors(), "{:?}", out.diagnostics);
    assert!(out.bundle.contains("--crab-css-accent_"), "{}", out.bundle);
    assert!(!out.bundle.contains("runtime-var"), "{}", out.bundle);
}

#[test]
fn crab_css_drops_styles_owned_by_an_unreachable_module() {
    let fs = MemoryFileSystem::from_files([
        ("node_modules/@crab-dev/css/package.json", CRAB_CSS_PKG_JSON),
        ("node_modules/@crab-dev/css/index.js", CRAB_CSS_INDEX),
        (
            "src/styles.js",
            "import { css } from '@crab-dev/css';\n\
             export const unused = css`color: royalblue;`;",
        ),
        (
            "src/index.js",
            "if (false) require('./styles.js');\nexport const answer = 42;",
        ),
    ]);
    let mut bundler = IncrementalBundler::new(Arc::new(fs));
    bundler.enable_css_in_js();
    bundler.enable_css_extraction();
    bundler.enable_tree_shaking();
    bundler.enable_dead_module_elimination();
    bundler.enable_minify();
    let out = bundler.build(Path::new("src/index.js"));
    assert!(!out.has_errors(), "{:?}", out.diagnostics);
    assert_eq!(out.module_count, 1, "{}", out.bundle);
    assert!(
        out.assets.iter().all(|asset| !asset.is_css),
        "unreachable CSS must not be emitted: {:?}",
        out.assets
            .iter()
            .map(|asset| &asset.file_name)
            .collect::<Vec<_>>()
    );
}

#[test]
fn crab_css_token_edit_invalidates_the_consumer_css_artifact() {
    let fs = Arc::new(MemoryFileSystem::from_files([
        ("node_modules/@crab-dev/css/package.json", CRAB_CSS_PKG_JSON),
        ("node_modules/@crab-dev/css/index.js", CRAB_CSS_INDEX),
        ("src/tokens.js", "export const color = 'red';"),
        (
            "src/index.js",
            "import { css } from '@crab-dev/css';\n\
             import { color } from './tokens.js';\n\
             export const box = css`color: ${color};`;",
        ),
    ]));
    let mut bundler = IncrementalBundler::new(fs.clone());
    bundler.enable_css_in_js();
    bundler.enable_css_extraction();

    let first = bundler.build(Path::new("src/index.js"));
    let first_css = first
        .assets
        .iter()
        .find(|asset| asset.is_css)
        .map(|asset| String::from_utf8(asset.bytes.clone()).unwrap())
        .expect("first CSS asset");
    assert!(first_css.contains("color: red"), "{first_css}");

    fs.insert("src/tokens.js", "export const color = 'blue';");
    let second = bundler.build(Path::new("src/index.js"));
    let second_css = second
        .assets
        .iter()
        .find(|asset| asset.is_css)
        .map(|asset| String::from_utf8(asset.bytes.clone()).unwrap())
        .expect("updated CSS asset");
    assert!(second_css.contains("color: blue"), "{second_css}");
    assert!(!second_css.contains("color: red"), "{second_css}");
}

#[test]
fn crab_css_static_tokens_propagate_through_esm_barrels() {
    let fs = MemoryFileSystem::from_files([
        ("node_modules/@crab-dev/css/package.json", CRAB_CSS_PKG_JSON),
        ("node_modules/@crab-dev/css/index.js", CRAB_CSS_INDEX),
        (
            "src/tokens.js",
            "export const tone = 'rebeccapurple'; export const gap = 8;",
        ),
        (
            "src/barrel.js",
            "export { tone as color } from './tokens.js'; export * from './tokens.js';",
        ),
        (
            "src/index.js",
            "import { css } from '@crab-dev/css';\n\
             import { color, gap } from './barrel.js';\n\
             export const box = css`color: ${color}; gap: ${gap}px;`;",
        ),
    ]);
    let mut bundler = IncrementalBundler::new(Arc::new(fs));
    bundler.enable_css_in_js();
    bundler.enable_css_extraction();
    let out = bundler.build(Path::new("src/index.js"));
    assert!(!out.has_errors(), "{:?}", out.diagnostics);
    let css = out
        .assets
        .iter()
        .find(|asset| asset.is_css)
        .map(|asset| String::from_utf8_lossy(&asset.bytes))
        .expect("CSS asset");
    assert!(css.contains("color: rebeccapurple"), "{css}");
    assert!(css.contains("gap: 8px"), "{css}");
}

#[test]
fn crab_css_explicitly_frozen_structured_tokens_cross_module_boundaries() {
    let fs = MemoryFileSystem::from_files([
        ("node_modules/@crab-dev/css/package.json", CRAB_CSS_PKG_JSON),
        ("node_modules/@crab-dev/css/index.js", CRAB_CSS_INDEX),
        (
            "src/tokens.js",
            "import { defineTokens } from '@crab-dev/css';\n\
             export const vars = defineTokens({ 'ring.indicator-color': '--spin-ring-indicator-color' });\n\
             const token = defineTokens({ color: { primary: 'rebeccapurple' } });\n\
             export default token;",
        ),
        (
            "src/index.js",
            "import { css } from '@crab-dev/css';\n\
             import token, { vars as spinVars } from './tokens.js';\n\
             export const button = css`\n\
               color: ${token.color.primary};\n\
               ${spinVars['ring.indicator-color']}: currentColor;\n\
             `;",
        ),
    ]);
    let mut bundler = IncrementalBundler::new(Arc::new(fs));
    bundler.enable_css_in_js();
    bundler.enable_css_extraction();
    let out = bundler.build(Path::new("src/index.js"));
    assert!(!out.has_errors(), "{:?}", out.diagnostics);
    let css = out
        .assets
        .iter()
        .find(|asset| asset.is_css)
        .map(|asset| String::from_utf8_lossy(&asset.bytes))
        .expect("CSS asset");
    assert!(css.contains("color: rebeccapurple"), "{css}");
    assert!(
        css.contains("--spin-ring-indicator-color: currentColor"),
        "{css}"
    );
}

#[test]
fn code_split_entry_css_keeps_the_stable_styles_name() {
    let fs = MemoryFileSystem::from_files([
        (
            "src/components-entry.js",
            "import './entry.css'; export const load = () => import('./lazy.js');",
        ),
        ("src/entry.css", "body { color: rebeccapurple; }"),
        ("src/lazy.js", "export const value = 42;"),
    ]);
    let mut bundler = IncrementalBundler::new(Arc::new(fs));
    bundler
        .enable_css_extraction()
        .enable_code_splitting()
        .set_entry_chunk_name("entry");
    let output = bundler.build(Path::new("src/components-entry.js"));

    assert!(!output.has_errors(), "{:?}", output.diagnostics);
    assert_eq!(output.entry().styles.len(), 1);
    assert!(output.entry().styles[0].starts_with("styles."));
}

#[test]
fn crab_css_dynamic_chunk_loads_style_before_javascript() {
    let fs = MemoryFileSystem::from_files([
        ("node_modules/@crab-dev/css/package.json", CRAB_CSS_PKG_JSON),
        ("node_modules/@crab-dev/css/index.js", CRAB_CSS_INDEX),
        (
            "src/lazy.js",
            "import { css } from '@crab-dev/css';\n\
             export const box = css`color: hotpink;`;",
        ),
        (
            "src/index.js",
            "export const load = () => import('./lazy.js');",
        ),
    ]);
    let mut bundler = IncrementalBundler::new(Arc::new(fs));
    bundler.enable_css_in_js();
    bundler.enable_css_extraction();
    bundler.enable_code_splitting().set_public_path("/app/");
    let out = bundler.build(Path::new("src/index.js"));
    assert!(!out.has_errors(), "{:?}", out.diagnostics);
    assert!(out.entry().styles.is_empty());
    let lazy = out
        .chunks
        .iter()
        .find(|chunk| chunk.name == "lazy")
        .expect("lazy chunk");
    assert_eq!(lazy.styles.len(), 1);
    assert!(out.bundle.contains(&lazy.styles[0]));

    if !node_available() {
        eprintln!("node 不可用，跳过 chunk CSS 浏览器形态 e2e");
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let entry = write_chunks(&out, dir.path());
    let entry_file = entry.file_name().unwrap().to_string_lossy().into_owned();
    let runner = dir.path().join("run-css-order.cjs");
    std::fs::write(
        &runner,
        r#"const fs = require("fs");
const path = require("path");
const vm = require("vm");
const assert = require("node:assert/strict");
const tick = () => new Promise(resolve => setImmediate(resolve));
function run(ctx, file) { vm.runInContext(fs.readFileSync(path.join(__dirname, file), "utf8"), ctx, { filename: file }); }
async function existing(overrides, reuse, later=false) {
  const requests = [];
  const link = {rel:"stylesheet", href:"/app/"+process.argv[3], sheet:{}, ...overrides};
  const document = {
    createElement(tag) {return {tag};},
    querySelectorAll() {return later ? [link,{tag:"style"}] : [link];},
    head:{appendChild(node){requests.push(node);}}
  };
  const ctx=vm.createContext({console,document});
  run(ctx,process.argv[2]);
  const pending=ctx.__wake_entry__.load();
  await tick();
  if(!reuse){
    assert.equal(requests[0].rel,"stylesheet");
    requests[0].onload();
    await tick();
  }
  const script=requests[reuse?0:1];
  assert.equal(script.tag,"script");
  run(ctx,process.argv[4]);
  script.onload();
  await pending;
}
async function automatic(fault) {
  const nodes=[], delays=[], deadlines=new Map();
  let status=503;
  const head={
    appendChild(n){nodes.push(n);n.parentNode=this;},
    replaceChild(n,old){nodes.splice(nodes.indexOf(old),1,n);n.parentNode=this;old.parentNode=null;}
  };
  const document={head,createElement(tag){return {tag,remove(){nodes.splice(nodes.indexOf(this),1);}};}};
  const ctx=vm.createContext({document,console,
    performance:{now:()=>1,getEntriesByName:()=>[{responseStatus:status,startTime:1}]},
    setTimeout(fn,ms){
      if(ms===30000) deadlines.set(fn,fn);
      else {delays.push(ms);queueMicrotask(fn);}
      return fn;
    },
    clearTimeout(fn){deadlines.delete(fn);}
  });
  run(ctx,process.argv[2]);
  const load=ctx.__wake_entry__.load;
  const pending=Promise.all([load(),load()]);
  const outcome=pending.then(()=>"ok",e=>e.message);
  await tick();
  const sheet=nodes[0];
  nodes.push({tag:"later-style"});
  if(fault==="404"){
    status=404;
    sheet.onerror();
    assert.match(await outcome,/failed to load style/);
    assert.equal(delays.length,0);
  } else {
    if(fault==="timeout") [...deadlines.values()][0]();
    else sheet.onerror();
    await tick();
    assert.notEqual(nodes[0],sheet);
    assert.equal(nodes[0].rel,"stylesheet");
    assert.equal(nodes[1].tag,"later-style");
    nodes[0].onload();
    await tick();
    const script=nodes[2];
    script.onerror();
    await tick();
    assert.notEqual(nodes[2],script);
    assert.equal(nodes[2].src,script.src);
    nodes[2].onerror();
    await tick();
    if(fault==="persistent"){
      nodes[2].onerror();
      assert.match(await outcome,/failed to load chunk/);
    }else{
      run(ctx,process.argv[4]);
      nodes[2].onload();
      assert.equal(await outcome,"ok");
    }
    assert.equal(delays.length,3);
    delays.forEach((ms,i)=>assert.ok(ms>=(i===2?1000:300)&&ms<(i===2?1100:400)));
  }
  assert.equal(deadlines.size,0);
}
async function check(supported, retry = false) {
  const requests = [];
  const document = {
    createElement(tag) {
      return { tag, relList: { supports: rel => supported && rel === "preload" }, remove() {} };
    },
    head: { appendChild(node) { requests.push(node); } },
  };
  const ctx = vm.createContext({ console, document });
  run(ctx, process.argv[2]);
  const { load } = ctx.__wake_entry__;
  assert.equal(requests.length, 0);
  if (retry) {
    const failed = assert.rejects(load(), /failed to load style/);
    await tick();
    requests.find(node => node.rel === "preload").onload();
    requests.find(node => node.rel === "stylesheet").onerror();
    await failed;
    assert.ok(!requests.some(node => node.tag === "script"));
    requests.length = 0;
  }
  const pending = Promise.all([load(), load()]);
  await tick();
  const sheet = requests.find(node => node.rel === "stylesheet");
  const hint = requests.find(node => node.rel === "preload");
  assert.equal(sheet.href, "/app/" + process.argv[3]);
  assert.equal(!!hint, supported, "script preload must start while CSS is pending");
  assert.equal(requests.length, supported ? 2 : 1);
  if (hint) {
    assert.equal(hint.as, "script");
    assert.equal(hint.href, "/app/" + process.argv[4]);
    if (retry) hint.onerror();
    else hint.onload();
    await tick();
  }
  assert.ok(!requests.some(node => node.tag === "script"));
  sheet.onload();
  await tick();
  const scripts = requests.filter(node => node.tag === "script");
  assert.equal(scripts.length, 1);
  assert.equal(scripts[0].src, "/app/" + process.argv[4]);
  run(ctx, process.argv[4]);
  scripts[0].onload();
  await pending;
  await load();
  assert.equal(requests.length, supported ? 3 : 2);
}
automatic("transient").then(()=>automatic("persistent")).then(()=>automatic("404")).then(()=>automatic("timeout")).then(()=>check(true)).then(() => check(false)).then(() => check(true, true))
  .then(()=>existing({},true))
  .then(()=>existing({media:"print"},false))
  .then(()=>existing({disabled:true},false))
  .then(()=>existing({sheet:{disabled:true}},false))
  .then(()=>existing({rel:"preload"},false))
  .then(()=>existing({sheet:null},false))
  .then(()=>existing({},false,true))
  .then(() => process.stdout.write("OK"));
"#,
    )
    .unwrap();
    let result = std::process::Command::new("node")
        .arg(&runner)
        .arg(&entry_file)
        .arg(&lazy.styles[0])
        .arg(&lazy.file_name)
        .output()
        .unwrap();
    assert!(
        result.status.success(),
        "chunk CSS e2e failed: {}",
        String::from_utf8_lossy(&result.stderr)
    );
    assert_eq!(result.stdout, b"OK");
}

#[test]
fn dynamic_imports_cannot_reorder_entry_owned_shared_css() {
    let fs = MemoryFileSystem::from_files([
        ("node_modules/@crab-dev/css/package.json", CRAB_CSS_PKG_JSON),
        ("node_modules/@crab-dev/css/index.js", CRAB_CSS_INDEX),
        (
            "src/shared.js",
            "import { globalStyle } from '@crab-dev/css'; globalStyle`body { color: red; }`;",
        ),
        (
            "src/lazy.js",
            "import './shared.js'; export const lazy = true;",
        ),
        (
            "src/other.js",
            "import { globalStyle } from '@crab-dev/css'; globalStyle`body { color: blue; }`;",
        ),
        (
            "src/b.js",
            "import './other.js'; import './shared.js'; export const b = true;",
        ),
        (
            "src/index.js",
            "import('./lazy.js'); import './b.js'; export const entry = true;",
        ),
    ]);
    let mut bundler = IncrementalBundler::new(Arc::new(fs));
    bundler.enable_css_in_js();
    bundler.enable_css_extraction();
    bundler.enable_code_splitting();
    let out = bundler.build(Path::new("src/index.js"));
    assert!(!out.has_errors(), "{:?}", out.diagnostics);
    let css = out
        .assets
        .iter()
        .find(|asset| asset.is_css)
        .map(|asset| String::from_utf8_lossy(&asset.bytes))
        .expect("entry CSS asset");
    let blue = css.find("color: blue").expect("blue global style");
    let red = css.find("color: red").expect("red shared style");
    assert!(
        blue < red,
        "static evaluation order must be other -> shared: {css}"
    );
}

#[test]
fn css_in_js_runs_in_node_with_correct_class_name() {
    if std::process::Command::new("node")
        .arg("--version")
        .output()
        .is_err()
    {
        eprintln!("node 不可用，跳过 CSS-in-JS e2e");
        return;
    }
    let mut b = IncrementalBundler::new(Arc::new(crab_css_token_fixture()));
    b.enable_css_in_js();
    b.enable_css_extraction();
    let out = b.build(Path::new("src/index.tsx"));
    assert!(!out.has_errors(), "{:?}", out.diagnostics);

    let dir = std::env::temp_dir().join("wake_cij_e2e");
    std::fs::create_dir_all(&dir).unwrap();
    let p = dir.join("bundle.cjs");
    std::fs::write(&p, &out.bundle).unwrap();

    // 默认导出应是类名字符串（运行时零样式计算）
    let script = format!(
        "const r = require({:?}); const v = r.default ?? r; \
         if (typeof v !== 'string' || !v.startsWith('box_')) {{ console.error('got', v); process.exit(2); }} \
         process.stdout.write('OK');",
        p.to_string_lossy()
    );
    let o = std::process::Command::new("node")
        .arg("-e")
        .arg(&script)
        .output()
        .unwrap();
    assert!(
        o.status.success() && o.stdout == b"OK",
        "node 执行失败 status={:?} stderr={}",
        o.status.code(),
        String::from_utf8_lossy(&o.stderr)
    );
}

#[test]
fn css_in_js_cross_module_class_reference() {
    // 跨模块 css 互相引用：base 模块导出一个 css 类，wrap 模块用 `.${base}` 当选择器
    let fs = MemoryFileSystem::from_files([
        ("node_modules/@crab-dev/css/package.json", CRAB_CSS_PKG_JSON),
        ("node_modules/@crab-dev/css/index.js", CRAB_CSS_INDEX),
        (
            "src/base.tsx",
            "import { css } from '@crab-dev/css';\n\
             export const base = css`color: red;`;",
        ),
        (
            "src/index.tsx",
            "import { css } from '@crab-dev/css';\n\
             import { base } from './base.js';\n\
             const wrap = css`.${base} { margin: 4px; }`;\n\
             export default { base, wrap };",
        ),
    ]);
    let mut b = IncrementalBundler::new(Arc::new(fs));
    b.enable_css_in_js();
    b.enable_css_extraction();
    let out = b.build(Path::new("src/index.tsx"));
    assert!(!out.has_errors(), "{:?}", out.diagnostics);
    assert!(
        out.diagnostics.is_empty(),
        "跨模块引用不应报警: {:?}",
        out.diagnostics
    );

    let css = out
        .assets
        .iter()
        .find(|a| a.is_css)
        .map(|a| String::from_utf8(a.bytes.clone()).unwrap())
        .expect("应产出 CSS");

    // 取 base 的类名（来自 base 模块的规则）
    let base_cls = css
        .split('{')
        .find(|s| s.contains("base_"))
        .map(|s| {
            s.rsplit('.')
                .next()
                .unwrap()
                .trim()
                .trim_start_matches('.')
                .to_string()
        })
        .expect("应有 base 类名");
    assert!(base_cls.starts_with("base_"), "{base_cls} / {css}");

    // wrap 的规则应把 base 的类名当作后代选择器
    assert!(
        css.contains(&format!(".{base_cls}{{margin: 4px;}}")),
        "跨模块类名引用未生效\nbase={base_cls}\ncss={css}"
    );
}

/// 跨模块**多层**常量传播：`base → mid → leaf` 三层链，css 插值须能取到最深处的值。
#[test]
fn css_in_js_multi_level_constant_propagation() {
    let fs = MemoryFileSystem::from_files([
        ("node_modules/@crab-dev/css/package.json", CRAB_CSS_PKG_JSON),
        ("node_modules/@crab-dev/css/index.js", CRAB_CSS_INDEX),
        // 第 3 层：最底层的原始常量
        (
            "src/base.js",
            "export const UNIT = 4;\nexport const HUE = 'oklch(0.7 0.1 250)';",
        ),
        // 第 2 层：引用第 3 层，组合出新常量
        (
            "src/mid.js",
            "import { UNIT, HUE } from './base.js';\n\
             export const color = HUE;\n\
             export const pad = `${UNIT}px`;",
        ),
        // 第 1 层：css 插值引用第 2 层（其值又来自第 3 层）
        (
            "src/index.tsx",
            "import { css } from '@crab-dev/css';\n\
             import { color, pad } from './mid.js';\n\
             const box = css`color: ${color}; padding: ${pad};`;\n\
             export default box;",
        ),
    ]);
    let mut b = IncrementalBundler::new(Arc::new(fs));
    b.enable_css_in_js();
    b.enable_css_extraction();
    let out = b.build(Path::new("src/index.tsx"));
    assert!(!out.has_errors(), "{:?}", out.diagnostics);
    assert!(
        out.diagnostics.is_empty(),
        "多层传播不应报警: {:?}",
        out.diagnostics
    );

    let css = out
        .assets
        .iter()
        .find(|a| a.is_css)
        .map(|a| String::from_utf8(a.bytes.clone()).unwrap())
        .expect("应产出 CSS");
    // color 穿过 2 层（index ← mid ← base）
    assert!(
        css.contains("color: oklch(0.7 0.1 250)"),
        "第 3 层常量未传播: {css}"
    );
    // pad 穿过 2 层且在中间模块经过模板字符串计算。
    assert!(css.contains("padding: 4px"), "模板内算式未传播: {css}");
}

/// 一等 `keyframes` 与 `globalStyle` API 的端到端抽取。
#[test]
fn crab_css_keyframes_and_global_style_are_extracted() {
    let fs = MemoryFileSystem::from_files([
        ("node_modules/@crab-dev/css/package.json", CRAB_CSS_PKG_JSON),
        ("node_modules/@crab-dev/css/index.js", CRAB_CSS_INDEX),
        (
            "src/index.tsx",
            "import { css, keyframes, globalStyle } from '@crab-dev/css';\n\
             const spin = keyframes`from { transform: rotate(0deg); } to { transform: rotate(360deg); }`;\n\
             globalStyle`html, body { margin: 0; }`;\n\
             const spinner = css`animation: ${spin} 1s linear infinite;`;\n\
             export default spinner;",
        ),
    ]);
    let mut b = IncrementalBundler::new(Arc::new(fs));
    b.enable_css_in_js();
    b.enable_css_extraction();
    let out = b.build(Path::new("src/index.tsx"));
    assert!(!out.has_errors(), "{:?}", out.diagnostics);

    let css_asset = out.assets.iter().find(|a| a.is_css).expect("应产出 CSS");
    assert!(
        css_asset.unscoped_css_owner_module_ids.is_empty(),
        "explicit Wake CSS-in-JS globalStyle is not an implicit raw CSS import"
    );
    let css = String::from_utf8(css_asset.bytes.clone()).unwrap();

    let animation = css
        .split("@keyframes ")
        .nth(1)
        .and_then(|rest| rest.split('{').next())
        .expect("应产出 keyframes 名称");
    assert!(animation.starts_with("spin_"), "{animation} / {css}");
    assert!(
        css.contains(&format!("animation: {animation} 1s linear infinite")),
        "animation 应引用同一个静态名称: {css}"
    );
    assert!(css.contains("html,body{margin: 0;}"), "{css}");
}

#[test]
fn frozen_token_table_keeps_only_observed_exports() {
    let source = r#"import { defineTokens } from '@crab-dev/css';
export const vars = defineTokens({ "fg": "--fg" });
const token = defineTokens({ fg: `var(${vars["fg"]}, tomato)` });
export default token;"#;
    for (entry, wants_vars, wants_value) in [
        ("import './token.js';", false, false),
        (
            "import {vars} from './token.js'; export const view = vars;",
            true,
            false,
        ),
        (
            "import token from './token.js'; export const view = token;",
            false,
            true,
        ),
        (
            "import * as all from './token.js'; export const view = all;",
            true,
            true,
        ),
    ] {
        let fs = MemoryFileSystem::from_files([
            ("node_modules/@crab-dev/css/package.json", CRAB_CSS_PKG_JSON),
            ("node_modules/@crab-dev/css/index.js", CRAB_CSS_INDEX),
            ("src/token.js", source),
            ("src/index.js", entry),
        ]);
        let mut bundler = IncrementalBundler::new(Arc::new(fs));
        bundler.enable_css_in_js().enable_tree_shaking();
        let out = bundler.build(Path::new("src/index.js"));
        assert!(!out.has_errors(), "{:?}", out.diagnostics);
        assert_eq!(out.bundle.contains("\"--fg\""), wants_vars, "{entry}");
        assert_eq!(out.bundle.contains("tomato"), wants_value, "{entry}");
    }
}

#[test]
fn token_barrel_only_releases_an_unobserved_default_without_other_readers() {
    let source = r#"import { defineTokens } from '@crab-dev/css';
export const vars = defineTokens({ "fg": "--fg" });
const token = defineTokens({ fg: `var(${vars["fg"]}, tomato)` });
export default token;"#;
    let barrel =
        "import token from './token.js'; export {vars} from './token.js'; export default token;";
    for (entry, expected) in [
        (
            "import {vars} from './barrel.js'; export const view = vars;",
            false,
        ),
        (
            "import {vars} from './barrel.js'; import {vars as direct} from './token.js'; export const view = [vars, direct];",
            false,
        ),
        (
            "import token from './barrel.js'; export const view = token;",
            true,
        ),
        (
            "import * as all from './barrel.js'; export const view = all;",
            true,
        ),
        (
            "import {vars} from './barrel.js'; import t from './token.js'; export const view = [vars,t];",
            true,
        ),
    ] {
        let fs = MemoryFileSystem::from_files([
            ("node_modules/@crab-dev/css/package.json", CRAB_CSS_PKG_JSON),
            ("node_modules/@crab-dev/css/index.js", CRAB_CSS_INDEX),
            ("src/token.js", source),
            ("src/barrel.js", barrel),
            ("src/index.js", entry),
        ]);
        let mut bundler = IncrementalBundler::new(Arc::new(fs));
        bundler.enable_css_in_js().enable_tree_shaking();
        let out = bundler.build(Path::new("src/index.js"));
        assert!(!out.has_errors(), "{:?}", out.diagnostics);
        assert_eq!(out.bundle.contains("tomato"), expected, "{entry}");
    }
}

#[test]
fn frozen_token_barrel_restores_default_after_edit_and_preserves_runtime_freezing() {
    let fs = Arc::new(MemoryFileSystem::from_files([
        ("node_modules/@crab-dev/css/package.json", CRAB_CSS_PKG_JSON),
        (
            "node_modules/@crab-dev/css/index.js",
            "export function defineTokens(x) { Object.values(x).forEach(v => typeof v === 'object' && defineTokens(v)); return Object.freeze(x); }",
        ),
        (
            "src/token.js",
            r#"import { defineTokens } from '@crab-dev/css';
export const vars = defineTokens({ "fg": "--fg" });
const token = defineTokens({ colors: { fg: `var(${vars["fg"]}, tomato)` } });
export default token;"#,
        ),
        (
            "src/barrel.js",
            "import token from './token.js'; export {vars} from './token.js'; export default token;",
        ),
    ]));
    let mut bundler = IncrementalBundler::new(fs.clone());
    bundler.enable_css_in_js().enable_tree_shaking();
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("bundle.cjs");
    for view in [false, true, false] {
        fs.insert("src/index.js", if view {
            "import token from './barrel.js'; export const result = [token.colors.fg, Object.isFrozen(token), Object.isFrozen(token.colors)];"
        } else {
            "import {vars} from './barrel.js'; export const result = [vars.fg, Object.isFrozen(vars)];"
        });
        let built = bundler.build(Path::new("src/index.js"));
        assert!(!built.has_errors(), "{:?}", built.diagnostics);
        assert_eq!(built.bundle.contains("tomato"), view);
        std::fs::write(&file, built.bundle).unwrap();
        let expected = if view {
            "['var(--fg, tomato)', true, true]"
        } else {
            "['--fg', true]"
        };
        let script = format!(
            "require('node:assert/strict').deepEqual(require({:?}).result, {expected})",
            file.to_string_lossy()
        );
        let node = std::process::Command::new("node")
            .args(["-e", &script])
            .output()
            .unwrap();
        assert!(
            node.status.success(),
            "{}",
            String::from_utf8_lossy(&node.stderr)
        );
    }
}

#[test]
fn token_paths_union_across_readers_and_bail_out_when_objects_escape() {
    let source = r#"import {defineTokens} from '@crab-dev/css';
export const vars = defineTokens({ a: '--one', b: '--two', c: '--three' });
const token = defineTokens({ root: { a: `var(${vars["a"]})`, b: `var(${vars["b"]})` }, spare: `var(${vars["c"]})` });
export default token;"#;
    let fs = Arc::new(MemoryFileSystem::from_files([
        ("node_modules/@crab-dev/css/package.json", CRAB_CSS_PKG_JSON),
        ("node_modules/@crab-dev/css/index.js", CRAB_CSS_INDEX),
        ("src/token.js", source),
        (
            "src/other.js",
            "import t from './token.js'; export const first = t.root.a;",
        ),
    ]));
    let mut bundler = IncrementalBundler::new(fs.clone());
    bundler.enable_css_in_js().enable_tree_shaking();
    for (expression, full) in [
        ("t.root['b']", false),
        ("t.root[globalThis.key]", true),
        ("Object.keys(t)", true),
        ("t.root", true),
        ("t", true),
        ("t.root.b", false),
    ] {
        fs.insert("src/index.js", format!("import t from './token.js'; import {{first}} from './other.js'; export const result = [first, {expression}];"));
        let output = bundler.build(Path::new("src/index.js"));
        assert!(!output.has_errors(), "{:?}", output.diagnostics);
        assert!(
            output.bundle.contains("--one") && output.bundle.contains("--two"),
            "{expression}"
        );
        assert_eq!(output.bundle.contains("--three"), full, "{expression}");
    }
}

#[test]
fn unused_token_contracts_preserve_imports_and_observed_values() {
    let fs = Arc::new(MemoryFileSystem::from_files([
        ("node_modules/@crab-dev/css/package.json", CRAB_CSS_PKG_JSON),
        ("node_modules/@crab-dev/css/index.js", CRAB_CSS_INDEX),
        (
            "src/palette.js",
            "import {defineTokens} from '@crab-dev/css'; globalThis.paletteReady = true; export const palette = defineTokens({ size: { s: '8px' } });",
        ),
        (
            "src/contracts.js",
            "import {defineTokens} from '@crab-dev/css'; import {palette} from './palette.js'; ; export const sizes = defineTokens({ active: palette.size.s, spare: 'dead-token-contract' });",
        ),
        (
            "src/provider.js",
            "export { sizes } from './contracts.js'; export const size = 'medium';",
        ),
    ]));
    let mut bundler = IncrementalBundler::new(fs.clone());
    bundler.enable_css_in_js().enable_tree_shaking();
    for name in ["size", "sizes", "size"] {
        fs.insert(
            "src/index.js",
            format!("import {{ {name} }} from './provider.js'; export const result = {name};"),
        );
        let out = bundler.build(Path::new("src/index.js"));
        assert!(!out.has_errors(), "{:?}", out.diagnostics);
        assert!(out.bundle.contains("paletteReady"));
        assert_eq!(out.bundle.contains("dead-token-contract"), name == "sizes");
    }
    fs.insert("src/provider.js", "import {sizes} from './contracts.js'; globalThis.value = sizes.spare; export const size = 'medium';");
    let used = bundler.build(Path::new("src/index.js"));
    assert!(!used.has_errors(), "{:?}", used.diagnostics);
    assert!(used.bundle.contains("dead-token-contract"));

    fs.insert(
        "src/provider.js",
        "export {sizes} from './contracts.js'; export const size = 'medium';",
    );
    fs.insert("src/contracts.js", "import {defineTokens} from '@crab-dev/css'; import './provider.js'; export const sizes = defineTokens({ spare: 'cyclic-contract' });");
    let cyclic = bundler.build(Path::new("src/index.js"));
    assert!(!cyclic.has_errors(), "{:?}", cyclic.diagnostics);
    assert!(cyclic.bundle.contains("cyclic-contract"));

    fs.insert("src/contracts.js", "import {defineTokens} from '@crab-dev/css'; export const sizes = defineTokens({ spare: 'local-contract' }); globalThis.object = sizes;");
    let local = bundler.build(Path::new("src/index.js"));
    assert!(!local.has_errors(), "{:?}", local.diagnostics);
    assert!(local.bundle.contains("local-contract"));
}

#[test]
fn global_tokens_follow_default_forwards_and_restore_opaque_uses() {
    let fs = Arc::new(MemoryFileSystem::from_files([
        ("node_modules/@crab-dev/css/package.json", CRAB_CSS_PKG_JSON),
        ("node_modules/@crab-dev/css/index.js", CRAB_CSS_INDEX),
        (
            "src/token.js",
            "import {defineTokens} from '@crab-dev/css'; export const vars = defineTokens({}); const t = defineTokens({ ink: { '10': 'ink10', '20': 'ink20' }, spare: 'extra-color' }); export default t;",
        ),
        (
            "src/barrel.js",
            "import t from './token.js'; export {vars} from './token.js'; export default t;",
        ),
        (
            "src/global.js",
            "import colors from './barrel.js'; export default colors;",
        ),
        (
            "src/other.js",
            "import palette from './barrel.js'; export const ink = palette.ink[10];",
        ),
    ]));
    let mut bundler = IncrementalBundler::new(fs.clone());
    bundler.enable_css_in_js().enable_tree_shaking();
    for (read, full) in [
        ("p.ink[20]", false),
        ("p", true),
        ("Object.keys(p)", true),
        ("p.ink[20]", false),
    ] {
        fs.insert("src/index.js", format!("import p from './global.js'; import {{ink}} from './other.js'; export const result = [ink,{read}];"));
        let out = bundler.build(Path::new("src/index.js"));
        assert!(!out.has_errors(), "{:?}", out.diagnostics);
        assert!(out.bundle.contains("ink10") && out.bundle.contains("ink20"));
        assert_eq!(out.bundle.contains("extra-color"), full, "{read}");
    }
    fs.insert(
        "src/index.js",
        "import * as ns from './global.js'; export const result = ns;",
    );
    let out = bundler.build(Path::new("src/index.js"));
    assert!(!out.has_errors(), "{:?}", out.diagnostics);
    assert!(out.bundle.contains("extra-color"));
}

#[test]
fn global_tokens_ignore_only_proven_dead_contract_reads() {
    let fs = Arc::new(MemoryFileSystem::from_files([
        ("node_modules/@crab-dev/css/package.json", CRAB_CSS_PKG_JSON),
        ("node_modules/@crab-dev/css/index.js", CRAB_CSS_INDEX),
        (
            "src/token.js",
            "import {defineTokens} from '@crab-dev/css'; export const vars = defineTokens({}); const t = defineTokens({ active: 'live-ink', other: 'contract-ink' }); export default t;",
        ),
        (
            "src/global.js",
            "import t from './token.js'; export default t;",
        ),
        (
            "src/contracts.js",
            "import {defineTokens} from '@crab-dev/css'; import p from './global.js'; export const sizes = defineTokens({ color: p.other });",
        ),
        (
            "src/provider.js",
            "export {sizes} from './contracts.js'; export const size = 'medium';",
        ),
    ]));
    let mut bundler = IncrementalBundler::new(fs.clone());
    bundler.enable_css_in_js().enable_tree_shaking();
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("colors.cjs");
    for (name, read) in [
        ("size", "null"),
        ("size", "p.active"),
        ("sizes", "p.active"),
        ("size", "null"),
    ] {
        fs.insert("src/index.js", format!("import p from './global.js'; import {{ {name} }} from './provider.js'; export const result = [{name}, {read}];"));
        let out = bundler.build(Path::new("src/index.js"));
        assert!(!out.has_errors(), "{:?}", out.diagnostics);
        assert_eq!(out.bundle.contains("contract-ink"), name == "sizes");
        assert_eq!(out.bundle.contains("live-ink"), read != "null");
        std::fs::write(&file, out.bundle).unwrap();
        let first = if name == "sizes" {
            "{color:'contract-ink'}"
        } else {
            "'medium'"
        };
        let second = if read == "null" { "null" } else { "'live-ink'" };
        let script = format!(
            "require('node:assert/strict').deepEqual(require({:?}).result, [{first}, {second}])",
            file.to_string_lossy()
        );
        let node = std::process::Command::new("node")
            .args(["-e", &script])
            .output()
            .unwrap();
        assert!(
            node.status.success(),
            "{}",
            String::from_utf8_lossy(&node.stderr)
        );
    }
}

#[test]
fn css_in_js_and_aot_dom_share_a_tsx_module_across_token_edits() {
    let fs = Arc::new(MemoryFileSystem::from_files([
        ("node_modules/@crab-dev/css/package.json", CRAB_CSS_PKG_JSON),
        ("node_modules/@crab-dev/css/index.js", CRAB_CSS_INDEX),
        (
            "node_modules/@crab-dev/aot-dom/index.js",
            "export function useState(){}",
        ),
        (
            "node_modules/@crab-dev/aot-dom/jsx-dev-runtime.js",
            "export function jsxDEV(){}",
        ),
        ("src/token.js", "export const color = 'red';"),
        (
            "src/View.tsx",
            r#"
            import {css as style} from '@crab-dev/css';
            import {useState as state} from '@crab-dev/aot-dom';
            import {color} from './token.js';
            const box = style`color: ${color};`;
            export function View() {
                const [count, write] = state(0);
                return <button className={box} onClick={() => write(count + 1)}>{count}</button>
            }
        "#,
        ),
    ]));
    let create = || {
        let mut b = IncrementalBundler::new(fs.clone());
        b.set_jsx_runtime(true, "@crab-dev/aot-dom")
            .enable_css_in_js()
            .enable_css_extraction()
            .enable_sourcemap();
        b
    };
    let render = |b: &mut IncrementalBundler| {
        let out = b.build(Path::new("src/View.tsx"));
        assert!(!out.has_errors(), "{:?}", out.diagnostics);
        let css = &out.assets.iter().find(|a| a.is_css).unwrap().bytes;
        let css = std::str::from_utf8(css).unwrap();
        let class = css.split_once('{').unwrap().0.trim_start_matches('.');
        assert!(
            class.starts_with("box_") && out.bundle.contains(class),
            "{css}"
        );
        let map = out.entry().source_map.as_deref().unwrap();
        let parsed: serde_json::Value = serde_json::from_str(map).unwrap();
        assert!(
            parsed["names"]
                .as_array()
                .unwrap()
                .contains(&serde_json::json!("count.value"))
        );
        (css.to_owned(), out.bundle.to_string(), map.to_owned())
    };
    let mut warm = create();
    assert!(render(&mut warm).0.contains("color: red"));
    fs.insert("src/token.js", "export const color = 'blue';");
    let updated = render(&mut warm);
    assert!(updated.0.contains("color: blue"));
    assert_eq!(updated, render(&mut create()));
}

#[test]
fn css_in_js_uses_the_same_browser_targets() {
    for extract in [false, true] {
        let fs = crab_css_fixture(
            "import { css } from '@crab-dev/css'; export const box = css`inset: 3px; user-select: none;`;",
        );
        let mut b = IncrementalBundler::new(Arc::new(fs));
        b.enable_css_in_js();
        if extract {
            b.enable_css_extraction();
        }
        b.set_target_env(TargetEnv::new(vec![
            wake_transform_ecma_env::BrowserTarget::new("safari", "13"),
        ]));
        let out = b.build(Path::new("src/index.tsx"));
        assert!(!out.has_errors(), "{:?}", out.diagnostics);
        let css = if extract {
            String::from_utf8(out.assets.iter().find(|a| a.is_css).unwrap().bytes.clone()).unwrap()
        } else {
            out.bundle
        };
        assert!(
            css.contains("top:") && css.contains("-webkit-user-select:"),
            "{css}"
        );
    }
}

#[test]
fn css_in_js_polyfills_only_the_missing_unit() {
    for (extract, split) in [(false, false), (true, false), (false, true), (true, true)] {
        let fs = crab_css_fixture(
            "import { css } from '@crab-dev/css'; export const box = css`height: 50dvh;`;",
        );
        let mut b = IncrementalBundler::new(Arc::new(fs));
        b.enable_css_in_js().enable_minify();
        if split {
            b.enable_code_splitting().set_public_path("/app/");
        }
        if extract {
            b.enable_css_extraction();
        }
        for usage in [false, true, false] {
            b.set_target_env(
                TargetEnv::new(vec![wake_transform_ecma_env::BrowserTarget::new(
                    "safari", "15.3",
                )])
                .with_polyfills(usage),
            );
            let out = b.build(Path::new("src/index.tsx"));
            assert!(!out.has_errors(), "{:?}", out.diagnostics);
            assert_eq!(
                out.bundle.contains("__wake_css_viewport__"),
                usage && !split
            );
            assert_eq!(
                out.bundle.contains("/app/wake-css-viewport-"),
                usage && split
            );
            assert_eq!(
                out.assets
                    .iter()
                    .any(|a| a.file_name.starts_with("wake-css-viewport-")),
                usage && split
            );
            assert!(!out.bundle.contains("__wake_css_has__"));
            if extract {
                let css =
                    String::from_utf8_lossy(&out.assets.iter().find(|a| a.is_css).unwrap().bytes);
                assert_eq!(css.contains("--wake-dvh"), usage, "{css}");
            }
        }
    }
}

#[test]
fn css_helpers_theme_and_variables_follow_barrels_and_incremental_edits() {
    let fs = Arc::new(MemoryFileSystem::from_files([
        ("node_modules/@crab-dev/css/package.json", CRAB_CSS_PKG_JSON),
        ("node_modules/@crab-dev/css/index.js", CRAB_CSS_INDEX),
        (
            "src/theme.ts",
            r#"import { createVar } from '@crab-dev/css';
            const unit=4;
            export function space(n=2){return `${unit*n}px`;}
            export const theme={colors:{accent:createVar('red')}} as const;"#,
        ),
        (
            "src/base.ts",
            "export {space as gap, theme} from './theme.js';",
        ),
        (
            "src/index.tsx",
            r#"import {css} from '@crab-dev/css';
            import {gap,theme} from './base.js';
            export const button=css`padding: ${gap()}; color: ${theme.colors.accent};`;
            export const style={ [theme.colors.accent]: 'green' };"#,
        ),
    ]));
    let mut b = IncrementalBundler::new(fs.clone());
    b.enable_css_in_js();
    b.enable_css_extraction();
    b.enable_tree_shaking();
    let mut keys = Vec::new();
    for (pad, color) in [("8px", "red"), ("12px", "blue")] {
        let out = b.build(Path::new("src/index.tsx"));
        assert!(!out.has_errors(), "{:?}", out.diagnostics);
        let css =
            String::from_utf8(out.assets.iter().find(|a| a.is_css).unwrap().bytes.clone()).unwrap();
        assert!(
            css.contains(pad) && css.contains(&format!(", {color})")),
            "{css}"
        );
        let key = css.split_once("var(").unwrap().1.split(',').next().unwrap();
        assert!(out.bundle.contains(key), "{}", out.bundle);
        keys.push(key.to_owned());
        fs.insert(
            "src/theme.ts",
            r#"import { createVar } from '@crab-dev/css';
            const unit=6;
            export function space(n=2){return `${unit*n}px`;}
            export const theme={colors:{accent:createVar('blue')}} as const;"#,
        );
    }
    assert_eq!(keys[0], keys[1]);
}

#[test]
fn css_sibling_mutation_rejects_a_shared_theme() {
    let fs = MemoryFileSystem::from_files([
        ("node_modules/@crab-dev/css/package.json", CRAB_CSS_PKG_JSON),
        ("node_modules/@crab-dev/css/index.js", CRAB_CSS_INDEX),
        ("src/theme.js", "export const theme={color:'red'};"),
        (
            "src/write.js",
            "import {theme} from './theme.js'; theme.color='blue';",
        ),
        (
            "src/index.js",
            r#"import './write.js'; import {theme} from './theme.js';
            import {css} from '@crab-dev/css';
            export const button=css`color: ${theme.color};`;"#,
        ),
    ]);
    let mut b = IncrementalBundler::new(Arc::new(fs));
    b.enable_css_in_js();
    assert!(b.build(Path::new("src/index.js")).has_errors());
}

#[test]
fn shared_css_uses_generated_classes_and_refreshes_after_global_edits() {
    let fs = Arc::new(crab_css_fixture(
        "export const a=()=>import('./a.js'), b=()=>import('./b.js'), c=()=>import('./c.js');",
    ));
    fs.insert(
        "src/a.js",
        "export {x} from './x.js';export {y} from './y.js';",
    );
    fs.insert("src/b.js", "export {x} from './x.js';");
    fs.insert("src/c.js", "export {y} from './y.js';");
    fs.insert(
        "src/x.js",
        "import {css} from '@crab-dev/css';export const x=css`color:red;&:hover{color:pink;}`;",
    );
    let local = "import {css} from '@crab-dev/css';export const y=css`color:blue;`;";
    fs.insert("src/y.js", local);
    let mut b = IncrementalBundler::new(fs.clone());
    b.enable_css_extraction()
        .enable_css_in_js()
        .enable_code_splitting()
        .enable_minify();
    let entry = Path::new("src/index.tsx");
    let first = b.build(entry);
    assert!(!first.has_errors(), "{:?}", first.diagnostics);
    let shared = |out: &BuildOutput| {
        out.assets
            .iter()
            .filter(|a| a.is_css)
            .map(|a| a.file_name.clone())
            .collect::<Vec<_>>()
    };
    assert_eq!(shared(&first).len(), 1);
    fs.insert("src/y.js",format!("{local} import {{globalStyle}} from '@crab-dev/css';globalStyle`.external_abcdef {{ color: green; }}`;"));
    b.invalidate_paths(&["src/y.js".into()], true);
    let changed = b.build(entry);
    assert!(!changed.has_errors(), "{:?}", changed.diagnostics);
    assert_eq!(shared(&changed).len(), 2);
    fs.insert("src/y.js", local);
    b.invalidate_paths(&["src/y.js".into()], true);
    let restored = b.build(entry);
    assert_eq!(shared(&restored), shared(&first));
}

#[test]
fn css_in_js_reloads_published_variable_metadata() {
    let fs = Arc::new(MemoryFileSystem::from_files([
        ("node_modules/@crab-dev/css/package.json", CRAB_CSS_PKG_JSON),
        ("node_modules/@crab-dev/css/index.js", CRAB_CSS_INDEX),
        (
            "node_modules/tokens/package.json",
            r#"{"type":"module","exports":"./esm/index.mjs","sideEffects":false}"#,
        ),
        (
            "node_modules/tokens/esm/index.mjs",
            "export const color = '--token'; export const plain = '--token'; export const unused = 'UNUSED_TOKEN';",
        ),
        (
            "src/index.js",
            "import {css} from '@crab-dev/css'; import {color, plain} from 'tokens'; export const box = css`color: ${color}; --plain: ${plain};`;",
        ),
    ]));
    let path = "node_modules/tokens/css/index.meta.json";
    let mut session = crate::BuildSession::new(
        fs.clone(),
        crate::BuildOptions {
            css_in_js: true,
            extract_css: true,
            tree_shaking: true,
            ..Default::default()
        },
    );
    let mut render = |metadata: Option<String>| {
        if let Some(source) = metadata {
            fs.insert(path, source);
            session.invalidate_paths(&[path.into()], false);
        }
        let out = session.build_current(crate::BuildRequest::new("src/index.js"));
        assert!(!out.has_errors(), "{:?}", out.diagnostics);
        assert!(!out.bundle.contains("UNUSED_TOKEN"));
        let css = &out.assets.iter().find(|a| a.is_css).unwrap().bytes;
        String::from_utf8(css.clone()).unwrap()
    };
    assert!(render(None).contains("color: --token"));
    for fallback in ["red", "blue"] {
        let metadata = serde_json::json!({
            "version": 1,
            "variables": {"color": {"key": "--token", "fallback": fallback}}
        });
        let css = render(Some(metadata.to_string()));
        assert!(
            css.contains(&format!("color: var(--token, {fallback})")),
            "{css}"
        );
        assert!(css.contains("--plain: --token"), "{css}");
    }
    for invalid in [
        r#"{"version":1,"variables":{"color":{"key":"--other","fallback":"red"}}}"#,
        r#"{"version":2,"variables":{"color":{"key":"--token","fallback":"red"}}}"#,
        "invalid",
    ] {
        assert!(render(Some(invalid.into())).contains("color: --token"));
    }
}

#[test]
fn css_in_js_reloads_nested_metadata_without_trusting_mutated_tokens() {
    let path = "node_modules/tokens/css/colors.meta.json";
    let fs = Arc::new(MemoryFileSystem::from_files([
        ("node_modules/@crab-dev/css/package.json", CRAB_CSS_PKG_JSON),
        ("node_modules/@crab-dev/css/index.js", CRAB_CSS_INDEX),
        (
            "node_modules/tokens/package.json",
            r#"{"type":"module","exports":"./esm/colors.mjs"}"#,
        ),
        (
            "node_modules/tokens/esm/colors.mjs",
            "export const colors = { palette: ['--primary', '--primary'] };",
        ),
        ("src/edit.js", "export {};"),
        (
            "src/index.js",
            r#"import './edit.js';
            import {css} from '@crab-dev/css';
            import {colors} from 'tokens';
            export const box = css`color: ${colors.palette[0]}; --plain: ${colors.palette[1]};`;"#,
        ),
    ]));
    let mut session = crate::BuildSession::new(
        fs.clone(),
        crate::BuildOptions {
            css_in_js: true,
            extract_css: true,
            ..Default::default()
        },
    );
    let request = crate::BuildRequest::new("src/index.js");
    for fallback in ["red", "blue"] {
        let metadata = serde_json::json!({
            "version": 1,
            "variables": {"colors": {"members": {"palette": {"members": {
                "0": {"key": "--primary", "fallback": fallback}
            }}}}}
        });
        fs.insert(path, metadata.to_string());
        session.invalidate_paths(&[path.into()], false);
        let out = session.build_current(request.clone());
        assert!(!out.has_errors(), "{:?}", out.diagnostics);
        let asset = out.assets.iter().find(|a| a.is_css).unwrap();
        let css = std::str::from_utf8(&asset.bytes).unwrap();
        assert!(
            css.contains(&format!("color: var(--primary, {fallback})")),
            "{css}"
        );
        assert!(css.contains("--plain: --primary"), "{css}");
    }
    fs.insert(
        "src/edit.js",
        "import {colors} from 'tokens'; colors.palette[0]='green';",
    );
    session.invalidate_paths(&["src/edit.js".into()], true);
    assert!(session.build_current(request).has_errors());
}

#[test]
fn p1_css_prunes_only_unobserved_templates() {
    let fs = crab_css_fixture("import {used} from './styles.js'; export const result=used;");
    fs.insert("src/styles.js","import {css, globalStyle, keyframes} from '@crab-dev/css'; const pulse=keyframes`from {opacity:0;} to {opacity:1;}`; export const used=css`animation: ${pulse} 1s; color: green;`; export const unused=css`color: rebeccapurple;`; globalStyle`body {margin:0;}`;");
    let mut b = IncrementalBundler::new(Arc::new(fs));
    b.enable_css_in_js()
        .enable_css_extraction()
        .enable_tree_shaking()
        .enable_minify();
    let out = b.build(Path::new("src/index.tsx"));
    assert!(!out.has_errors(), "{:?}", out.diagnostics);
    let text = String::from_utf8_lossy(&out.assets[0].bytes);
    assert!(
        text.contains("green")
            && text.contains("body")
            && text.contains("@keyframes")
            && !text.contains("rebeccapurple"),
        "{text}"
    );
}

#[test]
fn p1_css_subpath_legacy_fallback_and_metadata_edits() {
    let fs = Arc::new(crab_css_fixture(
        "import {css} from '@crab-dev/css'; import {accent} from './barrel.js'; export const text=css`color: ${accent};`;",
    ));
    fs.insert(
        "src/barrel.js",
        "export {surface as accent} from '@demo/button/tokens';",
    );
    fs.insert("node_modules/@demo/button/package.json",r#"{"name":"@demo/button","type":"module","exports":{"./tokens":{"import":"./esm/_wake/src/token.mjs"}}}"#);
    fs.insert(
        "node_modules/@demo/button/esm/_wake/src/token.mjs",
        "export const surface='--surface';",
    );
    let path = "node_modules/@demo/button/css/index.meta.json";
    let dir = tempfile::tempdir().unwrap();
    let options = crate::BuildOptions {
        css_in_js: true,
        extract_css: true,
        tree_shaking: true,
        minify: true,
        persistent_cache: Some(dir.path().join("cache.bin")),
        ..Default::default()
    };
    let mut session = crate::BuildSession::new(fs.clone(), options.clone());
    let mut first_url = None;
    for (i, color) in ["red", "blue", "red", "green"].into_iter().enumerate() {
        let fallback = format!("var(--brand, var(--base, {color}))");
        fs.insert(path,serde_json::json!({"version":1,"variables":{"surface":{"key":"--surface","fallback":fallback}}}).to_string());
        if i == 3 {
            drop(session);
            session = crate::BuildSession::new(fs.clone(), options.clone());
        } else {
            session.invalidate_paths(&[path.into()], false);
        }
        let out = session.build_current(crate::BuildRequest::new("src/index.tsx"));
        assert!(!out.has_errors(), "{:?}", out.diagnostics);
        let url = &out.assets[0].file_name;
        assert_eq!(
            first_url.get_or_insert_with(|| url.clone()) == url,
            color == "red"
        );
        let css = String::from_utf8_lossy(&out.assets[0].bytes);
        assert!(
            css.contains(&format!("var(--surface,var(--brand,var(--base,{color})))")),
            "{css}"
        );
    }
}

#[test]
fn p1_css_traces_template_dependencies_and_drops_orphan_animations() {
    let fs = crab_css_fixture("import {active} from './styles.js'; export const result=active;");
    fs.insert(
        "src/styles.js",
        r#"import {css,keyframes} from '@crab-dev/css';
 const faded=keyframes`from {opacity:0} to {opacity:1}`;
 const activeMotion=keyframes`from {left:0} to {left:10px}`;
 export const base=css`animation:${activeMotion} 1s; color:green;`;
 export const active=css`& .${base}{ color:blue; }`;
 export const unused=css`animation:${faded} 1s; color:purple;`;"#,
    );
    let mut b = IncrementalBundler::new(Arc::new(fs));
    b.enable_css_in_js()
        .enable_css_extraction()
        .enable_tree_shaking()
        .enable_minify();
    let out = b.build(Path::new("src/index.tsx"));
    assert!(!out.has_errors(), "{:?}", out.diagnostics);
    let text = String::from_utf8_lossy(&out.assets[0].bytes);
    assert!(
        text.contains("green")
            && text.contains("blue")
            && text.contains("activeMotion")
            && !text.contains("purple")
            && !text.contains("faded"),
        "{text}"
    );
}

#[test]
fn p1_css_namespace_lookup_preserves_all_public_styles() {
    let fs = crab_css_fixture(
        "import * as styles from './styles.js'; export const result=styles[globalThis.theme];",
    );
    fs.insert(
        "src/styles.js",
        r#"
        import {css, keyframes, globalStyle} from '@crab-dev/css';
        const pulse=keyframes`from {opacity:0;} to {opacity:1;}`;
        globalStyle`body {animation: ${pulse} 1s;}`;
        export const light=css`color:white;`;
        export const dark=css`color:black;`;
    "#,
    );
    let mut b = IncrementalBundler::new(Arc::new(fs));
    b.enable_css_in_js()
        .enable_css_extraction()
        .enable_tree_shaking()
        .enable_minify();
    let out = b.build(Path::new("src/index.tsx"));
    assert!(!out.has_errors(), "{:?}", out.diagnostics);
    let css = String::from_utf8_lossy(&out.assets[0].bytes);
    for fragment in ["white", "black", "body", "@keyframes"] {
        assert!(css.contains(fragment), "{css}");
    }
}

#[test]
fn p1_css_subpath_uses_module_record_even_in_nested_dist_directory() {
    let fs = crab_css_fixture(
        "import {css} from '@crab-dev/css'; import {accent} from '@demo/button/tokens'; export const result=css`color:${accent};`;",
    );
    fs.insert("node_modules/@demo/button/package.json", r#"{"name":"@demo/button","type":"module","exports":{"./tokens":"./esm/_wake/src/dist/colors.mjs"}}"#);
    fs.insert(
        "node_modules/@demo/button/esm/_wake/src/dist/colors.mjs",
        "export const accent='--same';",
    );
    fs.insert(
        "node_modules/@demo/button/css/index.meta.json",
        r#"{
        "version":1,
        "variables":{"accent":{"key":"--same","fallback":"red"}},
        "modules":{"_wake/src/dist/colors.mjs":{"accent":{"key":"--same","fallback":"blue"}}}
    }"#,
    );
    let mut b = IncrementalBundler::new(Arc::new(fs));
    b.enable_css_in_js()
        .enable_css_extraction()
        .enable_tree_shaking()
        .enable_minify();
    let out = b.build(Path::new("src/index.tsx"));
    assert!(!out.has_errors(), "{:?}", out.diagnostics);
    let css = String::from_utf8_lossy(&out.assets[0].bytes);
    assert!(css.contains("var(--same,blue)"), "{css}");
}

#[test]
fn module_styles_retain_inlined_keyframes() {
    let fs = MemoryFileSystem::from_files([
        ("node_modules/@crab-dev/css/package.json", CRAB_CSS_PKG_JSON),
        ("node_modules/@crab-dev/css/index.js", CRAB_CSS_INDEX),
        (
            "src/package.json",
            r#"{"name":"@crab-dev/rc-spin","sideEffects":false}"#,
        ),
        (
            "src/animation.ts",
            "import {keyframes} from '@crab-dev/css'; export const spin = keyframes`from{opacity:0}to{opacity:1}`;",
        ),
        (
            "src/index.ts",
            "import {css} from '@crab-dev/css'; import {spin} from './animation'; export const indicator = css`animation:${spin} 1s linear;`;",
        ),
    ]);
    let mut b = IncrementalBundler::new(Arc::new(fs));
    b.enable_css_in_js()
        .enable_tree_shaking()
        .enable_minify()
        .enable_dead_module_elimination()
        .enable_css_extraction();
    let out = b.build(Path::new("src/index.ts"));
    assert!(!out.has_errors(), "{:?}", out.diagnostics);
    let css = out
        .assets
        .iter()
        .filter(|a| a.is_css)
        .map(|a| String::from_utf8_lossy(&a.bytes))
        .collect::<String>();
    assert!(
        css.contains("@keyframes") && css.contains("animation:"),
        "{css}"
    );
}
