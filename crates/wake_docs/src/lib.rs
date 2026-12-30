//! Wake-native AOT DOM component documentation compiler.
//!
//! MDX is parsed to markdown-rs mdast, rendered to TSX, and then handed to Wake's existing
//! compiler. Generated modules live under .wake/docs/generated for dev and production parity.
//! The browser registry carries canonical slugs, titles, shared navigation, non-default
//! flags and loaders. Page modules and public build results retain the full [`RouteInfo`].
//! Search joins its lazy data by canonical slug, independently of which pages have loaded.
//! Site registries share the page record constructor and expose only the demo ID, title
//! and independent preview/source loaders. Component workbenches retain the full catalog.
//! Only pages rendering a Demo or Demos macro import the card UI. The iframe entry
//! remains independently addressable even before any page has been visited.

mod demos;
mod dev;
mod highlight;

use demos::compile_demos;
#[cfg(test)]
use highlight::{code_highlighted_lines, highlight_code};
use highlight::{normalize_code_language, render_code_block, render_highlighted_code_lines};

pub use dev::{DEV_SHARED_REQUESTS, DevModule, dev_module_key, render_for_dev_server};
use markdown::mdast::{AttributeContent, AttributeValue, Node};
use markdown::{Constructs, MdxSignal, ParseOptions};
use regex::Regex;
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::collections::{BTreeMap, BTreeSet};
use std::ffi::OsStr;
use std::fmt;
use std::fs;
use std::io::Write as _;
use std::path::{Component, Path, PathBuf};
use std::sync::{
    Mutex, OnceLock,
    atomic::{AtomicU64, Ordering},
};
use std::thread;
use std::time::{Duration, Instant};
use wake_common::{Interner, OwnedFileTree, OwnedFileTreeBuilder, ProjectedRelativePath, Span};
use wake_ecma_ast::{DependencyKind, SourceType};
use wake_ecma_lexer::{Keyword, Lexer, Token, TokenKind, tokenize};
use wake_ecma_parser::parse;

const RUNTIME_DEFAULTS: &str = include_str!("../runtime/defaults.tsx");
const RUNTIME_DEMO: &str = include_str!("../runtime/demo.tsx");
const RUNTIME_DEMO_SOURCE: &str = include_str!("../runtime/demo-source.ts");
const RUNTIME_UI: &str = include_str!("../runtime/ui.tsx");
const RUNTIME_STATE: &str = include_str!("../runtime/state.mjs");
const RUNTIME_APP: &str = include_str!("../runtime/app.tsx");
const RUNTIME_COMPONENTS: &str = include_str!("../runtime/components.tsx");
const RUNTIME_COMPONENT_STATE: &str = include_str!("../runtime/components-state.mjs");
const RUNTIME_ROUTES: &str = include_str!("../runtime/routes.mjs");
const RUNTIME_SEARCH: &str = include_str!("../runtime/search.mjs");
const RUNTIME_SITE_ENTRY: &str = include_str!("../runtime/site-entry.tsx");
const RUNTIME_COMPONENTS_ENTRY: &str = include_str!("../runtime/components-entry.tsx");
const RUNTIME_STYLE: &str = include_str!("../runtime/styles.css");
const RUNTIME_CONTENT_STYLE: &str = include_str!("../runtime/content.css");
const RUNTIME_WORKBENCH_STYLE: &str = include_str!("../runtime/workbench-base.css");
const RUNTIME_COMPONENT_STYLE: &str = include_str!("../runtime/components.css");
static ATOMIC_WRITE_LOCK: Mutex<()> = Mutex::new(());
static GENERATION_TRANSACTION_LOCK: Mutex<()> = Mutex::new(());
static NEXT_ATOMIC_WRITE_ID: AtomicU64 = AtomicU64::new(0);
const GENERATION_COMMIT_LOCK_FILE: &str = ".wake-docs-generation.lock";
const GENERATION_COMMIT_LOCK_TIMEOUT: Duration = Duration::from_secs(30);
const GENERATION_COMMIT_LOCK_RETRY: Duration = Duration::from_millis(10);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BuildMode {
    Development,
    Production,
}
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum DocsMode {
    #[default]
    Site,
    Components,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum DocsPresentation {
    Embedded,
    #[default]
    Standalone,
}

impl DocsPresentation {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Embedded => "embedded",
            Self::Standalone => "standalone",
        }
    }
}

impl DocsMode {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Site => "site",
            Self::Components => "components",
        }
    }
}

#[derive(Debug, Clone)]
pub struct DocsOptions {
    pub source_dir: PathBuf,
    pub title: String,
    pub description: String,
    pub locale: String,
    pub logo: Option<String>,
    pub repository_url: Option<String>,
    pub base_path: String,
    pub preview: Option<PathBuf>,
    /// Optional Site rendering component module, relative to the project root.
    pub ui: Option<PathBuf>,
    /// Slots supplied unconditionally by the site instead of bundled defaults.
    pub required_ui_slots: Vec<String>,
    pub theme_css: Option<PathBuf>,
    pub default_theme: String,
    pub accent_color: Option<String>,
    pub presentation: DocsPresentation,
}

impl Default for DocsOptions {
    fn default() -> Self {
        Self {
            source_dir: PathBuf::from("docs"),
            title: "Wake Docs".to_string(),
            description: String::new(),
            locale: "zh-CN".to_string(),
            logo: None,
            repository_url: None,
            base_path: "/".to_string(),
            preview: None,
            ui: None,
            required_ui_slots: Vec::new(),
            theme_css: None,
            default_theme: "system".to_string(),
            accent_color: None,
            presentation: DocsPresentation::Standalone,
        }
    }
}

#[derive(Debug, Clone)]
pub struct GeneratedProject {
    pub root: PathBuf,
    pub generated_dir: PathBuf,
    pub entry: PathBuf,
    pub aliases: Vec<(String, PathBuf)>,
    pub watch_roots: Vec<PathBuf>,
    pub routes: Vec<RouteInfo>,
    pub mode: DocsMode,
    pub demos: Vec<DemoDescriptor>,
    pub warnings: Vec<String>,
    pub changed_files: Vec<PathBuf>,
}

/// An immutable documentation render that has not been published to the host filesystem.
///
/// Every generated module, including `manifest.json`, is owned by [`files`](Self::files). The
/// entry is relative to that file tree so callers can mount it at a logical or physical root of
/// their choosing.
#[derive(Debug, Clone)]
pub struct RenderedProject {
    pub root: PathBuf,
    pub files: OwnedFileTree,
    pub entry_relative: ProjectedRelativePath,
    pub watch_roots: Vec<PathBuf>,
    pub routes: Vec<RouteInfo>,
    pub mode: DocsMode,
    pub demos: Vec<DemoDescriptor>,
    pub warnings: Vec<String>,
    pub dev_modules: Vec<DevModule>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct RouteInfo {
    pub id: String,
    pub file: String,
    pub title: String,
    pub description: String,
    pub kind: String,
    pub group: String,
    pub group_id: String,
    pub section: String,
    pub section_id: String,
    pub slug: String,
    pub status: String,
    pub draft: bool,
    pub hidden: bool,
    pub headings: Vec<HeadingInfo>,
}

/// Relative to the generated Docs tree, using the same identity as the registry.
pub fn page_module(id: &str) -> String {
    format!("pages/{id}.tsx")
}

pub const DEMO_SHELL: &str = "__wake_demo.html";

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct HeadingInfo {
    pub depth: u8,
    pub title: String,
    pub id: String,
}

#[derive(Debug)]
pub enum DocsError {
    Io(PathBuf, String),
    Mdx(PathBuf, String),
    Frontmatter(PathBuf, String),
    Navigation(PathBuf, String),
    InvalidMacro {
        path: PathBuf,
        line: usize,
        column: usize,
        message: String,
    },
    DuplicateRoute {
        slug: String,
        first: PathBuf,
        second: PathBuf,
    },
    InvalidConfig(String),
    PublicCollision(PathBuf),
    Api(PathBuf, String),
    InvalidPagePath(PathBuf, String),
}

impl fmt::Display for DocsError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io(path, error) => write!(f, "cannot access `{}`: {error}", path.display()),
            Self::Mdx(path, error) => write!(f, "{}: {error}", path.display()),
            Self::Frontmatter(path, error) => write!(
                f,
                "invalid TOML frontmatter in `{}`: {error}",
                path.display()
            ),
            Self::Navigation(path, error) => write!(
                f,
                "invalid documentation navigation `{}`: {error}",
                path.display()
            ),
            Self::InvalidMacro {
                path,
                line,
                column,
                message,
            } => write!(f, "{}:{line}:{column}: {message}", path.display()),
            Self::DuplicateRoute {
                slug,
                first,
                second,
            } => write!(
                f,
                "duplicate docs route `{slug}` from `{}` and `{}`",
                first.display(),
                second.display()
            ),
            Self::InvalidConfig(message) => write!(f, "invalid docs configuration: {message}"),
            Self::PublicCollision(path) => write!(
                f,
                "public asset collides with build output `{}`",
                path.display()
            ),
            Self::Api(path, error) => {
                write!(f, "API docs failed for `{}`: {error}", path.display())
            }
            Self::InvalidPagePath(path, error) => {
                write!(
                    f,
                    "invalid documentation page path `{}`: {error}",
                    path.display()
                )
            }
        }
    }
}

