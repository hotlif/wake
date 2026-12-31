//! # 非 JS 资源 loader —— 把 CSS / JSON / 静态资源转成 JS 模块源码
//!
//! DESIGN §8：CSS 与静态资源不是 JS，但打包器只认 JS 模块。策略与 css-loader / Vite 一致：
//! **把它们「翻译」成一段 JS 模块源码**，再走完全相同的 parse → link → codegen 管线——
//! 引擎、codegen、linker 零改动。CSS 的 `@import` 翻译成 ESM `import`（进模块图去重排序）。
//!
//! 两种形态由 [`LoadOptions`] 切换：
//! - **dev**：样式经运行时 `<style>` 注入，整页 Live Reload 后重新求值；资源一律内联 base64；
//! - **prod**（`extract_css`）：CSS 文本经 [`Loaded::css`] 带出聚合为独立 `.css`，
//!   超过 `asset_inline_limit` 的资源写为带内容 hash 的独立产物。
//!
//! **CSS 里的 `url()` 与 JS `import` 走同一套资源策略**（见 [`prepare_css`]）——字体与图片
//! 的主要引用方式是 `@font-face` / `background-image` 而非 JS import，不改写就是产物死链。

use std::path::Path;

use wake_common::FileSystem;
use wake_ecma_ast::SourceType;

use crate::path_to_slash;

/// 加载选项（prod/dev 差异，WAKE-COMPATIBILITY §M3）。
pub(crate) struct LoadOptions {
    pub dependency_resolver: Option<(
        std::sync::Arc<wake_resolver::Resolver>,
        crate::BuildPlatform,
    )>,
    pub browser_polyfills: Option<bool>,
    pub auto_import_style: crate::AutoImportStyle,
    #[cfg(not(all(target_arch = "wasm32", target_os = "unknown")))]
    pub css_env: wake_transform_css_env::CssEnv,
    pub css_polyfills: wake_transform_css_polyfill::CssPolyfills,
    pub stable_assets: bool,
    pub grouped_assets: bool,
    pub project_root: Option<std::path::PathBuf>,
    /// prod CSS 抽取：CSS 模块不再运行时注入 `<style>`，CSS 文本经 [`Loaded::css`] 带出聚合为 `.css`。
    pub extract_css: bool,
    /// 资源内联字节上限：`> limit` 的资源写为独立文件（模块导出其 URL）；`<= limit` 内联 base64。
    /// `usize::MAX` = 全内联（dev / 默认，行为与阈值接入前一致）。
    pub asset_inline_limit: usize,
    /// 资源 URL 的 `publicPath` 前缀（如 `/` 或 `/app/`）。
    pub public_path: String,
}

impl Default for LoadOptions {
    fn default() -> LoadOptions {
        LoadOptions {
            dependency_resolver: None,
            browser_polyfills: None,
            auto_import_style: Default::default(),
            #[cfg(not(all(target_arch = "wasm32", target_os = "unknown")))]
            css_env: Default::default(),
            css_polyfills: Default::default(),
            stable_assets: false,
            grouped_assets: false,
            project_root: None,
            extract_css: false,
            asset_inline_limit: usize::MAX,
            public_path: "/".to_string(),
        }
    }
}

/// 一次加载结果：JS 模块源码 + 源类型 + 可选带外产物。
#[derive(Clone)]
pub(crate) struct Loaded {
    pub associated_style: Option<String>,
    pub css_warnings: Box<[wake_common::Diagnostic]>,
    pub source: std::sync::Arc<str>,
    pub source_type: SourceType,
    /// 超阈值资源独立产物：`(文件名, 字节)`。
    ///
    /// 一个 CSS 模块可以引出**多个**资源（`@font-face` 的 fallback 链、多张背景图），
    /// 故是 `Vec` 而非单个。
    pub assets: Vec<(String, Vec<u8>)>,
    /// prod 抽取的 CSS 文本（供聚合为 `.css`）。
    pub css: Option<String>,
    pub local_classes: Option<std::sync::Arc<Vec<String>>>,
}

