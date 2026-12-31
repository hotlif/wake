//! Pure ECMA compiler backend.
//!
//! This crate owns the process-local parser/interner identity and presents one staged compiler
//! seam without taking ownership of filesystems, module graphs, task engines, caches, sessions, or
//! product policy. Finalization remains an implementation detail of [`CompilerBackend::emit_module`]: a
//! finalized typed arena must never become an independently cached artifact.

#![forbid(unsafe_code)]

mod esm_bindings;

use std::collections::HashSet;
use std::error::Error;
use std::fmt;
use std::hash::{Hash, Hasher};
use std::sync::Arc;

use wake_common::{
    Diagnostic as WakeDiagnostic, Interner, Severity as WakeSeverity, source::EcmaPositions,
};
pub use wake_common::{JsxMode, ScriptOptions};
use wake_ecma_ast::{
    Expression, MemberProperty, ModuleAst, Program, Statement, UnaryOperator, Visit,
    walk_expression, walk_statement,
};
use wake_ecma_codegen::{
    CodegenError, GeneratedModuleRequest as CodegenModuleRequest,
    GeneratedModuleRequestRole as CodegenModuleRequestRole,
    GeneratedModuleRuntimeNames as CodegenRuntimeNames, Mapping as CodegenMapping, ModuleLinker,
    ModuleMappings as CodegenMappings, ModuleSpecifierKind, ModuleSpecifierRewriter,
    PreserveModuleFormat, SourceMap as CodegenSourceMap, codegen_optimized_with_map_and_requests,
    codegen_owned_optimized_with_requests, try_codegen_owned_preserved,
    try_codegen_preserved_optimized, try_codegen_preserved_optimized_with_map,
};
use wake_ecma_minify::codegen_bridge::TypedModuleError;
#[cfg(test)]
use wake_ecma_minify::codegen_bridge::TypedModulePhase;
use wake_ecma_minify::{
    ConstVal, LinkerExportLiveness, LinkerExportStar, MinifyDiagnosticKind, NodeOrigin,
    OneShotOptimizer, OptimizeDependency, OptimizeInput, OptimizedProgram, SyntheticReason,
    TrustedExpression, TrustedExpressionEdit, ValidatedDefine, optimize,
};
use wake_ecma_parser::{ParseOptions, parse, parse_shared_with_attributes};

pub use esm_bindings::EsmBindings;
pub use wake_common::Span;
pub use wake_ecma_ast::SourceType;
pub use wake_transform_ecma_env::{BrowserTarget, TargetEnv};

/// Stable optimizer implementation identity for caller-owned cache keys.
pub const OPTIMIZER_PIPELINE_VERSION: &str = wake_ecma_minify::PIPELINE_VERSION;
/// Stable parser implementation identity for caller-owned cache keys.
pub const PARSE_PIPELINE_VERSION: &str = wake_ecma_parser::PIPELINE_VERSION;
/// Stable emitter implementation identity for caller-owned cache keys.
pub const EMIT_PIPELINE_VERSION: &str = wake_ecma_codegen::PIPELINE_VERSION;

/// Whether an optimizer result will be retained across generations.
///
/// This changes only fingerprint work. It must not change diagnostics, retained requests, typed
/// finalization, or emitted bytes.
#[derive(Clone, Copy, Debug, Default, Hash, PartialEq, Eq)]
pub enum LifetimeMode {
    #[default]
    Retained,
    OneShot,
}

/// Mapping collection policy for a single module emission.
#[derive(Clone, Copy, Debug, Default, Hash, PartialEq, Eq)]
pub enum MapMode {
    #[default]
    None,
    SourceMap,
}

/// Optimizer-owned module syntax contract.
#[derive(Clone, Copy, Debug, Default, Hash, PartialEq, Eq)]
pub enum ModuleMode {
    #[default]
    PreserveEsm,
    PreserveCommonJs,
    BundledCommonJs,
}

/// Stable request condition profile. Equal specifier bytes with different kinds remain distinct.
#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq, PartialOrd, Ord)]
pub enum ModuleRequestKind {
    StaticImport,
    DynamicImport,
    Require,
}

impl ModuleRequestKind {
    const fn into_minify(self) -> wake_ecma_minify::ModuleRequestKind {
        match self {
            Self::StaticImport => wake_ecma_minify::ModuleRequestKind::StaticImport,
            Self::DynamicImport => wake_ecma_minify::ModuleRequestKind::DynamicImport,
            Self::Require => wake_ecma_minify::ModuleRequestKind::Require,
        }
    }

    const fn from_minify(kind: wake_ecma_minify::ModuleRequestKind) -> Self {
        match kind {
            wake_ecma_minify::ModuleRequestKind::StaticImport => Self::StaticImport,
            wake_ecma_minify::ModuleRequestKind::DynamicImport => Self::DynamicImport,
            wake_ecma_minify::ModuleRequestKind::Require => Self::Require,
        }
    }
}

/// Stable compiler request identity.
#[derive(Clone, Debug, Hash, PartialEq, Eq, PartialOrd, Ord)]
pub struct ModuleRequest {
    pub specifier: String,
    pub kind: ModuleRequestKind,
}

impl ModuleRequest {
    pub fn new(specifier: impl Into<String>, kind: ModuleRequestKind) -> Self {
        Self {
            specifier: specifier.into(),
            kind,
        }
    }
}

/// Parser-level dependency distinction retained for graph construction.
#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
pub enum ParsedDependencyKind {
    Import,
    ExportFrom,
    DynamicImport,
    Require,
}

impl ParsedDependencyKind {
    pub const fn request_kind(self) -> ModuleRequestKind {
        match self {
            Self::Import | Self::ExportFrom => ModuleRequestKind::StaticImport,
            Self::DynamicImport => ModuleRequestKind::DynamicImport,
            Self::Require => ModuleRequestKind::Require,
        }
    }
}

impl From<wake_ecma_ast::DependencyKind> for ParsedDependencyKind {
    fn from(kind: wake_ecma_ast::DependencyKind) -> Self {
        match kind {
            wake_ecma_ast::DependencyKind::Import => Self::Import,
            wake_ecma_ast::DependencyKind::ExportFrom => Self::ExportFrom,
            wake_ecma_ast::DependencyKind::DynamicImport => Self::DynamicImport,
            wake_ecma_ast::DependencyKind::Require => Self::Require,
        }
    }
}

/// One parser-owned dependency with stable string and source coordinates.
#[derive(Clone, Debug, Hash, PartialEq, Eq)]
pub struct ParsedDependency {
    injected_polyfill: bool,
    specifier: String,
    kind: ParsedDependencyKind,
    span: Span,
}

impl ParsedDependency {
    pub const fn is_injected_polyfill(&self) -> bool {
        self.injected_polyfill
    }

    pub fn specifier(&self) -> &str {
        &self.specifier
    }

    pub const fn kind(&self) -> ParsedDependencyKind {
        self.kind
    }

    pub const fn span(&self) -> Span {
        self.span
    }
}

/// Stable diagnostic severity owned by the compiler façade.
#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq, PartialOrd, Ord)]
pub enum DiagnosticSeverity {
    Error,
    Warning,
    Note,
    Help,
}

impl From<WakeSeverity> for DiagnosticSeverity {
    fn from(severity: WakeSeverity) -> Self {
        match severity {
            WakeSeverity::Error => Self::Error,
            WakeSeverity::Warning => Self::Warning,
            WakeSeverity::Note => Self::Note,
            WakeSeverity::Help => Self::Help,
        }
    }
}

/// One source annotation attached to an owned compiler diagnostic.
#[derive(Clone, Debug, Hash, PartialEq, Eq)]
pub struct CompilerDiagnosticLabel {
    span: Span,
    message: Option<String>,
    primary: bool,
}

impl CompilerDiagnosticLabel {
    pub const fn span(&self) -> Span {
        self.span
    }

    pub fn message(&self) -> Option<&str> {
        self.message.as_deref()
    }

    pub const fn is_primary(&self) -> bool {
        self.primary
    }
}

/// Parser diagnostic detached from lower-layer diagnostic and interner types.
#[derive(Clone, Debug, Hash, PartialEq, Eq)]
pub struct CompilerDiagnostic {
    severity: DiagnosticSeverity,
    code: Option<String>,
    message: String,
    path: Option<String>,
    labels: Vec<CompilerDiagnosticLabel>,
    notes: Vec<String>,
}

impl CompilerDiagnostic {
    pub const fn severity(&self) -> DiagnosticSeverity {
        self.severity
    }

    pub fn code(&self) -> Option<&str> {
        self.code.as_deref()
    }

    pub fn message(&self) -> &str {
        &self.message
    }

    pub fn path(&self) -> Option<&str> {
        self.path.as_deref()
    }

    pub fn labels(&self) -> &[CompilerDiagnosticLabel] {
        &self.labels
    }

    pub fn notes(&self) -> &[String] {
        &self.notes
    }

    pub const fn is_error(&self) -> bool {
        matches!(self.severity, DiagnosticSeverity::Error)
    }
}

fn convert_diagnostic(diagnostic: WakeDiagnostic) -> CompilerDiagnostic {
    CompilerDiagnostic {
        severity: diagnostic.severity.into(),
        code: diagnostic.code.map(|code| code.into_owned()),
        message: diagnostic.message,
        path: diagnostic.path,
        labels: diagnostic
            .labels
            .into_iter()
            .map(|label| CompilerDiagnosticLabel {
                span: label.span,
                message: label.message,
                primary: label.primary,
            })
            .collect(),
        notes: diagnostic.notes,
    }
}

/// Module syntax which a single-module façade must handle explicitly before CommonJS lowering.
#[derive(Clone, Copy, Debug, Default, Hash, PartialEq, Eq)]
pub struct ModuleSyntaxFacts {
    has_top_level_await: bool,
    has_import_meta: bool,
    has_import_attributes: bool,
    has_export_star: bool,
}

impl ModuleSyntaxFacts {
    pub const fn has_top_level_await(&self) -> bool {
        self.has_top_level_await
    }

    pub const fn has_import_meta(&self) -> bool {
        self.has_import_meta
    }

    pub const fn has_import_attributes(&self) -> bool {
        self.has_import_attributes
    }

    pub const fn has_export_star(&self) -> bool {
        self.has_export_star
    }
}

struct ModuleSyntaxScanner<'interner> {
    interner: &'interner Interner,
    has_import_meta: bool,
    has_import_attributes: bool,
    has_export_star: bool,
}

impl<'ast> Visit<'ast> for ModuleSyntaxScanner<'_> {
    fn visit_statement(&mut self, statement: &Statement<'ast>) {
        self.has_export_star |= matches!(statement, Statement::ExportAll(_));
        self.has_import_attributes |= match statement {
            Statement::Import(declaration) => declaration.attributes.is_some(),
            Statement::ExportNamed(declaration) => declaration.attributes.is_some(),
            Statement::ExportAll(declaration) => declaration.attributes.is_some(),
            _ => false,
        };
        walk_statement(self, statement);
    }

    fn visit_expression(&mut self, expression: &Expression<'ast>) {
        if let Expression::Import(import) = expression {
            self.has_import_attributes |= import.options.is_some();
        }
        if let Expression::MetaProperty(meta) = expression {
            self.has_import_meta |= self.interner.resolve(meta.meta) == "import"
                && self.interner.resolve(meta.property) == "meta";
        }
        walk_expression(self, expression);
    }
}

