use super::*;
use wake_common::MemoryFileSystem;

#[test]
fn stable_asset_names_keep_the_sha256_prefix() {
    assert_eq!(
        output_asset_name(Path::new("sample.css"), b"hello", true),
        "sample.2cf24dba5fb0a30e26e83b2ac5b9e29e.css"
    );
}

/// 用内存 FS 走**真实** [`load_source`] 路径加载一个 CSS 文件（dev 形态：不抽取、全内联）。
fn load_css(files: impl IntoIterator<Item = (&'static str, &'static str)>, path: &str) -> Loaded {
    let fs = MemoryFileSystem::from_files(files);
    load_source(&fs, Path::new(path), &LoadOptions::default()).expect("load")
}

#[test]
fn css_import_becomes_js_import() {
    let js = load_css(
        [("a.css", "@import \"./reset.css\";\n.a { color: red; }")],
        "a.css",
    )
    .source;
    assert!(js.contains("import \"./reset.css\";"));
    assert!(js.contains(".a { color: red; }"));
    assert!(js.contains("document.createElement(\"style\")"));
}

#[test]
fn css_module_names_ignore_platform_path_syntax() {
    let fs = MemoryFileSystem::new();
    let source = ".button { color: red; }";
    let windows = prepare_css(
        &fs,
        Path::new(r"\\?\C:\proj\src\button.module.css"),
        source,
        &LoadOptions::default(),
    );
    let slash = prepare_css(
        &fs,
        Path::new("C:/proj/src/button.module.css"),
        source,
        &LoadOptions::default(),
    );
    assert_eq!(windows.exports, slash.exports);
    assert_eq!(windows.code, slash.code);
}

#[test]
fn package_jsx_entry_is_never_replaced_by_a_renderer_shim() {
    let fs = MemoryFileSystem::from_files([
        (
            "node_modules/@example/jsx/package.json",
            r#"{"name":"@example/jsx"}"#,
        ),
        (
            "node_modules/@example/jsx/jsx-dev-runtime.js",
            "exports.jsxDEV = original;",
        ),
    ]);
    {
        let loaded = load_source(
            &fs,
            Path::new("node_modules/@example/jsx/jsx-dev-runtime.js"),
            &LoadOptions::default(),
        )
        .unwrap();
        assert_eq!(loaded.source.as_ref(), "exports.jsxDEV = original;");
    }
}

#[test]
fn crab_component_entry_auto_imports_its_style() {
    let fs = MemoryFileSystem::from_files([
        (
            "node_modules/@crab-dev/rc-alert/package.json",
            r#"{"name":"@crab-dev/rc-alert"}"#,
        ),
        (
            "node_modules/@crab-dev/rc-alert/esm/index.mjs",
            "export default function Alert() {}",
        ),
        (
            "node_modules/@crab-dev/rc-alert/css/index.css",
            ".rc-alert { display: flex; }",
        ),
    ]);
    let loaded = load_source(
        &fs,
        Path::new("node_modules/@crab-dev/rc-alert/esm/index.mjs"),
        &LoadOptions::default(),
    )
    .expect("load");
    assert!(
        loaded.source.ends_with("import \"../css/index.css\";\n"),
        "{}",
        loaded.source
    );
}