/// 读取并「加载」一个模块为 JS 源码 + 源类型（可能附带带外产物）。
///
/// 非 JS 资源在此翻译为等价 JS 模块（DESIGN §8），JS/TS/JSX 原样返回并据扩展名定源类型。
/// 二进制资源（图片/字体）走 `read`（字节）：超阈值写独立文件、模块导出 URL；否则内联 base64。
/// CSS 在 `extract_css` 下不注入 `<style>`、CSS 文本带出（供聚合 `.css`）。
pub(crate) fn load_source(
    fs: &dyn FileSystem,
    path: &Path,
    opts: &LoadOptions,
) -> std::io::Result<Loaded> {
    let _progress = wake_common::progress::task("read", || path.display().to_string());
    if is_asset_path(path) {
        let bytes = fs.read(path)?;
        #[cfg(feature = "stage-profile")]
        crate::work::read_bytes(bytes.len());

        if bytes.len() > opts.asset_inline_limit {
            // 超阈值：独立产物 + 模块导出 URL（`publicPath` + hash 文件名）。
            let name = group_asset(
                output_asset_name(path, &bytes, opts.stable_assets),
                opts.grouped_assets,
            );
            let url = join_public_path(&opts.public_path, &name);
            let mut source = String::from("export default ");
            push_js_string(&mut source, &url);
            source.push_str(";\n");
            Ok(Loaded {
                associated_style: None,
                css_warnings: Default::default(),
                source: source.into(),
                source_type: SourceType::Module,
                assets: vec![(name, bytes)],
                css: None,
                local_classes: None,
            })
        } else {
            Ok(Loaded {
                associated_style: None,
                css_warnings: Default::default(),
                source: asset_to_js_module(path, &bytes).into(),
                source_type: SourceType::Module,
                assets: Vec::new(),
                css: None,
                local_classes: None,
            })
        }
    } else if is_css_preprocessor_path(path) {
        // 需要预处理器的样式源：明确拒绝，而不是当普通 CSS 透传。
        let ext = path.extension().and_then(|e| e.to_str()).unwrap_or("");
        Err(std::io::Error::new(
            std::io::ErrorKind::Unsupported,
            format!(
                "wake 不内置 Sass/Less 预处理器，无法编译 `.{ext}`；请改用原生 CSS（`.css`），或先用 sass/less CLI 预编译为 `.css` 再导入"
            ),
        ))
    } else {
        let text = fs.read_source(path)?;
        #[cfg(feature = "stage-profile")]
        crate::work::read_bytes(text.len());

        if is_css_path(path) {
            // CSS 里的 `url()`（`@font-face` 的字体、`background-image` 的图片）先落地为真实
            // 产物并改写 URL——dev/prod、普通 CSS/CSS Modules 四条路径统一处理。
            let Prepared {
                imports,
                code,
                mut assets,
                exports,
            } = prepare_css(fs, path, &text, opts);
            let polyfilled = if opts.browser_polyfills == Some(true) {
                opts.css_polyfills
                    .transform_split(code, &opts.public_path, true)
            } else {
                opts.css_polyfills.transform(code)
            };
            assets.extend(polyfilled.assets);
            let code = polyfilled.css;
            if opts.extract_css {
                // prod 抽取：JS 模块不注入 `<style>`，CSS 文本带出。
                let (mut source, css) = split_css_imports(&imports, &code);
                source.push_str(&polyfilled.runtime);
                push_css_module_exports(&mut source, &exports);
                Ok(Loaded {
                    associated_style: None,
                    css_warnings: polyfilled.warnings,
                    source: source.into(),
                    source_type: SourceType::Module,
                    assets,
                    css: Some(css),
                    local_classes: exports.map(|classes| {
                        std::sync::Arc::new(classes.into_iter().map(|(_, name)| name).collect())
                    }),
                })
            } else {
                let mut source = String::new();
                emit_css_prelude(&mut source, &imports, &code);
                source.push_str(&polyfilled.runtime);
                if exports.is_some() {
                    push_css_module_exports(&mut source, &exports);
                } else {
                    source.push_str("export default __wake_css__;\n");
                }
                Ok(Loaded {
                    associated_style: None,
                    css_warnings: polyfilled.warnings,
                    source: source.into(),
                    source_type: SourceType::Module,
                    assets,
                    css: None,
                    local_classes: None,
                })
            }
        } else if is_json_path(path) {
            Ok(Loaded {
                associated_style: None,
                css_warnings: Default::default(),
                source: json_to_js_module(&text).into(),
                source_type: SourceType::Module,
                assets: Vec::new(),
                css: None,
                local_classes: None,
            })
        } else if is_raw_path(path) {
            Ok(Loaded {
                associated_style: None,
                css_warnings: Default::default(),
                source: raw_to_js_module(&text).into(),
                source_type: SourceType::Module,
                assets: Vec::new(),
                css: None,
                local_classes: None,
            })
        } else {
            let polyfill = opts.browser_polyfills.is_some()
                && path
                    .parent()
                    .is_some_and(|dir| dir.ends_with("wake-polyfill/modules"));
            let dependencies = opts.dependency_resolver.is_some()
                && crate::incremental::dependency_center::may_lower(&text);
            // Styles attach a resource edge without changing JavaScript.
            // Keep the original buffer even for non-entry component modules.
            let source = if polyfill || dependencies {
                let mut source = text.to_string();
                if let Some(split) = opts.browser_polyfills
                    && let Some(dir) = path.parent()
                    && dir.ends_with("wake-polyfill/modules")
                    && let Some(module) = path.file_stem().and_then(|s| s.to_str())
                    && let Some(guarded) =
                        wake_transform_ecma_polyfill::browser_entry(module, &source, split)
                {
                    source = guarded;
                }
                if dependencies && let Some((resolver, platform)) = &opts.dependency_resolver {
                    crate::incremental::dependency_center::lower(
                        &mut source,
                        path,
                        source_type_for(path),
                        resolver,
                        *platform,
                    )?;
                }
                source.into()
            } else {
                text
            };
            Ok(Loaded {
                associated_style: match &opts.dependency_resolver {
                    Some((_, crate::BuildPlatform::Node)) => None,
                    Some((resolver, _)) => opts
                        .auto_import_style
                        .resolve_with(fs, path, |root| resolver.package_name_at(root)),
                    None => opts.auto_import_style.resolve_style(fs, path),
                },
                css_warnings: Default::default(),
                source,
                source_type: source_type_for(path),
                assets: Vec::new(),
                css: None,
                local_classes: None,
            })
        }
    }
}