#[derive(Clone, Copy, Debug, Eq)]
enum ParseSource<'a> {
    Borrowed(&'a str),
    Shared(&'a Arc<str>),
}

impl<'a> ParseSource<'a> {
    fn text(self) -> &'a str {
        match self {
            Self::Borrowed(text) => text,
            Self::Shared(owner) => owner,
        }
    }

    fn snapshot(self) -> Arc<str> {
        match self {
            Self::Borrowed(text) => Arc::from(text),
            Self::Shared(owner) => Arc::clone(owner),
        }
    }
}

// Allocation identity never participates in parse request or cache identity.
impl PartialEq for ParseSource<'_> {
    fn eq(&self, other: &Self) -> bool {
        self.text() == other.text()
    }
}

/// Borrowed parse request. [`ParsedModule`] owns every source-backed result after parsing. The
/// default target is ESNext, matching the parser's direct entry point.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ParseInput<'source> {
    source: ParseSource<'source>,
    source_type: SourceType,
    target: TargetEnv,
    script: ScriptOptions,
    jsx_import_source: &'source str,
    jsx_development: bool,
    file_name: &'source str,
}

impl<'source> ParseInput<'source> {
    pub fn new(source: &'source str, source_type: SourceType) -> Self {
        Self {
            source: ParseSource::Borrowed(source),
            source_type,
            target: TargetEnv::esnext(),
            script: ScriptOptions::default(),
            jsx_import_source: "@crab-dev/aot-dom",
            jsx_development: false,
            file_name: "",
        }
    }

    /// Reuse an immutable loader snapshot instead of copying it into the parser.
    pub fn from_shared(source: &'source Arc<str>, source_type: SourceType) -> Self {
        Self {
            source: ParseSource::Shared(source),
            ..Self::new(source, source_type)
        }
    }

    pub fn with_target(mut self, target: TargetEnv) -> Self {
        self.target = target;
        self
    }

    pub fn with_script(mut self, script: ScriptOptions) -> Self {
        self.script = script;
        self
    }

    pub fn with_jsx(
        mut self,
        import_source: &'source str,
        development: bool,
        file_name: &'source str,
    ) -> Self {
        self.jsx_import_source = import_source;
        self.jsx_development = development;
        self.file_name = file_name;
        self
    }

    pub fn source(&self) -> &str {
        self.source.text()
    }

    pub const fn source_type(&self) -> SourceType {
        self.source_type
    }

    pub fn target(&self) -> &TargetEnv {
        &self.target
    }
}

impl Hash for ParseInput<'_> {
    fn hash<H: Hasher>(&self, state: &mut H) {
        self.source().hash(state);
        source_type_tag(self.source_type).hash(state);
        self.target.hash(state);
        self.script.hash(state);
        self.jsx_import_source.hash(state);
        self.jsx_development.hash(state);
        self.file_name.hash(state);
    }
}

const fn source_type_tag(source_type: SourceType) -> u8 {
    match source_type {
        SourceType::Module => 0,
        SourceType::Script => 1,
        SourceType::TypeScript => 2,
        SourceType::Tsx => 3,
        SourceType::Jsx => 4,
    }
}

/// Parser output tied to one backend's interner identity.
#[derive(Clone)]
pub struct ParsedModule {
    check: Option<Arc<type_check::ModuleCheck>>,
    ast: Arc<ModuleAst>,
    dependencies: Vec<ParsedDependency>,
    diagnostics: Vec<CompilerDiagnostic>,
    syntax: ModuleSyntaxFacts,
}

/// Original-source executable spans for zero-hit coverage collection. This is syntax metadata,
/// not an execution count; type-only declarations and generated helpers never contribute.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct CoverageSyntax {
    pub functions: Vec<Span>,
    pub blocks: Vec<Span>,
}

#[cfg(test)]
mod coverage_syntax_tests {
    #[test]
    fn coverage_metadata_preserves_original_tsx_functions_and_skips_type_only_declarations() {
        let source = "interface OnlyType { value: number }; export const view = (n: number) => n ? <b>yes</b> : <i>no</i>; export function work() { return 1 }";
        let parsed = super::CompilerBackend::new()
            .parse_module(super::ParseInput::new(source, super::SourceType::Tsx))
            .unwrap();
        assert!(!parsed.has_errors());
        let value = parsed.coverage_syntax();
        assert_eq!(value.functions.len(), 2);
        assert_eq!(
            &source[value.functions[0].lo as usize..value.functions[0].hi as usize],
            "(n: number) => n ? <b>yes</b> : <i>no</i>"
        );
    }
}

impl ParsedModule {
    pub fn coverage_syntax(&self) -> CoverageSyntax {
        #[derive(Default)]
        struct Scanner(CoverageSyntax);
        impl<'a> Visit<'a> for Scanner {
            fn visit_function(&mut self, function: &wake_ecma_ast::Function<'a>) {
                if function.body.is_some() {
                    self.0.functions.push(function.span);
                }
                wake_ecma_ast::walk_function(self, function);
            }
            fn visit_expression(&mut self, expression: &Expression<'a>) {
                match expression {
                    Expression::Arrow(function) => self.0.functions.push(function.span),
                    Expression::Conditional(value) => {
                        self.0.blocks.push(value.consequent.span());
                        self.0.blocks.push(value.alternate.span());
                    }
                    Expression::Logical(value) => self.0.blocks.push(value.right.span()),
                    _ => {}
                }
                walk_expression(self, expression);
            }
            fn visit_statement(&mut self, statement: &Statement<'a>) {
                if let Statement::If(value) = statement {
                    self.0.blocks.push(value.consequent.span());
                    if let Some(alternate) = value.alternate {
                        self.0.blocks.push(alternate.span());
                    }
                }
                walk_statement(self, statement);
            }
        }
        self.ast.with_ast(|program| {
            let mut scanner = Scanner::default();
            scanner.visit_program(program);
            scanner.0
        })
    }

    pub fn ast(&self) -> &Arc<ModuleAst> {
        &self.ast
    }

    pub fn ast_owner(&self) -> Arc<ModuleAst> {
        self.ast.clone()
    }

    pub fn source(&self) -> &str {
        self.ast
            .source()
            .expect("CompilerBackend only constructs parser-owned modules")
    }

    pub fn dependencies(&self) -> &[ParsedDependency] {
        &self.dependencies
    }

    pub fn diagnostics(&self) -> &[CompilerDiagnostic] {
        &self.diagnostics
    }

    pub fn has_errors(&self) -> bool {
        self.diagnostics.iter().any(CompilerDiagnostic::is_error)
    }

    pub const fn has_top_level_await(&self) -> bool {
        self.syntax.has_top_level_await
    }

    pub const fn syntax(&self) -> ModuleSyntaxFacts {
        self.syntax
    }
}

impl Hash for ParsedModule {
    fn hash<H: Hasher>(&self, state: &mut H) {
        self.ast.hash(state);
        self.dependencies.hash(state);
    }
}

impl fmt::Debug for ParsedModule {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("ParsedModule")
            .field("source_len", &self.source().len())
            .field("dependencies", &self.dependencies)
            .field("diagnostics", &self.diagnostics)
            .field("syntax", &self.syntax)
            .finish_non_exhaustive()
    }
}

/// Stable options which affect optimizer semantics or diagnostics.
#[derive(Clone, Debug, Hash, PartialEq, Eq)]
pub struct OptimizeOptions {
    pub mode: ModuleMode,
    pub minify: bool,
    pub defines: Vec<(String, String)>,
    pub drop_debugger: bool,
    pub drop_console: bool,
    pub reserved_names: Vec<String>,
    pub module_name: Option<String>,
}

impl Default for OptimizeOptions {
    fn default() -> Self {
        Self::preserve_esm()
    }
}

impl OptimizeOptions {
    pub fn preserve_esm() -> Self {
        Self {
            mode: ModuleMode::PreserveEsm,
            minify: false,
            defines: Vec::new(),
            drop_debugger: false,
            drop_console: false,
            reserved_names: Vec::new(),
            module_name: None,
        }
    }

    pub fn preserve_commonjs() -> Self {
        Self {
            mode: ModuleMode::PreserveCommonJs,
            ..Self::preserve_esm()
        }
    }

    pub fn bundled_commonjs() -> Self {
        Self {
            mode: ModuleMode::BundledCommonJs,
            ..Self::preserve_esm()
        }
    }
}

/// Backend-bound, parser-validated define payload. Callers may prepare it once and reuse it for
/// every module with byte-identical raw define options; lower-layer expression owners stay opaque.
#[derive(Clone, Debug)]
pub struct PreparedDefines {
    interner_identity: u64,
    raw: Arc<[(String, String)]>,
    validated: Arc<Vec<ValidatedDefine>>,
    one_shot: Arc<OneShotOptimizer>,
    emitter: Arc<wake_ecma_codegen::OneShotEmitter>,
}

#[derive(Clone, Debug, Hash, PartialEq, Eq)]
struct ExportLivenessFacts {
    module_id: u32,
    live_export_names: Vec<String>,
    observed_export_names: Vec<String>,
}

#[derive(Clone, Debug, Hash, PartialEq, Eq)]
enum ExportStarFacts {
    Exact {
        specifier: String,
        names: Vec<String>,
    },
    Runtime {
        specifier: String,
        excluded: Vec<String>,
    },
}

/// Graph/link facts which are stable before optimization and retained-edge convergence.
#[derive(Clone, Debug, Default, Hash, PartialEq, Eq)]
pub struct OptimizeLinkFacts {
    removable_requests: Vec<String>,
    associated_request: Option<String>,
    export_liveness: Option<ExportLivenessFacts>,
    aot_imports: wake_ecma_minify::LinkerAotImports,
    export_stars: Vec<ExportStarFacts>,
    internal_esm_requests: Vec<ModuleRequest>,
}

impl OptimizeLinkFacts {
    pub fn set_request_policy(&mut self, removable: &[String], associated: Option<&str>) {
        self.removable_requests = removable.to_vec();
        self.associated_request = associated.map(str::to_owned);
    }
    /// Local binding, optional namespace member and public AOT DOM export.
    pub fn set_aot_imports(&mut self, imports: &[(String, Option<String>, String)]) {
        self.aot_imports = wake_ecma_minify::LinkerAotImports::new(imports);
    }

    pub fn set_export_liveness(
        &mut self,
        module_id: u32,
        live_export_names: impl IntoIterator<Item = String>,
        observed_export_names: impl IntoIterator<Item = String>,
    ) {
        self.export_liveness = Some(ExportLivenessFacts {
            module_id,
            live_export_names: canonical_strings(live_export_names),
            observed_export_names: canonical_strings(observed_export_names),
        });
    }

    pub fn clear_export_liveness(&mut self) {
        self.export_liveness = None;
    }

