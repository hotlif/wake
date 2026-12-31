//! # wake_bundler — 编排器（Scan / Link / Emit）
//!
//! DESIGN §6：三阶段——**Scan**（从入口递归 resolve+parse 建模块图）→ **Link**（每模块
//! ESM→CJS 改写，说明符映射到内部 id）→ **Emit**（`function(module, exports, __wake_require__)`
//! 包装 + ~1KB mini runtime + 拼接）。
//!
//! Phase 3 MVP：**直接执行**（无增量），全管线接入引擎（`#[wake::task]`）是 Phase 2.5 之后的事
//! （DESIGN §13 降级预案：引擎缺席时纯执行也能产出正确产物）。

use std::path::Path;
use std::sync::{Arc, Mutex};

use wake_common::{Diagnostic, FileSystem};
use wake_ecma_codegen::ModuleRequestKind;

mod asset_routes;
pub use asset_routes::asset_routes;
mod chunk;
mod concat;
mod css_metadata;
mod esm_bundle;
mod generation;
mod hot;
mod incremental;
pub use hot::HotSnapshot;
pub use incremental::dependency_center::dependency_versions;
pub use incremental::{DeferredChunk, DeferredSourceMaps, ReturningWork};
pub use incremental::{reverse_lookup, route_decoder};
pub mod library;
mod loader;
mod resource_refs;
mod session;
#[cfg(feature = "stage-profile")]
pub mod work;

mod timer;
mod worker_inputs;
pub use generation::BuildGeneration;
pub(crate) use incremental::IncrementalBundler;
pub use session::{
    BuildOptions, BuildRequest, BuildSession, CacheReleaseReason, ExecutionMode, ExecutionReport,
    FederationBuildPlan, FederationEntryExport, JsxOptions, PlanReason,
};
pub use wake_transform_auto_import_style::AutoImportStyle;
// 供 CLI 组装别名而无需直接依赖 wake_resolver。
pub use wake_resolver::ResolveOptions;

/// Bundle 宿主平台。浏览器保持历史行为；Node 自动外置内置模块并启用 Node 条件导出。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum BuildPlatform {
    #[default]
    Browser,
    Node,
}

/// 入口模块的公开输出格式。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum ModuleFormat {
    #[default]
    Iife,
    CommonJs,
    /// Synchronous native exports whose immutable entry bindings are proven from source.
    Esm,
}

/// 把宿主或外来平台路径转换成产物使用的正斜杠形式，并移除 Windows verbatim 前缀。
///
/// 不能依赖 Path::components 解析其它平台的路径：Unix 会把 Windows 反斜杠视为普通字符。
pub(crate) fn path_to_slash(path: &Path) -> String {
    let value = path.to_string_lossy().replace('\\', "/");
    if let Some(rest) = value.strip_prefix("//?/UNC/") {
        format!("//{rest}")
    } else if let Some(rest) = value.strip_prefix("//?/") {
        rest.to_string()
    } else {
        value
    }
}

/// 打包器。持有文件系统与全局 interner（跨模块共享 Atom，DESIGN §4.1）。
pub struct Bundler {
    session: Mutex<BuildSession>,
}

/// Experimental browser delivery policy frozen for one build session.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct BrowserDelivery {
    /// Emit the application linker slot for bounded asset plans.
    pub sharded: bool,
    pub integrity: bool,
    pub credentials: bool,
    pub layered: bool,
    /// Only the app's synthetic entry unconditionally imports its dynamic target.
    /// In a minified browser application with no other retained dynamic imports,
    /// the target may share its hashed startup file. Evaluation stays asynchronous
    /// and the target's exports remain private. A pure ESM target needs no
    /// forwarding factory. User-authored imports stay lazy.
    pub virtual_entry: bool,
    /// Collect per-root binding evidence without changing delivery files.
    pub analyze: bool,
}

/// How one retained static closure reaches a shared module.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RootExportUse {
    pub root: String,
    pub startup: bool,
    /// None when namespace access or unavailable binding facts prevent attribution.
    pub exports: Option<Vec<String>>,
}