/// [`prepare_css`] 的产出：`@import` 依赖 + `url()` 已改写的 CSS + 引出的资源产物
/// + CSS Modules 的类名映射（普通 CSS 为 `None`）。
struct Prepared {
    imports: Vec<wake_css::CssImport>,
    code: String,
    assets: Vec<(String, Vec<u8>)>,
    exports: Option<Vec<(String, String)>>,
}

/// CSS 的公共前处理：CSS Modules 作用域化（若是 `*.module.css`）→ 提 `@import` → **改写 `url()`**。
///
/// `url()` 改写必须在这里、按**模块粒度**做：[`wake_css::CssUrl`] 的偏移是相对单个模块的
/// `code` 的，一旦进了 `split_css_imports`（前置外部 `@import`）或跨模块聚合/压缩，偏移即失效。
fn prepare_css(fs: &dyn FileSystem, path: &Path, text: &str, opts: &LoadOptions) -> Prepared {
    let _progress = wake_common::progress::task("css-transform", || path.display().to_string());
    let (imports, analyzed, exports) = if is_css_module_path(path) {
        let seed = path_to_slash(
            opts.project_root
                .as_deref()
                .and_then(|root| path.strip_prefix(root).ok())
                .unwrap_or(path),
        );
        let m = wake_css::transform_modules(text, &seed);
        (
            m.imports,
            wake_css::CssModule {
                imports: Vec::new(),
                urls: m.urls,
                code: m.code,
            },
            Some(m.exports),
        )
    } else {
        let m = wake_css::analyze(text);
        (m.imports.clone(), m, None)
    };
    let mut assets = Vec::new();
    let code = analyzed.rewrite_urls(|u| rewrite_one_css_url(fs, path, u, opts, &mut assets));
    #[cfg(not(all(target_arch = "wasm32", target_os = "unknown")))]
    let code = opts.css_env.transform(code);
    Prepared {
        imports,
        code,
        assets,
        exports,
    }
}