    /// Append one source-ordered exact `export *` plan.
    pub fn add_exact_export_star(
        &mut self,
        specifier: impl Into<String>,
        names: impl IntoIterator<Item = String>,
    ) {
        self.export_stars.push(ExportStarFacts::Exact {
            specifier: specifier.into(),
            names: canonical_strings(names),
        });
    }

    /// Append one source-ordered opaque `export *` fallback plan.
    pub fn add_runtime_export_star(
        &mut self,
        specifier: impl Into<String>,
        excluded: impl IntoIterator<Item = String>,
    ) {
        self.export_stars.push(ExportStarFacts::Runtime {
            specifier: specifier.into(),
            excluded: canonical_strings(excluded),
        });
    }

    pub fn add_internal_esm_request(
        &mut self,
        specifier: impl Into<String>,
        kind: ModuleRequestKind,
    ) {
        let request = ModuleRequest::new(specifier, kind);
        // The bundler already visits these in sorted order. Keep the same
        // canonical order for arbitrary callers without sorting every prefix.
        let requests = &mut self.internal_esm_requests;
        if requests.last().is_none_or(|last| last < &request) {
            requests.push(request);
        } else if let Err(index) = requests.binary_search(&request) {
            requests.insert(index, request);
        }
    }
}

fn canonical_strings(values: impl IntoIterator<Item = String>) -> Vec<String> {
    let mut values: Vec<_> = values.into_iter().collect();
    values.sort_unstable();
    values.dedup();
    values
}

pub use wake_transform::TransformEdits;

#[derive(Clone, Debug, Hash, PartialEq, Eq)]
enum FinalModuleTarget {
    External,
    Internal {
        module_id: u32,
        async_dependency: bool,
        dynamic_chunk: Option<u32>,
    },
    RuntimeDynamic {
        request: String,
        expose: Option<String>,
    },
    RuntimeShared {
        request: String,
        scope: String,
    },
}

#[derive(Clone, Debug, Hash, PartialEq, Eq)]
struct FinalModuleResolution {
    request: ModuleRequest,
    target: FinalModuleTarget,
}

#[derive(Clone, Debug, Hash, PartialEq, Eq)]
struct RequestRewrite {
    request: ModuleRequest,
    rewritten_specifier: String,
}

/// Module-local facts available only after retained edges and chunk ownership converge.
///
/// This value is hashable for a caller-owned body cache. The process-local finalized IR produced
/// from it is deliberately private and exists only during [`CompilerBackend::emit_module`].
#[derive(Clone, Debug, Default, Hash, PartialEq, Eq)]
pub struct ModuleFinalizeFacts {
    ordered_async_evaluation: bool,
    resolutions: Vec<FinalModuleResolution>,
    rewrites: Vec<RequestRewrite>,
    resource_urls: Vec<(Span, String, String)>,
    lower_external_dynamic_to_require: bool,
    no_esmodule: bool,
}

impl ModuleFinalizeFacts {
    /// Defer static suspension to the bundler's ordered module evaluator.
    pub fn enable_ordered_async_evaluation(&mut self) {
        self.ordered_async_evaluation = true;
    }

    /// Rewrite a parser-proven resource URL literal without editing source or generated text.
    /// The original span and value identify the typed literal; the URL belongs to the linker.
    pub fn rewrite_resource_url(&mut self, span: Span, source: String, url: String) {
        self.resource_urls.push((span, source, url));
    }

    pub fn resolve_external(&mut self, specifier: impl Into<String>, kind: ModuleRequestKind) {
        self.set_resolution(
            ModuleRequest::new(specifier, kind),
            FinalModuleTarget::External,
        );
    }

    pub fn resolve_internal(
        &mut self,
        specifier: impl Into<String>,
        kind: ModuleRequestKind,
        module_id: u32,
        async_dependency: bool,
        dynamic_chunk: Option<u32>,
    ) {
        self.set_resolution(
            ModuleRequest::new(specifier, kind),
            FinalModuleTarget::Internal {
                module_id,
                async_dependency,
                dynamic_chunk,
            },
        );
    }

    pub fn resolve_runtime_dynamic(
        &mut self,
        specifier: impl Into<String>,
        request: impl Into<String>,
        expose: Option<String>,
    ) {
        self.set_resolution(
            ModuleRequest::new(specifier, ModuleRequestKind::DynamicImport),
            FinalModuleTarget::RuntimeDynamic {
                request: request.into(),
                expose,
            },
        );
    }

    pub fn resolve_runtime_shared(
        &mut self,
        specifier: impl Into<String>,
        kind: ModuleRequestKind,
        request: impl Into<String>,
        scope: impl Into<String>,
    ) {
        self.set_resolution(
            ModuleRequest::new(specifier, kind),
            FinalModuleTarget::RuntimeShared {
                request: request.into(),
                scope: scope.into(),
            },
        );
    }

    pub fn rewrite_request(
        &mut self,
        specifier: impl Into<String>,
        kind: ModuleRequestKind,
        rewritten_specifier: impl Into<String>,
    ) {
        let rewrite = RequestRewrite {
            request: ModuleRequest::new(specifier, kind),
            rewritten_specifier: rewritten_specifier.into(),
        };
        match self
            .rewrites
            .binary_search_by(|candidate| candidate.request.cmp(&rewrite.request))
        {
            Ok(index) => self.rewrites[index] = rewrite,
            Err(index) => self.rewrites.insert(index, rewrite),
        }
    }

    pub fn set_lower_external_dynamic_to_require(&mut self, enabled: bool) {
        self.lower_external_dynamic_to_require = enabled;
    }

    pub fn set_no_esmodule(&mut self, enabled: bool) {
        self.no_esmodule = enabled;
    }

    pub const fn no_esmodule(&self) -> bool {
        self.no_esmodule
    }

    fn set_resolution(&mut self, request: ModuleRequest, target: FinalModuleTarget) {
        let resolution = FinalModuleResolution { request, target };
        match self
            .resolutions
            .binary_search_by(|candidate| candidate.request.cmp(&resolution.request))
        {
            Ok(index) => self.resolutions[index] = resolution,
            Err(index) => self.resolutions.insert(index, resolution),
        }
    }

    fn resolution(&self, specifier: &str, kind: ModuleRequestKind) -> Option<&FinalModuleTarget> {
        if self.resolutions.len() > 16 {
            let i = self
                .resolutions
                .binary_search_by(|candidate| {
                    candidate
                        .request
                        .specifier
                        .as_str()
                        .cmp(specifier)
                        .then(candidate.request.kind.cmp(&kind))
                })
                .ok()?;
            return Some(&self.resolutions[i].target);
        }
        self.resolutions
            .iter()
            .find(|resolution| {
                resolution.request.specifier == specifier && resolution.request.kind == kind
            })
            .map(|resolution| &resolution.target)
    }

    fn rewrite(&self, specifier: &str, kind: ModuleRequestKind) -> Option<&str> {
        self.rewrites
            .iter()
            .find(|rewrite| rewrite.request.specifier == specifier && rewrite.request.kind == kind)
            .map(|rewrite| rewrite.rewritten_specifier.as_str())
    }

    fn validate(&self) -> Result<(), CompilerError> {
        for resolution in &self.resolutions {
            if resolution.request.specifier.is_empty() {
                return Err(CompilerError::new(
                    CompilerErrorKind::InvalidConfiguration,
                    CompilerStage::Finalize,
                    "final module specifier must not be empty",
                ));
            }
            match &resolution.target {
                FinalModuleTarget::RuntimeDynamic { request, expose } => {
                    if resolution.request.kind != ModuleRequestKind::DynamicImport {
                        return Err(CompilerError::new(
                            CompilerErrorKind::InvalidConfiguration,
                            CompilerStage::Finalize,
                            "runtime dynamic target must belong to a dynamic import",
                        ));
                    }
                    if request.is_empty() || expose.as_ref().is_some_and(String::is_empty) {
                        return Err(CompilerError::new(
                            CompilerErrorKind::InvalidConfiguration,
                            CompilerStage::Finalize,
                            "runtime dynamic request and optional expose must be non-empty",
                        ));
                    }
                }
                FinalModuleTarget::RuntimeShared { request, scope }
                    if request.is_empty() || scope.is_empty() =>
                {
                    return Err(CompilerError::new(
                        CompilerErrorKind::InvalidConfiguration,
                        CompilerStage::Finalize,
                        "runtime shared request and scope must be non-empty",
                    ));
                }
                FinalModuleTarget::External
                | FinalModuleTarget::Internal { .. }
                | FinalModuleTarget::RuntimeShared { .. } => {}
            }
        }
        for rewrite in &self.rewrites {
            if rewrite.request.specifier.is_empty() || rewrite.rewritten_specifier.is_empty() {
                return Err(CompilerError::new(
                    CompilerErrorKind::InvalidConfiguration,
                    CompilerStage::Finalize,
                    "request rewrites must use non-empty source and target specifiers",
                ));
            }
        }
        for left in &self.rewrites {
            if !matches!(
                left.request.kind,
                ModuleRequestKind::StaticImport | ModuleRequestKind::DynamicImport
            ) {
                continue;
            }
            if let Some(right) = self.rewrites.iter().find(|right| {
                right.request.specifier == left.request.specifier
                    && right.request.kind != left.request.kind
                    && matches!(
                        right.request.kind,
                        ModuleRequestKind::StaticImport | ModuleRequestKind::DynamicImport
                    )
            }) && right.rewritten_specifier != left.rewritten_specifier
            {
                return Err(CompilerError::new(
                    CompilerErrorKind::InvalidConfiguration,
                    CompilerStage::Finalize,
                    format!(
                        "preserved static and dynamic imports of `{}` cannot use different rewrites",
                        left.request.specifier
                    ),
                ));
            }
        }
        Ok(())
    }
}

/// One module-local source mapping. Generated coordinates are zero-based UTF-16 positions;
/// `source_offset` remains a source byte offset until the upper layer merges bundle maps.
#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
pub struct CompilerMapping {
    pub generated_line: u32,
    pub generated_column: u32,
    pub source_index: u32,
    pub source_offset: u32,
    pub name_index: Option<u32>,
    pub is_unmapped: bool,
}

/// Module-local mapping facts emitted in the same token walk as [`CompilerEmission::code`].
#[derive(Clone, Debug, Default, Hash, PartialEq, Eq)]
pub struct CompilerMappings {
    pub mappings: Vec<CompilerMapping>,
    pub names: Vec<String>,
}

impl CompilerMappings {
    pub fn is_empty(&self) -> bool {
        self.mappings.is_empty()
    }

    pub fn len(&self) -> usize {
        self.mappings.len()
    }
}

/// Semantic role of an emitted internal request target.
#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
pub enum GeneratedModuleRequestRole {
    Value,
    DiscardedStatic,
}

/// Exact generated byte range of one compiler-owned numeric request target.
#[derive(Clone, Debug, Hash, PartialEq, Eq)]
pub struct GeneratedModuleRequest {
    pub start: u32,
    pub end: u32,
    pub target_module_id: u32,
    pub role: GeneratedModuleRequestRole,
    pub request: ModuleRequest,
}