/// Build-local evidence. Never serialized into browser assets or the manifest.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MixedExport {
    pub module: String,
    pub file: String,
    pub uses: Vec<RootExportUse>,
    pub early_exports: Option<Vec<String>>,
    /// Unknown unless the emitted bytes can be attributed to individual exports.
    pub early_bytes: Option<usize>,
    pub reason: &'static str,
}

/// Public files needed by the HTML shell. Private bindings stay in the entry/maps.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct BrowserStartup {
    pub runtime: String,
    pub preloads: Vec<String>,
    pub layers: Vec<String>,
    pub integrity: std::collections::BTreeMap<String, String>,
    pub cross_origin: Option<&'static str>,
    pub analysis: Vec<MixedExport>,
}

/// Exact UTF-8 range of one linked factory body, excluding its registration wrapper.
/// Only emitted on explicit request. Invalid across builds, never stored in a manifest.
#[doc(hidden)]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LinkedModule {
    pub id: String,
    pub source: String,
    pub file: String,
    pub start: usize,
    pub end: usize,
}

/// A parser-owned request after the production resolver has selected its target.
/// Physical paths are generation-local. They never become public provider IDs.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct ComponentDependency {
    pub issuer: std::path::PathBuf,
    pub specifier: String,
    pub target: std::path::PathBuf,
    pub require: bool,
    pub dynamic: bool,
    /// Wake binds the instance subpath before normal file resolution.
    pub target_uses_instance: bool,
}

#[derive(Clone)]
pub enum ComponentPlan {
    Dependencies(Vec<ComponentDependency>),
    Shares {
        bindings: std::collections::BTreeMap<u32, Vec<String>>,
        parallel: std::collections::BTreeMap<u32, u32>,
        intents: std::collections::BTreeMap<String, u32>,
    },
}

/// 打包产物。
#[derive(Clone)]
pub struct BuildOutput {
    /// Only retained by the opt-in development module update protocol.
    pub hot: Option<Arc<HotSnapshot>>,
    pub component_plan: Option<ComponentPlan>,
    pub browser_startup: Option<BrowserStartup>,
    /// 入口 chunk 源码（= `chunks[entry_chunk].code`；向后兼容单产物调用方）。
    pub bundle: String,
    /// 模块数。
    pub module_count: usize,
    /// 本轮实际重新执行 codegen 的模块数。未改变产物的模块和缓存命中均不计入。
    /// 首次构建调用方通常展示 `module_count`，增量构建展示此字段。
    pub updated_module_count: usize,
    /// 本轮复用既有 codegen 产物的模块数（内存红绿缓存 + 持久化缓存）。
    pub cached_module_count: usize,
    /// 诊断（读文件失败 / 解析错误 / 依赖解析失败）。
    pub diagnostics: Vec<Diagnostic>,
    /// 全部产物 chunk（至少 1 个 = entry）。代码分割（6.5）时含 async/shared chunk。
    pub chunks: Vec<OutputChunk>,
    /// 入口 chunk 在 `chunks` 的下标。
    pub entry_chunk: usize,
    /// 带外产物包括超阈值资源、抽取样式和实验路径的独立加载器及绑定映射。
    /// 由 CLI 写盘；CSS 产物供 HTML `<link>` 注入。默认空（dev / 未开启抽取）。
    pub assets: Vec<OutputAsset>,
}