/// 改写单处 `url()`：本地文件按阈值内联 base64 或写为带 hash 的独立产物；其余保留原样。
fn rewrite_one_css_url(
    fs: &dyn FileSystem,
    css_path: &Path,
    u: &wake_css::CssUrl,
    opts: &LoadOptions,
    assets: &mut Vec<(String, Vec<u8>)>,
) -> Option<String> {
    let spec = u.specifier.trim();
    if !is_local_css_url(spec) {
        return None;
    }
    // 字体常见的 `?#iefix` / SVG 字体的 `#fontname`：解析时要去掉，发 URL 时要带回。
    let (rel, suffix) = split_url_suffix(spec);
    if rel.is_empty() {
        return None;
    }
    let base = css_path.parent().unwrap_or_else(|| Path::new(""));
    let target = wake_common::fs::normalize(&base.join(rel));
    // 读不到就原样保留：一处写错的 url 不该让整个构建失败，也不该被改成更坏的东西。
    let bytes = fs.read(&target).ok()?;
    if bytes.len() > opts.asset_inline_limit {
        let name = group_asset(
            output_asset_name(&target, &bytes, opts.stable_assets),
            opts.grouped_assets,
        );
        // An extracted sheet is already next to its assets. A relative prefix
        // here would be applied a second time by the CSS URL resolver.
        let url = if opts.stable_assets && opts.extract_css {
            name.clone()
        } else {
            join_public_path(&opts.public_path, &name)
        };
        assets.push((name, bytes));
        Some(format!("{url}{suffix}"))
    } else {
        // data URI 上挂 `?#iefix` 这类 IE hack 没有意义（且会破坏解析），丢弃后缀。
        Some(format!(
            "data:{};base64,{}",
            mime_for(&target),
            base64(&bytes)
        ))
    }
}

/// CSS `url()` 引用是否指向**可打包的本地文件**。
///
/// 排除：空引用；`data:`/`blob:` 等已内联或运行时 URL；协议绝对 URL（`http://`、`//cdn`）；
/// 纯片段 `#gradient`（SVG 内部引用，改写会破坏渲染）；站点绝对路径 `/img/x.png`
/// （由部署方提供，不归打包器接管）。
///
/// 注意**不能**复用 [`is_external_url`]——那个只服务 `@import`，漏了 `#fragment` 与绝对路径。
fn is_local_css_url(spec: &str) -> bool {
    if spec.is_empty() || spec.starts_with('#') || spec.starts_with('/') {
        return false;
    }
    // `scheme:` 前缀（`data:` / `http:` / `blob:` …）：冒号出现在任何 `/` 之前即视为协议。
    match (spec.find(':'), spec.find('/')) {
        (Some(c), Some(s)) if c < s => return false,
        (Some(_), None) => return false,
        _ => {}
    }
    true
}

/// 把 `./f.eot?#iefix` 拆成 `("./f.eot", "?#iefix")`——查询串与片段不参与文件解析。
fn split_url_suffix(spec: &str) -> (&str, &str) {
    match spec.find(['?', '#']) {
        Some(i) => (&spec[..i], &spec[i..]),
        None => (spec, ""),
    }
}

/// 追加 CSS Modules 的默认导出 `{ 局部名: 作用域名 }`（`exports` 为 `None` 时不追加）。
fn push_css_module_exports(js: &mut String, exports: &Option<Vec<(String, String)>>) {
    let Some(exports) = exports else { return };
    js.push_str("export default {");
    for (local, scoped) in exports {
        js.push_str(&format!(" {local:?}: {scoped:?},"));
    }
    js.push_str(" };\n");
}