/// Closed set of runtime services referenced by a generated module body.
#[derive(Clone, Debug, Default, Hash, PartialEq, Eq)]
pub struct RuntimeCapabilities {
    pub meta_url: bool,
    pub external_require: bool,
    pub promise_resolve: bool,
    pub object_assign: bool,
    pub object_keys: bool,
    pub object_define_property: bool,
    pub live_export_getter: bool,
    pub runtime_import: bool,
    pub shared: bool,
}

/// Collision-free runtime binding names paired with the exact emitted body.
#[derive(Clone, Debug, Hash, PartialEq, Eq)]
pub struct RuntimeNames {
    pub module: String,
    pub exports: String,
    pub require: String,
    pub capabilities: RuntimeCapabilities,
}

/// Atomic per-module compiler output. Upper layers may wrap or place it, but must keep request
/// ranges and runtime names paired with these exact code bytes.
#[derive(Clone, Debug, Hash, PartialEq, Eq)]
pub struct CompilerEmission {
    code: String,
    mappings: Option<CompilerMappings>,
    generated_module_requests: Vec<GeneratedModuleRequest>,
    runtime_names: Option<RuntimeNames>,
}

#[cfg(test)]
thread_local! {
    static BORROWED_PRESERVED: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    static BORROWED_BUNDLES: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

impl CompilerEmission {
    fn bundled(
        (code, mappings, requests, runtime_names): (
            String,
            CodegenMappings,
            Vec<CodegenModuleRequest>,
            CodegenRuntimeNames,
        ),
        map_mode: MapMode,
    ) -> Self {
        Self {
            code,
            mappings: (map_mode == MapMode::SourceMap).then(|| convert_mappings(mappings)),
            generated_module_requests: requests
                .into_iter()
                .map(convert_generated_request)
                .collect(),
            runtime_names: Some(convert_runtime_names(runtime_names)),
        }
    }

    pub fn code(&self) -> &str {
        &self.code
    }

    pub fn mappings(&self) -> Option<&CompilerMappings> {
        self.mappings.as_ref()
    }

    pub fn generated_module_requests(&self) -> &[GeneratedModuleRequest] {
        &self.generated_module_requests
    }

    pub fn runtime_names(&self) -> Option<&RuntimeNames> {
        self.runtime_names.as_ref()
    }

    /// Serialize this module's detached mappings as a Source Map V3 JSON document.
    ///
    /// Mapping coordinates and lower-layer source-map types stay private to this crate. The
    /// supplied source is used both for `sourcesContent` and byte-offset to UTF-16 conversion.
    pub fn source_map_json(&self, source_name: &str, source_code: &str) -> Option<String> {
        let mappings = self.mappings.as_ref()?;
        let source_file = EcmaPositions::new(source_code);
        let mut source_map = CodegenSourceMap::new();
        let source_index = source_map.add_source(source_name, Some(source_code.to_owned()));
        source_map.names = mappings.names.clone();
        source_map.mappings = mappings
            .mappings
            .iter()
            .map(|mapping| CodegenMapping {
                gen_line: mapping.generated_line,
                gen_col: mapping.generated_column,
                src_index: source_index,
                src_offset: mapping.source_offset,
                name_index: mapping.name_index,
                is_unmapped: mapping.is_unmapped,
            })
            .collect();
        Some(source_map.to_json(|index, offset| {
            debug_assert_eq!(index, source_index);
            source_file.location0_utf16(offset)
        }))
    }

    pub fn into_code(self) -> String {
        self.code
    }

    /// Transfer the atomic emission payload without cloning code or detached metadata.
    pub fn into_parts(
        self,
    ) -> (
        String,
        Option<CompilerMappings>,
        Vec<GeneratedModuleRequest>,
        Option<RuntimeNames>,
    ) {
        (
            self.code,
            self.mappings,
            self.generated_module_requests,
            self.runtime_names,
        )
    }
}

/// Compiler stage attached to a fallible façade error.
#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
pub enum CompilerStage {
    Parse,
    Configuration,
    Transform,
    Optimize,
    Finalize,
}

/// Stable failure category independent from diagnostic wording and lower-layer implementation
/// details.
#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
pub enum CompilerErrorKind {
    InvalidConfiguration,
    SourceTooLarge,
    UnsupportedTransform,
    Internal,
}

/// Owned compiler error. Parser recovery diagnostics remain on [`ParsedModule`].
#[derive(Clone, Debug, Hash, PartialEq, Eq)]
pub struct CompilerError {
    kind: CompilerErrorKind,
    stage: CompilerStage,
    message: String,
}

impl CompilerError {
    fn new(kind: CompilerErrorKind, stage: CompilerStage, message: impl Into<String>) -> Self {
        Self {
            kind,
            stage,
            message: message.into(),
        }
    }

    pub const fn kind(&self) -> CompilerErrorKind {
        self.kind
    }

    pub const fn stage(&self) -> CompilerStage {
        self.stage
    }

    pub fn message(&self) -> &str {
        &self.message
    }
}

impl fmt::Display for CompilerError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            formatter,
            "{:?}/{:?}: {}",
            self.stage, self.kind, self.message
        )
    }
}

impl Error for CompilerError {}

/// Detached optimizer observability. This value never participates in compiler fingerprints.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OptimizeStatistics {
    iterations: usize,
    passes: Vec<OptimizePassStatistics>,
}

impl OptimizeStatistics {
    pub const fn iterations(&self) -> usize {
        self.iterations
    }

    pub fn passes(&self) -> &[OptimizePassStatistics] {
        &self.passes
    }
}

/// Detached statistics for one optimizer pass. Names are static strings so
/// consumers never depend on optimizer implementation types.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OptimizePassStatistics {
    name: &'static str,
    runs: usize,
    changes: usize,
}

impl OptimizePassStatistics {
    pub fn name(&self) -> &str {
        self.name
    }

    pub const fn runs(&self) -> usize {
        self.runs
    }

    pub const fn changes(&self) -> usize {
        self.changes
    }
}

/// Opaque optimizer result. The typed arena and finalizer plan never cross this façade.
pub struct OptimizedModule {
    optimized: OptimizedProgram,
    emitter: Option<std::sync::Weak<wake_ecma_codegen::OneShotEmitter>>,
    mode: ModuleMode,
    retained_requests: Vec<ModuleRequest>,
    /// Observability only: deliberately excluded from [`Self::fingerprint`] and caller cache keys.
    statistics: OptimizeStatistics,
}

impl OptimizedModule {
    pub const fn mode(&self) -> ModuleMode {
        self.mode
    }

    pub fn retained_requests(&self) -> &[ModuleRequest] {
        &self.retained_requests
    }

    pub const fn statistics(&self) -> &OptimizeStatistics {
        &self.statistics
    }

    pub const fn fingerprint(&self) -> u64 {
        self.optimized.fingerprint()
    }

    pub const fn has_dynamic_scope_hazard(&self) -> bool {
        self.optimized.has_dynamic_scope_hazard()
    }

    /// The optimizer has proven that only discarded static imports and
    /// binding-free global calls survive. No export usage can change them.
    pub fn has_sealed_effect_sites(&self) -> bool {
        self.optimized.sealed_effect_sites().is_some()
    }

    pub fn can_emit_sealed_without_finalization(&self, no_esmodule: bool) -> bool {
        self.optimized
            .can_emit_sealed_without_finalization(no_esmodule)
    }
}

impl fmt::Debug for OptimizedModule {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("OptimizedModule")
            .field("mode", &self.mode)
            .field("retained_requests", &self.retained_requests)
            .field("fingerprint", &format_args!("{:016x}", self.fingerprint()))
            .finish_non_exhaustive()
    }
}

/// Pure compiler service. Clones share only the string interner; there is no hidden filesystem,
/// task graph, cache, or build-session state.
#[derive(Clone)]
pub struct CompilerBackend {
    interner: Arc<Interner>,
}

impl Default for CompilerBackend {
    fn default() -> Self {
        Self::new()
    }
}

impl fmt::Debug for CompilerBackend {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("CompilerBackend")
            .finish_non_exhaustive()
    }
}

impl CompilerBackend {
    pub fn new() -> Self {
        Self {
            interner: Arc::new(Interner::new()),
        }
    }

    /// Read-only shared interner for upper-layer AST consumers such as CSS analysis.
    pub fn interner(&self) -> &Interner {
        &self.interner
    }

    pub fn interner_owner(&self) -> Arc<Interner> {
        self.interner.clone()
    }

    pub fn parse_module(&self, input: ParseInput<'_>) -> Result<ParsedModule, CompilerError> {
        self.parse_for_output(input, false, None)
    }

    /// Parse an input whose generated runtime imports are linked by the bundler.
    pub fn parse_bundled_module(
        &self,
        input: ParseInput<'_>,
    ) -> Result<ParsedModule, CompilerError> {
        self.parse_for_output(input, true, None)
    }

    pub fn parse_with_jsx_attributes(
        &self,
        input: ParseInput<'_>,
        attributes: &dyn wake_ecma_parser::JsxAttributes,
    ) -> Result<ParsedModule, CompilerError> {
        self.parse_for_output(input, true, Some(attributes))
    }