#[test]
fn crab_component_public_entry_keeps_legacy_runtime_source_byte_for_byte() {
    let esm_source = r#"import { cx } from '@linaria/core';
export { cx as forwarded } from "@linaria/core";
const cjs = require('@linaria/core');
const stringBait = '@linaria/core';
const templateBait = `@linaria/core`;
const regexBait = /@linaria\/core/;
// '@linaria/core' must remain a comment.
export default cx('alert', cjs('ready'));"#;
    let cjs_source = r#"const { cx } = require("@linaria/core");
const bait = "@linaria/core";
module.exports = cx('alert', bait);"#;
    let fs = MemoryFileSystem::from_files([
        (
            "node_modules/@crab-dev/rc-alert/package.json",
            r#"{"name":"@crab-dev/rc-alert"}"#,
        ),
        ("node_modules/@crab-dev/rc-alert/esm/index.mjs", esm_source),
        ("node_modules/@crab-dev/rc-alert/cjs/index.cjs", cjs_source),
        (
            "node_modules/@crab-dev/rc-alert/css/index.css",
            ".rc-alert {}",
        ),
    ]);

    for (path, original) in [
        ("node_modules/@crab-dev/rc-alert/esm/index.mjs", esm_source),
        ("node_modules/@crab-dev/rc-alert/cjs/index.cjs", cjs_source),
    ] {
        let loaded = load_source(&fs, Path::new(path), &LoadOptions::default()).expect("load");
        assert_eq!(
            loaded.source.as_ref(),
            format!("{original}\nimport \"../css/index.css\";\n"),
            "loader may only append the existing style dependency for {path}"
        );
    }

    let ordinary = MemoryFileSystem::from_files([(
        "src/index.js",
        "import { cx } from '@linaria/core'; export default cx('app');",
    )]);
    let loaded = load_source(
        &ordinary,
        Path::new("src/index.js"),
        &LoadOptions::default(),
    )
    .expect("ordinary source load");
    assert_eq!(
        loaded.source.as_ref(),
        "import { cx } from '@linaria/core'; export default cx('app');"
    );
}

#[test]
fn crab_component_workspace_pnp_virtual_and_zip_entries_auto_import_their_styles() {
    for root in [
        "components/alert-implementation",
        ".yarn/__virtual__/rc-alert/1/components/rc-alert",
        ".yarn/unplugged/rc-alert/node_modules/@crab-dev/rc-alert",
        ".yarn/cache/rc-alert.zip/node_modules/@crab-dev/rc-alert",
    ] {
        let fs = MemoryFileSystem::from_files([
            (
                format!("{root}/package.json"),
                r#"{"name":"@crab-dev/rc-alert"}"#.to_string(),
            ),
            (
                format!("{root}/esm/index.mjs"),
                "export default function Alert() {}".to_string(),
            ),
            (
                format!("{root}/css/index.css"),
                ".rc-alert { display: flex; }".to_string(),
            ),
        ]);
        let entry = format!("{root}/esm/index.mjs");
        assert_eq!(
            wake_transform_auto_import_style::crab_component_package_dir(&fs, Path::new(&entry)),
            Some(Path::new(root)),
            "manifest identity must not depend on installation layout"
        );
        let loaded = load_source(&fs, Path::new(&entry), &LoadOptions::default()).expect("load");
        assert!(
            loaded.source.ends_with("import \"../css/index.css\";\n"),
            "{root}: {}",
            loaded.source
        );
    }
}

#[test]
fn crab_component_only_accepts_supported_public_entry_shapes() {
    for (entry, expected_style) in [
        ("index.js", "./css/index.css"),
        ("index.mjs", "./css/index.css"),
        ("index.cjs", "./css/index.css"),
        ("esm/index.js", "../css/index.css"),
        ("esm/index.mjs", "../css/index.css"),
        ("esm/index.cjs", "../css/index.css"),
        ("cjs/index.js", "../css/index.css"),
        ("cjs/index.mjs", "../css/index.css"),
        ("cjs/index.cjs", "../css/index.css"),
    ] {
        let root = "packages/component-source";
        let fs = MemoryFileSystem::from_files([
            (
                format!("{root}/package.json"),
                r#"{"name":"@crab-dev/rc-alert"}"#.to_string(),
            ),
            (
                format!("{root}/{entry}"),
                "export const Alert = 1;".to_string(),
            ),
            (format!("{root}/css/index.css"), ".rc-alert {}".to_string()),
        ]);
        let loaded = load_source(
            &fs,
            Path::new(&format!("{root}/{entry}")),
            &LoadOptions::default(),
        )
        .expect("load");
        assert!(
            loaded
                .source
                .ends_with(&format!("import \"{expected_style}\";\n")),
            "{entry}: {}",
            loaded.source
        );
    }

    let fs = MemoryFileSystem::from_files([
        (
            "packages/component-source/package.json",
            r#"{"name":"@crab-dev/rc-alert"}"#,
        ),
        (
            "packages/component-source/dist/esm/index.mjs",
            "export const Alert = 1;",
        ),
        ("packages/component-source/css/index.css", ".rc-alert {}"),
    ]);
    let loaded = load_source(
        &fs,
        Path::new("packages/component-source/dist/esm/index.mjs"),
        &LoadOptions::default(),
    )
    .expect("load");
    assert!(!loaded.source.contains("css/index.css"));
}