pub(crate) fn digest128(bytes: &[u8]) -> String {
    use sha2::{Digest, Sha256};
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let digest = Sha256::digest(bytes);
    let mut result = String::with_capacity(32);
    for &byte in &digest[..16] {
        result.push(char::from(HEX[usize::from(byte >> 4)]));
        result.push(char::from(HEX[usize::from(byte & 0x0f)]));
    }
    result
}

pub(crate) fn group_asset(name: String, grouped: bool) -> String {
    if !grouped {
        return name;
    }
    let ext = name
        .rsplit('.')
        .next()
        .unwrap_or_default()
        .to_ascii_lowercase();
    let dir = match ext.as_str() {
        "png" | "jpg" | "jpeg" | "gif" | "svg" | "webp" | "avif" | "ico" | "bmp" => "images",
        "woff" | "woff2" | "ttf" | "otf" | "eot" => "fonts",
        "mp4" | "webm" | "mp3" | "wav" | "ogg" => "media",
        _ => "files",
    };
    format!("assets/{dir}/{name}")
}

pub(crate) fn output_asset_name(path: &Path, bytes: &[u8], stable: bool) -> String {
    if !stable {
        return asset_file_name(path, bytes);
    }
    let stem = path.file_stem().and_then(|s| s.to_str()).unwrap_or("asset");
    let ext = path.extension().and_then(|e| e.to_str()).unwrap_or("bin");
    format!("{stem}.{}.{ext}", digest128(bytes))
}

/// 超阈值资源的写盘文件名：`<stem>.<hash8>.<ext>`（内容 hash）。
pub(crate) fn asset_file_name(path: &Path, bytes: &[u8]) -> String {
    let stem = path.file_stem().and_then(|s| s.to_str()).unwrap_or("asset");
    let ext = path.extension().and_then(|e| e.to_str()).unwrap_or("bin");
    format!(
        "{stem}.{:08x}.{ext}",
        xxhash_rust::xxh3::xxh3_64(bytes) as u32
    )
}

/// 拼接 `publicPath` 与文件名（规范化斜杠）。
pub(crate) fn join_public_path(public_path: &str, name: &str) -> String {
    if public_path.is_empty() {
        name.to_string()
    } else if public_path.ends_with('/') {
        format!("{public_path}{name}")
    } else {
        format!("{public_path}/{name}")
    }
}

/// 拆分 CSS `@import`：相对 → ESM `import`（进模块图，其 CSS 各自抽取）；外部 URL → 回填 CSS 顶部。
/// 返回 `(JS import 语句, CSS 文本)`。
fn split_css_imports(imports: &[wake_css::CssImport], code: &str) -> (String, String) {
    let mut js = String::new();
    let mut head = String::new();
    for imp in imports {
        if is_external_url(&imp.specifier) {
            head.push_str("@import \"");
            head.push_str(&imp.specifier);
            head.push('"');
            if let Some(media) = &imp.media {
                head.push(' ');
                head.push_str(media);
            }
            head.push_str(";\n");
        } else {
            js.push_str("import ");
            push_js_string(&mut js, &normalize_css_import(&imp.specifier));
            js.push_str(";\n");
        }
    }
    let css = if head.is_empty() {
        code.to_string()
    } else {
        format!("{head}{code}")
    };
    (js, css)
}

/// 按扩展名选择源类型：`.cjs` → Script，TS/JSX 保留对应语法，其余 → ESM 模块。
pub(crate) fn source_type_for(path: &Path) -> SourceType {
    match path.extension().and_then(|e| e.to_str()) {
        Some("tsx") => SourceType::Tsx,
        Some("jsx") => SourceType::Jsx,
        Some("ts" | "mts" | "cts") => SourceType::TypeScript,
        Some("cjs") => SourceType::Script,
        _ => SourceType::Module,
    }
}

/// 路径是否为 CSS 模块（`.css` / `.module.css` 等）。
pub(crate) fn is_css_path(path: &Path) -> bool {
    matches!(path.extension().and_then(|e| e.to_str()), Some("css"))
}