    fn parse_for_output(
        &self,
        input: ParseInput<'_>,
        bundled: bool,
        attributes: Option<&dyn wake_ecma_parser::JsxAttributes>,
    ) -> Result<ParsedModule, CompilerError> {
        if input.source().len() > u32::MAX as usize {
            return Err(CompilerError::new(
                CompilerErrorKind::SourceTooLarge,
                CompilerStage::Parse,
                format!(
                    "module contains {} bytes; Wake spans support at most {} bytes",
                    input.source().len(),
                    u32::MAX
                ),
            ));
        }
        let mut output = parse_shared_with_attributes(
            input.source.snapshot(),
            &self.interner,
            input.source_type,
            ParseOptions {
                jsx_import_source: input.jsx_import_source,
                jsx_dev: input.script.development.unwrap_or(input.jsx_development),
                file_name: input.file_name,
                transform_features: input.target.required_features(),
            },
            bundled,
            Some(&input.script),
            attributes,
        );
        let mut check = None;
        if input.source_type.is_typescript() && !input.script.no_check && !output.has_errors() {
            let prepared =
                wake_typescript_checker::PreparedModule::new(&output.module, &self.interner);
            let check_options = wake_typescript_checker::CheckOptions::from(&input.script);
            let mut requests = Vec::new();
            if bundled {
                for fact in &output.annotations {
                    if let wake_ecma_ast::TypeFact::Import { request, .. }
                    | wake_ecma_ast::TypeFact::TypeExportAll { request }
                    | wake_ecma_ast::TypeFact::TypeExport {
                        request: Some(request),
                        ..
                    } = fact
                    {
                        let spec = input.source()[request.lo as usize..request.hi as usize]
                            .trim_matches(['\'', '"']);
                        if requests.last().is_none_or(|s| s != spec) {
                            requests.push(spec.to_owned());
                        }
                    }
                }
            }
            let state = if bundled
                && (!requests.is_empty()
                    || output.dependencies.iter().any(|d| {
                        matches!(
                            d.kind,
                            wake_ecma_ast::DependencyKind::Import
                                | wake_ecma_ast::DependencyKind::ExportFrom
                        )
                    })) {
                type_check::CheckState::Linked {
                    requests,
                    facts: output.annotations,
                    check_options,
                    last: Default::default(),
                }
            } else {
                let (errors, exports) = prepared.check_with_options(
                    &output.module,
                    &self.interner,
                    &output.annotations,
                    check_options,
                    &TypeImports::default(),
                );
                output.diagnostics.extend(errors);
                type_check::CheckState::Leaf(Arc::new(exports))
            };
            check = Some(Arc::new(type_check::ModuleCheck { prepared, state }));
        }
        let mut diagnostics: Vec<_> = output
            .diagnostics
            .into_iter()
            .map(convert_diagnostic)
            .collect();
        // filter_map loses the lower size hint and over-allocates small retained lists.
        let mut dependencies = Vec::with_capacity(output.dependencies.len());
        for dependency in &output.dependencies {
            let Some(specifier) = dependency.specifier.as_str() else {
                diagnostics.push(CompilerDiagnostic {
                    severity: DiagnosticSeverity::Error,
                    code: Some("WAKE0200".to_owned()),
                    message: "模块说明符无法表示为 UTF-8 文件系统请求".to_owned(),
                    path: None,
                    labels: vec![CompilerDiagnosticLabel {
                        span: dependency.span,
                        message: None,
                        primary: true,
                    }],
                    notes: Vec::new(),
                });
                continue;
            };
            dependencies.push(ParsedDependency {
                injected_polyfill: dependency.injected_polyfill,
                specifier: specifier.to_owned(),
                kind: dependency.kind.into(),
                span: dependency.span,
            });
        }
        let syntax = output.module.with_ast(|program| {
            let mut scanner = ModuleSyntaxScanner {
                interner: &self.interner,
                has_import_meta: false,
                has_import_attributes: false,
                has_export_star: false,
            };
            scanner.visit_program(program);
            ModuleSyntaxFacts {
                has_top_level_await: output.has_top_level_await,
                has_import_meta: scanner.has_import_meta,
                has_import_attributes: scanner.has_import_attributes,
                has_export_star: scanner.has_export_star,
            }
        });
        Ok(ParsedModule {
            check,
            ast: output.module,
            dependencies,
            diagnostics,
            syntax,
        })
    }

    pub fn optimize_module(
        &self,
        parsed: &ParsedModule,
        options: &OptimizeOptions,
        link_facts: &OptimizeLinkFacts,
        edits: &TransformEdits,
        lifetime: LifetimeMode,
    ) -> Result<Arc<OptimizedModule>, CompilerError> {
        let prepared = self.prepare_defines(&options.defines)?;
        self.optimize_module_with_prepared_defines(
            parsed, options, &prepared, link_facts, edits, lifetime,
        )
    }

    /// Parse and validate define configuration once for reuse across module optimizer calls.
    pub fn prepare_defines(
        &self,
        definitions: &[(String, String)],
    ) -> Result<PreparedDefines, CompilerError> {
        Ok(PreparedDefines {
            interner_identity: self.interner.identity(),
            raw: Arc::from(definitions),
            validated: Arc::new(self.validate_defines(definitions)?),
            one_shot: Arc::default(),
            emitter: Arc::default(),
        })
    }

    /// Optimize with backend-bound definitions prepared by [`Self::prepare_defines`].
    pub fn optimize_module_with_prepared_defines(
        &self,
        parsed: &ParsedModule,
        options: &OptimizeOptions,
        prepared: &PreparedDefines,
        link_facts: &OptimizeLinkFacts,
        edits: &TransformEdits,
        lifetime: LifetimeMode,
    ) -> Result<Arc<OptimizedModule>, CompilerError> {
        if prepared.interner_identity != self.interner.identity() {
            return Err(CompilerError::new(
                CompilerErrorKind::InvalidConfiguration,
                CompilerStage::Configuration,
                "prepared defines belong to a different compiler backend",
            ));
        }
        if prepared.raw.as_ref() != options.defines.as_slice() {
            return Err(CompilerError::new(
                CompilerErrorKind::InvalidConfiguration,
                CompilerStage::Configuration,
                "prepared defines do not match the raw optimize options",
            ));
        }
        let mut input = OptimizeInput::new(parsed.source());
        input.bindings = parsed.check.as_ref().map(|c| c.prepared.bindings());
        input.minify = options.minify;
        input.drop_console = options.drop_console;
        input.drop_debugger = options.drop_debugger;
        input.module_name = options.module_name.clone();
        input.defines = prepared.validated.as_ref().clone();
        input.reserved_names = options.reserved_names.clone();
        if options.mode == ModuleMode::BundledCommonJs {
            for reserved in ["module", "exports", "__wake_require__"] {
                if !input.reserved_names.iter().any(|name| name == reserved) {
                    input.reserved_names.push(reserved.into());
                }
            }
            input.set_bundled_commonjs(true);
            input.set_compact_bundled_loader(options.minify);
        } else if options.mode == ModuleMode::PreserveCommonJs {
            input.set_preserve_commonjs(true);
        }
        input.aot_imports = link_facts.aot_imports.clone();
        input.set_bundled_internal_esm_dependencies(
            link_facts
                .internal_esm_requests
                .iter()
                .map(|request| (request.specifier.clone(), request.kind.into_minify())),
        );
        input.set_linker_export_stars(link_facts.export_stars.iter().map(|star| match star {
            ExportStarFacts::Exact { specifier, names } => {
                LinkerExportStar::exact(specifier.clone(), names.iter().cloned())
            }
            ExportStarFacts::Runtime {
                specifier,
                excluded,
            } => LinkerExportStar::runtime(specifier.clone(), excluded.iter().cloned()),
        }));
        input.linker_liveness = link_facts.export_liveness.as_ref().map(|liveness| {
            LinkerExportLiveness::from_parts(
                liveness.module_id,
                liveness.live_export_names.iter().cloned(),
                liveness.observed_export_names.iter().cloned(),
            )
        });
        input.dependencies = parsed
            .dependencies
            .iter()
            .map(|dependency| OptimizeDependency {
                specifier: dependency.specifier.clone(),
                kind: dependency.kind.request_kind().into_minify(),
                origin: if dependency.span.is_dummy() {
                    NodeOrigin::Synthetic {
                        anchor: None,
                        reason: SyntheticReason::LoweringGenerated,
                    }
                } else {
                    NodeOrigin::Source(dependency.span)
                },
            })
            .collect();
        input.set_request_policy(
            &link_facts.removable_requests,
            link_facts.associated_request.as_deref(),
        );
        if let Some(request) = &link_facts.associated_request {
            input.dependencies.push(OptimizeDependency {
                specifier: request.clone(),
                kind: ModuleRequestKind::StaticImport.into_minify(),
                origin: NodeOrigin::Synthetic {
                    anchor: None,
                    reason: SyntheticReason::LoweringGenerated,
                },
            });
        }
        for (target, source) in edits.expression_replacements() {
            let parsed_replacement = parse(source, &self.interner, SourceType::Module);
            if parsed_replacement.has_errors() {
                return Err(CompilerError::new(
                    CompilerErrorKind::InvalidConfiguration,
                    CompilerStage::Transform,
                    format!(
                        "replacement at {}..{} is not valid JavaScript{}",
                        target.lo,
                        target.hi,
                        parse_error_suffix(&parsed_replacement.diagnostics)
                    ),
                ));
            }
            let trusted = TrustedExpressionEdit::from_parsed_program(
                target,
                &parsed_replacement.module,
                &self.interner,
            );
            if !trusted.expression().is_valid() {
                return Err(CompilerError::new(
                    CompilerErrorKind::InvalidConfiguration,
                    CompilerStage::Transform,
                    format!(
                        "replacement at {}..{} must be exactly one lowerable expression",
                        target.lo, target.hi
                    ),
                ));
            }
            input.add_expression_edit(trusted);
        }
        input.extend_statement_removals(edits.statement_removals().iter().copied());
        input.extend_binding_removals(edits.binding_removals().iter().copied());

        let optimized = match lifetime {
            LifetimeMode::Retained => optimize(parsed.ast.clone(), &self.interner, &input),
            LifetimeMode::OneShot => {
                prepared
                    .one_shot
                    .optimize(parsed.ast.clone(), &self.interner, &input)
            }
        }
        .map_err(|error| {
            let kind = match error.kind {
                MinifyDiagnosticKind::OptimizerInputMismatch
                | MinifyDiagnosticKind::InvalidTrustedEdit => {
                    CompilerErrorKind::InvalidConfiguration
                }
                MinifyDiagnosticKind::UnsupportedTransform => {
                    CompilerErrorKind::UnsupportedTransform
                }
                MinifyDiagnosticKind::InvalidIr | MinifyDiagnosticKind::DidNotConverge => {
                    CompilerErrorKind::Internal
                }
            };
            CompilerError::new(kind, CompilerStage::Optimize, error.to_string())
        })?;

        // Keep first-use order. Small request lists need no second allocation,
        // and the wide index borrows spellings from the sealed plan.
        let requests = optimized.typed_module_plan().requests();
        let mut seen = HashSet::new();
        let mut retained_requests = Vec::with_capacity(requests.len().min(16));
        for request in requests {
            let kind = ModuleRequestKind::from_minify(request.kind);
            let duplicate = if requests.len() <= 8 {
                retained_requests.iter().any(|prior: &ModuleRequest| {
                    prior.kind == kind && prior.specifier == request.specifier
                })
            } else {
                !seen.insert((request.specifier.as_str(), kind))
            };
            if !duplicate {
                retained_requests.push(ModuleRequest::new(request.specifier.clone(), kind));
            }
        }
        let statistics = OptimizeStatistics {
            iterations: optimized.stats().iterations,
            passes: optimized
                .stats()
                .passes
                .iter()
                .map(|pass| OptimizePassStatistics {
                    name: pass.pass.name(),
                    runs: pass.runs,
                    changes: pass.changes,
                })
                .collect(),
        };
        Ok(Arc::new(OptimizedModule {
            optimized,
            emitter: (lifetime == LifetimeMode::OneShot).then(|| Arc::downgrade(&prepared.emitter)),
            mode: options.mode,
            retained_requests,
            statistics,
        }))
    }

    /// Finalize and emit one optimized module. There is intentionally no public standalone
    /// finalization API or final-IR value.
    pub fn emit_module(
        &self,
        optimized: &OptimizedModule,
        facts: &ModuleFinalizeFacts,
        map_mode: MapMode,
    ) -> Result<CompilerEmission, CompilerError> {
        facts.validate()?;
        match optimized.mode {
            ModuleMode::PreserveEsm => {
                self.emit_preserved(optimized, facts, PreserveModuleFormat::EsModule, map_mode)
            }
            ModuleMode::PreserveCommonJs => {
                self.emit_preserved(optimized, facts, PreserveModuleFormat::CommonJs, map_mode)
            }
            ModuleMode::BundledCommonJs => {
                #[cfg(test)]
                BORROWED_BUNDLES.set(BORROWED_BUNDLES.get() + 1);
                let linker = FinalLinker::new(facts);
                // Bundled callers need request ranges and runtime names even when they do not
                // consume a source map. The lower layer produces all three in one token walk.
                let parts = codegen_optimized_with_map_and_requests(
                    &optimized.optimized,
                    &self.interner,
                    &linker,
                    facts.no_esmodule,
                );
                Ok(CompilerEmission::bundled(parts, map_mode))
            }
        }
    }