impl std::error::Error for DocsError {}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
struct Frontmatter {
    title: Option<String>,
    description: String,
    kind: Option<String>,
    status: Option<String>,
    draft: bool,
    hidden: bool,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
struct NavigationConfig {
    #[serde(rename = "group")]
    groups: Vec<NavigationGroup>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
struct NavigationGroup {
    id: String,
    title: String,
    #[serde(default)]
    pages: Vec<String>,
    #[serde(default, rename = "section")]
    sections: Vec<NavigationSection>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
struct NavigationSection {
    id: String,
    title: String,
    pages: Vec<String>,
}

#[derive(Debug)]
struct CompiledPage {
    identity: PageIdentity,
    route: RouteInfo,
    search_text: String,
    module_plan: PageModulePlan,
    api_entries: Vec<ApiEntry>,
}

#[derive(Debug)]
struct PageModulePlan {
    source: String,
    rewritten_esm: RewrittenEsm,
    uses_demos: bool,
    body: Vec<RenderedNode>,
}

#[derive(Debug, PartialEq, Eq)]
struct RenderedPageModule {
    code: String,
    source_map: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct PageIdentity {
    id: String,
    source_file: String,
    generated_module: String,
    generated_map: String,
    route_path: RoutePath,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
struct RoutePath {
    decoded: String,
    encoded: String,
}

impl PageIdentity {
    fn from_paths(root: &Path, source_dir: &Path, path: &Path) -> Result<Self, DocsError> {
        let relative = path.strip_prefix(source_dir).map_err(|_| {
            DocsError::InvalidPagePath(
                path.to_path_buf(),
                "page is outside the configured source directory".to_string(),
            )
        })?;
        let source_relative = path.strip_prefix(root).map_err(|_| {
            DocsError::InvalidPagePath(
                path.to_path_buf(),
                "page is outside the project root".to_string(),
            )
        })?;
        let id = checked_slash_path(&relative.with_extension(""), path)?;
        let source_file = checked_slash_path(source_relative, path)?;
        let generated_module = page_module(&id);
        let generated_map = format!("{generated_module}.map");
        let route_path = RoutePath::from_page_relative(relative, path)?;
        Ok(Self {
            id,
            source_file,
            generated_module,
            generated_map,
            route_path,
        })
    }
}

impl RoutePath {
    fn from_page_relative(relative: &Path, source_path: &Path) -> Result<Self, DocsError> {
        let mut route = relative.with_extension("");
        if route.file_name().and_then(|value| value.to_str()) == Some("index") {
            route.pop();
        }
        let mut decoded_segments = Vec::new();
        let mut encoded_segments = Vec::new();
        for component in route.components() {
            let Component::Normal(segment) = component else {
                return Err(DocsError::InvalidPagePath(
                    source_path.to_path_buf(),
                    "route must contain only normal relative path segments".to_string(),
                ));
            };
            let segment = checked_identity_segment(segment, source_path)?;
            if matches!(segment, "." | "..") {
                return Err(DocsError::InvalidPagePath(
                    source_path.to_path_buf(),
                    "route contains an unsafe path segment".to_string(),
                ));
            }
            decoded_segments.push(segment.to_string());
            encoded_segments.push(percent_encode_route_segment(segment));
        }
        Ok(Self {
            decoded: if decoded_segments.is_empty() {
                "/".to_string()
            } else {
                format!("/{}", decoded_segments.join("/"))
            },
            encoded: if encoded_segments.is_empty() {
                "/".to_string()
            } else {
                format!("/{}", encoded_segments.join("/"))
            },
        })
    }

    fn from_canonical_encoded(value: &str) -> Result<Self, DocsError> {
        if value == "/" {
            return Ok(Self {
                decoded: "/".to_string(),
                encoded: "/".to_string(),
            });
        }
        if !value.starts_with('/') || value.ends_with('/') {
            return Err(DocsError::InvalidConfig(format!(
                "documentation route `{value}` is not canonical"
            )));
        }
        let mut decoded_segments = Vec::new();
        for encoded in value[1..].split('/') {
            if encoded.is_empty() {
                return Err(DocsError::InvalidConfig(format!(
                    "documentation route `{value}` contains an empty segment"
                )));
            }
            let decoded = percent_decode_route_segment(encoded).ok_or_else(|| {
                DocsError::InvalidConfig(format!(
                    "documentation route `{value}` has invalid percent encoding"
                ))
            })?;
            if matches!(decoded.as_str(), "." | "..")
                || decoded.contains('/')
                || decoded.contains('\\')
            {
                return Err(DocsError::InvalidConfig(format!(
                    "documentation route `{value}` contains an unsafe segment"
                )));
            }
            if percent_encode_route_segment(&decoded) != encoded {
                return Err(DocsError::InvalidConfig(format!(
                    "documentation route `{value}` is not canonically encoded"
                )));
            }
            decoded_segments.push(decoded);
        }
        Ok(Self {
            decoded: format!("/{}", decoded_segments.join("/")),
            encoded: value.to_string(),
        })
    }

    fn decoded_relative_path(&self) -> PathBuf {
        self.decoded
            .trim_start_matches('/')
            .split('/')
            .filter(|segment| !segment.is_empty())
            .collect()
    }
}

fn checked_slash_path(path: &Path, source_path: &Path) -> Result<String, DocsError> {
    let mut segments = Vec::new();
    for component in path.components() {
        let Component::Normal(segment) = component else {
            return Err(DocsError::InvalidPagePath(
                source_path.to_path_buf(),
                "identity path must contain only normal relative segments".to_string(),
            ));
        };
        segments.push(checked_identity_segment(segment, source_path)?);
    }
    Ok(segments.join("/"))
}

fn checked_identity_segment<'a>(
    segment: &'a OsStr,
    source_path: &Path,
) -> Result<&'a str, DocsError> {
    let segment = segment.to_str().ok_or_else(|| {
        DocsError::InvalidPagePath(
            source_path.to_path_buf(),
            "path segment is not valid UTF-8".to_string(),
        )
    })?;
    if segment.contains(['/', '\\']) {
        return Err(DocsError::InvalidPagePath(
            source_path.to_path_buf(),
            "path segment contains a platform-dependent separator".to_string(),
        ));
    }
    Ok(segment)
}

fn percent_encode_route_segment(value: &str) -> String {
    const HEX: &[u8; 16] = b"0123456789ABCDEF";
    let mut encoded = String::with_capacity(value.len());
    for &byte in value.as_bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'.' | b'_' | b'~') {
            encoded.push(char::from(byte));
        } else {
            encoded.push('%');
            encoded.push(char::from(HEX[(byte >> 4) as usize]));
            encoded.push(char::from(HEX[(byte & 0x0f) as usize]));
        }
    }
    encoded
}

fn percent_decode_route_segment(value: &str) -> Option<String> {
    let bytes = value.as_bytes();
    let mut decoded = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while index < bytes.len() {
        if bytes[index] == b'%' {
            let high = decode_hex(*bytes.get(index + 1)?)?;
            let low = decode_hex(*bytes.get(index + 2)?)?;
            decoded.push((high << 4) | low);
            index += 3;
        } else {
            if !bytes[index].is_ascii_alphanumeric()
                && !matches!(bytes[index], b'-' | b'.' | b'_' | b'~')
            {
                return None;
            }
            decoded.push(bytes[index]);
            index += 1;
        }
    }
    String::from_utf8(decoded).ok()
}

const fn decode_hex(value: u8) -> Option<u8> {
    match value {
        b'0'..=b'9' => Some(value - b'0'),
        b'A'..=b'F' => Some(value - b'A' + 10),
        b'a'..=b'f' => Some(value - b'a' + 10),
        _ => None,
    }
}

#[derive(Debug, Serialize)]
struct ApiEntry {
    key: String,
    value: wake_tsdoc::ApiDoc,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DemoDescriptor {
    pub id: String,
    pub title: String,
    pub group: String,
    pub component: String,
    pub order: i32,
    pub control_count: usize,
    pub warnings: Vec<String>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct DemoControl {
    name: String,
    type_text: String,
    kind: String,
    required: bool,
    description: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    default_value: Option<serde_json::Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    deprecated: Option<String>,
    options: Vec<serde_json::Value>,
}

#[derive(Debug, Serialize)]
struct DemoInfo {
    id: String,
    title: String,
    group: String,
    component: String,
    order: i32,
    controls: Vec<DemoControl>,
    warnings: Vec<String>,
    source: String,
    source_module: String,
    import_path: String,
}

impl DemoInfo {
    fn descriptor(&self) -> DemoDescriptor {
        DemoDescriptor {
            id: self.id.clone(),
            title: self.title.clone(),
            group: self.group.clone(),
            component: self.component.clone(),
            order: self.order,
            control_count: self
                .controls
                .iter()
                .filter(|control| control.kind != "readonly")
                .count(),
            warnings: self.warnings.clone(),
        }
    }
}

/// Generate the normal documentation site. This compatibility wrapper keeps the pre-workbench
/// API and behavior unchanged.
pub fn generate(
    project_root: impl AsRef<Path>,
    options: &DocsOptions,
    mode: BuildMode,
) -> Result<GeneratedProject, DocsError> {
    generate_with_mode(project_root, options, mode, DocsMode::Site)
}
/// Scan, compile, and atomically materialize the generated docs module tree.
pub fn generate_with_mode(
    project_root: impl AsRef<Path>,
    options: &DocsOptions,
    mode: BuildMode,
    docs_mode: DocsMode,
) -> Result<GeneratedProject, DocsError> {
    generate_with_mode_in(
        project_root,
        Path::new(".wake/docs/generated"),
        options,
        mode,
        docs_mode,
    )
}

/// Generate into a caller-owned derived tree. Development orchestration uses this to build a
/// candidate configuration without overwriting the accepted session's generated modules.
pub fn generate_with_mode_in(
    project_root: impl AsRef<Path>,
    generated_dir: impl AsRef<Path>,
    options: &DocsOptions,
    mode: BuildMode,
    docs_mode: DocsMode,
) -> Result<GeneratedProject, DocsError> {
    let inputs = prepare_render_inputs(project_root.as_ref(), options)?;
    let generated_dir = wake_common::fs::resolve_existing_prefix(&absolute_from(
        &inputs.root,
        generated_dir.as_ref(),
    ));
    validate_generation_namespace(&inputs.root, &generated_dir)?;
    let rendered = render_prepared(inputs, options, mode, docs_mode, None)?;
    let generation = rendered_file_map(&rendered.files);
    let changed_files = publish_generation(&rendered.root, &generated_dir, &generation)?;

    Ok(GeneratedProject {
        root: rendered.root.clone(),
        generated_dir: generated_dir.clone(),
        entry: generated_dir.join(rendered.entry_relative.as_path()),
        aliases: vec![
            ("@@wake/docs".to_string(), generated_dir),
            ("@@wake/docs-project".to_string(), rendered.root),
        ],
        watch_roots: rendered.watch_roots,
        routes: rendered.routes,
        mode: rendered.mode,
        demos: rendered.demos,
        warnings: rendered.warnings,
        changed_files,
    })
}

/// Render the complete generated Docs project without observing or modifying a publication tree.
///
/// The returned files are immutable and self-contained. In particular, this function does not
/// create or inspect `.wake/docs/generated`; callers choose whether and where to publish or mount
/// the render.
pub fn render_with_mode(
    project_root: impl AsRef<Path>,
    options: &DocsOptions,
    mode: BuildMode,
    docs_mode: DocsMode,
) -> Result<RenderedProject, DocsError> {
    let inputs = prepare_render_inputs(project_root.as_ref(), options)?;
    render_prepared(inputs, options, mode, docs_mode, None)
}

struct RenderInputs {
    root: PathBuf,
    source_dir: PathBuf,
}

fn prepare_render_inputs(
    project_root: &Path,
    options: &DocsOptions,
) -> Result<RenderInputs, DocsError> {
    validate_options(options)?;
    let root = canonical_dir(project_root)?;
    let source_dir = absolute_from(&root, &options.source_dir);
    if !source_dir.is_dir() {
        return Err(DocsError::Io(
            source_dir,
            "docs source directory does not exist".to_string(),
        ));
    }
    let source_dir = fs::canonicalize(&source_dir).unwrap_or(source_dir);
    Ok(RenderInputs { root, source_dir })
}

fn render_prepared(
    inputs: RenderInputs,
    options: &DocsOptions,
    mode: BuildMode,
    docs_mode: DocsMode,
    demand: Option<Option<&BTreeSet<String>>>,
) -> Result<RenderedProject, DocsError> {
    let RenderInputs { root, source_dir } = inputs;

    let mut mdx_files = Vec::new();
    let mut demo_files = Vec::new();
    scan_files(&source_dir, &mut mdx_files, &mut demo_files)?;
    mdx_files.sort();
    demo_files.sort();
    if docs_mode == DocsMode::Components {
        mdx_files.clear();
    }

    let mut pages = Vec::new();
    for path in &mdx_files {
        let _progress =
            wake_common::progress::task("docs-page-compile", || path.display().to_string());
        let page = compile_page(&root, &source_dir, path)?;
        pages.push((path.clone(), page));
    }
    if docs_mode == DocsMode::Site {
        apply_navigation(&source_dir, &mut pages)?;
    }
    if mode == BuildMode::Production {
        pages.retain(|(_, page)| !page.route.draft);
    }
    ensure_unique_routes(&pages)?;

    let demos = compile_demos(&root, &source_dir, &demo_files, docs_mode)?;
    let mut generation = RenderedFileTreeBuilder::new();
    for (path, page) in &pages {
        let _progress =
            wake_common::progress::task("docs-page-render", || path.display().to_string());
        let rendered = page.render_module();
        insert_generation_file(
            &mut generation,
            PathBuf::from(&page.identity.generated_module),
            rendered.code.as_bytes(),
        )?;
        insert_generation_file(
            &mut generation,
            PathBuf::from(&page.identity.generated_map),
            rendered.source_map.as_bytes(),
        )?;
    }
    for demo in &demos {
        let output = Path::new("demo-source").join(&demo.source_module);
        let language = normalize_code_language(
            Path::new(&demo.id)
                .extension()
                .and_then(|value| value.to_str())
                .unwrap_or("text"),
        );
        let highlighted = render_highlighted_code_lines(&demo.source, &language, &BTreeSet::new());
        let module = format!(
            "export default {};\nexport const language = {};\nexport const highlighted = <>{highlighted}</>;\n",
            js_string(&demo.source),
            js_string(&language)
        );
        insert_generation_file(&mut generation, output, module.as_bytes())?;
    }

    let routes: Vec<_> = pages.iter().map(|(_, page)| page.route.clone()).collect();
    let api_entries: BTreeMap<_, _> = pages
        .iter()
        .flat_map(|(_, page)| page.api_entries.iter())
        .map(|entry| (entry.key.as_str(), &entry.value))
        .collect();
    let api_data = format!(
        "export const apiDocs = {} as const;\n",
        serde_json::to_string(&api_entries).expect("serializable API docs"),
    );
    let dev_modules = if let Some(selected) = demand {
        dev::render_dev_entries(
            &mut generation,
            &pages,
            &demos,
            &options.base_path,
            selected,
        )?
    } else {
        Vec::new()
    };
    let registry = render_registry(
        &pages,
        &demos,
        docs_mode,
        demand.map(|_| (options.base_path.as_str(), dev_modules.as_slice())),
    );
    let site_entry = if demand.is_some() {
        format!("import '@@wake/docs/dev/host.ts';\n{RUNTIME_SITE_ENTRY}")
    } else {
        RUNTIME_SITE_ENTRY.to_owned()
    };
    let search_corpus = render_search_corpus(&pages);
    let mut config = render_config(&root, options, docs_mode)?;
    let demo_shell = if mode == BuildMode::Production && docs_mode == DocsMode::Site {
        DEMO_SHELL
    } else {
        ""
    };
    config.push_str(&format!(
        "export const demoShell = {};\n",
        js_string(demo_shell)
    ));
    let required = |slot: &str| options.required_ui_slots.iter().any(|name| name == slot);
    let mut fixed = vec![
        (
            "runtime/header.tsx",
            if required("Header") {
                "export const DefaultHeader = () => null;"
            } else {
                include_str!("../runtime/header.tsx")
            },
        ),
        (
            "runtime/navigation.tsx",
            if required("Navigation") {
                "export const DefaultNavigation = () => null;"
            } else {
                include_str!("../runtime/navigation.tsx")
            },
        ),
        ("runtime/header.css", include_str!("../runtime/header.css")),
        (
            "runtime/navigation.css",
            include_str!("../runtime/navigation.css"),
        ),
        ("registry.ts", registry.as_str()),
        ("search-corpus.ts", search_corpus.as_str()),
        ("config.tsx", config.as_str()),
        ("runtime/app.tsx", RUNTIME_APP),
        ("api-data.ts", api_data.as_str()),
        ("runtime/api.tsx", include_str!("../runtime/api.tsx")),
        ("runtime/api.css", include_str!("../runtime/api.css")),
        (
            "runtime/search-dialog.tsx",
            include_str!("../runtime/search-dialog.tsx"),
        ),
        (
            "runtime/search-dialog.css",
            include_str!("../runtime/search-dialog.css"),
        ),
        (
            "runtime/demo-frame.tsx",
            include_str!("../runtime/demo-frame.tsx"),
        ),
        ("runtime/defaults.tsx", RUNTIME_DEFAULTS),
        ("runtime/ui.tsx", RUNTIME_UI),
        ("runtime/state.mjs", RUNTIME_STATE),
        ("runtime/routes.mjs", RUNTIME_ROUTES),
        ("runtime/search.mjs", RUNTIME_SEARCH),
        ("runtime/styles.css", RUNTIME_STYLE),
        ("runtime/content.css", RUNTIME_CONTENT_STYLE),
    ];
    let entry_relative = match docs_mode {
        DocsMode::Site => {
            fixed.push(("runtime/demo.css", include_str!("../runtime/demo.css")));
            fixed.push(("runtime/demo.tsx", RUNTIME_DEMO));
            fixed.push(("runtime/demo-source.ts", RUNTIME_DEMO_SOURCE));
            fixed.push(("runtime/site-entry.tsx", site_entry.as_str()));
            "runtime/site-entry.tsx"
        }
        DocsMode::Components => {
            fixed.extend([
                ("runtime/components.tsx", RUNTIME_COMPONENTS),
                ("runtime/components-state.mjs", RUNTIME_COMPONENT_STATE),
                ("runtime/components-entry.tsx", RUNTIME_COMPONENTS_ENTRY),
                ("runtime/components.css", RUNTIME_COMPONENT_STYLE),
                ("runtime/workbench-base.css", RUNTIME_WORKBENCH_STYLE),
            ]);
            "runtime/components-entry.tsx"
        }
    };
    for (relative, content) in fixed {
        insert_generation_file(&mut generation, PathBuf::from(relative), content.as_bytes())?;
    }

    let manifest_files = generation.manifest_files();
    let manifest = serde_json::to_vec_pretty(&GenerationManifest {
        files: manifest_files,
    })
    .expect("serializable manifest");
    insert_generation_file(&mut generation, PathBuf::from("manifest.json"), &manifest)?;
    let files = generation.seal();
    let entry_relative = projected_generation_path(Path::new(entry_relative))?;

    let mut watch_roots = vec![source_dir.clone(), root.join("src")];
    if let Some(ui) = &options.ui {
        watch_roots.push(absolute_from(&root, ui));
    }
    if let Some(preview) = &options.preview {
        watch_roots.push(absolute_from(&root, preview));
    }
    if let Some(theme) = &options.theme_css {
        watch_roots.push(absolute_from(&root, theme));
    }
    watch_roots.sort();
    watch_roots.dedup();

    let demo_descriptors = demos.iter().map(DemoInfo::descriptor).collect();
    let warnings = demos
        .iter()
        .flat_map(|demo| demo.warnings.iter().cloned())
        .collect();

    Ok(RenderedProject {
        root,
        files,
        entry_relative,
        watch_roots,
        routes,
        mode: docs_mode,
        demos: demo_descriptors,
        warnings,
        dev_modules,
    })
}

fn compile_page(root: &Path, source_dir: &Path, path: &Path) -> Result<CompiledPage, DocsError> {
    let identity = PageIdentity::from_paths(root, source_dir, path)?;
    let source = fs::read_to_string(path)
        .map_err(|error| DocsError::Io(path.to_path_buf(), error.to_string()))?;
    let mut constructs = Constructs::gfm();
    constructs.autolink = false;
    constructs.code_indented = false;
    constructs.html_flow = false;
    constructs.html_text = false;
    constructs.frontmatter = true;
    constructs.mdx_esm = true;
    constructs.mdx_expression_flow = true;
    constructs.mdx_expression_text = true;
    constructs.mdx_jsx_flow = true;
    constructs.mdx_jsx_text = true;
    let ast = markdown::to_mdast(
        &source,
        &ParseOptions {
            constructs,
            mdx_esm_parse: Some(Box::new(parse_mdx_esm)),
            ..ParseOptions::default()
        },
    )
    .map_err(|error| DocsError::Mdx(path.to_path_buf(), error.to_string()))?;
    validate_compile_components(path, &ast)?;

    let frontmatter = find_frontmatter(path, &ast)?;
    let headings = HeadingPlan::from_ast(&ast).headings;
    let search_text = collect_search_text(&ast);
    let title = frontmatter
        .title
        .clone()
        .or_else(|| headings.first().map(|heading| heading.title.clone()))
        .unwrap_or_else(|| {
            title_case(
                path.file_stem()
                    .and_then(|value| value.to_str())
                    .unwrap_or("Page"),
            )
        });
    let kind = frontmatter.kind.unwrap_or_else(|| "guide".to_string());
    if !matches!(
        kind.as_str(),
        "overview" | "tutorial" | "guide" | "reference" | "component"
    ) {
        return Err(DocsError::Frontmatter(
            path.to_path_buf(),
            format!("kind `{kind}` must be overview, tutorial, guide, reference, or component"),
        ));
    }
    let status = frontmatter.status.unwrap_or_else(|| "stable".to_string());
    if !matches!(
        status.as_str(),
        "stable" | "beta" | "experimental" | "deprecated"
    ) {
        return Err(DocsError::Frontmatter(
            path.to_path_buf(),
            format!("status `{status}` must be stable, beta, experimental, or deprecated"),
        ));
    }
    let route = RouteInfo {
        id: identity.id.clone(),
        file: identity.source_file.clone(),
        title,
        description: frontmatter.description,
        kind,
        group: String::new(),
        group_id: String::new(),
        section: String::new(),
        section_id: String::new(),
        slug: identity.route_path.encoded.clone(),
        status,
        draft: frontmatter.draft,
        hidden: frontmatter.hidden,
        headings,
    };

    let mut renderer = Renderer::new(&route.file, &route.headings);
    let body = renderer.render_root(&ast);
    let uses_demos = renderer.uses_demos;
    let rewritten_esm = rewrite_mdx_esm(root, path, &ast)?;
    let api_entries = collect_api_entries(root, path, &route.file, &ast)?;
    Ok(CompiledPage {
        identity,
        route,
        search_text,
        module_plan: PageModulePlan {
            source,
            rewritten_esm,
            uses_demos,
            body,
        },
        api_entries,
    })
}

impl CompiledPage {
    fn render_module(&self) -> RenderedPageModule {
        self.module_plan
            .render(&self.identity, &self.route, !self.api_entries.is_empty())
    }
}

impl PageModulePlan {
    fn render(
        &self,
        identity: &PageIdentity,
        route: &RouteInfo,
        uses_api: bool,
    ) -> RenderedPageModule {
        let meta_json = serde_json::to_string(route).expect("serializable route");
        let mut writer = ModuleWriter::new(&self.source);
        writer.push_synthetic(
            "import { MdxPage, CodeBlock } from \"@@wake/docs/runtime/app.tsx\";\n",
        );
        if uses_api {
            writer.push_synthetic("import { API } from \"@@wake/docs/runtime/api.tsx\";\n");
        }
        if self.uses_demos {
            writer
                .push_synthetic("import { Demo, Demos } from \"@@wake/docs/runtime/demo.tsx\";\n");
        }
        for fragment in &self.rewritten_esm.fragments {
            match (fragment.source_offset, fragment.kind) {
                (Some(offset), SourceFragmentKind::Exact) => {
                    writer.push_exact(&fragment.text, offset);
                }
                (Some(offset), SourceFragmentKind::DerivedToken) => {
                    writer.push_derived(&fragment.text, offset);
                }
                (None, _) => writer.push_synthetic(&fragment.text),
            }
        }
        writer.push_synthetic(&format!(
            "\nexport const __wakeMeta = {meta_json};\nexport default function WakeMdxContent() {{\n  return <MdxPage meta={{__wakeMeta}}>\n"
        ));
        for node in &self.body {
            writer.push_synthetic("    ");
            if let Some(offset) = node.source_offset {
                writer.push_derived(&node.code, offset);
            } else {
                writer.push_synthetic(&node.code);
            }
            writer.push_synthetic("\n");
        }
        writer.push_synthetic("  </MdxPage>;\n}\n");
        let map_name = Path::new(&identity.generated_map)
            .file_name()
            .and_then(|value| value.to_str())
            .unwrap_or("page.tsx.map");
        writer.push_synthetic(&format!("//# sourceMappingURL={map_name}\n"));
        let source_map = writer.render_source_map(identity, &self.source);
        let code = writer.finish();
        RenderedPageModule { code, source_map }
    }
}

fn find_frontmatter(path: &Path, ast: &Node) -> Result<Frontmatter, DocsError> {
    for node in ast.children().map(Vec::as_slice).unwrap_or_default() {
        if let Node::Toml(frontmatter) = node {
            return toml::from_str(&frontmatter.value)
                .map_err(|error| DocsError::Frontmatter(path.to_path_buf(), error.to_string()));
        }
    }
    Ok(Frontmatter::default())
}

fn apply_navigation(
    source_dir: &Path,
    pages: &mut [(PathBuf, CompiledPage)],
) -> Result<(), DocsError> {
    let path = source_dir.join("navigation.toml");
    let source = fs::read_to_string(&path)
        .map_err(|error| DocsError::Navigation(path.clone(), error.to_string()))?;
    let navigation: NavigationConfig = toml::from_str(&source)
        .map_err(|error| DocsError::Navigation(path.clone(), error.to_string()))?;
    if navigation.groups.is_empty() {
        return Err(DocsError::Navigation(
            path,
            "at least one [[group]] is required".to_string(),
        ));
    }

    let mut group_ids = BTreeSet::new();
    let mut placements = BTreeMap::<String, (usize, String, String, String, String)>::new();
    let mut order = 0usize;
    for group in &navigation.groups {
        validate_navigation_id(&path, "group", &group.id)?;
        if group.title.trim().is_empty() {
            return Err(DocsError::Navigation(
                path.clone(),
                format!("group `{}` must have a title", group.id),
            ));
        }
        if !group_ids.insert(group.id.clone()) {
            return Err(DocsError::Navigation(
                path.clone(),
                format!("duplicate group id `{}`", group.id),
            ));
        }
        for page in &group.pages {
            insert_navigation_page(&path, &mut placements, page, order, group, None)?;
            order += 1;
        }
        let mut section_ids = BTreeSet::new();
        for section in &group.sections {
            validate_navigation_id(&path, "section", &section.id)?;
            if section.title.trim().is_empty() || section.pages.is_empty() {
                return Err(DocsError::Navigation(
                    path.clone(),
                    format!(
                        "section `{}/{}` must have a title and at least one page",
                        group.id, section.id
                    ),
                ));
            }
            if !section_ids.insert(section.id.clone()) {
                return Err(DocsError::Navigation(
                    path.clone(),
                    format!("duplicate section id `{}/{}`", group.id, section.id),
                ));
            }
            for page in &section.pages {
                insert_navigation_page(&path, &mut placements, page, order, group, Some(section))?;
                order += 1;
            }
        }
    }

    let known = pages
        .iter()
        .map(|(_, page)| page.route.id.clone())
        .collect::<BTreeSet<_>>();
    for id in placements.keys() {
        if !known.contains(id) {
            return Err(DocsError::Navigation(
                path.clone(),
                format!("navigation references missing page `{id}`"),
            ));
        }
    }
    for (_, page) in pages.iter_mut() {
        if let Some((_, group_id, group, section_id, section)) = placements.get(&page.route.id) {
            page.route.group_id.clone_from(group_id);
            page.route.group.clone_from(group);
            page.route.section_id.clone_from(section_id);
            page.route.section.clone_from(section);
        } else if !page.route.hidden {
            return Err(DocsError::Navigation(
                path.clone(),
                format!(
                    "page `{}` is not listed in navigation.toml; list it or set hidden = true",
                    page.route.id
                ),
            ));
        }
    }
    pages.sort_by_key(|(_, page)| {
        placements
            .get(&page.route.id)
            .map_or(usize::MAX, |placement| placement.0)
    });
    Ok(())
}

fn validate_navigation_id(path: &Path, kind: &str, id: &str) -> Result<(), DocsError> {
    let valid = !id.is_empty()
        && id
            .chars()
            .all(|ch| ch.is_ascii_lowercase() || ch.is_ascii_digit() || ch == '-');
    if valid {
        Ok(())
    } else {
        Err(DocsError::Navigation(
            path.to_path_buf(),
            format!("{kind} id `{id}` must use lowercase ASCII letters, digits, and hyphens"),
        ))
    }
}

fn normalized_page_id(value: &str) -> String {
    let value = value.trim().trim_matches('/').replace('\\', "/");
    value.strip_suffix(".mdx").unwrap_or(&value).to_string()
}

fn insert_navigation_page(
    path: &Path,
    placements: &mut BTreeMap<String, (usize, String, String, String, String)>,
    page: &str,
    order: usize,
    group: &NavigationGroup,
    section: Option<&NavigationSection>,
) -> Result<(), DocsError> {
    let id = normalized_page_id(page);
    if id.is_empty() {
        return Err(DocsError::Navigation(
            path.to_path_buf(),
            format!("group `{}` contains an empty page id", group.id),
        ));
    }
    let placement = (
        order,
        group.id.clone(),
        group.title.clone(),
        section.map_or_else(String::new, |section| section.id.clone()),
        section.map_or_else(String::new, |section| section.title.clone()),
    );
    if placements.insert(id.clone(), placement).is_some() {
        return Err(DocsError::Navigation(
            path.to_path_buf(),
            format!("page `{id}` appears more than once"),
        ));
    }
    Ok(())
}

#[derive(Debug)]
struct HeadingPlan {
    headings: Vec<HeadingInfo>,
}

impl HeadingPlan {
    fn from_ast(ast: &Node) -> Self {
        let mut headings = Vec::new();
        let mut allocated = BTreeMap::<String, usize>::new();
        visit(ast, &mut |node| {
            if let Node::Heading(heading) = node {
                let title = heading
                    .children
                    .iter()
                    .map(Node::to_string)
                    .collect::<String>();
                let base = slugify(&title);
                let count = allocated.entry(base.clone()).or_default();
                let id = if *count == 0 {
                    base
                } else {
                    format!("{base}-{count}")
                };
                *count += 1;
                headings.push(HeadingInfo {
                    depth: heading.depth,
                    id,
                    title,
                });
            }
        });
        Self { headings }
    }
}

fn collect_search_text(ast: &Node) -> String {
    let mut search_text = String::new();
    visit(ast, &mut |node| {
        let value = match node {
            Node::Text(value) => &value.value,
            Node::InlineCode(value) => &value.value,
            Node::Code(value) => &value.value,
            _ => return,
        };
        for word in value.split_whitespace() {
            if !search_text.is_empty() {
                search_text.push(' ');
            }
            search_text.push_str(word);
        }
    });
    search_text
}

fn validate_compile_components(path: &Path, ast: &Node) -> Result<(), DocsError> {
    let mut error = None;
    visit(ast, &mut |node| {
        let (name, attributes) = match node {
            Node::MdxJsxFlowElement(element) => (element.name.as_deref(), &element.attributes),
            Node::MdxJsxTextElement(element) => (element.name.as_deref(), &element.attributes),
            _ => return,
        };
        let Some(name @ ("Demo" | "Demos" | "API")) = name else {
            return;
        };
        if error.is_some() {
            return;
        }
        if attributes
            .iter()
            .any(|attribute| matches!(attribute, AttributeContent::Expression(_)))
        {
            error = Some(macro_error(
                path,
                node,
                format!("<{name}> does not accept spread attributes at compile time"),
            ));
            return;
        }
        let required: &[&str] = match name {
            "Demo" => &["src"],
            "Demos" => &["glob"],
            "API" => &["source", "symbol"],
            _ => &[],
        };
        for key in required {
            let attribute = attributes.iter().find_map(|attribute| match attribute {
                AttributeContent::Property(property) if property.name == *key => Some(property),
                _ => None,
            });
            if attribute
                .and_then(|attribute| static_string(attribute.value.as_ref()))
                .is_none()
            {
                error = Some(macro_error(
                    path,
                    node,
                    format!("<{name}> attribute `{key}` must be a static string literal"),
                ));
                return;
            }
        }
        for attribute in attributes {
            let AttributeContent::Property(attribute) = attribute else {
                continue;
            };
            let compile_time = matches!(
                (name, attribute.name.as_str()),
                ("Demo", "src")
                    | ("Demos", "glob")
                    | ("Demos", "columns")
                    | ("API", "source")
                    | ("API", "symbol")
                    | ("API", "component")
            );
            if compile_time && !is_static_value(attribute.value.as_ref()) {
                error = Some(macro_error(
                    path,
                    node,
                    format!(
                        "<{name}> attribute `{}` must be a static literal",
                        attribute.name
                    ),
                ));
                return;
            }
        }
    });
    error.map_or(Ok(()), Err)
}

fn macro_error(path: &Path, node: &Node, message: String) -> DocsError {
    let point = node.position().map(|position| &position.start);
    DocsError::InvalidMacro {
        path: path.to_path_buf(),
        line: point.map_or(1, |point| point.line),
        column: point.map_or(1, |point| point.column),
        message,
    }
}

fn collect_api_entries(
    root: &Path,
    page_path: &Path,
    page_file: &str,
    ast: &Node,
) -> Result<Vec<ApiEntry>, DocsError> {
    let mut requests = Vec::new();
    visit(ast, &mut |node| {
        let attributes = match node {
            Node::MdxJsxFlowElement(element) if element.name.as_deref() == Some("API") => {
                Some(&element.attributes)
            }
            Node::MdxJsxTextElement(element) if element.name.as_deref() == Some("API") => {
                Some(&element.attributes)
            }
            _ => None,
        };
        let Some(attributes) = attributes else {
            return;
        };
        let source = literal_attribute(attributes, "source");
        let symbol = literal_attribute(attributes, "symbol");
        let component = literal_attribute(attributes, "component");
        if let (Some(source), Some(symbol)) = (source, symbol) {
            requests.push((source, symbol, component));
        }
    });

    let mut entries = Vec::new();
    for (source, symbol, component) in requests {
        let source_path = page_path.parent().unwrap_or(root).join(&source);
        let mut doc = wake_tsdoc::extract_api(&source_path, &symbol, component.as_deref())
            .map_err(|error| DocsError::Api(source_path.clone(), error.to_string()))?;
        relativize_api_sources(root, &mut doc);
        entries.push(ApiEntry {
            key: format!("{page_file}|{source}|{symbol}"),
            value: doc,
        });
    }
    Ok(entries)
}

fn relativize_api_sources(root: &Path, doc: &mut wake_tsdoc::ApiDoc) {
    fn relative(root: &Path, value: &str) -> String {
        let path = Path::new(value);
        if path.is_absolute() {
            slash_path(path.strip_prefix(root).unwrap_or(path))
        } else {
            value.replace('\\', "/")
        }
    }
    doc.source = relative(root, &doc.source);
    for prop in &mut doc.props {
        prop.source = relative(root, &prop.source);
    }
    for group in &mut doc.inherited {
        group.source = relative(root, &group.source);
    }
}

// Declare each group once and each section once within its group. First use follows the
// final manifest order, even when a group's first visible page belongs to a section.
#[derive(Default)]
struct RegistryNavigation<'a> {
    groups: BTreeMap<&'a str, usize>,
    sections: BTreeMap<(&'a str, &'a str), usize>,
    group_routes: Vec<&'a RouteInfo>,
    section_routes: Vec<(usize, &'a RouteInfo)>,
}

impl<'a> RegistryNavigation<'a> {
    fn reference(&mut self, route: &'a RouteInfo) -> String {
        let group = *self.groups.entry(&route.group_id).or_insert_with(|| {
            self.group_routes.push(route);
            self.group_routes.len() - 1
        });
        if route.section_id.is_empty() {
            return format!("g{group}");
        }
        let section = self
            .sections
            .entry((&route.group_id, &route.section_id))
            .or_insert_with(|| {
                self.section_routes.push((group, route));
                self.section_routes.len() - 1
            });
        format!("s{section}")
    }

    fn write_declarations(&self, out: &mut String) {
        // Small registries cost less as literals. Keep one object per group or section.
        let compact_groups = self.groups.len() >= 6;
        if compact_groups {
            out.push_str(
                "function group(group_id: string, group: string) { return { group_id, group }; }\n",
            );
        }
        for (i, route) in self.group_routes.iter().enumerate() {
            let id = js_string(&route.group_id);
            let title = js_string(&route.group);
            if compact_groups {
                out.push_str(&format!("const g{i} = group({id}, {title});\n"));
            } else {
                out.push_str(&format!(
                    "const g{i} = {{ group_id: {id}, group: {title} }};\n"
                ));
            }
        }
        let compact_sections = self.sections.len() >= 5;
        if compact_sections {
            out.push_str("function section(parent: object, section_id: string, section: string) { return { ...parent, section_id, section }; }\n");
        }
        for (i, (group, route)) in self.section_routes.iter().enumerate() {
            let id = js_string(&route.section_id);
            let title = js_string(&route.section);
            if compact_sections {
                out.push_str(&format!("const s{i} = section(g{group}, {id}, {title});\n"));
            } else {
                out.push_str(&format!(
                    "const s{i} = {{ ...g{group}, section_id: {id}, section: {title} }};\n"
                ));
            }
        }
    }
}

fn render_registry(
    pages: &[(PathBuf, CompiledPage)],
    demos: &[DemoInfo],
    mode: DocsMode,
    demand: Option<(&str, &[DevModule])>,
) -> String {
    let mut navigation = RegistryNavigation::default();
    let mut records = String::new();
    let loader = |kind: &str, id: &str, request: &str| {
        if let Some((base, modules)) = demand {
            let key = dev_module_key(kind, id);
            if modules.iter().any(|module| module.key == key) {
                return format!("loadDevModule({}, {})", js_string(base), js_string(&key));
            }
        }
        format!("import({})", js_string(request))
    };
    for (_, page) in pages {
        let route = &page.route;
        let load = loader(
            "page",
            &route.id,
            &format!("@@wake/docs/{}", page.identity.generated_module),
        );
        let nav = if route.hidden {
            "undefined".to_string()
        } else {
            navigation.reference(route)
        };
        records.push_str(if route.hidden || route.draft {
            "  { ...page("
        } else {
            "  page("
        });
        records.push_str(&format!(
            "{}, {}, {nav}, () => {load}",
            js_string(&route.slug),
            js_string(&route.title),
        ));
        if route.status != "stable" {
            records.push_str(&format!(", {}", js_string(&route.status)));
        }
        records.push(')');
        if route.hidden {
            records.push_str(", hidden: true");
        }
        if route.draft {
            records.push_str(", draft: true");
        }
        records.push_str(if route.hidden || route.draft {
            " },\n"
        } else {
            ",\n"
        });
    }
    let mut output = String::from("// Generated by Wake. Do not edit.\n");
    if !pages.is_empty() {
        output.push_str("function page(slug: string, title: string, nav: object | undefined, load: () => Promise<unknown>, status?: string) { return { slug, title, nav, load, status }; }\n");
    }
    navigation.write_declarations(&mut output);
    let compact_demos = mode == DocsMode::Site && demos.len() >= 5;
    if compact_demos {
        output.push_str("function demo(id: string, title: string, load: () => Promise<unknown>, loadSource: () => Promise<unknown>) { return { id, title, load, loadSource }; }\n");
    }
    output.push_str("export const pages = [\n");
    output.push_str(&records);
    output.push_str("] as const;\nexport const demos = [\n");
    for demo in demos {
        let metadata = match mode {
            DocsMode::Site if compact_demos => {
                format!("{}, {}", js_string(&demo.id), js_string(&demo.title))
            }
            DocsMode::Site => format!(
                "id: {}, title: {}",
                js_string(&demo.id),
                js_string(&demo.title)
            ),
            DocsMode::Components => format!(
                "...{}",
                json!({
                    "id": demo.id, "title": demo.title, "group": demo.group,
                    "component": demo.component, "order": demo.order,
                    "controls": demo.controls, "warnings": demo.warnings,
                })
            ),
        };
        let load = loader("demo", &demo.id, &demo.import_path);
        let source = loader(
            "source",
            &demo.id,
            &format!("@@wake/docs/demo-source/{}", demo.source_module),
        );
        if compact_demos {
            output.push_str(&format!(
                "  demo({metadata}, () => {load}, () => {source}),\n"
            ));
        } else {
            output.push_str(&format!(
                "  {{ {metadata}, load: () => {load}, loadSource: () => {source} }},\n"
            ));
        }
    }
    output.push_str("] as const;\n");
    output.push_str(if demand.is_some() {
        "export const developmentDemand = true;\n"
    } else {
        "export const developmentDemand = false;\n"
    });
    if demand.is_some() {
        output.push_str("import { loadDevModule } from '@@wake/docs/runtime/dev-loader.mjs';\n");
    }
    output
}

fn render_search_corpus(pages: &[(PathBuf, CompiledPage)]) -> String {
    #[derive(Serialize)]
    struct SearchPage<'a> {
        text: &'a str,
        #[serde(skip_serializing_if = "str::is_empty")]
        description: &'a str,
        #[serde(skip_serializing_if = "Vec::is_empty")]
        sections: Vec<(&'a str, &'a str)>,
        // Only API results join the file-based keys used by the MDX API macro.
        #[serde(skip_serializing_if = "Option::is_none")]
        file: Option<&'a str>,
    }

    let mut corpus = BTreeMap::new();
    for (_, page) in pages.iter().filter(|(_, page)| !page.route.hidden) {
        let route = &page.route;
        let sections = route
            .headings
            .iter()
            .filter(|heading| heading.depth > 1)
            .map(|heading| (heading.title.as_str(), heading.id.as_str()))
            .collect();
        corpus.insert(
            route.slug.as_str(),
            SearchPage {
                text: &page.search_text,
                description: &route.description,
                sections,
                file: (!page.api_entries.is_empty()).then_some(route.file.as_str()),
            },
        );
    }
    format!(
        "// Generated by Wake. Do not edit.\nexport {{ apiDocs }} from \"./api-data.ts\";\nexport const searchBySlug = {} as const;\n",
        serde_json::to_string(&corpus).expect("serializable search corpus"),
    )
}

fn render_config(
    root: &Path,
    options: &DocsOptions,
    docs_mode: DocsMode,
) -> Result<String, DocsError> {
    let mut output = String::from("import type { DOMChild } from \"@crab-dev/aot-dom\";\n");
    for name in &options.required_ui_slots {
        if options.ui.is_none() || !matches!(name.as_str(), "Header" | "Navigation") {
            return Err(DocsError::InvalidConfig(
                "docs.required_ui_slots requires docs.ui and supports Header and Navigation".into(),
            ));
        }
    }
    if let Some(ui) = &options.ui {
        if docs_mode != DocsMode::Site {
            return Err(DocsError::InvalidConfig(
                "docs.ui is only supported in Site mode".into(),
            ));
        }
        if ui.as_os_str().is_empty() {
            return Err(DocsError::InvalidConfig(
                "docs.ui must name a module".into(),
            ));
        }
        output.push_str(&format!(
            "import {{ defineDocsUI }} from '@crab-dev/wake/docs';\nimport customUI from {};\nexport const ui = customUI;\n",
            js_string(&root_relative_alias(root, &absolute_from(root, ui))?)
        ));
        if options.required_ui_slots.is_empty() {
            output.push_str("export function resolveUI() { return defineDocsUI(ui); }\n");
        } else {
            let slots = serde_json::to_string(&options.required_ui_slots).expect("slot names");
            output.push_str(&format!(
                "export function resolveUI() {{\n  const components = defineDocsUI(ui);\n  for (const name of {slots} as const) {{\n    if (!components[name]) throw new Error('Missing required Docs UI slot ' + name);\n  }}\n  return components;\n}}\n"
            ));
        }
    } else {
        output.push_str("export const ui = {};\nexport function resolveUI() { return ui; }\n");
    }
    if let Some(css) = &options.theme_css {
        output.push_str(&format!(
            "import {};\n",
            js_string(&root_relative_alias(root, &absolute_from(root, css))?)
        ));
    }
    if let Some(preview) = &options.preview {
        output.push_str(&format!(
            "export {{ default as Preview }} from {};\n",
            js_string(&root_relative_alias(root, &absolute_from(root, preview))?)
        ));
    } else {
        output.push_str("export function Preview({ children }: { children: DOMChild }) { return <div className=\"demo-default-preview\">{children}</div>; }\n");
    }
    let base_path = normalize_base(&options.base_path);
    let logo = options
        .logo
        .as_deref()
        .map(|value| public_asset_url(&base_path, value));
    let config = json!({
        "title": options.title, "description": options.description, "locale": options.locale, "logo": logo,
        "repositoryUrl": options.repository_url, "basePath": base_path,
        "defaultTheme": options.default_theme, "accentColor": options.accent_color,
        "customPreview": options.preview.is_some(),
        "presentation": options.presentation.as_str(),
        "mode": docs_mode.as_str(),
    });
    output.push_str(&format!(
        "export const siteConfig = {} as const;\n",
        serde_json::to_string(&config).expect("serializable config")
    ));
    Ok(output)
}

fn public_asset_url(base_path: &str, value: &str) -> String {
    if value.starts_with("http://")
        || value.starts_with("https://")
        || value.starts_with("//")
        || value.starts_with("data:")
        || value.starts_with('#')
    {
        return value.to_string();
    }
    let asset = value.trim_start_matches('/');
    if base_path == "/" {
        format!("/{asset}")
    } else if value.starts_with(base_path) {
        value.to_string()
    } else {
        format!("{base_path}{asset}")
    }
}

struct Renderer<'a> {
    page_file: &'a str,
    headings: &'a [HeadingInfo],
    heading_index: usize,
    uses_demos: bool,
}

#[derive(Debug)]
struct RenderedNode {
    code: String,
    source_offset: Option<usize>,
}

impl<'a> Renderer<'a> {
    fn new(page_file: &'a str, headings: &'a [HeadingInfo]) -> Self {
        Self {
            page_file,
            headings,
            heading_index: 0,
            uses_demos: false,
        }
    }