/// `.scss` / `.sass` / `.less`——需要预处理器编译的样式源。
///
/// wake **不内置** Sass/Less 编译器。这些扩展名曾被并入 [`is_css_path`] 当作普通 CSS
/// 原样透传：嵌套、变量、mixin、`@use` 等语法会直接落进产物，形成非法 CSS 或静默错误样式。
/// 现改为在 [`load_source`] 明确报错——**宁可构建失败，也不产出看似成功的错误产物**。
pub(crate) fn is_css_preprocessor_path(path: &Path) -> bool {
    matches!(
        path.extension().and_then(|e| e.to_str()),
        Some("scss" | "sass" | "less")
    )
}

/// 路径是否为 CSS Modules（`*.module.css` / `*.module.scss` …）。
pub(crate) fn is_css_module_path(path: &Path) -> bool {
    is_css_path(path)
        && path
            .file_stem()
            .and_then(|s| s.to_str())
            .is_some_and(|stem| {
                Path::new(stem).extension().and_then(|e| e.to_str()) == Some("module")
            })
}

/// 路径是否为 JSON。
fn is_json_path(path: &Path) -> bool {
    matches!(path.extension().and_then(|e| e.to_str()), Some("json"))
}

/// 路径是否为 `.raw`（原样文本，`asset/source`，保持既定行为）。
fn is_raw_path(path: &Path) -> bool {
    matches!(path.extension().and_then(|e| e.to_str()), Some("raw"))
}

/// `.raw` → JS 模块：把文件文本原样作默认导出字符串（webpack `asset/source` 等价，DESIGN §8.2）。
fn raw_to_js_module(text: &str) -> String {
    let mut js = String::from("export default ");
    push_js_string(&mut js, text);
    js.push_str(";\n");
    js
}

/// 路径是否为二进制静态资源（图片/字体/媒体）。
pub(crate) fn is_asset_path(path: &Path) -> bool {
    matches!(
        path.extension().and_then(|e| e.to_str()),
        Some(
            "png"
                | "jpg"
                | "jpeg"
                | "gif"
                | "svg"
                | "webp"
                | "avif"
                | "ico"
                | "bmp"
                | "woff"
                | "woff2"
                | "ttf"
                | "otf"
                | "eot"
                | "mp4"
                | "webm"
                | "mp3"
                | "wav"
                | "ogg"
        )
    )
}

/// JSON → JS 模块：JSON 是 JS 表达式子集，直接作默认导出（DESIGN §8.2；具名导出 tree-shaking 后置）。
fn json_to_js_module(text: &str) -> String {
    let trimmed = text.trim();
    let body = if trimmed.is_empty() { "null" } else { trimmed };
    format!("export default {body};\n")
}

/// 静态资源 → JS 模块：内联为 base64 data URI，默认导出该 URL 字符串（DESIGN §8.2）。
///
/// 第一版所有尺寸都内联；「超阈值(4KB)则 hash 拷贝为独立产物文件」需多产物输出基建
/// （与 6.5 代码分割共用），后置到该基建落地时接入。
fn asset_to_js_module(path: &Path, bytes: &[u8]) -> String {
    let uri = format!("data:{};base64,{}", mime_for(path), base64(bytes));
    let mut js = String::from("export default ");
    push_js_string(&mut js, &uri);
    js.push_str(";\n");
    js
}

/// 按扩展名猜 MIME 类型（data URI 用）。
fn mime_for(path: &Path) -> &'static str {
    match path.extension().and_then(|e| e.to_str()) {
        Some("png") => "image/png",
        Some("jpg" | "jpeg") => "image/jpeg",
        Some("gif") => "image/gif",
        Some("svg") => "image/svg+xml",
        Some("webp") => "image/webp",
        Some("avif") => "image/avif",
        Some("ico") => "image/x-icon",
        Some("bmp") => "image/bmp",
        Some("woff") => "font/woff",
        Some("woff2") => "font/woff2",
        Some("ttf") => "font/ttf",
        Some("otf") => "font/otf",
        Some("eot") => "application/vnd.ms-fontobject",
        Some("mp4") => "video/mp4",
        Some("webm") => "video/webm",
        Some("mp3") => "audio/mpeg",
        Some("wav") => "audio/wav",
        Some("ogg") => "audio/ogg",
        _ => "application/octet-stream",
    }
}