    /// Terminal emission may consume the optimized module when its last owner lets go.
    /// An exclusive bundled emission without a map must still record request byte ranges
    /// and runtime names in the same token walk, without allocating mapping segments.
    pub fn emit_module_once(
        &self,
        optimized: Arc<OptimizedModule>,
        facts: &ModuleFinalizeFacts,
        map_mode: MapMode,
    ) -> Result<CompilerEmission, CompilerError> {
        let optimized = match Arc::try_unwrap(optimized) {
            Ok(module) => module,
            Err(shared) => return self.emit_module(&shared, facts, map_mode),
        };
        facts.validate()?;
        if optimized.mode != ModuleMode::BundledCommonJs {
            let format = match optimized.mode {
                ModuleMode::PreserveEsm => PreserveModuleFormat::EsModule,
                ModuleMode::PreserveCommonJs => PreserveModuleFormat::CommonJs,
                ModuleMode::BundledCommonJs => unreachable!(),
            };
            let (code, mappings) = try_codegen_owned_preserved(
                optimized.optimized,
                format,
                &FinalSpecifierRewriter { facts },
                map_mode == MapMode::SourceMap,
            )
            .map_err(compiler_error_from_codegen)?;
            return Ok(CompilerEmission {
                code,
                mappings: mappings.map(convert_mappings),
                generated_module_requests: Vec::new(),
                runtime_names: None,
            });
        }
        let linker = FinalLinker::new(facts);
        let batch = optimized.emitter.and_then(|batch| batch.upgrade());
        let parts = codegen_owned_optimized_with_requests(
            optimized.optimized,
            &linker,
            facts.no_esmodule,
            batch.as_deref(),
            map_mode == MapMode::SourceMap,
        );
        #[cfg(test)]
        if map_mode == MapMode::None {
            assert!(
                parts.1.mappings.is_empty() && parts.1.names.is_empty(),
                "unmapped terminal emission collected mapping data"
            );
        }
        Ok(CompilerEmission::bundled(parts, map_mode))
    }

    fn emit_preserved(
        &self,
        optimized: &OptimizedModule,
        facts: &ModuleFinalizeFacts,
        format: PreserveModuleFormat,
        map_mode: MapMode,
    ) -> Result<CompilerEmission, CompilerError> {
        #[cfg(test)]
        BORROWED_PRESERVED.set(BORROWED_PRESERVED.get() + 1);
        let rewriter = FinalSpecifierRewriter { facts };
        let (code, mappings) = match map_mode {
            MapMode::None => (
                try_codegen_preserved_optimized(
                    &optimized.optimized,
                    &self.interner,
                    format,
                    &rewriter,
                )
                .map_err(compiler_error_from_codegen)?,
                None,
            ),
            MapMode::SourceMap => {
                let (code, mappings) = try_codegen_preserved_optimized_with_map(
                    &optimized.optimized,
                    &self.interner,
                    format,
                    &rewriter,
                )
                .map_err(compiler_error_from_codegen)?;
                (code, Some(convert_mappings(mappings)))
            }
        };
        Ok(CompilerEmission {
            code,
            mappings,
            generated_module_requests: Vec::new(),
            runtime_names: None,
        })
    }

    fn validate_defines(
        &self,
        definitions: &[(String, String)],
    ) -> Result<Vec<ValidatedDefine>, CompilerError> {
        let mut seen = HashSet::new();
        let mut validated = Vec::with_capacity(definitions.len());
        for (key, value) in definitions {
            if key.is_empty() || key.trim() != key || !seen.insert(key.clone()) {
                return Err(CompilerError::new(
                    CompilerErrorKind::InvalidConfiguration,
                    CompilerStage::Configuration,
                    format!("define key `{key}` must be a unique, non-empty static member chain"),
                ));
            }
            let key_source = format!("const __wake_define_key__=({key});");
            let parsed_key = parse(&key_source, &self.interner, SourceType::Module);
            if parsed_key.has_errors()
                || !parsed_key.module.with_ast(|program| {
                    define_initializer(program).is_some_and(is_static_define_key)
                })
            {
                return Err(CompilerError::new(
                    CompilerErrorKind::InvalidConfiguration,
                    CompilerStage::Configuration,
                    format!(
                        "define key `{key}` must be an identifier, meta-property, or dot member chain{}",
                        parse_error_suffix(&parsed_key.diagnostics)
                    ),
                ));
            }
            if value.trim().is_empty() {
                return Err(CompilerError::new(
                    CompilerErrorKind::InvalidConfiguration,
                    CompilerStage::Configuration,
                    format!("define `{key}` has an empty expression"),
                ));
            }
            let value_source = format!("const __wake_define_value__=({value});");
            let parsed_value = parse(&value_source, &self.interner, SourceType::Script);
            if parsed_value.has_errors() {
                return Err(CompilerError::new(
                    CompilerErrorKind::InvalidConfiguration,
                    CompilerStage::Configuration,
                    format!(
                        "define `{key}` is not one valid JavaScript expression{}",
                        parse_error_suffix(&parsed_value.diagnostics)
                    ),
                ));
            }
            let Some(primitive) = parsed_value.module.with_ast(|program| {
                define_initializer(program)
                    .map(|expression| primitive_define_value(expression, &self.interner))
            }) else {
                return Err(CompilerError::new(
                    CompilerErrorKind::InvalidConfiguration,
                    CompilerStage::Configuration,
                    format!("define `{key}` is not one valid JavaScript expression"),
                ));
            };
            if let Some(primitive) = primitive {
                validated.push(ValidatedDefine::primitive(key.clone(), primitive));
                continue;
            }
            let expression_source = format!("({value})");
            let parsed_expression = parse(&expression_source, &self.interner, SourceType::Script);
            let expression =
                TrustedExpression::from_parsed_program(&parsed_expression.module, &self.interner);
            if !expression.is_valid() {
                return Err(CompilerError::new(
                    CompilerErrorKind::InvalidConfiguration,
                    CompilerStage::Configuration,
                    format!("define `{key}` could not be lowered into one owned expression"),
                ));
            }
            validated.push(ValidatedDefine::expression(key.clone(), expression));
        }
        Ok(validated)
    }
}

fn compiler_error_from_codegen(error: CodegenError) -> CompilerError {
    let kind = match &error {
        CodegenError::ModuleFinalization(TypedModuleError::Unsupported { .. }) => {
            CompilerErrorKind::UnsupportedTransform
        }
        CodegenError::ModuleModeMismatch { .. }
        | CodegenError::ModuleFinalization(
            TypedModuleError::InvalidInput { .. }
            | TypedModuleError::StaleAnalysis { .. }
            | TypedModuleError::StalePlan { .. }
            | TypedModuleError::PendingRequests { .. }
            | TypedModuleError::Ir(_),
        ) => CompilerErrorKind::Internal,
    };
    CompilerError::new(kind, CompilerStage::Finalize, error.to_string())
}

struct FinalSpecifierRewriter<'a> {
    facts: &'a ModuleFinalizeFacts,
}

impl ModuleSpecifierRewriter for FinalSpecifierRewriter<'_> {
    fn rewrite(&self, specifier: &str) -> Option<String> {
        self.rewrite_with_kind(specifier, ModuleSpecifierKind::Import)
    }

    fn rewrite_with_kind(&self, specifier: &str, kind: ModuleSpecifierKind) -> Option<String> {
        match kind {
            ModuleSpecifierKind::Import => self
                .facts
                .rewrite(specifier, ModuleRequestKind::StaticImport)
                .or_else(|| {
                    self.facts
                        .rewrite(specifier, ModuleRequestKind::DynamicImport)
                }),
            ModuleSpecifierKind::Require => {
                self.facts.rewrite(specifier, ModuleRequestKind::Require)
            }
        }
        .map(str::to_owned)
    }

    fn lower_dynamic_import_to_require(&self) -> bool {
        self.facts.lower_external_dynamic_to_require
    }
}

struct FinalLinker<'a> {
    facts: &'a ModuleFinalizeFacts,
    async_ids: Option<HashSet<u32>>,
}

impl<'a> FinalLinker<'a> {
    fn new(facts: &'a ModuleFinalizeFacts) -> Self {
        // Several specifiers may resolve to one asynchronous module. Index the
        // final targets after all replacements, outside the hashable facts.
        let async_ids = (facts.resolutions.len() > 16).then(|| {
            facts
                .resolutions
                .iter()
                .filter_map(|r| match r.target {
                    FinalModuleTarget::Internal {
                        module_id,
                        async_dependency: true,
                        ..
                    } => Some(module_id),
                    _ => None,
                })
                .collect()
        });
        Self { facts, async_ids }
    }
}

impl ModuleLinker for FinalLinker<'_> {
    fn ordered_async_evaluation(&self) -> bool {
        self.facts.ordered_async_evaluation
    }

    fn synchronous_effect_target(&self, specifier: &str) -> Option<u32> {
        if !self.facts.resource_urls.is_empty() {
            return None;
        }
        let id = self.module_id(
            specifier,
            wake_ecma_codegen::ModuleRequestKind::StaticImport,
        )?;
        (!self.is_async_module(id)).then_some(id)
    }

    fn resource_urls(&self) -> Vec<(Span, String, String)> {
        self.facts.resource_urls.clone()
    }

    fn module_id(
        &self,
        specifier: &str,
        kind: wake_ecma_codegen::ModuleRequestKind,
    ) -> Option<u32> {
        let kind = ModuleRequestKind::from_minify(kind);
        match self.facts.resolution(specifier, kind) {
            Some(FinalModuleTarget::Internal { module_id, .. }) => Some(*module_id),
            Some(
                FinalModuleTarget::External
                | FinalModuleTarget::RuntimeDynamic { .. }
                | FinalModuleTarget::RuntimeShared { .. },
            )
            | None => None,
        }
    }

    fn dynamic_chunk(&self, specifier: &str) -> Option<u32> {
        match self
            .facts
            .resolution(specifier, ModuleRequestKind::DynamicImport)
        {
            Some(FinalModuleTarget::Internal { dynamic_chunk, .. }) => *dynamic_chunk,
            _ => None,
        }
    }

    fn runtime_dynamic_import(&self, specifier: &str) -> Option<String> {
        match self
            .facts
            .resolution(specifier, ModuleRequestKind::DynamicImport)
        {
            Some(FinalModuleTarget::RuntimeDynamic { request, .. }) => Some(request.clone()),
            _ => None,
        }
    }

    fn runtime_dynamic_import_expose(&self, specifier: &str) -> Option<String> {
        match self
            .facts
            .resolution(specifier, ModuleRequestKind::DynamicImport)
        {
            Some(FinalModuleTarget::RuntimeDynamic { expose, .. }) => expose.clone(),
            _ => None,
        }
    }

    fn runtime_shared_module(
        &self,
        specifier: &str,
        kind: wake_ecma_codegen::ModuleRequestKind,
    ) -> Option<(String, String)> {
        match self
            .facts
            .resolution(specifier, ModuleRequestKind::from_minify(kind))
        {
            Some(FinalModuleTarget::RuntimeShared { request, scope }) => {
                Some((request.clone(), scope.clone()))
            }
            _ => None,
        }
    }

    fn is_async_module(&self, id: u32) -> bool {
        if let Some(ids) = &self.async_ids {
            return ids.contains(&id);
        }
        self.facts.resolutions.iter().any(|resolution| {
            matches!(
                resolution.target,
                FinalModuleTarget::Internal {
                    module_id,
                    async_dependency: true,
                    ..
                } if module_id == id
            )
        })
    }
}

