//! # wake_config — 声明式项目配置（`wake.config.toml`）
//!
//! 旧实现使用 `unconfig` **执行** `executable TypeScript configuration`（含 JS 逻辑 / 正则 / `mods` 函数）；wake 是
//! 纯 Rust、无 JS 运行时，无法执行 TS 配置。故对齐方案是**声明式 TOML**（WAKE-COMPATIBILITY 决策①）：
//! 字段一一对应 legacy tool `Config`，正则类字段以字符串表达、`mods` 折叠为 `[hooks]` 声明项（决策④）。
//!
//! 加载：[`load`] 从项目根读 `wake.config.toml`（不存在 → [`Config::default`]，保持零配置可跑）。
//! 根发现：[`find_root`] 从入口向上找含 `wake.config.toml` / `package.json` 的目录。
//!
//! 本 crate **只做数据**：不依赖 wake_resolver / wake_bundler，避免依赖倒挂。别名表由
//! [`Config::resolver_aliases`] 产出 `(前缀, 绝对路径)`，由 CLI 桥接进 `ResolveOptions`。

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use serde::{Deserialize, Deserializer};

pub use wake_federation_contract::{
    ContainerName, ExposeConfig, ExposeKey, ExposeMode, FederationConfig, FederationOptions,
    RemoteConfig, ShadowMode, SharedConfig,
};

/// 配置文件名（固定）。
pub const CONFIG_FILE: &str = "wake.config.toml";

/// 零配置项目使用的现代浏览器基线。
///
/// 直接保存每个 family 的最低版本，不经 Browserslist 数据库展开，从而避免数据库更新时间
/// 改变零配置项目的目标集合或缓存身份。语义等价于对应 family 的 `>=` 查询。
pub use wake_browserslist::DEFAULT_BROWSER_TARGETS;

/// 项目配置（保持既定行为 `Config`）。所有字段可省，缺省即零配置默认。
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct Config {
    /// 项目根（相对配置文件所在目录）。缺省 = 配置所在目录 / cwd。
    pub root_dir: Option<String>,
    /// 静态资源公共路径（如 `/app/`）；Electron/file URL 使用 `./`。缺省 `/`。
    pub public_path: Option<String>,
    /// 路径别名（前缀 → 相对根的路径）。CLI 会叠加默认 `@`→`src`、`@@`→根。
    pub alias: BTreeMap<String, String>,
    /// 组件自动扫描规则（M2）。
    pub component_scan: Vec<ComponentScan>,
    /// 开发服务器配置（M3）。
    pub dev_server: DevServer,
    /// HTML / 入口生成（M2）。
    pub html: Html,
    /// Wake 浏览器持久缓存（按应用作用域）。
    #[serde(alias = "browserCache")]
    pub browser_cache: BrowserCache,
    /// 声明式 hook（提供声明式替代 `mods`，决策④）。
    pub hooks: Hooks,
    /// 全局常量替换（`process.env.NODE_ENV` 等）。dev/prod 由 CLI 注入默认值。
    #[serde(default, deserialize_with = "deserialize_defines")]
    pub define: BTreeMap<String, String>,
    /// 显式 Browserslist 查询。为空时依次查找 `.browserslistrc` 和
    /// `package.json#browserslist`，最终使用 [`DEFAULT_BROWSER_TARGETS`]。
    pub browserslist: Vec<String>,
    /// Browserslist 查询行为。
    pub browserslist_options: BrowserslistOptions,
    /// TypeScript 转换选项（`.ts`/`.tsx` 默认启用）。
    #[serde(deserialize_with = "reject_typescript")]
    pub typescript: TypeScript,
    /// AOT DOM JSX automatic runtime 选项。
    pub aot_dom: AotDom,
    /// Wake-native browser Module Federation configuration. Disabled unless explicitly enabled.
    #[serde(default, deserialize_with = "deserialize_federation_config")]
    pub federation: FederationConfig,
    /// AOT DOM 组件文档站配置。
    pub docs: Docs,
    /// Wake-owned DOM test runner configuration.
    pub test: Test,
    /// Native lint discovery and ordered rule overrides. Rule identity validation is owned by
    /// the lint core through the application layer, including overrides that match no file.
    pub lint: Lint,
    /// 手动强制启用/禁用特定 Babel 风格 transform 名。
    pub transforms: TransformControl,
    pub transform: TransformOptions,
    pub env: EnvironmentOptions,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct BrowserCache {
    /// Decoded response bytes. Zero disables persistence, not integrity checks.
    #[serde(alias = "maxSize", deserialize_with = "deserialize_cache_size")]
    pub max_size: u64,
}

impl Default for BrowserCache {
    fn default() -> Self {
        Self {
            max_size: 300 * 1024 * 1024,
        }
    }
}

fn deserialize_cache_size<'de, D: Deserializer<'de>>(d: D) -> Result<u64, D::Error> {
    #[derive(Deserialize)]
    #[serde(untagged)]
    enum Size {
        Bytes(u64),
        Quantity(String),
    }

    let bytes = match Size::deserialize(d)? {
        Size::Bytes(n) => Some(n),
        Size::Quantity(text) => {
            let text = text.trim();
            let (digits, unit) = text.split_at(text.bytes().take_while(u8::is_ascii_digit).count());
            let multiplier = match unit.trim() {
                "" | "B" => Some(1),
                "KiB" => Some(1 << 10),
                "MiB" => Some(1 << 20),
                "GiB" => Some(1 << 30),
                _ => None,
            };
            digits
                .parse::<u64>()
                .ok()
                .and_then(|n| n.checked_mul(multiplier?))
        }
    };
    bytes.filter(|&n| n < (1u64 << 53)).ok_or_else(|| {
        serde::de::Error::custom("browserCache.maxSize requires 0..9007199254740991 bytes or an integer with B, KiB, MiB or GiB")
    })
}

#[derive(Debug, Clone, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Lint {
    pub recommended: bool,
    pub presets: Vec<String>,
    pub report_unused_disable: LintRuleLevel,
    pub files: Vec<String>,
    pub ignore: Vec<String>,
    /// Exact, explicitly selected third-party lint packages; the app validates identities.
    pub extensions: Vec<String>,
    pub rules: BTreeMap<String, LintRuleSetting>,
    /// Data only; names and modes are validated by the lint core before matching.
    pub globals: BTreeMap<String, serde_json::Value>,
    /// Versioned built-in host global sets (`browser` and `node`).
    pub environments: Vec<String>,
    pub overrides: Vec<LintOverride>,
    pub types: Option<LintTypes>,
    /// Closed mapping from file globs to built-in source processors.
    pub processors: BTreeMap<String, String>,
}