    fn render_root(&mut self, node: &Node) -> Vec<RenderedNode> {
        let mut output = Vec::new();
        if let Some(children) = node.children() {
            for child in children {
                if !matches!(child, Node::Toml(_) | Node::Yaml(_) | Node::MdxjsEsm(_)) {
                    output.push(RenderedNode {
                        code: self.render(child),
                        source_offset: child.position().map(|position| position.start.offset),
                    });
                }
            }
        }
        output
    }

    fn render(&mut self, node: &Node) -> String {
        match node {
            Node::Root(value) => self.render_children(&value.children),
            Node::Paragraph(value) => self.render_paragraph(&value.children),
            Node::Heading(value) => {
                let heading = self
                    .headings
                    .get(self.heading_index)
                    .expect("heading plan and renderer traversal must stay aligned");
                self.heading_index += 1;
                debug_assert_eq!(heading.depth, value.depth);
                let id = heading.id.clone();
                let title = heading.title.clone();
                let content = self.render_children(&value.children);
                format!(
                    "<h{} id={} aria-label={}>{}<a className=\"heading-anchor\" href={} aria-label={}>#</a></h{}>",
                    value.depth,
                    js_braced(&id),
                    js_braced(&title),
                    content,
                    js_braced(&format!("#{id}")),
                    js_braced(&format!("Section: {title}")),
                    value.depth
                )
            }
            Node::Text(value) => js_braced(&value.value),
            Node::Emphasis(value) => format!("<em>{}</em>", self.render_children(&value.children)),
            Node::Strong(value) => {
                format!("<strong>{}</strong>", self.render_children(&value.children))
            }
            Node::Delete(value) => format!("<del>{}</del>", self.render_children(&value.children)),
            Node::InlineCode(value) => format!("<code>{}</code>", js_braced(&value.value)),
            Node::InlineMath(value) => format!(
                "<code className=\"math-inline\">{}</code>",
                js_braced(&value.value)
            ),
            Node::Break(_) => "<br />".to_string(),
            Node::Blockquote(value) => format!(
                "<blockquote>{}</blockquote>",
                self.render_children(&value.children)
            ),
            Node::List(value) => {
                let tag = if value.ordered { "ol" } else { "ul" };
                let class_name = if value
                    .children
                    .iter()
                    .any(|node| matches!(node, Node::ListItem(item) if item.checked.is_some()))
                {
                    " className=\"task-list\""
                } else {
                    ""
                };
                let start = value
                    .start
                    .filter(|start| *start != 1)
                    .map_or(String::new(), |start| format!(" start={{{start}}}"));
                format!(
                    "<{tag}{class_name}{start}>{}</{tag}>",
                    self.render_children(&value.children)
                )
            }
            Node::ListItem(value) => {
                let checkbox = value.checked.map_or(String::new(), |checked| {
                    format!("<input type=\"checkbox\" checked={{{checked}}} disabled />")
                });
                let class_name = if value.checked.is_some() {
                    " className=\"task-list-item\""
                } else {
                    ""
                };
                format!(
                    "<li{class_name}>{checkbox}{}</li>",
                    self.render_children(&value.children)
                )
            }
            Node::Code(value) => {
                render_code_block(value.lang.as_deref(), value.meta.as_deref(), &value.value)
            }
            Node::Math(value) => format!(
                "<pre className=\"math-block\"><code>{}</code></pre>",
                js_braced(&value.value)
            ),
            Node::ThematicBreak(_) => "<hr />".to_string(),
            Node::Link(value) => {
                let title = value.title.as_deref().map_or(String::new(), |title| {
                    format!(" title={}", js_braced(title))
                });
                format!(
                    "<a href={}{title}>{}</a>",
                    js_braced(&value.url),
                    self.render_children(&value.children)
                )
            }
            Node::Image(value) => {
                let title = value.title.as_deref().map_or(String::new(), |title| {
                    format!(" title={}", js_braced(title))
                });
                format!(
                    "<img src={} alt={}{title} />",
                    js_braced(&value.url),
                    js_braced(&value.alt)
                )
            }
            Node::Table(value) => self.render_table(&value.children),
            Node::TableRow(value) => format!("<tr>{}</tr>", self.render_children(&value.children)),
            Node::TableCell(value) => format!("<td>{}</td>", self.render_children(&value.children)),
            Node::MdxTextExpression(value) => render_expression(&value.value),
            Node::MdxFlowExpression(value) => render_expression(&value.value),
            Node::MdxJsxFlowElement(value) => {
                self.render_jsx(value.name.as_deref(), &value.attributes, &value.children)
            }
            Node::MdxJsxTextElement(value) => {
                self.render_jsx(value.name.as_deref(), &value.attributes, &value.children)
            }
            Node::Html(value) => value.value.clone(),
            Node::LinkReference(value) => format!(
                "<a href={}>{}</a>",
                js_braced(&format!("#{}", value.identifier)),
                self.render_children(&value.children)
            ),
            Node::ImageReference(value) => format!(
                "<img alt={} data-reference={} />",
                js_braced(&value.alt),
                js_braced(&value.identifier)
            ),
            Node::FootnoteReference(value) => format!(
                "<sup><a href={}>{}</a></sup>",
                js_braced(&format!("#fn-{}", value.identifier)),
                js_braced(&value.identifier)
            ),
            Node::FootnoteDefinition(value) => format!(
                "<aside id={} className=\"footnote\">{}</aside>",
                js_braced(&format!("fn-{}", value.identifier)),
                self.render_children(&value.children)
            ),
            Node::Definition(_) | Node::Toml(_) | Node::Yaml(_) | Node::MdxjsEsm(_) => {
                String::new()
            }
        }
    }