fn convert_mappings(mappings: CodegenMappings) -> CompilerMappings {
    CompilerMappings {
        mappings: mappings.mappings.into_iter().map(convert_mapping).collect(),
        names: mappings.names,
    }
}

const fn convert_mapping(mapping: CodegenMapping) -> CompilerMapping {
    CompilerMapping {
        generated_line: mapping.gen_line,
        generated_column: mapping.gen_col,
        source_index: mapping.src_index,
        source_offset: mapping.src_offset,
        name_index: mapping.name_index,
        is_unmapped: mapping.is_unmapped,
    }
}

fn convert_generated_request(request: CodegenModuleRequest) -> GeneratedModuleRequest {
    GeneratedModuleRequest {
        start: request.start,
        end: request.end,
        target_module_id: request.target_module_id,
        role: match request.role {
            CodegenModuleRequestRole::Value => GeneratedModuleRequestRole::Value,
            CodegenModuleRequestRole::DiscardedStatic => {
                GeneratedModuleRequestRole::DiscardedStatic
            }
        },
        request: ModuleRequest::new(
            request.specifier,
            ModuleRequestKind::from_minify(request.kind),
        ),
    }
}

fn convert_runtime_names(names: CodegenRuntimeNames) -> RuntimeNames {
    RuntimeNames {
        module: names.module,
        exports: names.exports,
        require: names.require,
        capabilities: RuntimeCapabilities {
            meta_url: names.capabilities.meta_url,
            external_require: names.capabilities.external_require,
            promise_resolve: names.capabilities.promise_resolve,
            object_assign: names.capabilities.object_assign,
            object_keys: names.capabilities.object_keys,
            object_define_property: names.capabilities.object_define_property,
            live_export_getter: names.capabilities.live_export_getter,
            runtime_import: names.capabilities.runtime_import,
            shared: names.capabilities.shared,
        },
    }
}

fn define_initializer<'ast>(program: &'ast Program<'ast>) -> Option<Expression<'ast>> {
    if program.body.len() != 1 {
        return None;
    }
    let Statement::VariableDeclaration(declaration) = program.body[0] else {
        return None;
    };
    if declaration.declarations.len() != 1 {
        return None;
    }
    declaration.declarations[0].init
}

fn is_static_define_key(expression: Expression<'_>) -> bool {
    match expression {
        Expression::Identifier(_) | Expression::MetaProperty(_) => true,
        Expression::Member(member) if !member.optional => {
            matches!(member.property, MemberProperty::Ident(_))
                && is_static_define_key(member.object)
        }
        _ => false,
    }
}

fn primitive_define_value(expression: Expression<'_>, interner: &Interner) -> Option<ConstVal> {
    match expression {
        Expression::NumberLiteral(literal) => Some(ConstVal::Num(literal.value)),
        Expression::StringLiteral(literal) => {
            Some(ConstVal::Str(interner.resolve_js(literal.value)))
        }
        Expression::BooleanLiteral(literal) => Some(ConstVal::Bool(literal.value)),
        Expression::NullLiteral(_) => Some(ConstVal::Null),
        Expression::Identifier(identifier) => match interner.resolve(identifier.name).as_str() {
            "undefined" => Some(ConstVal::Undefined),
            "NaN" => Some(ConstVal::Num(f64::NAN)),
            "Infinity" => Some(ConstVal::Num(f64::INFINITY)),
            _ => None,
        },
        Expression::Unary(unary) => {
            let argument = primitive_define_value(unary.argument, interner)?;
            match (unary.operator, argument) {
                (UnaryOperator::Minus, ConstVal::Num(value)) => Some(ConstVal::Num(-value)),
                (UnaryOperator::Plus, ConstVal::Num(value)) => Some(ConstVal::Num(value)),
                (UnaryOperator::LogicalNot, value) => Some(ConstVal::Bool(!value.truthy())),
                (UnaryOperator::Void, _) => Some(ConstVal::Undefined),
                _ => None,
            }
        }
        _ => None,
    }
}