/// 一个带外产物（独立写盘的资源文件）。
#[derive(Clone)]
pub struct OutputAsset {
    /// 写盘文件名（含内容 hash，如 `logo.a1b2c3d4.png` / `styles.e5f6g7h8.css`）。
    pub file_name: String,
    /// 文件字节。
    pub bytes: Vec<u8>,
    /// 是否为抽取的 CSS（`true` → HTML 注入 `<link>`；`false` → 二进制资源）。
    pub is_css: bool,
    /// 直接产出此文件的模块 id（升序、去重）。
    ///
    /// 二进制模块和 CSS `url()` 都可能产出带外文件；同一内容文件被多个模块引用时只写盘
    /// 一次，但必须保留所有 owner，供 federation 按 expose 的 chunk/module closure 精确授权。
    /// id 只在当前 [`BuildOutput`] 内有意义，不可作为跨构建身份。
    pub owner_module_ids: Vec<u32>,
    /// 此 CSS 文件中来自普通、未作用域 `.css` 模块的 owner id（升序、去重）。
    ///
    /// `.module.css` 与 Wake CSS-in-JS 不进入该集合。Federation producer 用它对
    /// `host-rendered` expose 做构建期全局样式门禁；二进制资产恒为空。
    pub unscoped_css_owner_module_ids: Vec<u32>,
}

/// 一个产物 chunk（DESIGN §6.3）。
#[derive(Clone)]
pub struct OutputChunk {
    /// chunk 名（entry 用入口 stem，async 用根模块 stem，shared 用 `shared`+序号）。
    pub name: String,
    /// 写盘文件名（含内容 hash，如 `index.a1b2c3d4.js`）。
    pub file_name: String,
    /// chunk 源码。
    pub code: String,
    /// chunk 类型。
    pub kind: ChunkKind,
    /// 是否为入口 chunk。
    pub is_entry: bool,
    /// 运行时数字 chunk id（entry 恒 0）。
    pub chunk_id: u32,
    /// 该 chunk 承载的模块 id（升序）。
    pub module_ids: Vec<u32>,
    /// 依赖的其它 chunk 文件名（须先加载；供 manifest）。
    pub imports: Vec<String>,
    /// 此 chunk 内动态 import 可到达的目标 chunk 文件名（供 federation asset closure）。
    pub dynamic_imports: Vec<String>,
    /// 在该 JavaScript chunk 执行前必须激活的抽取 CSS 文件。入口由 HTML 加载，异步
    /// chunk 由 Wake runtime 的 chunk manifest 加载。
    pub styles: Vec<String>,
    /// Source Map V3 JSON（`None` = 未启用或该路径不支持）。WAKE-COMPATIBILITY §M4d。
    /// 由 CLI 写为 `<file_name>.map` 或经 dev server 提供；`code` 末尾对应追加 `sourceMappingURL`。
    pub source_map: Option<String>,
}

/// chunk 类型：初始（entry）/ 异步（动态 import 目标）/ 共享（多 async 共享）。
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum ChunkKind {
    Initial,
    Async,
    Shared,
}

impl ChunkKind {
    pub fn as_str(self) -> &'static str {
        match self {
            ChunkKind::Initial => "initial",
            ChunkKind::Async => "async",
            ChunkKind::Shared => "shared",
        }
    }
}

impl BuildOutput {
    pub fn has_errors(&self) -> bool {
        self.diagnostics.iter().any(|d| d.is_error())
    }

    /// 入口 chunk。
    pub fn entry(&self) -> &OutputChunk {
        &self.chunks[self.entry_chunk]
    }
}

/// 把单一 bundle 字符串包成单元素 `chunks`（未分割路径 / MVP Bundler 用）。
pub(crate) fn single_chunk(
    bundle: String,
    module_count: usize,
    diagnostics: Vec<Diagnostic>,
    module_ids: Vec<u32>,
    files_only: bool,
) -> BuildOutput {
    let chunk = OutputChunk {
        name: "bundle".to_string(),
        file_name: "bundle.js".to_string(),
        code: bundle,
        kind: ChunkKind::Initial,
        is_entry: true,
        chunk_id: 0,
        module_ids,
        imports: Vec::new(),
        dynamic_imports: Vec::new(),
        styles: Vec::new(),
        source_map: None, // 由调用方（IncrementalBundler）在启用 sourcemap 时回填
    };
    BuildOutput {
        hot: None,
        component_plan: None,
        browser_startup: None,
        bundle: if files_only {
            String::new()
        } else {
            chunk.code.clone()
        },
        module_count,
        updated_module_count: 0,
        cached_module_count: 0,
        diagnostics,
        chunks: vec![chunk],
        entry_chunk: 0,
        assets: Vec::new(),
    }
}