    fn render_children(&mut self, children: &[Node]) -> String {
        children.iter().map(|child| self.render(child)).collect()
    }

    fn render_paragraph(&mut self, children: &[Node]) -> String {
        let jsx_only = children
            .iter()
            .filter(|child| !is_whitespace_text(child))
            .all(is_jsx_node);
        if !children
            .iter()
            .any(|child| is_paragraph_block_boundary(child, jsx_only))
        {
            return format!("<p>{}</p>", self.render_children(children));
        }

        let mut output = String::new();
        let mut phrasing = Vec::new();
        for child in children {
            if is_paragraph_block_boundary(child, jsx_only) {
                self.flush_paragraph_phrasing(&mut output, &mut phrasing);
                output.push_str(&self.render(child));
            } else {
                phrasing.push(child);
            }
        }
        self.flush_paragraph_phrasing(&mut output, &mut phrasing);
        output
    }

    fn flush_paragraph_phrasing(&mut self, output: &mut String, phrasing: &mut Vec<&Node>) {
        if phrasing.iter().any(|child| !is_whitespace_text(child)) {
            output.push_str("<p>");
            for child in phrasing.iter() {
                output.push_str(&self.render(child));
            }
            output.push_str("</p>");
        }
        phrasing.clear();
    }

    fn render_table(&mut self, rows: &[Node]) -> String {
        let Some((head, body)) = rows.split_first() else {
            return "<div className=\"table-scroll\"><table /></div>".to_string();
        };
        let head = self.render_table_row(head, "th");
        let body = body
            .iter()
            .map(|row| self.render_table_row(row, "td"))
            .collect::<String>();
        format!(
            "<div className=\"table-scroll\"><table><thead>{head}</thead><tbody>{body}</tbody></table></div>"
        )
    }