#[test]
fn auto_style_rejects_workspace_package_with_non_crab_manifest() {
    let fs = MemoryFileSystem::from_files([
        (
            "components/rc-alert/package.json",
            r#"{"name":"example-rc-alert"}"#,
        ),
        (
            "components/rc-alert/esm/index.mjs",
            "export default function Alert() {}",
        ),
        (
            "components/rc-alert/css/index.css",
            ".rc-alert { display: flex; }",
        ),
    ]);
    let loaded = load_source(
        &fs,
        Path::new("components/rc-alert/esm/index.mjs"),
        &LoadOptions::default(),
    )
    .expect("load");
    assert!(
        !loaded.source.contains("css/index.css"),
        "{}",
        loaded.source
    );
}

#[test]
fn auto_style_ignores_non_entry_and_missing_css() {
    let fs = MemoryFileSystem::from_files([
        (
            "node_modules/@crab-dev/rc-alert/package.json",
            r#"{"name":"@crab-dev/rc-alert"}"#,
        ),
        (
            "node_modules/@crab-dev/rc-button/package.json",
            r#"{"name":"@crab-dev/rc-button"}"#,
        ),
        (
            "node_modules/@crab-dev/rc-alert/esm/internal.mjs",
            "export const value = 1;",
        ),
        (
            "node_modules/@crab-dev/rc-button/esm/index.mjs",
            "export default function Button() {}",
        ),
        (
            "node_modules/@crab-dev/rc-alert/css/index.css",
            ".rc-alert {}",
        ),
    ]);
    for path in [
        "node_modules/@crab-dev/rc-alert/esm/internal.mjs",
        "node_modules/@crab-dev/rc-button/esm/index.mjs",
    ] {
        let loaded = load_source(&fs, Path::new(path), &LoadOptions::default()).expect("load");
        assert!(!loaded.source.contains("css/index.css"), "{path}");
    }
}

#[test]
fn bare_css_import_gets_relative_prefix() {
    let js = load_css([("a.css", "@import \"base.css\";\nbody{}")], "a.css").source;
    assert!(js.contains("import \"./base.css\";"));
}

#[test]
fn external_import_stays_in_css() {
    let js = load_css(
        [("a.css", "@import \"https://fonts.example/x.css\";\nbody{}")],
        "a.css",
    )
    .source;
    assert!(!js.contains("import \"https"));
    assert!(js.contains("@import \\\"https://fonts.example/x.css\\\";"));
}