/// 标准 base64 编码（RFC 4648，带 `=` 填充）。无外部依赖。
pub(crate) fn base64(data: &[u8]) -> String {
    const T: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(data.len().div_ceil(3) * 4);
    for chunk in data.chunks(3) {
        let b0 = chunk[0];
        let b1 = *chunk.get(1).unwrap_or(&0);
        let b2 = *chunk.get(2).unwrap_or(&0);
        let n = ((b0 as u32) << 16) | ((b1 as u32) << 8) | (b2 as u32);
        out.push(T[((n >> 18) & 63) as usize] as char);
        out.push(T[((n >> 12) & 63) as usize] as char);
        out.push(if chunk.len() > 1 {
            T[((n >> 6) & 63) as usize] as char
        } else {
            '='
        });
        out.push(if chunk.len() > 2 {
            T[(n & 63) as usize] as char
        } else {
            '='
        });
    }
    out
}

/// 发射 CSS 模块的公共前缀：`@import`（相对→ESM import，外部→回填 CSS 顶部）+ `<style>` 注入。
/// `__wake_css__` 变量随后可被默认导出（普通 CSS）或忽略（CSS Modules 导出映射）。
fn emit_css_prelude(js: &mut String, imports: &[wake_css::CssImport], css_code: &str) {
    // 外部 URL 的 @import 无法作为模块导入，回填到 CSS 顶部（CSS 要求 @import 在最前）。
    let mut css_head = String::new();
    for imp in imports {
        if is_external_url(&imp.specifier) {
            css_head.push_str("@import \"");
            css_head.push_str(&imp.specifier);
            css_head.push('"');
            if let Some(media) = &imp.media {
                css_head.push(' ');
                css_head.push_str(media);
            }
            css_head.push_str(";\n");
        } else {
            js.push_str("import ");
            push_js_string(js, &normalize_css_import(&imp.specifier));
            js.push_str(";\n");
        }
    }

    let full_css = if css_head.is_empty() {
        css_code.to_string()
    } else {
        format!("{css_head}{css_code}")
    };

    js.push_str("var __wake_css__ = ");
    push_js_string(js, &full_css);
    js.push_str(";\n");
    js.push_str("if (typeof document !== \"undefined\") {\n");
    js.push_str("  var __wake_style__ = document.createElement(\"style\");\n");
    js.push_str("  __wake_style__.textContent = __wake_css__;\n");
    js.push_str("  document.head.appendChild(__wake_style__);\n");
    js.push_str("}\n");
}

/// CSS `@import` 说明符是否为无法本地解析的外部 URL。
fn is_external_url(spec: &str) -> bool {
    spec.starts_with("http://")
        || spec.starts_with("https://")
        || spec.starts_with("//")
        || spec.starts_with("data:")
}

/// 规范化 CSS `@import` 说明符为 JS import 说明符。
///
/// CSS `@import` 默认相对于当前样式表 URL（如 `base.css` 即 `./base.css`）——
/// 补 `./` 使其走 resolver 的相对路径分支。已带 `.`/`/` 的原样保留。
/// （bare = node_modules 的 CSS 约定后置到 resolver v2。）
fn normalize_css_import(spec: &str) -> String {
    if spec.starts_with("./") || spec.starts_with("../") || spec.starts_with('/') {
        spec.to_string()
    } else {
        format!("./{spec}")
    }
}

/// 把 `s` 追加为一个双引号 JS 字符串字面量（转义控制字符与行分隔符）。
pub(crate) fn push_js_string(out: &mut String, s: &str) {
    out.push('"');
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            '\u{2028}' => out.push_str("\\u2028"),
            '\u{2029}' => out.push_str("\\u2029"),
            c if (c as u32) < 0x20 => {
                out.push_str(&format!("\\u{:04x}", c as u32));
            }
            c => out.push(c),
        }
    }
    out.push('"');
}

#[cfg(test)]
mod tests;