/// 已扫描的模块。
impl Bundler {
    pub fn new(fs: Arc<dyn FileSystem>) -> Bundler {
        Bundler {
            session: Mutex::new(BuildSession::new(fs, BuildOptions::default())),
        }
    }

    /// 从 `entry` 打包。兼容旧 API，内部统一通过 [`BuildSession`] 执行。
    pub fn build(&self, entry: &Path) -> BuildOutput {
        self.session
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .build_entry(entry)
    }
}

/// Stable request identity. Equal specifier bytes may resolve differently under import and
/// require conditions, so the kind is part of every linker key.
#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub(crate) struct ModuleRequestKey {
    pub(crate) specifier: String,
    pub(crate) kind: ModuleRequestKind,
}

impl ModuleRequestKey {
    pub(crate) fn new(specifier: impl Into<String>, kind: ModuleRequestKind) -> Self {
        Self {
            specifier: specifier.into(),
            kind,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub(crate) struct ResolvedModuleRequest {
    pub(crate) request: ModuleRequestKey,
    pub(crate) module_id: u32,
}

/// mini runtime 前半（模块注册表定义之前）。Module interop is emitted structurally by the
/// typed finalizer; live runtime services are appended from paired capability metadata.
pub(crate) const PRELUDE: &str = r#"(function(root) {
var __wake_cache__ = {};
function __wake_require__(id) {
  var cached = __wake_cache__[id];
  if (cached) return cached.exports;
  var module = { exports: {} };
  __wake_cache__[id] = module;
  __wake_modules__[id].call(module.exports, module, module.exports, __wake_require__);
  return module.exports;
}
"#;

/// Only a failed evaluation replaces its cycle placeholder. Reading the
/// failed record rethrows even `undefined`, without adding properties to
/// the module namespace, the user's module object or the loader function.
pub(crate) const PRELUDE_SYNC_IMPORT: &str = r#"(function(root) {
var __wake_cache__ = {};
function __wake_require__(id) {
  var cached = __wake_cache__[id];
  if (cached) return cached.exports;
  var module = __wake_cache__[id] = { exports: {} };
  try {
    __wake_modules__[id].call(__WAKE_RECEIVER__, module, module.exports, __wake_require__);
  } catch (error) {
    if (__WAKE_RETRY__[id]) delete __wake_cache__[id];
    else __wake_cache__[id] = { get exports() { throw error; } };
    throw error;
  }
  return module.exports;
}
"#;

/// Static traversals use module records. Only the public loader projects
/// an async completion to an exports object. Both share the same cache.
pub(crate) const PRELUDE_ASYNC: &str = r#"(function(root) {
var __wake_cache__ = {};
function __wake_require__(id, internal) {
  var cached = __wake_cache__[id];
  if (cached) return __wake_require__.value(cached, internal);
  var module = __wake_cache__[id] = { exports: {} };
  return __wake_require__.evaluate(id, module, __wake_modules__[id], __wake_require__, internal);
}
"#;

/// mini runtime 后半（入口执行之后，导出到 module.exports 或全局）。
pub(crate) const POSTLUDE: &str = r#"if (typeof module !== "undefined" && module.exports) module.exports = __wake_entry__;
else root.__wake_entry__ = __wake_entry__;
return __wake_entry__;
})(typeof globalThis !== "undefined" ? globalThis : this);
"#;

/// 严格 CommonJS 后半：不写浏览器全局 fallback。
pub(crate) const POSTLUDE_COMMONJS: &str = r#"module.exports = __wake_entry__;
return __wake_entry__;
})(typeof globalThis !== "undefined" ? globalThis : this);
"#;

#[cfg(test)]
mod tests;