#[test]
fn css_url_inlines_local_asset() {
    // 字体与图片的**主要**引用方式是 CSS，不是 JS import。
    let loaded = load_css(
        [
            (
                "s/a.css",
                "@font-face{src:url(\"./f.woff2\") format(\"woff2\"),url(../img/g.woff) format(\"woff\")}\
                     .h{background:url(./bg.png)}",
            ),
            ("s/f.woff2", "FONTBYTES"),
            ("img/g.woff", "OLDFONT"),
            ("s/bg.png", "PNGBYTES"),
        ],
        "s/a.css",
    );
    let css = loaded.source;
    // 三处都被换成 data URI，且 MIME 按各自扩展名。
    assert!(css.contains("data:font/woff2;base64,"), "{css}");
    assert!(css.contains("data:font/woff;base64,"), "{css}");
    assert!(css.contains("data:image/png;base64,"), "{css}");
    // 原相对路径不复存在（否则产物里是死链）。
    assert!(!css.contains("./f.woff2"), "{css}");
    assert!(!css.contains("../img/g.woff"), "{css}");
    // `format(...)` 不受影响。
    assert!(css.contains("format(\\\"woff2\\\")"), "{css}");
    // 全内联（默认阈值 usize::MAX）→ 无独立产物。
    assert!(loaded.assets.is_empty());
}

#[test]
fn css_url_emits_separate_file_over_limit() {
    let fs = MemoryFileSystem::from_files([
        ("s/a.css", ".h{background:url(./big.png)}"),
        ("s/big.png", "0123456789"),
    ]);
    let opts = LoadOptions {
        asset_inline_limit: 4,
        public_path: "/static/".to_string(),
        ..LoadOptions::default()
    };
    let loaded = load_source(&fs, Path::new("s/a.css"), &opts).expect("load");
    assert_eq!(loaded.assets.len(), 1, "超阈值应产出独立文件");
    let (name, bytes) = &loaded.assets[0];
    assert!(name.starts_with("big.") && name.ends_with(".png"), "{name}");
    assert_eq!(bytes, b"0123456789");
    // CSS 里的 url 换成带 publicPath 前缀的最终 URL。
    assert!(
        loaded.source.contains(&format!("/static/{name}")),
        "{}",
        loaded.source
    );
}

#[test]
fn css_url_leaves_non_local_references_alone() {
    // 反例：这些都不该被改写——改写 `#gradient` 会直接破坏 SVG 渲染。
    let src = ".a{background:url(data:image/gif;base64,R0lGOD)}\
                   .b{background:url(https://cdn.example/x.png)}\
                   .c{background:url(//cdn.example/y.png)}\
                   .d{filter:url(#blur)}\
                   .e{background:url(/site/abs.png)}";
    let css = load_css([("a.css", src)], "a.css").source;
    for kept in [
        "data:image/gif;base64,R0lGOD",
        "https://cdn.example/x.png",
        "//cdn.example/y.png",
        "#blur",
        "/site/abs.png",
    ] {
        assert!(css.contains(kept), "{kept} 不应被改写:\n{css}");
    }
}

#[test]
fn css_url_missing_file_is_left_untouched() {
    // 读不到的引用原样保留——一处写错的 url 不该让整个构建失败。
    let css = load_css([("a.css", ".a{background:url(./nope.png)}")], "a.css").source;
    assert!(css.contains("./nope.png"), "{css}");
}

#[test]
fn css_url_strips_query_and_fragment_for_lookup() {
    // 字体的 `?#iefix` / SVG 字体的 `#name`：解析时去掉，发文件 URL 时带回。
    let fs = MemoryFileSystem::from_files([
        (
            "a.css",
            "@font-face{src:url(./f.eot?#iefix) format(\"eot\")}",
        ),
        ("f.eot", "0123456789"),
    ]);
    let opts = LoadOptions {
        asset_inline_limit: 4,
        ..LoadOptions::default()
    };
    let loaded = load_source(&fs, Path::new("a.css"), &opts).expect("load");
    assert_eq!(loaded.assets.len(), 1);
    assert!(loaded.source.contains("?#iefix"), "{}", loaded.source);
}