impl Default for Lint {
    fn default() -> Self {
        Self {
            recommended: true,
            presets: Vec::new(),
            report_unused_disable: LintRuleLevel::Warn,
            files: ["js", "mjs", "cjs", "jsx", "ts", "mts", "cts", "tsx"]
                .into_iter()
                .map(|ext| format!("**/*.{ext}"))
                .collect(),
            ignore: Vec::new(),
            extensions: Vec::new(),
            rules: BTreeMap::new(),
            globals: BTreeMap::new(),
            environments: Vec::new(),
            overrides: Vec::new(),
            types: None,
            processors: BTreeMap::new(),
        }
    }
}

/// Data-only native type service selection. The app validates paths and resolves the compiler.
#[derive(Debug, Clone, Deserialize, serde::Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct LintTypes {
    pub compiler: String,
    pub projects: Vec<String>,
}
impl Default for LintTypes {
    fn default() -> Self {
        Self {
            compiler: "typescript".into(),
            projects: Vec::new(),
        }
    }
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct LintOverride {
    pub files: Vec<String>,
    pub rules: BTreeMap<String, LintRuleSetting>,
    pub globals: BTreeMap<String, serde_json::Value>,
    pub environments: Vec<String>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(untagged)]
pub enum LintRuleSetting {
    Level(LintRuleLevel),
    Options(LintRuleOptions),
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LintRuleOptions {
    pub level: LintRuleLevel,
    #[serde(default)]
    pub options: BTreeMap<String, serde_json::Value>,
}

impl LintRuleSetting {
    pub fn level(&self) -> LintRuleLevel {
        match self {
            Self::Level(level) => *level,
            Self::Options(setting) => setting.level,
        }
    }

    pub fn as_str(&self) -> &'static str {
        self.level().as_str()
    }
}

#[derive(Debug, Clone, Copy, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum LintRuleLevel {
    Off,
    Info,
    Warn,
    Error,
}

impl LintRuleLevel {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Off => "off",
            Self::Info => "info",
            Self::Warn => "warn",
            Self::Error => "error",
        }
    }
}

fn deserialize_federation_config<'de, D>(deserializer: D) -> Result<FederationConfig, D::Error>
where
    D: Deserializer<'de>,
{
    FederationConfig::deserialize(deserializer)?
        .validate_and_normalize()
        .map_err(serde::de::Error::custom)
}