fn parse_error_suffix(diagnostics: &[WakeDiagnostic]) -> String {
    diagnostics
        .iter()
        .find(|diagnostic| diagnostic.is_error())
        .map(|diagnostic| format!(": {}", diagnostic.message))
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn small_module_preserves_shared_source_identity() {
        let source = Arc::<str>::from("export const title = '世界';");
        let backend = CompilerBackend::new();
        let request = ParseInput::from_shared(&source, SourceType::Module);
        assert_eq!(request, ParseInput::new(&source, SourceType::Module));
        let parsed = backend.parse_bundled_module(request).unwrap();
        assert!(std::ptr::eq(parsed.source(), source.as_ref()));
    }

    #[test]
    fn small_module_retains_only_its_dependency_slots() {
        let backend = CompilerBackend::new();
        for source in ["import './a';", "import './a'; import './b'; import './c';"] {
            let parsed = backend
                .parse_bundled_module(ParseInput::new(source, SourceType::Module))
                .unwrap();
            assert!(!parsed.has_errors());
            assert_eq!(parsed.dependencies.capacity(), parsed.dependencies.len());
        }
    }

    #[test]
    fn codegen_unsupported_module_failure_keeps_its_structured_kind() {
        let error = compiler_error_from_codegen(CodegenError::ModuleFinalization(
            TypedModuleError::Unsupported {
                phase: TypedModulePhase::Finalize,
                node: None,
                message: "fixture".into(),
            },
        ));

        assert_eq!(error.kind(), CompilerErrorKind::UnsupportedTransform);
        assert_eq!(error.stage(), CompilerStage::Finalize);
    }

    #[test]
    fn codegen_mode_mismatch_is_an_internal_invariant_failure() {
        let error = compiler_error_from_codegen(CodegenError::ModuleModeMismatch {
            expected: PreserveModuleFormat::EsModule,
            actual: "fixture".into(),
        });

        assert_eq!(error.kind(), CompilerErrorKind::Internal);
        assert_eq!(error.stage(), CompilerStage::Finalize);
    }

    #[test]
    fn wide_finalization_indexes_async_targets_once_across_aliases() {
        let mut facts = ModuleFinalizeFacts::default();
        let kind = ModuleRequestKind::StaticImport;
        for i in 0..256 {
            facts.resolve_internal(format!("./{i}"), kind, i, false, None);
        }
        facts.resolve_internal("./alias", ModuleRequestKind::Require, 32, true, None);
        facts.resolve_internal("./removed", kind, 31, true, None);
        facts.resolve_external("./removed", kind);
        let linker = FinalLinker::new(&facts);
        assert_eq!(linker.async_ids.as_ref().unwrap().len(), 1);
        assert_eq!(linker.synchronous_effect_target("./32"), None);
        assert_eq!(linker.synchronous_effect_target("./31"), Some(31));
        assert!(!linker.is_async_module(256));
        facts.resolve_external("./alias", ModuleRequestKind::Require);
        let linker = FinalLinker::new(&facts);
        assert!(linker.async_ids.as_ref().unwrap().is_empty());
        assert_eq!(linker.synchronous_effect_target("./32"), Some(32));
    }

    #[test]
    fn internal_requests_are_canonical_for_mixed_insertion_orders() {
        use ModuleRequestKind::{Require, StaticImport};
        let mut facts = OptimizeLinkFacts::default();
        let requests = [
            ("z", StaticImport),
            ("a", Require),
            ("a", StaticImport),
            ("z", StaticImport),
            ("a", Require),
            ("zz", Require),
        ];
        for (specifier, kind) in requests {
            facts.add_internal_esm_request(specifier, kind);
        }
        let mut expected = requests
            .map(|(s, kind)| ModuleRequest::new(s, kind))
            .to_vec();
        expected.sort_unstable();
        expected.dedup();
        assert_eq!(facts.internal_esm_requests, expected);
    }

    #[test]
    fn duplicate_requests_keep_first_use_order_across_index_threshold() {
        let backend = CompilerBackend::new();
        for n in [2, 8, 9, 128] {
            let mut source = String::new();
            for index in 0..n {
                source.push_str(&format!("import './{index}';import './0';"));
            }
            let parsed = backend
                .parse_module(ParseInput::new(&source, SourceType::Module))
                .unwrap();
            let optimized = backend
                .optimize_module(
                    &parsed,
                    &OptimizeOptions::bundled_commonjs(),
                    &OptimizeLinkFacts::default(),
                    &TransformEdits::default(),
                    LifetimeMode::OneShot,
                )
                .unwrap();
            let expected: Vec<_> = (0..n)
                .map(|i| ModuleRequest::new(format!("./{i}"), ModuleRequestKind::StaticImport))
                .collect();
            assert_eq!(optimized.retained_requests(), expected);
        }
    }

    #[test]
    fn optimized_module_exposes_owned_pipeline_statistics() {
        let backend = CompilerBackend::new();
        let parsed = backend
            .parse_module(ParseInput::new(
                "const unused=1;export const answer=40+2;",
                SourceType::Module,
            ))
            .expect("parse module");
        let mut options = OptimizeOptions::bundled_commonjs();
        options.minify = true;
        let optimized = backend
            .optimize_module(
                &parsed,
                &options,
                &OptimizeLinkFacts::default(),
                &TransformEdits::default(),
                LifetimeMode::Retained,
            )
            .expect("fixture must optimize");

        let statistics = optimized.statistics();
        assert!(statistics.iterations() > 0);
        assert!(!statistics.passes().is_empty());
        assert!(
            statistics
                .passes()
                .iter()
                .all(|pass| !pass.name().is_empty())
        );
        assert!(statistics.passes().iter().any(|pass| pass.runs() > 0));
    }

    #[test]
    fn prepared_defines_are_bound_to_raw_options_and_backend_identity() {
        let backend = CompilerBackend::new();
        let parsed = backend
            .parse_module(ParseInput::new(
                "export const answer=DEBUG?1:2;",
                SourceType::Module,
            ))
            .expect("parse module");
        let mut options = OptimizeOptions::bundled_commonjs();
        options.defines = vec![("DEBUG".into(), "false".into())];
        let prepared = backend
            .prepare_defines(&options.defines)
            .expect("valid definitions");
        backend
            .optimize_module_with_prepared_defines(
                &parsed,
                &options,
                &prepared,
                &OptimizeLinkFacts::default(),
                &TransformEdits::default(),
                LifetimeMode::Retained,
            )
            .expect("matching prepared definitions");

        let mut changed = options.clone();
        changed.defines[0].1 = "true".into();
        let mismatch = backend
            .optimize_module_with_prepared_defines(
                &parsed,
                &changed,
                &prepared,
                &OptimizeLinkFacts::default(),
                &TransformEdits::default(),
                LifetimeMode::Retained,
            )
            .expect_err("raw options must match prepared definitions");
        assert_eq!(mismatch.stage(), CompilerStage::Configuration);
        assert_eq!(mismatch.kind(), CompilerErrorKind::InvalidConfiguration);

        let other_backend = CompilerBackend::new();
        let other_parsed = other_backend
            .parse_module(ParseInput::new(
                "export const answer=DEBUG?1:2;",
                SourceType::Module,
            ))
            .expect("parse module");
        let mismatch = other_backend
            .optimize_module_with_prepared_defines(
                &other_parsed,
                &options,
                &prepared,
                &OptimizeLinkFacts::default(),
                &TransformEdits::default(),
                LifetimeMode::Retained,
            )
            .expect_err("prepared definitions must not cross backend identities");
        assert_eq!(mismatch.stage(), CompilerStage::Configuration);
        assert_eq!(mismatch.kind(), CompilerErrorKind::InvalidConfiguration);
    }

    #[test]
    fn prepare_defines_owns_validation_and_typed_values() {
        let backend = CompilerBackend::new();
        let prepared = backend
            .prepare_defines(&[
                ("DEBUG".into(), "false".into()),
                ("process.env.MODE".into(), "'production'".into()),
                ("CONFIG".into(), "{answer: 42}".into()),
            ])
            .expect("valid definitions");

        assert!(matches!(
            prepared.validated[0].value,
            wake_ecma_minify::ValidatedDefineValue::Primitive(ConstVal::Bool(false))
        ));
        assert!(matches!(
            &prepared.validated[1].value,
            wake_ecma_minify::ValidatedDefineValue::Primitive(ConstVal::Str(value))
                if value == "production"
        ));
        assert!(matches!(
            &prepared.validated[2].value,
            wake_ecma_minify::ValidatedDefineValue::Expression(value)
                if value.source() == "{answer: 42}"
        ));
    }

    #[test]
    fn prepare_defines_rejects_non_static_keys_and_statement_injection() {
        let backend = CompilerBackend::new();
        assert!(
            backend
                .prepare_defines(&[("config[key]".into(), "1".into())])
                .is_err()
        );
        assert!(
            backend
                .prepare_defines(&[("DEBUG".into(), "false);globalThis.injected=true".into())])
                .is_err()
        );
        assert!(
            backend
                .prepare_defines(&[
                    ("DEBUG".into(), "true".into()),
                    ("DEBUG".into(), "false".into()),
                ])
                .is_err()
        );
    }

    #[test]
    fn shared_one_shot_batch_preserves_each_modules_data_links_and_mappings() {
        let backend = CompilerBackend::new();
        let mut options = OptimizeOptions::bundled_commonjs();
        options.minify = true;
        options.defines.push(("DEBUG".into(), "false".into()));
        options
            .defines
            .push(("import.meta.url".into(), "getUrl()".into()));
        let batch = backend.prepare_defines(&options.defines).unwrap();
        for id in 10..18 {
            let source = format!(
                "import {{ f }} from './dep.js';const data = Object.freeze({{title:'部件{id}',limit:{id}}});export function run(p){{return f(data,p.value*{id})}}"
            );
            let parsed = backend
                .parse_module(ParseInput::new(&source, SourceType::Module))
                .unwrap();
            let mut link = OptimizeLinkFacts::default();
            link.set_export_liveness(id, ["run".into()], ["run".into()]);
            link.add_internal_esm_request("./dep.js", ModuleRequestKind::StaticImport);
            let mut facts = ModuleFinalizeFacts::default();
            facts.resolve_internal(
                "./dep.js",
                ModuleRequestKind::StaticImport,
                if id <= 14 { 101 } else { id * 11 },
                false,
                None,
            );
            let fresh = backend
                .optimize_module(
                    &parsed,
                    &options,
                    &link,
                    &TransformEdits::default(),
                    LifetimeMode::Retained,
                )
                .unwrap();
            let shared = backend
                .optimize_module_with_prepared_defines(
                    &parsed,
                    &options,
                    &batch,
                    &link,
                    &TransformEdits::default(),
                    LifetimeMode::OneShot,
                )
                .unwrap();
            let reference = backend
                .emit_module(&fresh, &facts, MapMode::SourceMap)
                .unwrap();
            let actual = backend
                .emit_module_once(shared, &facts, MapMode::SourceMap)
                .unwrap();
            assert!(!actual.generated_module_requests.is_empty());
            assert!(actual.mappings.is_some());
            assert_eq!(actual, reference);
        }
    }

    #[test]
    fn generated_request_ranges_distinguish_same_value_literals_and_targets() {
        let backend = CompilerBackend::new();
        for count in [1, 8, 9, 24] {
            let mut source = String::from("console.log('🪐',123456);");
            let mut facts = ModuleFinalizeFacts::default();
            for i in 0..count {
                let request = format!("./dep-{i}.js");
                source.push_str(&format!("console.log(require('{request}'),123456);"));
                facts.resolve_internal(&request, ModuleRequestKind::Require, 123456, false, None);
            }
            let parsed = backend
                .parse_module(ParseInput::new(&source, SourceType::Module))
                .unwrap();
            let mut options = OptimizeOptions::bundled_commonjs();
            options.minify = true;
            let optimized = backend
                .optimize_module(
                    &parsed,
                    &options,
                    &OptimizeLinkFacts::default(),
                    &TransformEdits::default(),
                    LifetimeMode::OneShot,
                )
                .unwrap();
            let emitted = backend
                .emit_module_once(optimized, &facts, MapMode::SourceMap)
                .unwrap();
            let code = emitted.code();
            assert_eq!(code.matches("123456").count(), 2 * count + 1);
            assert_eq!(emitted.generated_module_requests().len(), count);
            for (i, target) in emitted.generated_module_requests().iter().enumerate() {
                let start = target.start as usize;
                assert!(code[..start].ends_with('('));
                assert_eq!(&code[start..target.end as usize], "123456");
                assert_eq!(
                    target.request,
                    ModuleRequest::new(format!("./dep-{i}.js"), ModuleRequestKind::Require)
                );
            }
        }
    }

    #[test]
    fn terminal_emission_moves_only_exclusive_bundles_and_matches_shared_emission() {
        let backend = CompilerBackend::new();
        let parsed = backend
            .parse_module(ParseInput::new(
                "import { run } from './dep.js'; export const result = run('🚀');",
                SourceType::Module,
            ))
            .unwrap();
        let mut options = OptimizeOptions::bundled_commonjs();
        options.minify = true;
        let mut link = OptimizeLinkFacts::default();
        link.add_internal_esm_request("./dep.js", ModuleRequestKind::StaticImport);
        let mut facts = ModuleFinalizeFacts::default();
        facts.resolve_internal("./dep.js", ModuleRequestKind::StaticImport, 7, false, None);
        for map_mode in [MapMode::SourceMap, MapMode::None] {
            let optimized = backend
                .optimize_module(
                    &parsed,
                    &options,
                    &link,
                    &TransformEdits::default(),
                    LifetimeMode::OneShot,
                )
                .unwrap();
            let expected = backend.emit_module(&optimized, &facts, map_mode).unwrap();
            assert!(!expected.generated_module_requests.is_empty());
            assert_eq!(expected.mappings.is_some(), map_mode == MapMode::SourceMap);
            BORROWED_BUNDLES.set(0);
            let shared = backend
                .emit_module_once(optimized.clone(), &facts, map_mode)
                .unwrap();
            assert_eq!(shared, expected);
            assert_eq!(BORROWED_BUNDLES.get(), 1);
            let exclusive = backend
                .emit_module_once(optimized, &facts, map_mode)
                .unwrap();
            assert_eq!(exclusive, expected);
            assert_eq!(
                BORROWED_BUNDLES.get(),
                1,
                "exclusive emission borrowed the arena again"
            );
        }
    }

    #[test]
    fn terminal_preserved_emission_moves_exclusive_programs_and_preserves_mappings() {
        let backend = CompilerBackend::new();
        let parsed = backend
            .parse_module(ParseInput::new(
                "import { run } from './dep.js'; export const result = run('🚀');",
                SourceType::Module,
            ))
            .unwrap();
        let mut facts = ModuleFinalizeFacts::default();
        facts.rewrite_request(
            "./dep.js",
            ModuleRequestKind::StaticImport,
            "./rewritten.js",
        );
        for mut options in [
            OptimizeOptions::preserve_esm(),
            OptimizeOptions::preserve_commonjs(),
        ] {
            options.minify = false;
            for mode in [MapMode::SourceMap, MapMode::None] {
                let optimized = backend
                    .optimize_module(
                        &parsed,
                        &options,
                        &OptimizeLinkFacts::default(),
                        &TransformEdits::default(),
                        LifetimeMode::OneShot,
                    )
                    .unwrap();
                let expected = backend.emit_module(&optimized, &facts, mode).unwrap();
                assert!(expected.code.contains("./rewritten.js"));
                assert_eq!(expected.mappings.is_some(), mode == MapMode::SourceMap);
                BORROWED_PRESERVED.set(0);
                let shared = backend
                    .emit_module_once(Arc::clone(&optimized), &facts, mode)
                    .unwrap();
                assert_eq!(shared, expected);
                assert_eq!(BORROWED_PRESERVED.get(), 1);
                let owned = backend.emit_module_once(optimized, &facts, mode).unwrap();
                assert_eq!(owned, expected);
                assert_eq!(
                    BORROWED_PRESERVED.get(),
                    1,
                    "only shared emission may clone the IR"
                );
            }
        }
    }

    #[test]
    fn compiler_emission_transfers_its_owned_parts() {
        let backend = CompilerBackend::new();
        let parsed = backend
            .parse_module(ParseInput::new(
                "export const answer=42;",
                SourceType::Module,
            ))
            .expect("parse module");
        let optimized = backend
            .optimize_module(
                &parsed,
                &OptimizeOptions::bundled_commonjs(),
                &OptimizeLinkFacts::default(),
                &TransformEdits::default(),
                LifetimeMode::Retained,
            )
            .expect("optimize");
        let emission = backend
            .emit_module(
                &optimized,
                &ModuleFinalizeFacts::default(),
                MapMode::SourceMap,
            )
            .expect("emit");
        let (code, mappings, requests, runtime_names) = emission.into_parts();
        assert!(!code.is_empty());
        assert!(mappings.is_some());
        assert!(requests.is_empty());
        assert!(runtime_names.is_some());
    }
}

mod type_check;
pub use type_check::{TypeExports, TypeImports, TypeResult};