#[test]
fn css_module_urls_are_rewritten_too() {
    // `.module.css` 的 url 此前连位置都不记录，是比普通 CSS 更差的一档。
    let loaded = load_css(
        [
            ("s/a.module.css", ".hero{background:url(./bg.png)}"),
            ("s/bg.png", "PNGBYTES"),
        ],
        "s/a.module.css",
    );
    assert!(
        loaded.source.contains("data:image/png;base64,"),
        "{}",
        loaded.source
    );
    // 作用域化仍然生效，且导出映射还在。
    assert!(loaded.source.contains("hero_"), "{}", loaded.source);
    assert!(
        loaded.source.contains("export default {"),
        "{}",
        loaded.source
    );
}

#[test]
fn local_css_url_classification() {
    for local in ["./a.png", "../a.png", "a.png", "img/a.png", "a.png?v=1"] {
        assert!(is_local_css_url(local), "{local} 应视为本地资源");
    }
    for external in [
        "",
        "#frag",
        "/abs.png",
        "data:image/png;base64,AA",
        "http://x/a.png",
        "https://x/a.png",
        "//x/a.png",
        "blob:abc",
    ] {
        assert!(!is_local_css_url(external), "{external} 不应视为本地资源");
    }
}

#[test]
fn url_suffix_split() {
    assert_eq!(split_url_suffix("./f.eot?#iefix"), ("./f.eot", "?#iefix"));
    assert_eq!(split_url_suffix("./f.svg#name"), ("./f.svg", "#name"));
    assert_eq!(split_url_suffix("./f.woff2"), ("./f.woff2", ""));
}

#[test]
fn escapes_newlines_and_quotes() {
    let mut s = String::new();
    push_js_string(&mut s, "a\n\"b\"\t\\c");
    assert_eq!(s, "\"a\\n\\\"b\\\"\\t\\\\c\"");
}

#[test]
fn css_extensions_detected() {
    assert!(is_css_path(Path::new("a.css")));
    assert!(is_css_path(Path::new("a.module.css")));
    assert!(!is_css_path(Path::new("a.scss")), "预处理器源不再当作 CSS");
    assert!(is_css_preprocessor_path(Path::new("a.scss")));
    assert!(is_css_preprocessor_path(Path::new("a.less")));
    assert!(!is_css_preprocessor_path(Path::new("a.css")));
    assert!(!is_css_path(Path::new("a.js")));
}

#[test]
fn json_becomes_default_export() {
    let js = json_to_js_module("{ \"a\": 1, \"b\": [2, 3] }");
    assert_eq!(js, "export default { \"a\": 1, \"b\": [2, 3] };\n");
    assert_eq!(json_to_js_module("  "), "export default null;\n");
}

#[test]
fn raw_becomes_default_export_string() {
    let js = raw_to_js_module("line1\n\"quoted\"\tend");
    assert_eq!(js, "export default \"line1\\n\\\"quoted\\\"\\tend\";\n");
    assert!(is_raw_path(Path::new("shader.raw")));
    assert!(!is_raw_path(Path::new("x.css")));
}

#[test]
fn base64_matches_reference() {
    // RFC 4648 测试向量。
    assert_eq!(base64(b""), "");
    assert_eq!(base64(b"f"), "Zg==");
    assert_eq!(base64(b"fo"), "Zm8=");
    assert_eq!(base64(b"foo"), "Zm9v");
    assert_eq!(base64(b"foob"), "Zm9vYg==");
    assert_eq!(base64(b"fooba"), "Zm9vYmE=");
    assert_eq!(base64(b"foobar"), "Zm9vYmFy");
}

#[test]
fn asset_inlines_as_data_uri() {
    let js = asset_to_js_module(Path::new("logo.png"), &[1, 2, 3]);
    assert!(js.starts_with("export default \"data:image/png;base64,"));
    assert!(js.contains(&base64(&[1, 2, 3])));
}

#[test]
fn mime_lookup() {
    assert_eq!(mime_for(Path::new("a.svg")), "image/svg+xml");
    assert_eq!(mime_for(Path::new("a.woff2")), "font/woff2");
    assert_eq!(mime_for(Path::new("a.xyz")), "application/octet-stream");
}