fn deserialize_defines<'de, D>(deserializer: D) -> Result<BTreeMap<String, String>, D::Error>
where
    D: Deserializer<'de>,
{
    let defines = BTreeMap::<String, String>::deserialize(deserializer)?;
    if defines.contains_key("import.meta.hot") {
        return Err(serde::de::Error::custom(
            "`import.meta.hot` is reserved and always false: Wake provides Live Reload, not a module HMR API",
        ));
    }
    Ok(defines)
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct BrowserslistOptions {
    /// 移动浏览器缺少对应版本数据时，使用桌面浏览器数据。
    pub mobile_to_desktop: bool,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct EnvironmentOptions {
    #[serde(deserialize_with = "polyfill_mode")]
    pub polyfill: bool,
}

fn polyfill_mode<'de, D: Deserializer<'de>>(d: D) -> Result<bool, D::Error> {
    #[derive(Deserialize)]
    #[serde(untagged)]
    enum Mode {
        Flag(bool),
        Name(String),
    }
    match Mode::deserialize(d)? {
        Mode::Flag(false) => Ok(false),
        Mode::Name(value) if value == "usage" => Ok(true),
        _ => Err(serde::de::Error::custom(
            "env.polyfill expects false or \"usage\"",
        )),
    }
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct TransformControl {
    pub include: Vec<String>,
    pub exclude: Vec<String>,
}

/// Wake-owned test configuration. This is deliberately not a Jest configuration adapter: every
/// accepted key is snake_case and every nested table rejects unknown fields.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct TransformOptions {
    pub auto_import_style: wake_transform_auto_import_style::AutoImportStyle,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Test {
    pub environment: TestEnvironment,
    pub include: Vec<String>,
    pub browser_include: Vec<String>,
    pub exclude: Vec<String>,
    pub setup: Vec<String>,
    pub global_setup: Vec<String>,
    pub global_teardown: Vec<String>,
    pub timeout_ms: u64,
    pub retries: u32,
    pub workers: WorkerCount,
    pub forbid_only: bool,
    pub leaks: TestLeakPolicy,
    #[serde(deserialize_with = "deserialize_browser")]
    pub browser: TestBrowser,
    pub network: TestNetwork,
    pub snapshot: TestSnapshot,
    pub coverage: TestCoverage,
    #[serde(default, deserialize_with = "deserialize_test_projects")]
    pub projects: Vec<TestProject>,
}

impl Default for Test {
    fn default() -> Self {
        Self {
            environment: TestEnvironment::Auto,
            include: vec!["**/*.{test,spec}.{js,mjs,cjs,jsx,ts,mts,cts,tsx}".to_string()],
            browser_include: vec![
                "**/*.browser.{test,spec}.{js,mjs,cjs,jsx,ts,mts,cts,tsx}".to_string(),
            ],
            exclude: vec!["**/node_modules/**".to_string(), "**/dist/**".to_string()],
            setup: Vec::new(),
            global_setup: Vec::new(),
            global_teardown: Vec::new(),
            timeout_ms: 5_000,
            retries: 0,
            workers: WorkerCount::Auto,
            forbid_only: false,
            leaks: TestLeakPolicy::Warn,
            browser: TestBrowser::default(),
            network: TestNetwork::default(),
            snapshot: TestSnapshot::default(),
            coverage: TestCoverage::default(),
            projects: Vec::new(),
        }
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum TestEnvironment {
    #[default]
    Auto,
    V8,
    Browser,
}

/// Number of suite workers. TOML accepts `"auto"`, a positive integer, or a percentage such as
/// `"50%"`; invalid and zero values fail while parsing the configuration.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum WorkerCount {
    #[default]
    Auto,
    Count(usize),
    Percent(u8),
}

impl<'de> Deserialize<'de> for WorkerCount {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        #[derive(Deserialize)]
        #[serde(untagged)]
        enum Value {
            Count(usize),
            Text(String),
        }

        match Value::deserialize(deserializer)? {
            Value::Count(0) => Err(serde::de::Error::custom(
                "workers must be greater than zero",
            )),
            Value::Count(count) => Ok(Self::Count(count)),
            Value::Text(value) if value == "auto" => Ok(Self::Auto),
            Value::Text(value) => {
                let percent = value
                    .strip_suffix('%')
                    .and_then(|value| value.parse::<u8>().ok())
                    .filter(|percent| (1..=100).contains(percent))
                    .ok_or_else(|| {
                        serde::de::Error::custom(
                            "workers must be \"auto\", a positive integer, or a percentage from 1% to 100%",
                        )
                    })?;
                Ok(Self::Percent(percent))
            }
        }
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum TestLeakPolicy {
    Off,
    #[default]
    Warn,
    Error,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct TestBrowser {
    pub versions: Vec<String>,
    pub headless: bool,
    pub sandbox: bool,
    pub viewport: TestViewport,
    pub locale: String,
    pub timezone: String,
    pub color_scheme: TestColorScheme,
}

fn deserialize_browser<'de, D: Deserializer<'de>>(de: D) -> Result<TestBrowser, D::Error> {
    #[derive(Deserialize)]
    #[serde(untagged)]
    enum Input {
        Version(String),
        Versions(Vec<String>),
        Options(TestBrowser),
    }
    let versions = match Input::deserialize(de)? {
        Input::Options(mut options) => {
            validate_versions::<D::Error>(&mut options.versions)?;
            return Ok(options);
        }
        Input::Version(version) => vec![version],
        Input::Versions(versions) => versions,
    };
    if versions.is_empty() {
        return Err(serde::de::Error::custom(
            "browser needs at least one version",
        ));
    }
    let mut browser = TestBrowser {
        versions,
        ..Default::default()
    };
    validate_versions::<D::Error>(&mut browser.versions)?;
    Ok(browser)
}

fn validate_versions<E: serde::de::Error>(versions: &mut Vec<String>) -> Result<(), E> {
    let mut seen = std::collections::HashSet::new();
    for v in versions.iter() {
        if v.split('.').count() != 4
            || !v
                .split('.')
                .all(|n| n.parse::<u32>().is_ok_and(|x| x.to_string() == n))
        {
            return Err(E::custom(format!(
                "expected full Chrome for Testing version, got {v:?}"
            )));
        }
    }
    versions.retain(|v| seen.insert(v.clone()));
    Ok(())
}

impl Default for TestBrowser {
    fn default() -> Self {
        Self {
            versions: Vec::new(),
            headless: true,
            sandbox: true,
            viewport: TestViewport::default(),
            locale: "en-US".to_string(),
            timezone: "UTC".to_string(),
            color_scheme: TestColorScheme::Light,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct TestViewport {
    pub width: u32,
    pub height: u32,
    pub device_scale_factor: f64,
}

impl Default for TestViewport {
    fn default() -> Self {
        Self {
            width: 1_280,
            height: 720,
            device_scale_factor: 1.0,
        }
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum TestColorScheme {
    #[default]
    Light,
    Dark,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct TestNetwork {
    pub mode: TestNetworkMode,
    pub allow_hosts: Vec<String>,
}

impl Default for TestNetwork {
    fn default() -> Self {
        Self {
            mode: TestNetworkMode::Deny,
            allow_hosts: Vec::new(),
        }
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum TestNetworkMode {
    #[default]
    Deny,
    Allow,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct TestSnapshot {
    pub directory: String,
    pub screenshot_directory: String,
}

impl Default for TestSnapshot {
    fn default() -> Self {
        Self {
            directory: "__snapshots__".to_string(),
            screenshot_directory: "__screenshots__".to_string(),
        }
    }
}

#[derive(Debug, Clone, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct TestCoverage {
    pub enabled: bool,
    pub collect: Vec<String>,
    pub reporters: Vec<TestCoverageReporter>,
    pub threshold: TestCoverageThreshold,
    pub per_file: Vec<TestCoverageFileThreshold>,
}

impl Default for TestCoverage {
    fn default() -> Self {
        Self {
            enabled: false,
            collect: Vec::new(),
            reporters: vec![TestCoverageReporter::Text],
            threshold: TestCoverageThreshold::default(),
            per_file: Vec::new(),
        }
    }
}

/// Minimum percentages required from the aggregate coverage result. A missing metric is not
/// checked. Values are parsed as either TOML integers or floats and must stay within 0..=100.
#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct TestCoverageThreshold {
    #[serde(default, deserialize_with = "deserialize_optional_coverage_percentage")]
    pub lines: Option<f64>,
    #[serde(default, deserialize_with = "deserialize_optional_coverage_percentage")]
    pub functions: Option<f64>,
    #[serde(default, deserialize_with = "deserialize_optional_coverage_percentage")]
    pub blocks: Option<f64>,
}

/// Per-file threshold selected with a Wake glob relative to the project root.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TestCoverageFileThreshold {
    #[serde(deserialize_with = "deserialize_non_empty_coverage_pattern")]
    pub pattern: String,
    #[serde(default, deserialize_with = "deserialize_optional_coverage_percentage")]
    pub lines: Option<f64>,
    #[serde(default, deserialize_with = "deserialize_optional_coverage_percentage")]
    pub functions: Option<f64>,
    #[serde(default, deserialize_with = "deserialize_optional_coverage_percentage")]
    pub blocks: Option<f64>,
}

fn deserialize_optional_coverage_percentage<'de, D>(
    deserializer: D,
) -> Result<Option<f64>, D::Error>
where
    D: Deserializer<'de>,
{
    #[derive(Deserialize)]
    #[serde(untagged)]
    enum Number {
        Integer(i64),
        Float(f64),
    }

    let value = Option::<Number>::deserialize(deserializer)?.map(|value| match value {
        Number::Integer(value) => value as f64,
        Number::Float(value) => value,
    });
    if value.is_some_and(|value| !value.is_finite() || !(0.0..=100.0).contains(&value)) {
        return Err(serde::de::Error::custom(
            "coverage threshold must be a percentage from 0 to 100",
        ));
    }
    Ok(value)
}

fn deserialize_non_empty_coverage_pattern<'de, D>(deserializer: D) -> Result<String, D::Error>
where
    D: Deserializer<'de>,
{
    let value = String::deserialize(deserializer)?;
    if value.trim().is_empty() {
        return Err(serde::de::Error::custom(
            "coverage per-file pattern must not be empty",
        ));
    }
    Ok(value)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum TestCoverageReporter {
    Text,
    Json,
    Lcov,
    Html,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TestProject {
    pub name: String,
    #[serde(default = "default_test_project_root")]
    pub root: String,
    #[serde(default)]
    pub environment: Option<TestEnvironment>,
    pub include: Option<Vec<String>>,
    pub browser_include: Option<Vec<String>>,
    pub exclude: Option<Vec<String>>,
    pub setup: Option<Vec<String>>,
    pub timeout_ms: Option<u64>,
    pub retries: Option<u32>,
    pub coverage: Option<TestCoverage>,
}

fn deserialize_test_projects<'de, D>(deserializer: D) -> Result<Vec<TestProject>, D::Error>
where
    D: Deserializer<'de>,
{
    let projects = Vec::<TestProject>::deserialize(deserializer)?;
    let mut names = BTreeSet::new();
    for project in &projects {
        if project.name.trim().is_empty() {
            return Err(serde::de::Error::custom(
                "test project name must not be empty",
            ));
        }
        if !names.insert(project.name.as_str()) {
            return Err(serde::de::Error::custom(format!(
                "test project name {:?} must be unique",
                project.name
            )));
        }
    }
    Ok(projects)
}

fn default_test_project_root() -> String {
    ".".to_string()
}

mod tsconfig;
pub use tsconfig::load as load_typescript;

#[derive(Debug, Clone)]
pub struct TypeScript {
    pub inherited_configs: Vec<PathBuf>,
    pub files: Vec<PathBuf>,
    pub include: Vec<PathBuf>,
    pub exclude: Vec<PathBuf>,
    /// Prefix aliases, resolved against the config that declared compilerOptions.paths.
    pub paths: Vec<(String, PathBuf)>,
    pub script: wake_common::ScriptOptions,
    pub jsx_import_source: String,
}

impl Default for TypeScript {
    fn default() -> Self {
        Self {
            script: Default::default(),
            paths: Vec::new(),
            inherited_configs: Vec::new(),
            files: Vec::new(),
            include: Vec::new(),
            exclude: Vec::new(),
            jsx_import_source: "@crab-dev/aot-dom".into(),
        }
    }
}
fn reject_typescript<'de, D: Deserializer<'de>>(_: D) -> Result<TypeScript, D::Error> {
    Err(serde::de::Error::custom(
        "move [typescript] options to tsconfig.json compilerOptions",
    ))
}

#[derive(Debug, Clone, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct AotDom {
    #[serde(deserialize_with = "require_aot_dom")]
    pub enabled: bool,
}

fn require_aot_dom<'de, D: Deserializer<'de>>(deserializer: D) -> Result<bool, D::Error> {
    if bool::deserialize(deserializer)? {
        Ok(true)
    } else {
        Err(serde::de::Error::custom(
            "aot_dom.enabled cannot be false; omit it to use the built-in JSX compiler",
        ))
    }
}

impl Default for AotDom {
    fn default() -> Self {
        Self { enabled: true }
    }
}

/// Wake 原生 AOT DOM 组件文档站配置。
#[derive(Debug, Clone, Deserialize)]
#[serde(default)]
pub struct Docs {
    pub source_dir: String,
    pub title: String,
    pub description: String,
    pub locale: String,
    pub logo: Option<String>,
    pub repository_url: Option<String>,
    pub base_path: String,
    pub preview: Option<String>,
    /// Optional Site rendering component module, relative to the project root.
    pub ui: Option<String>,
    /// Slots supplied unconditionally by the site instead of bundled defaults.
    pub required_ui_slots: Vec<String>,
    pub theme_css: Option<String>,
    pub default_theme: String,
    pub accent_color: Option<String>,
    pub workspace: Vec<DocsWorkspace>,
}

impl Default for Docs {
    fn default() -> Self {
        Self {
            source_dir: "docs".to_string(),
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
            workspace: Vec::new(),
        }
    }
}

/// A components documentation workspace mounted by a parent Docs site.
#[derive(Debug, Clone, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct DocsWorkspace {
    /// Parent directory whose direct children are candidate workspaces.
    pub root: String,
    /// Case-sensitive wildcard patterns matched against the child directory name.
    pub include: Vec<String>,
    /// Site-relative public path template. Must contain `{name}`.
    pub base_path: String,
    /// Workspace Docs product. Aggregation currently supports components only.
    pub mode: DocsWorkspaceMode,
    /// Workbench presentation when mounted by the parent site.
    pub presentation: DocsWorkspacePresentation,
    /// Development loading policy. Production always builds every workspace.
    pub dev_loading: DocsWorkspaceDevLoading,
}

impl Default for DocsWorkspace {
    fn default() -> Self {
        Self {
            root: String::new(),
            include: Vec::new(),
            base_path: String::new(),
            mode: DocsWorkspaceMode::Components,
            presentation: DocsWorkspacePresentation::Embedded,
            dev_loading: DocsWorkspaceDevLoading::Lazy,
        }
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum DocsWorkspaceMode {
    #[default]
    Components,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum DocsWorkspacePresentation {
    #[default]
    Embedded,
    Standalone,
}

impl DocsWorkspacePresentation {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Embedded => "embedded",
            Self::Standalone => "standalone",
        }
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum DocsWorkspaceDevLoading {
    #[default]
    Lazy,
    Eager,
}

impl DocsWorkspaceDevLoading {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Lazy => "lazy",
            Self::Eager => "eager",
        }
    }
}

pub use wake_browserslist::BrowserTarget;

/// 一条组件自动扫描规则（保持既定行为 `ComponentScanRule`）。
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct ComponentScan {
    /// 命名空间，经 `@@@/{namespace}` 导入。
    pub namespace: String,
    /// 扫描目录（相对根）。
    pub cwd: String,
    /// 是否在产物中包含源码字符（默认否）。
    pub generate_source: bool,
    /// 文件包含正则（字符串）。
    pub include: Option<String>,
    /// 文件排除正则（字符串）。
    pub exclude: Option<String>,
}

/// 开发服务器配置（保持既定行为 `DevServer`）。
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct DevServer {
    /// `"http"` | `"https"`。缺省 http。
    pub server: Option<String>,
    /// 监听端口。缺省由 CLI 决定（5173）。
    pub port: Option<u16>,
    /// 监听地址。缺省 `127.0.0.1`。
    pub host: Option<String>,
    /// 启动后自动打开浏览器。
    pub open: bool,
    /// 代理规则。
    pub proxy: Vec<Proxy>,
}

/// 代理配置（保持既定行为 `Proxy`）。
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct Proxy {
    /// HTTP TCP/DNS connection timeout in milliseconds; absent uses 5000.
    pub connect_timeout_ms: Option<u64>,
    /// HTTP forwarding deadline through response headers; absent or zero disables it.
    pub request_timeout_ms: Option<u64>,
    /// 匹配的路径前缀（如 `["/api"]`）。
    pub context: Vec<String>,
    /// 转发目标（如 `http://localhost:8080`）。
    pub target: String,
    /// 是否代理 WebSocket（HTTP Upgrade 转发）。
    pub ws: bool,
    /// 是否把请求头 `Host` 改写为 target 的 host（跨域远端需开）。
    pub change_origin: bool,
    /// 路径改写（正则字符串 → 替换）。
    pub path_rewrite: BTreeMap<String, String>,
}

#[cfg(test)]
mod proxy_timeout_tests {
    use super::*;

    #[test]
    fn proxy_timeout_config_accepts_defaults_zero_and_long_deadlines() {
        for (fields, connect, request) in [
            ("", None, None),
            (
                "connect_timeout_ms = 2000\nrequest_timeout_ms = 60000",
                Some(2000),
                Some(60000),
            ),
            ("request_timeout_ms = 0", None, Some(0)),
        ] {
            let config: Config = toml::from_str(&format!(
                "[[dev_server.proxy]]\ncontext = [\"/api\"]\ntarget = \"http://localhost:3000\"\n{fields}"
            )).unwrap();
            assert_eq!(config.dev_server.proxy[0].connect_timeout_ms, connect);
            assert_eq!(config.dev_server.proxy[0].request_timeout_ms, request);
        }
        for fields in ["request_timeout_ms = -1", "connect_timeout_ms = 1.5"] {
            assert!(toml::from_str::<Proxy>(fields).is_err());
        }
    }
}

/// HTML / 入口生成配置。
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct Html {
    /// Enable same-origin Wake asset delivery for production builds.
    pub service_worker: Option<bool>,
    /// HTML 外壳模板路径（相对项目根）。开发与生产只读取选定路径；缺省为根目录
    /// `index.html`，仅缺省文件不存在时使用内置外壳，显式路径读取失败时报错。
    pub template: Option<String>,
    /// 虚拟入口目标（相对根）。缺省 `src/entry.tsx`（生成 `import("@/entry.tsx")`）。
    pub entry: Option<String>,
}

/// 声明式 hook（提供声明式替代 `Modification` 的 JS 函数，决策④）。
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct Hooks {
    /// `bootstrap` 文件查找路径（相对根）。替代 `modifyBootstrapPath`。
    pub bootstrap_path: Option<String>,
}

/// 配置加载错误。
#[derive(Debug)]
pub enum ConfigError {
    /// 读文件失败（非「不存在」）。
    Io(PathBuf, String),
    /// TOML 解析失败。
    Parse(PathBuf, String),
    /// Browserslist 配置或查询无效。
    Browserslist(PathBuf, String),
}

impl std::fmt::Display for ConfigError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            ConfigError::Io(p, e) => write!(f, "无法读取配置 `{}`：{e}", p.display()),
            ConfigError::Parse(p, e) => write!(f, "配置 `{}` 解析失败：{e}", p.display()),
            ConfigError::Browserslist(p, e) => {
                write!(f, "项目 `{}` 的 browserslist 解析失败：{e}", p.display())
            }
        }
    }
}

impl std::error::Error for ConfigError {}

/// 从 `root` 加载 `wake.config.toml`。文件不存在 → 默认配置（零配置可跑）。
pub fn load(root: &Path) -> Result<Config, ConfigError> {
    let path = root.join(CONFIG_FILE);
    let mut config: Config = match std::fs::read_to_string(&path) {
        Ok(text) => toml::from_str(&text).map_err(|e| ConfigError::Parse(path, e.to_string())),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Config::default()),
        Err(e) => Err(ConfigError::Io(path, e.to_string())),
    }?;
    config.typescript = tsconfig::load(root)?;
    Ok(config)
}

/// 从 `start` 向上查找含 `wake.config.toml` 或 `package.json` 的项目根；找不到回退 `start`。
pub fn find_root(start: &Path) -> PathBuf {
    let mut dir = Some(start);
    while let Some(d) = dir {
        if d.join(CONFIG_FILE).is_file() || d.join("package.json").is_file() {
            return d.to_path_buf();
        }
        dir = d.parent();
    }
    start.to_path_buf()
}

impl Config {
    /// 按 wake 配置、`.browserslistrc`、`package.json`、现代默认基线的顺序解析目标。
    pub fn resolve_browser_targets(&self, root: &Path) -> Result<Vec<BrowserTarget>, ConfigError> {
        let queries = if !self.browserslist.is_empty() {
            self.browserslist.clone()
        } else if let Some(queries) = read_browserslist_rc(root)? {
            queries
        } else if let Some(queries) = read_package_browserslist(root)? {
            queries
        } else {
            return Ok(DEFAULT_BROWSER_TARGETS
                .into_iter()
                .map(|(name, version)| BrowserTarget {
                    name: name.to_string(),
                    version: version.to_string(),
                })
                .collect());
        };

        wake_browserslist::resolve_queries(&queries, self.browserslist_options.mobile_to_desktop)
            .map_err(|e| ConfigError::Browserslist(root.to_path_buf(), e))
    }

    /// 解析后的项目根（`root_dir` 相对 `config_dir`，缺省即 `config_dir`）。
    pub fn resolved_root(&self, config_dir: &Path) -> PathBuf {
        match &self.root_dir {
            Some(r) => config_dir.join(r),
            None => config_dir.to_path_buf(),
        }
    }

    /// 组装 resolver 别名表：`(前缀, 绝对路径)`。含默认 `@`→`root/src`、`@@`→`root`，
    /// 叠加 `[alias]` 配置项（同名覆盖，值相对 `root`）。CLI 桥接进 `ResolveOptions.alias`。
    pub fn resolver_aliases(&self, root: &Path) -> Vec<(String, PathBuf)> {
        let mut v: Vec<(String, PathBuf)> = vec![
            ("@".to_string(), root.join("src")),
            ("@@".to_string(), root.to_path_buf()),
        ];
        // Explicit Wake aliases take precedence over inherited paths and defaults.
        for (k, p) in self
            .typescript
            .paths
            .iter()
            .map(|(k, p)| (k, p.clone()))
            .chain(self.alias.iter().map(|(k, val)| (k, root.join(val))))
        {
            if let Some(slot) = v.iter_mut().find(|(kk, _)| kk == k) {
                slot.1 = p;
            } else {
                v.push((k.clone(), p));
            }
        }
        v
    }

    /// 公共路径（缺省 `/`）。
    pub fn public_path(&self) -> &str {
        self.public_path.as_deref().unwrap_or("/")
    }
}

fn read_browserslist_rc(root: &Path) -> Result<Option<Vec<String>>, ConfigError> {
    let path = root.join(".browserslistrc");
    let text = match std::fs::read_to_string(&path) {
        Ok(text) => text,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(ConfigError::Io(path, e.to_string())),
    };
    let queries = text
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty() && !line.starts_with('#') && !line.starts_with('['))
        .map(str::to_string)
        .collect::<Vec<_>>();
    Ok((!queries.is_empty()).then_some(queries))
}

fn read_package_browserslist(root: &Path) -> Result<Option<Vec<String>>, ConfigError> {
    let path = root.join("package.json");
    let text = match std::fs::read_to_string(&path) {
        Ok(text) => text,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(ConfigError::Io(path, e.to_string())),
    };
    let value: serde_json::Value =
        serde_json::from_str(&text).map_err(|e| ConfigError::Parse(path.clone(), e.to_string()))?;
    let Some(value) = value.get("browserslist") else {
        return Ok(None);
    };
    let queries = match value {
        serde_json::Value::String(query) => vec![query.clone()],
        serde_json::Value::Array(items) => items
            .iter()
            .filter_map(|item| item.as_str().map(str::to_string))
            .collect(),
        serde_json::Value::Object(envs) => envs
            .get("production")
            .or_else(|| envs.get("defaults"))
            .and_then(|v| v.as_array())
            .into_iter()
            .flatten()
            .filter_map(|item| item.as_str().map(str::to_string))
            .collect(),
        _ => Vec::new(),
    };
    Ok((!queries.is_empty()).then_some(queries))
}

#[cfg(test)]
mod tests;

#[cfg(test)]
mod root_dir_tests {
    use super::*;

    #[test]
    fn resolved_root_defaults_to_config_dir() {
        let c = Config::default();
        assert_eq!(c.resolved_root(Path::new("/proj")), PathBuf::from("/proj"));
    }

    #[test]
    fn resolved_root_is_relative_to_config_dir() {
        let c: Config = toml::from_str("root_dir = \"app\"").unwrap();
        assert_eq!(
            c.resolved_root(Path::new("/proj")),
            PathBuf::from("/proj/app")
        );
    }

    #[test]
    fn absolute_root_dir_wins() {
        let c: Config = toml::from_str("root_dir = \"/elsewhere\"").unwrap();
        assert_eq!(
            c.resolved_root(Path::new("/proj")),
            PathBuf::from("/elsewhere")
        );
    }

    /// `root_dir` 必须真正改变别名基准——这是它此前作为「死字段」的核心症状。
    #[test]
    fn root_dir_shifts_alias_base() {
        let c: Config = toml::from_str("root_dir = \"app\"").unwrap();
        let root = c.resolved_root(Path::new("/proj"));
        let aliases = c.resolver_aliases(&root);
        let at = aliases
            .iter()
            .find(|(k, _)| k == "@")
            .expect("应有默认 @ 别名");
        assert_eq!(
            at.1,
            PathBuf::from("/proj/app/src"),
            "@ 应指向 root_dir/src"
        );
        let at2 = aliases
            .iter()
            .find(|(k, _)| k == "@@")
            .expect("应有默认 @@ 别名");
        assert_eq!(at2.1, PathBuf::from("/proj/app"), "@@ 应指向 root_dir");
    }
}