    fn render_table_row(&mut self, row: &Node, cell: &str) -> String {
        let Node::TableRow(row) = row else {
            return self.render(row);
        };
        let cells = row
            .children
            .iter()
            .map(|node| match node {
                Node::TableCell(value) => {
                    format!("<{cell}>{}</{cell}>", self.render_children(&value.children))
                }
                _ => self.render(node),
            })
            .collect::<String>();
        format!("<tr>{cells}</tr>")
    }

    fn render_jsx(
        &mut self,
        name: Option<&str>,
        attributes: &[AttributeContent],
        children: &[Node],
    ) -> String {
        let Some(name) = name else {
            return format!("<>{}</>", self.render_children(children));
        };
        let mut attrs = render_attributes(attributes);
        self.uses_demos |= matches!(name, "Demo" | "Demos");
        if matches!(name, "Demo" | "Demos" | "API") {
            attrs.push_str(&format!(" __wakePage={}", js_braced(self.page_file)));
        }
        if children.is_empty() {
            format!("<{name}{attrs} />")
        } else {
            format!("<{name}{attrs}>{}</{name}>", self.render_children(children))
        }
    }
}

fn is_whitespace_text(node: &Node) -> bool {
    matches!(node, Node::Text(value) if value.value.trim().is_empty())
}

fn is_jsx_node(node: &Node) -> bool {
    matches!(
        node,
        Node::MdxJsxFlowElement(_) | Node::MdxJsxTextElement(_)
    )
}

fn is_paragraph_block_boundary(node: &Node, jsx_only: bool) -> bool {
    match node {
        Node::MdxJsxFlowElement(_) => true,
        Node::MdxJsxTextElement(element) => match element.name.as_deref() {
            Some(name) if is_html_block_element(name) => true,
            Some(name) => jsx_only && is_custom_jsx_name(name),
            None => {
                jsx_only
                    || element
                        .children
                        .iter()
                        .any(|child| is_paragraph_block_boundary(child, false))
            }
        },
        _ => false,
    }
}

fn is_custom_jsx_name(name: &str) -> bool {
    name.split('.').next().is_some_and(|head| {
        head.chars()
            .next()
            .is_some_and(|character| character.is_ascii_uppercase() || character == '_')
    })
}

fn is_html_block_element(name: &str) -> bool {
    matches!(
        name.to_ascii_lowercase().as_str(),
        "address"
            | "article"
            | "aside"
            | "blockquote"
            | "body"
            | "caption"
            | "col"
            | "colgroup"
            | "dd"
            | "details"
            | "dialog"
            | "div"
            | "dl"
            | "dt"
            | "fieldset"
            | "figcaption"
            | "figure"
            | "footer"
            | "form"
            | "h1"
            | "h2"
            | "h3"
            | "h4"
            | "h5"
            | "h6"
            | "head"
            | "header"
            | "hgroup"
            | "hr"
            | "html"
            | "legend"
            | "li"
            | "main"
            | "menu"
            | "nav"
            | "ol"
            | "p"
            | "pre"
            | "search"
            | "section"
            | "summary"
            | "table"
            | "tbody"
            | "td"
            | "tfoot"
            | "th"
            | "thead"
            | "tr"
            | "ul"
    )
}

fn render_attributes(attributes: &[AttributeContent]) -> String {
    let mut output = String::new();
    for attribute in attributes {
        match attribute {
            AttributeContent::Expression(expression) => {
                output.push_str(" {...(");
                output.push_str(&expression.value);
                output.push_str(")}");
            }
            AttributeContent::Property(property) => {
                output.push(' ');
                output.push_str(&property.name);
                if let Some(value) = &property.value {
                    match value {
                        AttributeValue::Literal(value) => {
                            output.push('=');
                            output.push_str(&js_braced(value));
                        }
                        AttributeValue::Expression(value) => {
                            output.push_str("={");
                            output.push_str(if value.value.trim().is_empty() {
                                "undefined"
                            } else {
                                &value.value
                            });
                            output.push('}');
                        }
                    }
                }
            }
        }
    }
    output
}

fn render_expression(value: &str) -> String {
    if value.trim().is_empty() {
        "{null}".to_string()
    } else {
        format!("{{{value}}}")
    }
}

fn parse_mdx_esm(value: &str) -> MdxSignal {
    let interner = Interner::new();
    let parsed = parse(value, &interner, SourceType::Tsx);
    let errors = parsed
        .diagnostics
        .iter()
        .filter(|diagnostic| diagnostic.is_error())
        .collect::<Vec<_>>();
    if errors.is_empty() {
        return MdxSignal::Ok;
    }

    let error = errors
        .iter()
        .find(|diagnostic| diagnostic_offset(diagnostic) < value.len())
        .copied()
        .unwrap_or(errors[0]);
    let message = error.message.clone();
    if errors
        .iter()
        .all(|diagnostic| diagnostic_offset(diagnostic) >= value.len())
    {
        MdxSignal::Eof(message, Box::default(), Box::default())
    } else {
        MdxSignal::Error(
            message,
            diagnostic_offset(error).min(value.len()),
            Box::default(),
            Box::default(),
        )
    }
}

fn diagnostic_offset(diagnostic: &wake_common::Diagnostic) -> usize {
    diagnostic
        .labels
        .iter()
        .find(|label| label.primary)
        .or_else(|| diagnostic.labels.first())
        .map_or(0, |label| label.span.lo as usize)
}

#[derive(Debug)]
struct SpecifierReplacement {
    span: Span,
    value: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SourceFragmentKind {
    Exact,
    DerivedToken,
}

#[derive(Debug)]
struct SourceFragment {
    text: String,
    source_offset: Option<usize>,
    kind: SourceFragmentKind,
}

#[derive(Debug)]
struct RewrittenEsm {
    fragments: Vec<SourceFragment>,
}

#[derive(Debug)]
struct MdxEsmBlock {
    value: String,
    stops: Vec<(usize, usize)>,
    source_start: usize,
}

fn rewrite_mdx_esm(root: &Path, page: &Path, ast: &Node) -> Result<RewrittenEsm, DocsError> {
    let mut blocks = Vec::new();
    visit(ast, &mut |node| {
        if let Node::MdxjsEsm(esm) = node {
            blocks.push(MdxEsmBlock {
                value: esm.value.clone(),
                stops: esm.stops.clone(),
                source_start: esm
                    .position
                    .as_ref()
                    .map_or(0, |position| position.start.offset),
            });
        }
    });

    let mut fragments = Vec::new();
    for block in blocks {
        let interner = Interner::new();
        let parsed = parse(&block.value, &interner, SourceType::Tsx);
        if let Some(error) = parsed
            .diagnostics
            .iter()
            .find(|diagnostic| diagnostic.is_error())
        {
            return Err(DocsError::Mdx(page.to_path_buf(), error.message.clone()));
        }
        let (tokens, lexer_diagnostics) = tokenize(&block.value);
        if let Some(error) = lexer_diagnostics
            .iter()
            .find(|diagnostic| diagnostic.is_error())
        {
            return Err(DocsError::Mdx(page.to_path_buf(), error.message.clone()));
        }
        let lexer = Lexer::new(&block.value);
        let mut replacements = Vec::new();
        for dependency in parsed.dependencies {
            if !matches!(
                dependency.kind,
                DependencyKind::Import | DependencyKind::ExportFrom | DependencyKind::DynamicImport
            ) {
                continue;
            }
            let specifier = dependency.specifier.as_str().ok_or_else(|| {
                DocsError::Mdx(
                    page.to_path_buf(),
                    "typed module specifier cannot be represented as a UTF-8 path".to_owned(),
                )
            })?;
            if !specifier.starts_with("./") && !specifier.starts_with("../") {
                continue;
            }
            let Some(token) =
                locate_dependency_specifier(&tokens, dependency.kind, dependency.span)
            else {
                return Err(DocsError::Mdx(
                    page.to_path_buf(),
                    format!(
                        "could not locate the typed module specifier `{specifier}` in its parser span"
                    ),
                ));
            };
            if lexer.string_value(token.span).as_str() != Some(specifier) {
                return Err(DocsError::Mdx(
                    page.to_path_buf(),
                    format!(
                        "typed module specifier `{specifier}` did not match its syntax-selected token"
                    ),
                ));
            }
            let resolved = normalize_path(&page.parent().unwrap_or(root).join(specifier));
            let Ok(relative) = resolved.strip_prefix(root) else {
                continue;
            };
            let raw = token.span.slice(&block.value);
            let quote = raw.chars().next().unwrap_or('"');
            replacements.push(SpecifierReplacement {
                span: token.span,
                value: format!("{quote}@@wake/docs-project/{}{quote}", slash_path(relative)),
            });
        }
        replacements.sort_by_key(|replacement| replacement.span.lo);
        replacements.dedup_by_key(|replacement| replacement.span);
        let mut cursor = 0;
        for replacement in replacements {
            append_exact_esm_fragments(
                &mut fragments,
                &block,
                cursor..replacement.span.lo as usize,
            );
            fragments.push(SourceFragment {
                text: replacement.value,
                source_offset: mdx_absolute_offset(&block, replacement.span.lo as usize),
                kind: SourceFragmentKind::DerivedToken,
            });
            cursor = replacement.span.hi as usize;
        }
        append_exact_esm_fragments(&mut fragments, &block, cursor..block.value.len());
        if !block.value.ends_with('\n') {
            fragments.push(SourceFragment {
                text: "\n".to_string(),
                source_offset: None,
                kind: SourceFragmentKind::Exact,
            });
        }
    }
    Ok(RewrittenEsm { fragments })
}

fn locate_dependency_specifier(
    tokens: &[Token],
    kind: DependencyKind,
    dependency_span: Span,
) -> Option<Token> {
    let within = tokens
        .iter()
        .copied()
        .filter(|token| dependency_span.contains(token.span))
        .collect::<Vec<_>>();
    match kind {
        DependencyKind::Import => {
            if let Some(token) = within
                .iter()
                .find(|token| token.kind == TokenKind::Str && token.span == dependency_span)
            {
                return Some(*token);
            }
            top_level_token_after(&within, TokenKind::Keyword(Keyword::From), TokenKind::Str)
        }
        DependencyKind::ExportFrom => {
            top_level_token_after(&within, TokenKind::Keyword(Keyword::From), TokenKind::Str)
        }
        DependencyKind::DynamicImport => {
            let import = within
                .iter()
                .position(|token| token.kind == TokenKind::Keyword(Keyword::Import))?;
            let lparen = within[import + 1..]
                .iter()
                .position(|token| token.kind == TokenKind::LParen)?
                + import
                + 1;
            within
                .get(lparen + 1)
                .copied()
                .filter(|token| token.kind == TokenKind::Str)
        }
        DependencyKind::Require => None,
    }
}

fn top_level_token_after(
    tokens: &[Token],
    marker: TokenKind,
    expected: TokenKind,
) -> Option<Token> {
    let mut depth = 0usize;
    for (index, token) in tokens.iter().enumerate() {
        match token.kind {
            TokenKind::LParen | TokenKind::LBrace | TokenKind::LBracket => depth += 1,
            TokenKind::RParen | TokenKind::RBrace | TokenKind::RBracket => {
                depth = depth.saturating_sub(1);
            }
            _ if depth == 0 && token.kind == marker => {
                if let Some(candidate) = tokens
                    .get(index + 1)
                    .copied()
                    .filter(|token| token.kind == expected)
                {
                    return Some(candidate);
                }
            }
            _ => {}
        }
    }
    None
}

fn append_exact_esm_fragments(
    fragments: &mut Vec<SourceFragment>,
    block: &MdxEsmBlock,
    range: std::ops::Range<usize>,
) {
    if range.is_empty() {
        return;
    }
    let mut boundaries = vec![range.start];
    boundaries.extend(
        block
            .stops
            .iter()
            .map(|(relative, _)| *relative)
            .filter(|relative| range.start < *relative && *relative < range.end),
    );
    boundaries.push(range.end);
    for pair in boundaries.windows(2) {
        let start = pair[0];
        let end = pair[1];
        fragments.push(SourceFragment {
            text: block.value[start..end].to_string(),
            source_offset: mdx_absolute_offset(block, start),
            kind: SourceFragmentKind::Exact,
        });
    }
}

fn mdx_absolute_offset(block: &MdxEsmBlock, relative: usize) -> Option<usize> {
    let mut selected = None;
    for &(stop_relative, stop_absolute) in &block.stops {
        if stop_relative > relative {
            break;
        }
        selected = Some((stop_relative, stop_absolute));
    }
    selected
        .map(|(stop_relative, stop_absolute)| stop_absolute + relative - stop_relative)
        .or_else(|| Some(block.source_start + relative))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct OriginalPoint {
    line: i64,
    column: i64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct GeneratedSegment {
    column: i64,
    original: Option<OriginalPoint>,
}

#[derive(Debug)]
struct ModuleWriter<'a> {
    source: &'a str,
    line_starts: Vec<usize>,
    code: String,
    line: usize,
    column: i64,
    mappings: Vec<Vec<GeneratedSegment>>,
}

impl<'a> ModuleWriter<'a> {
    fn new(source: &'a str) -> Self {
        let mut line_starts = vec![0];
        line_starts.extend(
            source
                .bytes()
                .enumerate()
                .filter_map(|(index, byte)| (byte == b'\n').then_some(index + 1)),
        );
        Self {
            source,
            line_starts,
            code: String::new(),
            line: 0,
            column: 0,
            mappings: vec![Vec::new()],
        }
    }

    fn push_synthetic(&mut self, value: &str) {
        self.push_raw(value);
    }

    fn push_exact(&mut self, value: &str, source_offset: usize) {
        let mut cursor = 0;
        while cursor < value.len() {
            let end = value[cursor..]
                .find('\n')
                .map_or(value.len(), |relative| cursor + relative);
            if end > cursor {
                self.push_mapped_line(&value[cursor..end], source_offset + cursor);
            }
            if end == value.len() {
                break;
            }
            self.push_raw("\n");
            cursor = end + 1;
        }
    }

    fn push_derived(&mut self, value: &str, source_offset: usize) {
        if value.is_empty() {
            return;
        }
        if let Some(newline) = value.find('\n') {
            if newline > 0 {
                self.push_mapped_line(&value[..newline], source_offset);
            }
            self.push_raw(&value[newline..]);
        } else {
            self.push_mapped_line(value, source_offset);
        }
    }

    fn push_mapped_line(&mut self, value: &str, source_offset: usize) {
        debug_assert!(!value.contains('\n'));
        if value.is_empty() {
            return;
        }
        self.push_segment(Some(self.original_point(source_offset)));
        self.push_raw(value);
        self.push_segment(None);
    }

    fn push_raw(&mut self, value: &str) {
        self.code.push_str(value);
        for character in value.chars() {
            if character == '\n' {
                self.line += 1;
                self.column = 0;
                if self.mappings.len() <= self.line {
                    self.mappings.push(Vec::new());
                }
            } else {
                self.column += character.len_utf16() as i64;
            }
        }
    }

    fn push_segment(&mut self, original: Option<OriginalPoint>) {
        let segment = GeneratedSegment {
            column: self.column,
            original,
        };
        let line = &mut self.mappings[self.line];
        if line.last().is_some_and(|last| last.column == self.column) {
            *line.last_mut().expect("checked last segment") = segment;
        } else {
            line.push(segment);
        }
    }

    fn original_point(&self, offset: usize) -> OriginalPoint {
        let offset = offset.min(self.source.len());
        let line = self.line_starts.partition_point(|start| *start <= offset) - 1;
        let column = self.source[self.line_starts[line]..offset]
            .encode_utf16()
            .count();
        OriginalPoint {
            line: line as i64,
            column: column as i64,
        }
    }

    fn render_source_map(&self, identity: &PageIdentity, source: &str) -> String {
        let line_count = self.code.lines().count();
        let mut encoded = String::new();
        let mut previous_source = 0i64;
        let mut previous_original_line = 0i64;
        let mut previous_original_column = 0i64;
        for line_index in 0..line_count {
            if line_index > 0 {
                encoded.push(';');
            }
            let mut previous_generated_column = 0i64;
            for (index, segment) in self
                .mappings
                .get(line_index)
                .into_iter()
                .flatten()
                .enumerate()
            {
                if index > 0 {
                    encoded.push(',');
                }
                encode_vlq(segment.column - previous_generated_column, &mut encoded);
                previous_generated_column = segment.column;
                if let Some(original) = segment.original {
                    encode_vlq(-previous_source, &mut encoded);
                    previous_source = 0;
                    encode_vlq(original.line - previous_original_line, &mut encoded);
                    previous_original_line = original.line;
                    encode_vlq(original.column - previous_original_column, &mut encoded);
                    previous_original_column = original.column;
                }
            }
        }
        serde_json::to_string(&json!({
            "version": 3,
            "file": identity.generated_module,
            "sources": [identity.source_file],
            "sourcesContent": [source],
            "names": [],
            "mappings": encoded,
        }))
        .expect("serializable source map")
    }

    fn finish(self) -> String {
        self.code
    }
}

fn encode_vlq(value: i64, output: &mut String) {
    const BASE64: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut value = if value < 0 {
        ((-value) as u64) * 2 + 1
    } else {
        value as u64 * 2
    };
    loop {
        let mut digit = value & 31;
        value >>= 5;
        if value > 0 {
            digit |= 32;
        }
        output.push(BASE64[digit as usize] as char);
        if value == 0 {
            break;
        }
    }
}

fn ensure_unique_routes(pages: &[(PathBuf, CompiledPage)]) -> Result<(), DocsError> {
    let mut routes = BTreeMap::new();
    for (path, page) in pages {
        if let Some(first) = routes.insert(page.route.slug.clone(), path.clone()) {
            return Err(DocsError::DuplicateRoute {
                slug: page.route.slug.clone(),
                first,
                second: path.clone(),
            });
        }
    }
    Ok(())
}

fn validate_options(options: &DocsOptions) -> Result<(), DocsError> {
    if options.locale.trim().is_empty() {
        return Err(DocsError::InvalidConfig(
            "locale must not be empty".to_string(),
        ));
    }
    if !matches!(options.default_theme.as_str(), "light" | "dark" | "system") {
        return Err(DocsError::InvalidConfig(
            "default_theme must be light, dark, or system".to_string(),
        ));
    }
    if let Some(accent_color) = &options.accent_color {
        let color = Regex::new(r"^#[0-9a-fA-F]{6}$").expect("valid color regex");
        if !color.is_match(accent_color) {
            return Err(DocsError::InvalidConfig(
                "accent_color must be a six-digit hex color".to_string(),
            ));
        }
    }
    Ok(())
}

fn scan_files(
    directory: &Path,
    mdx_files: &mut Vec<PathBuf>,
    demo_files: &mut Vec<PathBuf>,
) -> Result<(), DocsError> {
    let entries = fs::read_dir(directory)
        .map_err(|error| DocsError::Io(directory.to_path_buf(), error.to_string()))?;
    for entry in entries {
        let entry =
            entry.map_err(|error| DocsError::Io(directory.to_path_buf(), error.to_string()))?;
        let path = entry.path();
        if path.is_dir() {
            scan_files(&path, mdx_files, demo_files)?;
        } else {
            let name = path
                .file_name()
                .and_then(|value| value.to_str())
                .unwrap_or_default();
            if name.ends_with(".demo.tsx") {
                demo_files.push(path);
            } else if path.extension().and_then(|value| value.to_str()) == Some("mdx") {
                mdx_files.push(path);
            }
        }
    }
    Ok(())
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct GenerationManifest {
    files: Vec<String>,
}

#[derive(Debug, PartialEq, Eq)]
struct GenerationSnapshot {
    files: BTreeMap<PathBuf, Vec<u8>>,
}

#[derive(Debug, Default)]
struct RenderedFileTreeBuilder {
    files: OwnedFileTreeBuilder,
    manifest_files: BTreeSet<String>,
}

impl RenderedFileTreeBuilder {
    fn new() -> Self {
        Self::default()
    }

    fn manifest_files(&self) -> Vec<String> {
        self.manifest_files.iter().cloned().collect()
    }

    fn seal(self) -> OwnedFileTree {
        self.files.seal()
    }
}

trait GenerationTransactionOps {
    fn rename(&self, source: &Path, destination: &Path) -> std::io::Result<()>;
    fn remove_tree(&self, path: &Path) -> std::io::Result<()>;
}

struct HostGenerationTransactionOps;

impl GenerationTransactionOps for HostGenerationTransactionOps {
    fn rename(&self, source: &Path, destination: &Path) -> std::io::Result<()> {
        fs::rename(source, destination)
    }

    fn remove_tree(&self, path: &Path) -> std::io::Result<()> {
        fs::remove_dir_all(path)
    }
}

/// Acquires the persistent cross-process lock for one generated Docs namespace.
///
/// The lock file lives at the project `.wake` root, outside every replaceable `.wake/**/docs/generated`
/// directory. It is deliberately retained after publication: unlinking a locked file would let a
/// later process open a different inode and enter the transaction concurrently. Operating-system
/// file locks are released automatically if a publisher exits unexpectedly.
fn acquire_generation_commit_lock(lock_root: &Path) -> Result<fs::File, DocsError> {
    let lock_path = lock_root.join(GENERATION_COMMIT_LOCK_FILE);
    validate_generation_commit_lock_shape(&lock_path)?;
    let file = fs::OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(&lock_path)
        .map_err(|error| DocsError::Io(lock_path.clone(), error.to_string()))?;
    let started = Instant::now();
    loop {
        match file.try_lock() {
            Ok(()) => {
                validate_generation_commit_lock_shape(&lock_path)?;
                let opened = same_file::Handle::from_file(
                    file.try_clone()
                        .map_err(|error| DocsError::Io(lock_path.clone(), error.to_string()))?,
                )
                .map_err(|error| DocsError::Io(lock_path.clone(), error.to_string()))?;
                let named = same_file::Handle::from_path(&lock_path)
                    .map_err(|error| DocsError::Io(lock_path.clone(), error.to_string()))?;
                if opened != named {
                    return Err(DocsError::InvalidConfig(format!(
                        "generated Docs commit lock identity changed while acquiring it: {}",
                        lock_path.display()
                    )));
                }
                return Ok(file);
            }
            Err(error) => {
                let error: std::io::Error = error.into();
                if error.kind() != std::io::ErrorKind::WouldBlock {
                    return Err(DocsError::Io(lock_path.clone(), error.to_string()));
                }
                let remaining = GENERATION_COMMIT_LOCK_TIMEOUT.saturating_sub(started.elapsed());
                if remaining.is_zero() {
                    return Err(DocsError::Io(
                        lock_path,
                        "timed out waiting for the generated Docs commit lock".to_string(),
                    ));
                }
                thread::sleep(remaining.min(GENERATION_COMMIT_LOCK_RETRY));
            }
        }
    }
}

fn validate_generation_commit_lock_shape(lock_path: &Path) -> Result<(), DocsError> {
    match fs::symlink_metadata(lock_path) {
        Ok(metadata) => {
            if metadata_is_link_or_reparse_point(&metadata) || !metadata.is_file() {
                return Err(DocsError::InvalidConfig(format!(
                    "generated Docs commit lock must be a physical regular file: {}",
                    lock_path.display()
                )));
            }
            Ok(())
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(DocsError::Io(lock_path.to_path_buf(), error.to_string())),
    }
}

fn insert_generation_file(
    generation: &mut RenderedFileTreeBuilder,
    relative: PathBuf,
    content: &[u8],
) -> Result<(), DocsError> {
    let name = generation_relative_name(&relative)?;
    let relative = projected_generation_path(&relative)?;
    generation
        .files
        .insert(relative, content.to_vec())
        .map_err(|error| {
            DocsError::InvalidConfig(format!(
                "generated Docs output inventory is invalid: {error}"
            ))
        })?;
    let inserted = generation.manifest_files.insert(name);
    debug_assert!(inserted, "owned tree accepted a duplicate path identity");
    Ok(())
}

fn projected_generation_path(relative: &Path) -> Result<ProjectedRelativePath, DocsError> {
    ProjectedRelativePath::new(relative).map_err(|error| {
        DocsError::InvalidConfig(format!(
            "generated Docs output contains an unsafe path: {error}"
        ))
    })
}

fn rendered_file_map(files: &OwnedFileTree) -> BTreeMap<PathBuf, Vec<u8>> {
    files
        .iter()
        .map(|(relative, content)| (relative.as_path().to_path_buf(), content.to_vec()))
        .collect()
}

fn generation_relative_name(relative: &Path) -> Result<String, DocsError> {
    if relative.as_os_str().is_empty() {
        return Err(DocsError::InvalidConfig(
            "generated Docs output path must not be empty".to_string(),
        ));
    }
    let mut segments = Vec::new();
    for component in relative.components() {
        let Component::Normal(segment) = component else {
            return Err(DocsError::InvalidConfig(format!(
                "generated Docs output contains an unsafe path: {}",
                relative.display()
            )));
        };
        let segment = segment.to_str().ok_or_else(|| {
            DocsError::InvalidConfig(format!(
                "generated Docs output path is not valid UTF-8: {}",
                relative.display()
            ))
        })?;
        if segment.is_empty()
            || segment.contains(['/', '\\', ':'])
            || segment.ends_with('.')
            || segment.ends_with(' ')
        {
            return Err(DocsError::InvalidConfig(format!(
                "generated Docs output contains an unsafe path: {}",
                relative.display()
            )));
        }
        segments.push(segment);
    }
    Ok(segments.join("/"))
}

fn manifest_relative_path(value: &str) -> Result<PathBuf, DocsError> {
    if value.is_empty()
        || value.starts_with('/')
        || value.ends_with('/')
        || value.contains(['\\', ':'])
        || value
            .split('/')
            .any(|segment| segment.is_empty() || matches!(segment, "." | ".."))
    {
        return Err(DocsError::InvalidConfig(format!(
            "generated Docs manifest contains an unsafe path: {value}"
        )));
    }
    let relative = value.split('/').collect::<PathBuf>();
    if generation_relative_name(&relative)? != value {
        return Err(DocsError::InvalidConfig(format!(
            "generated Docs manifest contains a non-canonical path: {value}"
        )));
    }
    Ok(relative)
}

fn publish_generation(
    project_root: &Path,
    generated_dir: &Path,
    generation: &BTreeMap<PathBuf, Vec<u8>>,
) -> Result<Vec<PathBuf>, DocsError> {
    publish_generation_with_ops(
        project_root,
        generated_dir,
        generation,
        &HostGenerationTransactionOps,
    )
}

fn publish_generation_with_ops(
    project_root: &Path,
    generated_dir: &Path,
    generation: &BTreeMap<PathBuf, Vec<u8>>,
    ops: &dyn GenerationTransactionOps,
) -> Result<Vec<PathBuf>, DocsError> {
    validate_generation_namespace(project_root, generated_dir)?;
    validate_generation_files(generated_dir, generation)?;
    let _transaction_guard = GENERATION_TRANSACTION_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    validate_existing_generation_ancestors(project_root, generated_dir)?;
    let lock_root = project_root.join(".wake");
    ensure_physical_generation_directory(project_root, &lock_root)?;
    let _commit_lock = acquire_generation_commit_lock(&lock_root)?;
    // Lock acquisition is an observable filesystem operation. Revalidate the complete physical
    // namespace while holding the project-wide cross-process guard before creating a possibly
    // nested parent, or inspecting and replacing any accepted generation.
    validate_existing_generation_ancestors(project_root, generated_dir)?;
    let parent = generated_dir.parent().ok_or_else(|| {
        DocsError::InvalidConfig(format!(
            "generated Docs directory has no parent: {}",
            generated_dir.display()
        ))
    })?;
    ensure_physical_generation_directory(project_root, parent)?;
    let previous = inspect_generation_tree(generated_dir)?;
    let changed_files = generation_changes(
        generated_dir,
        previous.as_ref().map(|snapshot| &snapshot.files),
        generation,
    );
    if changed_files.is_empty() {
        return Ok(changed_files);
    }

    let stage = tempfile::Builder::new()
        .prefix(".wake-docs-next-")
        .tempdir_in(parent)
        .map_err(|error| DocsError::Io(parent.to_path_buf(), error.to_string()))?;
    for (relative, content) in generation {
        let output = stage.path().join(relative);
        let output_parent = output.parent().unwrap_or(stage.path());
        ensure_physical_generation_directory(stage.path(), output_parent)?;
        let mut file = fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&output)
            .map_err(|error| DocsError::Io(output.clone(), error.to_string()))?;
        file.write_all(content)
            .and_then(|()| file.flush())
            .map_err(|error| DocsError::Io(output.clone(), error.to_string()))?;
    }
    let staged = inspect_generation_tree(stage.path())?.ok_or_else(|| {
        DocsError::InvalidConfig("generated Docs staging tree disappeared".to_string())
    })?;
    if staged.files != *generation {
        return Err(DocsError::InvalidConfig(
            "generated Docs staging tree does not match its render plan".to_string(),
        ));
    }

    let current = inspect_generation_tree(generated_dir)?;
    if current != previous {
        return Err(DocsError::InvalidConfig(format!(
            "generated Docs tree changed while its replacement was being staged: {}",
            generated_dir.display()
        )));
    }

    let backup = if previous.is_some() {
        let path = vacant_generation_sibling(parent, ".wake-docs-previous-")?;
        ops.rename(generated_dir, &path)
            .map_err(|error| DocsError::Io(generated_dir.to_path_buf(), error.to_string()))?;
        Some(path)
    } else {
        None
    };
    if let Err(install_error) = ops.rename(stage.path(), generated_dir) {
        if let Some(backup) = &backup
            && let Err(restore_error) = ops.rename(backup, generated_dir)
        {
            return Err(DocsError::Io(
                generated_dir.to_path_buf(),
                format!(
                    "failed to install generated Docs tree ({install_error}); failed to restore previous generation ({restore_error})"
                ),
            ));
        }
        return Err(DocsError::Io(
            generated_dir.to_path_buf(),
            install_error.to_string(),
        ));
    }

    // The target now owns the committed generation. Cleanup must never turn a successful commit
    // into an error observed by callers; a unique sibling can be reclaimed by later maintenance.
    if let Some(backup) = &backup {
        let _ = ops.remove_tree(backup);
    }
    Ok(changed_files)
}

fn vacant_generation_sibling(parent: &Path, prefix: &str) -> Result<PathBuf, DocsError> {
    let reservation = tempfile::Builder::new()
        .prefix(prefix)
        .tempdir_in(parent)
        .map_err(|error| DocsError::Io(parent.to_path_buf(), error.to_string()))?;
    let path = reservation.path().to_path_buf();
    reservation
        .close()
        .map_err(|error| DocsError::Io(path.clone(), error.to_string()))?;
    Ok(path)
}

fn validate_existing_generation_ancestors(
    project_root: &Path,
    generated_dir: &Path,
) -> Result<(), DocsError> {
    let relative = strip_generation_prefix(project_root, generated_dir).ok_or_else(|| {
        DocsError::InvalidConfig(format!(
            "generated Docs directory must stay inside the project root: {}",
            generated_dir.display()
        ))
    })?;
    let mut current = project_root.to_path_buf();
    for component in relative.components() {
        let Component::Normal(component) = component else {
            return Err(DocsError::InvalidConfig(format!(
                "generated Docs directory contains an unsafe component: {}",
                generated_dir.display()
            )));
        };
        validate_generation_directory_component(component, generated_dir)?;
        current.push(component);
        match fs::symlink_metadata(&current) {
            Ok(metadata) => {
                if metadata_is_link_or_reparse_point(&metadata) || !metadata.is_dir() {
                    return Err(DocsError::InvalidConfig(format!(
                        "generated Docs directory must not traverse a symbolic link, reparse point, or non-directory: {}",
                        current.display()
                    )));
                }
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
            Err(error) => return Err(DocsError::Io(current.clone(), error.to_string())),
        }
    }
    Ok(())
}

fn inspect_generation_tree(directory: &Path) -> Result<Option<GenerationSnapshot>, DocsError> {
    match fs::symlink_metadata(directory) {
        Ok(metadata) => {
            if metadata_is_link_or_reparse_point(&metadata) || !metadata.is_dir() {
                return Err(DocsError::InvalidConfig(format!(
                    "generated Docs tree must be a physical directory: {}",
                    directory.display()
                )));
            }
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(DocsError::Io(directory.to_path_buf(), error.to_string())),
    }
    let is_empty = fs::read_dir(directory)
        .map_err(|error| DocsError::Io(directory.to_path_buf(), error.to_string()))?
        .next()
        .is_none();
    if is_empty {
        return Ok(Some(GenerationSnapshot {
            files: BTreeMap::new(),
        }));
    }
    let mut files = BTreeMap::new();
    collect_generation_files(directory, directory, &mut files)?;
    validate_generation_files(directory, &files)?;
    Ok(Some(GenerationSnapshot { files }))
}

fn collect_generation_files(
    root: &Path,
    directory: &Path,
    files: &mut BTreeMap<PathBuf, Vec<u8>>,
) -> Result<(), DocsError> {
    let entries = fs::read_dir(directory)
        .map_err(|error| DocsError::Io(directory.to_path_buf(), error.to_string()))?;
    for entry in entries {
        let entry =
            entry.map_err(|error| DocsError::Io(directory.to_path_buf(), error.to_string()))?;
        let path = entry.path();
        let metadata = fs::symlink_metadata(&path)
            .map_err(|error| DocsError::Io(path.clone(), error.to_string()))?;
        if metadata_is_link_or_reparse_point(&metadata) {
            return Err(DocsError::InvalidConfig(format!(
                "generated Docs tree must not contain a symbolic link or reparse point: {}",
                path.display()
            )));
        }
        if metadata.is_dir() {
            collect_generation_files(root, &path, files)?;
            continue;
        }
        if !metadata.is_file() {
            return Err(DocsError::InvalidConfig(format!(
                "generated Docs tree must contain only directories and regular files: {}",
                path.display()
            )));
        }
        if metadata_has_multiple_links(&path, &metadata)? {
            return Err(DocsError::InvalidConfig(format!(
                "generated Docs file must not have multiple hard links: {}",
                path.display()
            )));
        }
        let relative = path.strip_prefix(root).map_err(|_| {
            DocsError::InvalidConfig(format!(
                "generated Docs file escaped its generation tree: {}",
                path.display()
            ))
        })?;
        generation_relative_name(relative)?;
        let content =
            fs::read(&path).map_err(|error| DocsError::Io(path.clone(), error.to_string()))?;
        if files.insert(relative.to_path_buf(), content).is_some() {
            return Err(DocsError::InvalidConfig(format!(
                "generated Docs tree contains a duplicate file identity: {}",
                relative.display()
            )));
        }
    }
    Ok(())
}

fn validate_generation_files(
    directory: &Path,
    files: &BTreeMap<PathBuf, Vec<u8>>,
) -> Result<(), DocsError> {
    let mut physical_identities = BTreeMap::new();
    for relative in files.keys() {
        let name = generation_relative_name(relative)?;
        let identity = generation_path_identity(&name);
        if let Some(first) = physical_identities.insert(identity, name.clone()) {
            return Err(DocsError::InvalidConfig(format!(
                "generated Docs tree contains case-equivalent paths `{first}` and `{name}`"
            )));
        }
    }
    let manifest_path = Path::new("manifest.json");
    let manifest_bytes = files.get(manifest_path).ok_or_else(|| {
        DocsError::InvalidConfig(format!(
            "generated Docs tree is missing its manifest: {}",
            directory.join(manifest_path).display()
        ))
    })?;
    let manifest: GenerationManifest = serde_json::from_slice(manifest_bytes).map_err(|error| {
        DocsError::InvalidConfig(format!(
            "generated Docs manifest is invalid at {}: {error}",
            directory.join(manifest_path).display()
        ))
    })?;
    let mut previous: Option<&str> = None;
    let mut declared = BTreeSet::new();
    let mut declared_identities = BTreeMap::new();
    for value in &manifest.files {
        if previous.is_some_and(|previous| previous >= value.as_str()) {
            return Err(DocsError::InvalidConfig(
                "generated Docs manifest file entries must be sorted and unique".to_string(),
            ));
        }
        previous = Some(value);
        let relative = manifest_relative_path(value)?;
        if relative == manifest_path {
            return Err(DocsError::InvalidConfig(
                "generated Docs manifest must not list itself".to_string(),
            ));
        }
        let identity = generation_path_identity(value);
        if let Some(first) = declared_identities.insert(identity, value.clone()) {
            return Err(DocsError::InvalidConfig(format!(
                "generated Docs manifest contains case-equivalent paths `{first}` and `{value}`"
            )));
        }
        declared.insert(relative);
    }
    let actual = files
        .keys()
        .filter(|relative| relative.as_path() != manifest_path)
        .cloned()
        .collect::<BTreeSet<_>>();
    if actual != declared {
        return Err(DocsError::InvalidConfig(format!(
            "generated Docs manifest does not exactly describe the physical file set at {}",
            directory.display()
        )));
    }
    Ok(())
}

fn generation_path_identity(value: &str) -> String {
    value.chars().flat_map(char::to_lowercase).collect()
}

fn generation_changes(
    generated_dir: &Path,
    previous: Option<&BTreeMap<PathBuf, Vec<u8>>>,
    next: &BTreeMap<PathBuf, Vec<u8>>,
) -> Vec<PathBuf> {
    let mut paths = previous
        .into_iter()
        .flat_map(BTreeMap::keys)
        .chain(next.keys())
        .cloned()
        .collect::<BTreeSet<_>>();
    paths.retain(|relative| previous.and_then(|files| files.get(relative)) != next.get(relative));
    paths
        .into_iter()
        .map(|relative| generated_dir.join(relative))
        .collect()
}

fn ensure_physical_generation_directory(root: &Path, directory: &Path) -> Result<(), DocsError> {
    let relative = strip_generation_prefix(root, directory).ok_or_else(|| {
        DocsError::InvalidConfig(format!(
            "generated Docs directory must stay inside the project root: {}",
            directory.display()
        ))
    })?;
    let mut current = root.to_path_buf();
    for component in relative.components() {
        let Component::Normal(component) = component else {
            return Err(DocsError::InvalidConfig(format!(
                "generated Docs directory contains an unsafe component: {}",
                directory.display()
            )));
        };
        validate_generation_directory_component(component, directory)?;
        current.push(component);
        match fs::symlink_metadata(&current) {
            Ok(metadata) => {
                if metadata_is_link_or_reparse_point(&metadata) || !metadata.is_dir() {
                    return Err(DocsError::InvalidConfig(format!(
                        "generated Docs directory must not traverse a symbolic link or reparse point: {}",
                        current.display()
                    )));
                }
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                match fs::create_dir(&current) {
                    Ok(()) => {}
                    Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {
                        let metadata = fs::symlink_metadata(&current)
                            .map_err(|error| DocsError::Io(current.clone(), error.to_string()))?;
                        if metadata_is_link_or_reparse_point(&metadata) || !metadata.is_dir() {
                            return Err(DocsError::InvalidConfig(format!(
                                "generated Docs directory creation raced with a symbolic link, reparse point, or non-directory: {}",
                                current.display()
                            )));
                        }
                    }
                    Err(error) => {
                        return Err(DocsError::Io(current.clone(), error.to_string()));
                    }
                }
            }
            Err(error) => return Err(DocsError::Io(current.clone(), error.to_string())),
        }
    }
    Ok(())
}

fn validate_generation_namespace(root: &Path, directory: &Path) -> Result<(), DocsError> {
    let relative = strip_generation_prefix(root, directory).ok_or_else(|| {
        DocsError::InvalidConfig(format!(
            "generated Docs directory must stay inside the project root: {}",
            directory.display()
        ))
    })?;
    let components = relative
        .components()
        .map(|component| match component {
            Component::Normal(component) => {
                validate_generation_directory_component(component, directory)?;
                Ok(component)
            }
            _ => Err(DocsError::InvalidConfig(format!(
                "generated Docs directory contains an unsafe component: {}",
                directory.display()
            ))),
        })
        .collect::<Result<Vec<_>, _>>()?;
    let owns_namespace = components
        .first()
        .is_some_and(|value| generation_component_eq(value, OsStr::new(".wake")))
        && components.len() >= 3
        && generation_component_eq(components[components.len() - 2], OsStr::new("docs"))
        && generation_component_eq(components[components.len() - 1], OsStr::new("generated"))
        && components
            .windows(2)
            .filter(|pair| {
                generation_component_eq(pair[0], OsStr::new("docs"))
                    && generation_component_eq(pair[1], OsStr::new("generated"))
            })
            .count()
            == 1;
    if !owns_namespace {
        return Err(DocsError::InvalidConfig(format!(
            "generated Docs directory must be one non-nested Wake-owned `.wake/**/docs/generated` path: {}",
            directory.display()
        )));
    }
    Ok(())
}

fn strip_generation_prefix(root: &Path, path: &Path) -> Option<PathBuf> {
    if let Ok(relative) = path.strip_prefix(root) {
        return Some(relative.to_path_buf());
    }
    #[cfg(windows)]
    {
        let root_components = root.components().collect::<Vec<_>>();
        let path_components = path.components().collect::<Vec<_>>();
        if root_components.len() > path_components.len()
            || !root_components.iter().zip(&path_components).all(
                |(root_component, path_component)| {
                    generation_component_eq(root_component.as_os_str(), path_component.as_os_str())
                },
            )
        {
            return None;
        }
        Some(
            path_components[root_components.len()..]
                .iter()
                .map(|component| component.as_os_str())
                .collect(),
        )
    }
    #[cfg(not(windows))]
    {
        None
    }
}

fn generation_component_eq(left: &OsStr, right: &OsStr) -> bool {
    #[cfg(windows)]
    {
        left == right
            || left
                .to_str()
                .zip(right.to_str())
                .is_some_and(|(left, right)| {
                    windows_component_identity(left) == windows_component_identity(right)
                })
    }
    #[cfg(not(windows))]
    {
        left == right
    }
}

#[cfg(windows)]
fn windows_component_identity(value: &str) -> String {
    let value = value.strip_prefix(r"\\?\").unwrap_or(value);
    let value = value.strip_prefix("UNC\\").unwrap_or(value);
    value
        .trim_start_matches(['\\', '/'])
        .chars()
        .flat_map(char::to_lowercase)
        .collect()
}

fn validate_generation_directory_component(
    component: &OsStr,
    directory: &Path,
) -> Result<(), DocsError> {
    let component = component.to_str().ok_or_else(|| {
        DocsError::InvalidConfig(format!(
            "generated Docs directory is not valid UTF-8: {}",
            directory.display()
        ))
    })?;
    if component.contains(['/', '\\', ':']) || component.ends_with('.') || component.ends_with(' ')
    {
        return Err(DocsError::InvalidConfig(format!(
            "generated Docs directory contains a non-portable component: {}",
            directory.display()
        )));
    }
    Ok(())
}

fn metadata_is_link_or_reparse_point(metadata: &fs::Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt as _;
        const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x0000_0400;
        if metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
            return true;
        }
    }
    metadata.file_type().is_symlink()
}

fn metadata_has_multiple_links(path: &Path, metadata: &fs::Metadata) -> Result<bool, DocsError> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt as _;
        let _ = path;
        Ok(metadata.nlink() > 1)
    }
    #[cfg(windows)]
    {
        use std::os::windows::io::AsRawHandle as _;
        use windows_sys::Win32::Storage::FileSystem::{
            BY_HANDLE_FILE_INFORMATION, GetFileInformationByHandle,
        };

        let _ = metadata;
        let file = fs::File::open(path)
            .map_err(|error| DocsError::Io(path.to_path_buf(), error.to_string()))?;
        let mut information = BY_HANDLE_FILE_INFORMATION::default();
        // SAFETY: the handle stays open for the call and `information` points to a valid,
        // writable `BY_HANDLE_FILE_INFORMATION` value.
        if unsafe { GetFileInformationByHandle(file.as_raw_handle(), &mut information) } == 0 {
            return Err(DocsError::Io(
                path.to_path_buf(),
                std::io::Error::last_os_error().to_string(),
            ));
        }
        Ok(information.nNumberOfLinks > 1)
    }
    #[cfg(not(any(unix, windows)))]
    {
        let _ = path;
        let _ = metadata;
        Ok(false)
    }
}

fn atomic_write_if_changed(path: &Path, content: &[u8]) -> Result<bool, DocsError> {
    let _write_guard = ATOMIC_WRITE_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let changed = !fs::read(path).is_ok_and(|current| current == content);
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)
            .map_err(|error| DocsError::Io(parent.to_path_buf(), error.to_string()))?;
    }

    let operation_id = NEXT_ATOMIC_WRITE_ID.fetch_add(1, Ordering::Relaxed);
    let sibling = |marker: &str| {
        path.with_extension(format!(
            "{}.{marker}-{}-{operation_id}",
            path.extension()
                .and_then(|value| value.to_str())
                .unwrap_or("tmp"),
            std::process::id()
        ))
    };
    let temporary = sibling("wake-next");
    fs::write(&temporary, content)
        .map_err(|error| DocsError::Io(temporary.clone(), error.to_string()))?;

    if path.exists() {
        let backup = sibling("wake-previous");
        if backup.exists() {
            fs::remove_file(&backup)
                .map_err(|error| DocsError::Io(backup.clone(), error.to_string()))?;
        }
        if let Err(error) = fs::rename(path, &backup) {
            let _ = fs::remove_file(&temporary);
            return Err(DocsError::Io(path.to_path_buf(), error.to_string()));
        }
        if let Err(error) = fs::rename(&temporary, path) {
            let _ = fs::rename(&backup, path);
            let _ = fs::remove_file(&temporary);
            return Err(DocsError::Io(path.to_path_buf(), error.to_string()));
        }
        fs::remove_file(&backup).map_err(|error| DocsError::Io(backup, error.to_string()))?;
    } else if let Err(error) = fs::rename(&temporary, path) {
        let _ = fs::remove_file(&temporary);
        return Err(DocsError::Io(path.to_path_buf(), error.to_string()));
    }
    Ok(changed)
}

/// Copy public after bundling, rejecting collisions with generated output.
pub fn copy_public_assets(root: &Path, outdir: &Path) -> Result<(), DocsError> {
    copy_public_assets_with_inventory(root, outdir).map(|_| ())
}

/// Return only files copied from public, relative to the published site root.
pub fn copy_public_assets_with_inventory(
    root: &Path,
    outdir: &Path,
) -> Result<Vec<(PathBuf, u64)>, DocsError> {
    let public = root.join("public");
    let mut copied = Vec::new();
    if public.is_dir() {
        copy_public_directory(&public, &public, outdir, &mut copied)?;
    }
    Ok(copied)
}

fn copy_public_directory(
    base: &Path,
    directory: &Path,
    outdir: &Path,
    copied: &mut Vec<(PathBuf, u64)>,
) -> Result<(), DocsError> {
    for entry in fs::read_dir(directory)
        .map_err(|error| DocsError::Io(directory.to_path_buf(), error.to_string()))?
    {
        let entry =
            entry.map_err(|error| DocsError::Io(directory.to_path_buf(), error.to_string()))?;
        let path = entry.path();
        let metadata = fs::symlink_metadata(&path)
            .map_err(|error| DocsError::Io(path.clone(), error.to_string()))?;
        if metadata.file_type().is_symlink() {
            return Err(DocsError::InvalidConfig(format!(
                "public assets must not contain symbolic links: {}",
                path.display()
            )));
        }
        if metadata.is_dir() {
            copy_public_directory(base, &path, outdir, copied)?;
        } else if metadata.is_file() {
            let destination = outdir.join(path.strip_prefix(base).expect("public descendant"));
            if destination.exists() {
                return Err(DocsError::PublicCollision(destination));
            }
            if let Some(parent) = destination.parent() {
                fs::create_dir_all(parent)
                    .map_err(|error| DocsError::Io(parent.to_path_buf(), error.to_string()))?;
            }
            let size = fs::copy(&path, &destination)
                .map_err(|error| DocsError::Io(destination, error.to_string()))?;
            copied.push((
                path.strip_prefix(base)
                    .expect("public descendant")
                    .to_owned(),
                size,
            ));
        } else {
            return Err(DocsError::InvalidConfig(format!(
                "unsupported public asset entry: {}",
                path.display()
            )));
        }
    }
    Ok(())
}

/// Replicate route-aware HTML shells for direct static-host access to every page.
pub fn write_route_shells(
    outdir: &Path,
    routes: &[RouteInfo],
    index_html: &str,
    site_title: &str,
    site_description: &str,
    locale: &str,
) -> Result<(), DocsError> {
    write_route_shells_with_preloads(
        outdir,
        routes,
        index_html,
        site_title,
        site_description,
        locale,
        &BTreeMap::new(),
    )
}

/// Only the requested page and its static dependencies belong in each shell.
pub fn write_route_shells_with_preloads(
    outdir: &Path,
    routes: &[RouteInfo],
    index_html: &str,
    site_title: &str,
    site_description: &str,
    locale: &str,
    route_assets: &BTreeMap<String, Vec<String>>,
) -> Result<(), DocsError> {
    let root_route = routes.iter().find(|route| route.slug == "/");
    let root_title = root_route
        .map(|route| route_page_title(site_title, &route.title))
        .unwrap_or_else(|| site_title.to_string());
    let root_description = root_route
        .map(|route| route.description.as_str())
        .filter(|description| !description.is_empty())
        .unwrap_or(site_description);
    let mut root_html = route_html(index_html, &root_title, root_description, locale);
    let add_preloads = |html: &mut String, slug: &str| {
        let (Some(urls), Some(end)) = (route_assets.get(slug), html.find("</head>")) else {
            return;
        };
        let mut tags = String::new();
        for url in urls {
            let kind = if url
                .split_once('?')
                .map_or(url.as_str(), |(path, _)| path)
                .ends_with(".css")
            {
                "style"
            } else {
                "script"
            };
            tags.push_str(&format!(
                "<link rel=\"preload\" as=\"{kind}\" href=\"{}\">\n",
                escape_html(url)
            ));
        }
        html.insert_str(end, &tags);
    };
    add_preloads(&mut root_html, "/");
    atomic_write_if_changed(&outdir.join("index.html"), root_html.as_bytes())?;

    let not_found_description = if locale.to_ascii_lowercase().starts_with("zh") {
        "找不到请求的文档页面。"
    } else {
        "The requested documentation page could not be found."
    };
    let not_found_html = route_html(
        index_html,
        &format!("404 · {site_title}"),
        not_found_description,
        locale,
    );
    atomic_write_if_changed(&outdir.join("404.html"), not_found_html.as_bytes())?;

    for route in routes {
        let route_path = RoutePath::from_canonical_encoded(&route.slug)?;
        if route_path.encoded == "/" {
            continue;
        }
        let description = if route.description.is_empty() {
            site_description
        } else {
            &route.description
        };
        let mut html = route_html(
            index_html,
            &route_page_title(site_title, &route.title),
            description,
            locale,
        );
        add_preloads(&mut html, &route.slug);
        atomic_write_if_changed(
            &outdir
                .join(route_path.decoded_relative_path())
                .join("index.html"),
            html.as_bytes(),
        )?;
    }
    Ok(())
}

fn route_page_title(site_title: &str, page_title: &str) -> String {
    if page_title.trim().is_empty() || page_title == site_title {
        site_title.to_string()
    } else {
        format!("{page_title} · {site_title}")
    }
}

fn route_html(index_html: &str, title: &str, description: &str, locale: &str) -> String {
    let mut html = index_html.to_string();
    let escaped_title = escape_html(title);
    if let Some(start) = html.find("<title>") {
        if let Some(relative_end) = html[start + 7..].find("</title>") {
            let end = start + 7 + relative_end + 8;
            html.replace_range(start..end, &format!("<title>{escaped_title}</title>"));
        }
    } else if let Some(head_end) = html.find("</head>") {
        html.insert_str(head_end, &format!("<title>{escaped_title}</title>\n"));
    }

    let metadata = format!(
        "<meta name=\"description\" content=\"{}\">\n",
        escape_html(description)
    );
    if let Some(head_end) = html.find("</head>") {
        html.insert_str(head_end, &metadata);
    }

    if let Some(start) = html.find("<html")
        && let Some(relative_end) = html[start..].find('>')
    {
        let end = start + relative_end + 1;
        let tag = &html[start..end];
        let language = format!(" lang=\"{}\"", escape_html(locale));
        let language_pattern =
            Regex::new(r#"(?i)\s+lang\s*=\s*(?:\"[^\"]*\"|'[^']*')"#).expect("valid lang regex");
        let updated = if language_pattern.is_match(tag) {
            language_pattern.replace(tag, language).into_owned()
        } else {
            tag.replacen("<html", &format!("<html{language}"), 1)
        };
        html.replace_range(start..end, &updated);
    }
    html
}

fn escape_html(value: &str) -> String {
    value
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('\"', "&quot;")
}

fn visit(node: &Node, visitor: &mut impl FnMut(&Node)) {
    visitor(node);
    if let Some(children) = node.children() {
        for child in children {
            visit(child, visitor);
        }
    }
}

fn literal_attribute(attributes: &[AttributeContent], name: &str) -> Option<String> {
    attributes.iter().find_map(|attribute| match attribute {
        AttributeContent::Property(property) if property.name == name => {
            static_string(property.value.as_ref())
        }
        _ => None,
    })
}

fn static_string(value: Option<&AttributeValue>) -> Option<String> {
    match value {
        Some(AttributeValue::Literal(value)) => Some(value.clone()),
        Some(AttributeValue::Expression(value)) => {
            let value = value.value.trim();
            ((value.starts_with('"') && value.ends_with('"'))
                || (value.starts_with('\'') && value.ends_with('\'')))
            .then(|| value[1..value.len() - 1].to_string())
        }
        None => None,
    }
}

fn is_static_value(value: Option<&AttributeValue>) -> bool {
    match value {
        None | Some(AttributeValue::Literal(_)) => true,
        Some(AttributeValue::Expression(value)) => {
            let value = value.value.trim();
            let quoted = (value.starts_with('"') && value.ends_with('"'))
                || (value.starts_with('\'') && value.ends_with('\''));
            quoted
                || matches!(value, "true" | "false" | "null" | "undefined")
                || value.parse::<f64>().is_ok()
        }
    }
}

fn normalize_base(value: &str) -> String {
    if value.trim().is_empty() || value == "/" {
        "/".to_string()
    } else {
        format!("/{}/", value.trim_matches('/'))
    }
}

fn slugify(value: &str) -> String {
    let mut result = String::new();
    let mut dash = false;
    for ch in value.trim().chars() {
        if ch.is_alphanumeric() || ch == '_' {
            if dash && !result.is_empty() {
                result.push('-');
            }
            dash = false;
            result.extend(ch.to_lowercase());
        } else {
            dash = true;
        }
    }
    if result.is_empty() {
        "section".to_string()
    } else {
        result
    }
}

fn title_case(value: &str) -> String {
    value
        .split(['-', '_', '.'])
        .filter(|part| !part.is_empty())
        .map(|part| {
            let mut chars = part.chars();
            chars.next().map_or(String::new(), |first| {
                first.to_uppercase().collect::<String>() + chars.as_str()
            })
        })
        .collect::<Vec<_>>()
        .join(" ")
}

fn js_string(value: &str) -> String {
    serde_json::to_string(value).expect("string serialization")
}
fn js_braced(value: &str) -> String {
    format!("{{{}}}", js_string(value))
}
fn slash_path(path: impl AsRef<Path>) -> String {
    let value = path.as_ref().to_string_lossy().replace('\\', "/");
    if let Some(rest) = value.strip_prefix("//?/UNC/") {
        format!("//{rest}")
    } else if let Some(rest) = value.strip_prefix("//?/") {
        rest.to_string()
    } else {
        value
    }
}

fn root_relative_alias(root: &Path, path: &Path) -> Result<String, DocsError> {
    let normalized = normalize_path(path);
    let relative = normalized.strip_prefix(root).map_err(|_| {
        DocsError::InvalidConfig(format!("`{}` must be inside project root", path.display()))
    })?;
    Ok(format!("@@wake/docs-project/{}", slash_path(relative)))
}

fn absolute_from(root: &Path, path: &Path) -> PathBuf {
    if path.is_absolute() {
        normalize_path(path)
    } else {
        normalize_path(&root.join(path))
    }
}

fn normalize_path(path: &Path) -> PathBuf {
    let mut result = PathBuf::new();
    for component in path.components() {
        match component {
            Component::ParentDir => {
                result.pop();
            }
            Component::CurDir => {}
            other => result.push(other.as_os_str()),
        }
    }
    result
}

fn canonical_dir(path: &Path) -> Result<PathBuf, DocsError> {
    fs::canonicalize(path).map_err(|error| DocsError::Io(path.to_path_buf(), error.to_string()))
}

#[cfg(test)]
mod tests;
