//! Structural ESM/CommonJS planning and final module-request lowering for [`TypedProgram`].
//!
//! Abstract module requests are ordinary call nodes whose callee carries a plan-owned sentinel
//! [`SymbolId`]. This keeps every decision inside the owned IR/symbol model without adding source
//! strings or span overlays. Finalization recognizes sentinels by symbol identity, replaces every
//! request transactionally, and finalization rejects any live sentinel before typed codegen.

mod finalize;
mod reuse;
use crate::fingerprint::Fnv64;
use finalize::{
    finalize_requests, identifier_symbol, rewrite_native_specifiers, rewrite_resource_urls,
    validate_final_facts,
};
pub(crate) use reuse::FinalizationSlot;

use std::collections::{BTreeSet, HashMap, HashSet};
use std::error::Error;
use std::fmt;

use wake_common::Span;
use wake_ecma_ast::{BinaryOperator, LogicalOperator, VarKind};
use wake_ecma_semantic::{DeclKind, SymbolId};

use crate::optimizer::{LinkerExportStar, LinkerExportStarResolution};
use crate::typed_analysis::{NameAccess, TypedAnalysis, TypedBindings};
use crate::typed_ir::{
    ChildRole, ClassContext, DerivedOriginKind, ExportDefaultValueKind, FunctionContext,
    ImportSpecifierKind, IrModuleName, IrNode, IrNodeData, IrOrigin, IrPropertyKey, ListId,
    ModuleNameKind, NameId, NameRole, NameSyntax, NodeId, PropertyKeyKind, SyntheticOriginKind,
    TypedIrError, TypedProgram,
};
use crate::typed_lowering::{Binding, SyntheticFactory};

/// Stable linker module identity; unlike `NodeId`, it may cross module-task boundaries.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct TypedModuleId(pub u32);

/// Stable dynamic chunk identity supplied only after chunking.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct TypedChunkId(pub u32);

/// One linker-owned live symbol root.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct TypedModuleSymbol {
    pub module: TypedModuleId,
    pub symbol: SymbolId,
}

/// Monotonic linker liveness input. Planning may retain a subset but never manufactures roots.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct TypedLinkerLiveness {
    pub roots: BTreeSet<TypedModuleSymbol>,
}

impl TypedLinkerLiveness {
    pub fn insert(&mut self, module: TypedModuleId, symbol: SymbolId) {
        self.roots.insert(TypedModuleSymbol { module, symbol });
    }

    pub fn contains(&self, module: TypedModuleId, symbol: SymbolId) -> bool {
        self.roots.contains(&TypedModuleSymbol { module, symbol })
    }
}

/// Module syntax retained for output or lowered into a CommonJS/runtime contract.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum TypedModuleMode {
    PreserveEsm,
    PreserveCommonJs,
    BundledCommonJs,
}

/// Optimizer-stage policy.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TypedModuleOptions {
    /// Static targets the linker proved safe to skip when no binding remains.
    pub removable_requests: Vec<String>,
    /// Resource evaluated with the owner, after its source dependencies.
    pub associated_request: Option<String>,
    pub mode: TypedModuleMode,
    pub module_id: TypedModuleId,
    /// `true` represents the absence of linker liveness information. `false` makes `roots`
    /// authoritative, including the meaningful empty set which removes every unused export.
    pub preserve_all_exports: bool,
    /// Linker-owned plans for plain `export *` declarations, in source order. An empty vector is
    /// the conservative standalone-optimizer fallback and retains runtime enumeration.
    pub export_stars: Vec<LinkerExportStar>,
    /// Exact public export names observed by the linker when `preserve_all_exports` is false.
    /// Source re-exports have no module-local `SymbolId`, so their liveness must remain keyed by
    /// the public name rather than being reconstructed from `linker_liveness.roots`.
    pub observed_export_names: BTreeSet<String>,
    pub linker_liveness: TypedLinkerLiveness,
}

impl Default for TypedModuleOptions {
    fn default() -> Self {
        Self {
            removable_requests: Vec::new(),
            associated_request: None,
            mode: TypedModuleMode::PreserveEsm,
            module_id: TypedModuleId(0),
            preserve_all_exports: true,
            export_stars: Vec::new(),
            observed_export_names: BTreeSet::new(),
            linker_liveness: TypedLinkerLiveness::default(),
        }
    }
}

/// Static or dynamic abstract dependency edge in source order.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum TypedModuleRequestKind {
    StaticImport,
    DynamicImport,
    Require,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TypedModuleRequestEdge {
    pub specifier: String,
    pub kind: TypedModuleRequestKind,
    pub origin: IrOrigin,
}

/// One collision-free free binding expected from the generated module wrapper/runtime.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TypedRuntimeBinding {
    pub symbol: SymbolId,
    pub original_name: String,
}

/// All wrapper/runtime bindings owned by one module plan.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TypedModuleRuntimeBindings {
    pub module: TypedRuntimeBinding,
    pub exports: TypedRuntimeBinding,
    pub export_live: TypedRuntimeBinding,
    pub export_all: TypedRuntimeBinding,
    pub mark_esmodule: TypedRuntimeBinding,
    pub internal_require: TypedRuntimeBinding,
    pub internal_require_async: TypedRuntimeBinding,
    pub internal_import: TypedRuntimeBinding,
    pub external_require: TypedRuntimeBinding,
}

/// Runtime services required by compiler-owned expressions which survive the final typed tree.
///
/// This is deliberately a closed semantic set. Generated JavaScript text is never searched to
/// infer these needs: the module-plan seal records them from symbol-bound typed nodes, and codegen
/// carries them beside the byte-identical body. Default/namespace CommonJS interop is emitted
/// structurally inline and has no shared runtime capability; the sole current service is
/// `metaUrl`, recorded only when a symbol-bound internal-require member survives optimization.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct TypedModuleRuntimeCapabilities {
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

#[derive(Clone, Debug, PartialEq, Eq)]
struct NamespaceRequest {
    symbol: SymbolId,
    specifier: String,
    requires_namespace_interop: bool,
}

/// Optimizer-owned module plan. It contains symbol identities, never source-span decisions.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TypedModulePlan {
    mode: TypedModuleMode,
    module_id: TypedModuleId,
    preserve_all_exports: bool,
    export_stars: Vec<LinkerExportStar>,
    observed_export_names: BTreeSet<String>,
    prepared_revision: u64,
    sealed_revision: Option<u64>,
    // Top-level statement indices, in the same order as requests. Only
    // the readable, binding-free planner can establish this proof.
    effect_sites: Option<Vec<usize>>,
    static_import_request: TypedRuntimeBinding,
    require_request: Option<TypedRuntimeBinding>,
    dynamic_request: Option<TypedRuntimeBinding>,
    default_read: Option<TypedRuntimeBinding>,
    namespace_read: Option<TypedRuntimeBinding>,
    runtime: TypedModuleRuntimeBindings,
    runtime_capabilities: TypedModuleRuntimeCapabilities,
    namespace_requests: Vec<NamespaceRequest>,
    local_bindings: Vec<TypedRuntimeBinding>,
    /// Only the synthetic const of an anonymous default export is a value snapshot.
    /// A named declaration or an export alias can observe later assignments.
    default_snapshot: Option<SymbolId>,
    retained_liveness: BTreeSet<TypedModuleSymbol>,
    requests: Vec<TypedModuleRequestEdge>,
    // Preorder of abstract loader calls in the sealed revision only.
    request_sites: Option<Box<[NodeId]>>,
    has_top_level_await: bool,
    had_esm: bool,
    finalized: bool,
}

impl TypedModulePlan {
    /// Rebind a sealed plan only after matching every local liveness root.
    /// The planner retains exclusively roots of the current module.
    pub(crate) fn rebind_module(&mut self, id: TypedModuleId) {
        if self.module_id != id {
            self.retained_liveness = self
                .retained_liveness
                .iter()
                .map(|root| {
                    debug_assert_eq!(root.module, self.module_id);
                    TypedModuleSymbol {
                        module: id,
                        symbol: root.symbol,
                    }
                })
                .collect();
            self.module_id = id;
        }
    }

    pub const fn mode(&self) -> TypedModuleMode {
        self.mode
    }

    pub const fn module_id(&self) -> TypedModuleId {
        self.module_id
    }

    pub const fn prepared_revision(&self) -> u64 {
        self.prepared_revision
    }

    pub const fn sealed_revision(&self) -> Option<u64> {
        self.sealed_revision
    }

    pub const fn runtime(&self) -> &TypedModuleRuntimeBindings {
        &self.runtime
    }

    pub const fn runtime_capabilities(&self) -> &TypedModuleRuntimeCapabilities {
        &self.runtime_capabilities
    }

    pub fn retained_liveness(&self) -> &BTreeSet<TypedModuleSymbol> {
        &self.retained_liveness
    }

    pub fn requests(&self) -> &[TypedModuleRequestEdge] {
        &self.requests
    }

    pub const fn has_top_level_await(&self) -> bool {
        self.has_top_level_await
    }

    pub const fn is_finalized(&self) -> bool {
        self.finalized
    }

    /// Stable plan component for the enclosing optimizer/cache fingerprint.
    pub fn fingerprint_component(&self) -> u64 {
        let mut hash = Fnv64::new();
        hash.write(
            format!(
                "mode={:?};module={:?};preserve_all_exports={};",
                self.mode, self.module_id, self.preserve_all_exports
            )
            .as_bytes(),
        );
        for name in &self.observed_export_names {
            hash.write(format!("observed_export={name};").as_bytes());
        }
        for star in &self.export_stars {
            hash.write(format!("export_star={star:?};").as_bytes());
        }
        for binding in self.sentinel_bindings().into_iter().flatten().chain([
            &self.runtime.module,
            &self.runtime.exports,
            &self.runtime.export_live,
            &self.runtime.export_all,
            &self.runtime.mark_esmodule,
            &self.runtime.internal_require,
            &self.runtime.internal_require_async,
            &self.runtime.internal_import,
            &self.runtime.external_require,
        ]) {
            hash.write(format!("symbol={}:{};", binding.symbol, binding.original_name).as_bytes());
        }
        hash.write(format!("runtime_capabilities={:?};", self.runtime_capabilities).as_bytes());
        for namespace in &self.namespace_requests {
            hash.write(
                format!(
                    "namespace={}:{}:{};",
                    namespace.symbol, namespace.specifier, namespace.requires_namespace_interop
                )
                .as_bytes(),
            );
        }
        for binding in &self.local_bindings {
            hash.write(format!("local={}:{};", binding.symbol, binding.original_name).as_bytes());
        }
        if let Some(symbol) = self.default_snapshot {
            hash.write(format!("default_snapshot={symbol};").as_bytes());
        }
        for root in &self.retained_liveness {
            hash.write(format!("live={}:{};", root.module.0, root.symbol).as_bytes());
        }
        for request in &self.requests {
            hash.write(
                format!(
                    "request={:?}:{}:{:?};",
                    request.kind, request.specifier, request.origin
                )
                .as_bytes(),
            );
        }
        hash.write(
            format!(
                "tla={};esm={};sealed={:?};final={};",
                self.has_top_level_await, self.had_esm, self.sealed_revision, self.finalized
            )
            .as_bytes(),
        );
        hash.finish()
    }

    /// Available only on the original sealed, unmodified revision.
    pub(crate) fn effect_sites(&self) -> Option<&[usize]> {
        self.effect_sites.as_deref()
    }

    fn sentinel_bindings(&self) -> [Option<&TypedRuntimeBinding>; 5] {
        [
            Some(&self.static_import_request),
            self.require_request.as_ref(),
            self.dynamic_request.as_ref(),
            self.default_read.as_ref(),
            self.namespace_read.as_ref(),
        ]
    }

    fn pending_bindings(&self) -> [Option<&TypedRuntimeBinding>; 11] {
        [
            Some(&self.static_import_request),
            self.require_request.as_ref(),
            self.dynamic_request.as_ref(),
            self.default_read.as_ref(),
            self.namespace_read.as_ref(),
            Some(&self.runtime.export_live),
            Some(&self.runtime.export_all),
            Some(&self.runtime.mark_esmodule),
            Some(&self.runtime.internal_require_async),
            Some(&self.runtime.internal_import),
            Some(&self.runtime.external_require),
        ]
    }
}

/// Final target for one original module specifier.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TypedFinalModuleTarget {
    External {
        rewritten_specifier: String,
    },
    /// A literal dynamic import whose loading semantics are owned by the embedding runtime.
    ///
    /// This target is intentionally generic: product policy (for example federation) is decided
    /// by the linker, while the parser and typed module plan continue to model an ordinary
    /// `import()` edge.
    RuntimeDynamic {
        request: String,
        /// Optional immutable remote-expose identity owned by the final embedding chunk.
        expose: Option<String>,
    },
    /// A dependency supplied synchronously by an initialized runtime share context.
    RuntimeShared {
        request: String,
        scope: String,
    },
    Internal {
        module_id: TypedModuleId,
        is_esm: bool,
        async_dependency: bool,
        dynamic_chunk: Option<TypedChunkId>,
    },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TypedResolvedModule {
    pub specifier: String,
    pub request_kind: TypedModuleRequestKind,
    pub target: TypedFinalModuleTarget,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TypedModuleSpecifierRewrite {
    pub specifier: String,
    pub request_kind: TypedModuleRequestKind,
    pub rewritten_specifier: String,
}

/// Link/chunk facts which become stable only immediately before final emission.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct TypedFinalModuleFacts {
    /// The host can enter all static dependencies before suspending a factory.
    pub ordered_async_evaluation: bool,
    pub modules: Vec<TypedResolvedModule>,
    pub request_rewrites: Vec<TypedModuleSpecifierRewrite>,
    /// Source span, original string value, and linker-owned public resource URL.
    pub resource_urls: Vec<(Span, String, String)>,
    /// Preserve-CommonJS output may deliberately express external `import()` through the host
    /// `require` contract. Bundled output leaves this false and uses native import/runtime chunks.
    pub lower_external_dynamic_to_require: bool,
    pub no_esmodule: bool,
}

/// Finalization report consumed by wrapper/chunk generation.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct TypedFinalModuleReport {
    pub lowered_static_requests: usize,
    pub lowered_require_requests: usize,
    pub lowered_dynamic_requests: usize,
    pub lowered_default_reads: usize,
    pub rewritten_native_specifiers: usize,
    pub requires_async_module: bool,
}

/// How the finalized module consumes one compiler-generated internal request.
///
/// This role is proved while the request is still typed IR. It must never be reconstructed from
/// generated JavaScript text.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TypedGeneratedModuleRequestRole {
    Value,
    DiscardedStatic,
}

/// One compiler-generated internal request and the exact typed numeric literal which owns its
/// stable module target. Code generation turns `target_node` into a byte range during the same
/// token walk which creates the body.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TypedGeneratedModuleRequest {
    target_node: NodeId,
    target: TypedModuleId,
    role: TypedGeneratedModuleRequestRole,
    specifier: String,
    kind: TypedModuleRequestKind,
}

impl TypedGeneratedModuleRequest {
    pub const fn target_node(&self) -> NodeId {
        self.target_node
    }

    pub const fn target(&self) -> TypedModuleId {
        self.target
    }

    pub const fn role(&self) -> TypedGeneratedModuleRequestRole {
        self.role
    }

    pub fn specifier(&self) -> &str {
        &self.specifier
    }

    pub const fn kind(&self) -> TypedModuleRequestKind {
        self.kind
    }
}

/// Owned module IR which crossed the complete finalization and validation boundary.
///
/// The fields are private so typed code generation can accept this type without revalidating the
/// complete arena. Both fresh and replayed finalization validate the program and pending requests.
#[derive(Debug)]
pub struct FinalizedTypedProgram {
    program: TypedProgram,
    plan: TypedModulePlan,
    generated_module_requests: Vec<TypedGeneratedModuleRequest>,
    parameters: Option<std::sync::Arc<[NodeId]>>,
}

impl FinalizedTypedProgram {
    /// Allocation identity binds the list to a single sealed transformation,
    /// including its final link facts. Equal node numbers alone prove nothing.
    /// All emitter-visible fields except these data operands are invariant.
    pub fn emission_parameters(&self) -> Option<&std::sync::Arc<[NodeId]>> {
        self.parameters.as_ref()
    }

    pub const fn program(&self) -> &TypedProgram {
        &self.program
    }

    pub const fn plan(&self) -> &TypedModulePlan {
        &self.plan
    }

    pub fn generated_module_requests(&self) -> &[TypedGeneratedModuleRequest] {
        &self.generated_module_requests
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TypedModulePhase {
    Plan,
    Finalize,
    EmitValidation,
}

/// Module lowering never falls back to emitting unresolved sentinels.
#[derive(Debug)]
pub enum TypedModuleError {
    InvalidInput {
        phase: TypedModulePhase,
        message: String,
    },
    StaleAnalysis {
        program_revision: u64,
        analysis_revision: u64,
    },
    StalePlan {
        program_revision: u64,
        plan_revision: u64,
    },
    Unsupported {
        phase: TypedModulePhase,
        node: Option<NodeId>,
        message: String,
    },
    PendingRequests {
        count: usize,
        symbols: Vec<SymbolId>,
    },
    Ir(TypedIrError),
}

impl fmt::Display for TypedModuleError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidInput { phase, message } => {
                write!(
                    formatter,
                    "typed module {phase:?} input is invalid: {message}"
                )
            }
            Self::StaleAnalysis {
                program_revision,
                analysis_revision,
            } => write!(
                formatter,
                "typed module analysis revision {analysis_revision} does not match program revision {program_revision}"
            ),
            Self::StalePlan {
                program_revision,
                plan_revision,
            } => write!(
                formatter,
                "typed module plan revision {plan_revision} does not match program revision {program_revision}"
            ),
            Self::Unsupported {
                phase,
                node,
                message,
            } => write!(
                formatter,
                "typed module {phase:?} cannot lower node {node:?}: {message}"
            ),
            Self::PendingRequests { count, symbols } => write!(
                formatter,
                "typed program still contains {count} pending module request(s) for sentinel symbols {symbols:?}"
            ),
            Self::Ir(error) => write!(formatter, "typed module IR failure: {error}"),
        }
    }
}

impl Error for TypedModuleError {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        match self {
            Self::Ir(error) => Some(error),
            _ => None,
        }
    }
}

impl From<TypedIrError> for TypedModuleError {
    fn from(value: TypedIrError) -> Self {
        Self::Ir(value)
    }
}

impl From<&TypedRuntimeBinding> for Binding {
    fn from(value: &TypedRuntimeBinding) -> Self {
        Self {
            name: value.original_name.clone(),
            symbol: value.symbol,
        }
    }
}

const MODULE_ORIGIN: IrOrigin = IrOrigin::Synthetic {
    anchor: None,
    kind: SyntheticOriginKind::Optimization,
};

fn derived_origin(origin: IrOrigin) -> IrOrigin {
    let anchor = match origin {
        IrOrigin::Source(span) => Some(span),
        IrOrigin::Derived { anchor, .. } | IrOrigin::Synthetic { anchor, .. } => anchor,
    };
    IrOrigin::Derived {
        anchor,
        kind: DerivedOriginKind::Optimization,
    }
}

fn module_error(
    phase: TypedModulePhase,
    node: Option<NodeId>,
    message: impl Into<String>,
) -> TypedModuleError {
    TypedModuleError::Unsupported {
        phase,
        node,
        message: message.into(),
    }
}

#[derive(Clone, Debug)]
struct ImportedBinding {
    symbol: SymbolId,
    local_name: String,
    imported_name: Option<String>,
    kind: ImportSpecifierKind,
    namespace: Binding,
}

#[derive(Clone, Debug)]
struct CurrentBinding {
    original_name: String,
    emitted_name: String,
    symbol: SymbolId,
}

fn allocate_module_plan(
    program: &mut TypedProgram,
    options: &TypedModuleOptions,
    effect_sites: Option<Vec<usize>>,
    reserved: &mut HashSet<String>,
) -> Result<TypedModulePlan, TypedModuleError> {
    // The fixed names below are distinct. A proven effect-only module
    // with no reserved names has no later binding allocations during planning.
    // Avoid building a temporary hash set just to drop it after this block.
    let fixed = effect_sites.is_some() && reserved.is_empty();
    program.reserve_symbols(if effect_sites.is_some() { 10 } else { 14 });
    // Each call site has a fixed spelling. Share only the immutable text
    // on this worker, never symbol IDs or collision-dependent names.
    macro_rules! allocate {
        ($name:literal, $kind:expr, $wrapper:literal) => {{
            if fixed || ($wrapper && options.mode != TypedModuleMode::BundledCommonJs) {
                thread_local! {
                    static NAME: std::sync::Arc<str> = $name.into();
                }
                allocate_exact_runtime_binding(program, NAME.with(Clone::clone), $kind)
            } else {
                allocate_runtime_binding(program, reserved, $name, $kind)
            }
        }};
    }
    let static_import_request =
        allocate!("__wake_static_import_request", DeclKind::Function, false)?;
    let mut optional = |name: &str| {
        effect_sites
            .is_none()
            .then(|| allocate_runtime_binding(program, reserved, name, DeclKind::Function))
            .transpose()
    };
    let require_request = optional("__wake_require_request")?;
    let dynamic_request = optional("__wake_dynamic_request")?;
    let default_read = optional("__wake_default_read")?;
    let namespace_read = optional("__wake_namespace_read")?;
    let runtime = TypedModuleRuntimeBindings {
        module: allocate!("module", DeclKind::Var, true)?,
        exports: allocate!("exports", DeclKind::Var, true)?,
        export_live: allocate!("__wake_export_live", DeclKind::Function, false)?,
        export_all: allocate!("__wake_export_all", DeclKind::Function, false)?,
        mark_esmodule: allocate!("__wake_mark_esmodule", DeclKind::Function, false)?,
        internal_require: allocate!("__wake_require__", DeclKind::Function, true)?,
        internal_require_async: allocate!("__wake_require_async", DeclKind::Function, false)?,
        internal_import: allocate!("__wake_import", DeclKind::Function, false)?,
        external_require: allocate!("__wake_external_require", DeclKind::Function, false)?,
    };
    let retained_liveness = options
        .linker_liveness
        .roots
        .iter()
        .copied()
        .filter(|root| root.module == options.module_id)
        .collect();
    let has_top_level_await = effect_sites.is_none() && contains_top_level_await(program)?;
    Ok(TypedModulePlan {
        mode: options.mode,
        module_id: options.module_id,
        preserve_all_exports: options.preserve_all_exports,
        export_stars: options.export_stars.clone(),
        observed_export_names: options.observed_export_names.clone(),
        prepared_revision: 0,
        sealed_revision: None,
        effect_sites,
        static_import_request,
        require_request,
        dynamic_request,
        default_read,
        namespace_read,
        runtime,
        runtime_capabilities: TypedModuleRuntimeCapabilities::default(),
        namespace_requests: Vec::new(),
        local_bindings: Vec::new(),
        default_snapshot: None,
        retained_liveness,
        requests: Vec::new(),
        request_sites: None,
        has_top_level_await,
        had_esm: false,
        finalized: false,
    })
}

/// Build the optimizer-owned module plan and apply all optimizer-stage structural edits.
///
/// The operation is atomic: neither the program nor its revision changes when validation or a
/// local safety proof fails. The supplied analysis must describe the exact input revision.
#[cfg(test)]
pub(crate) fn plan_typed_modules(
    program: &mut TypedProgram,
    analysis: &TypedAnalysis,
    options: &TypedModuleOptions,
) -> Result<TypedModulePlan, TypedModuleError> {
    program.validate()?;
    let (planned, plan, _) = plan_owned_typed_modules(program.clone(), Some(analysis), options)?;
    *program = planned;
    Ok(plan)
}

/// Consume an optimizer-owned program while planning modules, so the production path does not
/// clone the complete arena merely to provide rollback for a value no caller can observe again.
pub(crate) fn plan_owned_typed_modules(
    mut working: TypedProgram,
    supplied: Option<&TypedBindings>,
    options: &TypedModuleOptions,
) -> Result<(TypedProgram, TypedModulePlan, bool), TypedModuleError> {
    // The consuming production scheduler owns a validated epoch. The borrowed test adapter above
    // validates before cloning, while the planner validates the complete result before returning.
    debug_assert!(working.validate().is_ok());
    if let Some(analysis) = supplied
        && analysis.revision() != working.revision()
    {
        return Err(TypedModuleError::StaleAnalysis {
            program_revision: working.revision(),
            analysis_revision: analysis.revision(),
        });
    }
    validate_liveness(&working, options)?;

    let supplied = if repair_parser_lowered_import_bindings(&mut working)? {
        working.validate()?;
        None
    } else {
        supplied
    };
    let mut rebuilt = false;
    let fallback;
    let facts = if options.mode == TypedModuleMode::PreserveEsm {
        ModuleFacts::default()
    } else if let Some(bindings) = supplied {
        ModuleFacts::bound(bindings)
    } else if let Some(index) = ModuleFacts::index(&working) {
        index
    } else {
        fallback = TypedAnalysis::module_bindings(&working);
        rebuilt = true;
        ModuleFacts::bound(&fallback)
    };
    let mut reserved = collect_reserved_names(&working);
    let mut plan = allocate_module_plan(&mut working, options, None, &mut reserved)?;

    match options.mode {
        TypedModuleMode::PreserveEsm => collect_native_module_requests(&working, &mut plan)?,
        TypedModuleMode::PreserveCommonJs | TypedModuleMode::BundledCommonJs => {
            lower_esm_to_common_js(&mut working, &facts, options, &mut plan, &mut reserved)?;
        }
    }
    abstractify_runtime_requests(&mut working, &mut plan)?;
    if options.mode == TypedModuleMode::BundledCommonJs {
        bind_bundled_wrapper_references(&mut working, &plan)?;
    }
    working.validate()?;
    plan.prepared_revision = working.revision();
    Ok((working, plan, rebuilt))
}

/// Readable output keeps these calls intact. Restrict the proof to ordinary
/// global member calls with literal arguments: no eval, require, bindings,
/// computed keys, nested expressions or wrapper references.
fn plain_effect_call(program: &TypedProgram, expression: NodeId) -> bool {
    let Some(IrNodeData::CallExpression {
        callee,
        arguments,
        optional: false,
    }) = program.node(expression).map(|node| node.data())
    else {
        return false;
    };
    let Some(IrNodeData::MemberExpression {
        object,
        property_kind: PropertyKeyKind::Identifier,
        optional: false,
        ..
    }) = program.node(*callee).map(|node| node.data())
    else {
        return false;
    };
    matches!(
        program.node(*object).map(|n| n.data()),
        Some(IrNodeData::Identifier { .. })
    ) && name_record(program, *object).is_some_and(|(_, name)| {
        name.symbol().is_none()
            && !matches!(
                name.original(),
                "module" | "exports" | "__wake_require__" | "require" | "eval"
            )
    }) && program.list(*arguments).is_some_and(|args| {
        args.items().iter().all(|&arg| {
            matches!(
                program.node(arg).map(|n| n.data()),
                Some(
                    IrNodeData::StringLiteral { .. }
                        | IrNodeData::BooleanLiteral { .. }
                        | IrNodeData::NullLiteral
                )
            )
        })
    })
}

/// Bare imports need only the normal static request sentinels. Prove the
/// whole body first so a failed proof returns the exact original arena.
pub(crate) fn try_plan_readable_effects(
    mut program: TypedProgram,
    options: &TypedModuleOptions,
) -> Result<(TypedProgram, Option<TypedModulePlan>), TypedModuleError> {
    if options.associated_request.is_some()
        || options.mode != TypedModuleMode::BundledCommonJs
        || !options.export_stars.is_empty()
        || !options.linker_liveness.roots.is_empty()
        || !program.symbols().is_empty()
    {
        return Ok((program, None));
    }
    let body = program_body(&program)?;
    let mut sites = Vec::new();
    for (index, &stmt) in program
        .list(body)
        .expect("validated body")
        .items()
        .iter()
        .enumerate()
    {
        let record = program.node(stmt).expect("validated statement");
        match *record.data() {
            IrNodeData::ImportDeclaration {
                specifiers,
                source,
                attributes: None,
            } if program
                .list(specifiers)
                .is_some_and(|list| list.items().is_empty()) =>
            {
                if string_value(&program, source).is_none() {
                    return Ok((program, None));
                }
                sites.push(index);
            }
            IrNodeData::ExpressionStatement { expression, .. }
                if plain_effect_call(&program, expression) => {}
            _ => return Ok((program, None)),
        }
    }
    validate_liveness(&program, options)?;
    if sites.last().is_some_and(|&last| last + 1 != sites.len()) {
        program.hoist_static_requests(body);
        for (i, site) in sites.iter_mut().enumerate() {
            *site = i;
        }
    }
    let mut reserved = collect_reserved_names(&program);
    let mut plan = allocate_module_plan(&mut program, options, Some(sites), &mut reserved)?;
    // Allocate edge strings only after proving the entire body. The new
    // literal can share the original JsString while retaining its own origin.
    let sites = plan.effect_sites.as_deref().unwrap();
    plan.had_esm = !sites.is_empty();
    let mut edits = Vec::with_capacity(sites.len());
    plan.requests.reserve_exact(sites.len());
    for &index in sites {
        let stmt = program.list(body).expect("validated body").items()[index];
        let record = program.node(stmt).expect("validated import");
        let origin = record.origin();
        let IrNodeData::ImportDeclaration { source, .. } = *record.data() else {
            unreachable!("effect sites are imports");
        };
        let value = match program
            .node(source)
            .expect("validated module source")
            .data()
        {
            IrNodeData::StringLiteral { value } => value.clone(),
            _ => string_value(&program, source)
                .expect("validated source name")
                .into(),
        };
        plan.requests.push(TypedModuleRequestEdge {
            specifier: value.as_str().expect("validated UTF-8 request").to_owned(),
            kind: TypedModuleRequestKind::StaticImport,
            origin: derived_origin(origin),
        });
        let request = request_statement(
            &SyntheticFactory::new(&mut program),
            &plan.static_import_request,
            value,
            origin,
        )?;
        edits.push((index, [request]));
    }
    if !edits.is_empty() {
        program.replace_imports(body, &edits)?;
        program.validate()?;
    }
    plan.prepared_revision = program.revision();
    // Requests were created above, in body order. No subsequent pass edits
    // this revision. Check against the full sealing traversal in debug builds.
    plan.sealed_revision = Some(program.revision());
    #[cfg(debug_assertions)]
    {
        let mut check = plan.clone();
        seal_typed_module_plan(&program, &mut check)?;
        debug_assert_eq!(check, plan);
    }
    Ok((program, Some(plan)))
}

/// Plan an exact binding-free bundled module without constructing a whole-program semantic
/// snapshot. This is deliberately narrower than the general planner: the owned program may only
/// contain empty ESM markers, empty statements and expression statements whose subtrees cannot
/// introduce bindings, calls, dynamic scope or suspension. Rejection returns the unchanged owner
/// so the caller can run the ordinary analysis-backed path.
pub(crate) fn try_plan_owned_trivial_bundled_module(
    mut working: TypedProgram,
    options: &TypedModuleOptions,
) -> Result<(TypedProgram, Option<TypedModulePlan>), TypedModuleError> {
    debug_assert!(working.validate().is_ok());
    if options.associated_request.is_some()
        || options.mode != TypedModuleMode::BundledCommonJs
        || options.preserve_all_exports
        || !options.linker_liveness.roots.is_empty()
        || !working.symbols().is_empty()
    {
        return Ok((working, None));
    }
    validate_liveness(&working, options)?;
    let body = program_body(&working)?;
    let statements = working
        .list(body)
        .expect("validated program body")
        .items()
        .to_vec();
    let mut empty_exports = Vec::new();
    for &statement in &statements {
        match working
            .node(statement)
            .expect("validated top-level statement")
            .data()
        {
            IrNodeData::EmptyStatement => {}
            IrNodeData::ExportNamedDeclaration {
                declaration: None,
                specifiers,
                source: None,
                attributes: None,
            } if working
                .list(*specifiers)
                .is_some_and(|specifiers| specifiers.items().is_empty()) =>
            {
                empty_exports.push(statement);
            }
            IrNodeData::ExpressionStatement { .. } => {
                for node in working.subtree_preorder(statement)? {
                    let data = working.node(node).expect("validated effect subtree").data();
                    if let IrNodeData::Name { name } = data
                        && working
                            .name(*name)
                            .expect("validated name occurrence")
                            .symbol()
                            .is_some()
                    {
                        return Ok((working, None));
                    }
                    if matches!(
                        data,
                        IrNodeData::Function { .. }
                            | IrNodeData::ArrowFunction { .. }
                            | IrNodeData::Class { .. }
                            | IrNodeData::CallExpression { .. }
                            | IrNodeData::NewExpression { .. }
                            | IrNodeData::TaggedTemplateExpression { .. }
                            | IrNodeData::AwaitExpression { .. }
                            | IrNodeData::YieldExpression { .. }
                            | IrNodeData::ImportExpression { .. }
                            | IrNodeData::MetaProperty { .. }
                            | IrNodeData::ThisExpression
                            | IrNodeData::SuperExpression
                            | IrNodeData::WithStatement { .. }
                    ) {
                        return Ok((working, None));
                    }
                }
            }
            _ => return Ok((working, None)),
        }
    }

    let had_esm = !empty_exports.is_empty();
    for statement in empty_exports {
        replace_program_statement(&mut working, statement, &[])?;
    }
    let mut reserved = collect_reserved_names(&working);
    let mut plan = allocate_module_plan(&mut working, options, None, &mut reserved)?;
    plan.had_esm = had_esm;
    working.validate()?;
    plan.prepared_revision = working.revision();
    Ok((working, Some(plan)))
}

/// Parser-injected JSX runtime imports intentionally carry DUMMY spans, so the source semantic
/// model cannot assign them identities without risking span collisions. Repair only that trusted
/// structural pattern in the owned IR: the DUMMY import binding plus parser-shaped call/fragment
/// occurrences. User-authored identifiers with the same spelling keep their original resolution.
fn repair_parser_lowered_import_bindings(
    program: &mut TypedProgram,
) -> Result<bool, TypedModuleError> {
    #[derive(Clone)]
    struct Repair {
        binding_name: NameId,
        local: String,
        imported: String,
    }

    let body = program_body(program)?;
    let mut repairs = Vec::new();
    for &statement in program.list(body).expect("validated body").items() {
        let Some(record) = program.node(statement) else {
            continue;
        };
        if !matches!(
            record.origin(),
            IrOrigin::Derived {
                anchor: None,
                kind: DerivedOriginKind::ParserLowering
            }
        ) {
            continue;
        }
        let IrNodeData::ImportDeclaration {
            specifiers, source, ..
        } = record.data()
        else {
            continue;
        };
        let Some(source) = string_value(program, *source) else {
            continue;
        };
        let static_dom = source == "@crab-dev/aot-dom/static";
        if !static_dom && !source.ends_with("/jsx-runtime") && !source.ends_with("/jsx-dev-runtime")
        {
            continue;
        }
        for &specifier in program
            .list(*specifiers)
            .expect("validated JSX import specifiers")
            .items()
        {
            let IrNodeData::ImportSpecifier {
                kind: ImportSpecifierKind::Named,
                imported: Some(imported),
                local,
            } = program
                .node(specifier)
                .expect("JSX import specifier")
                .data()
            else {
                continue;
            };
            let Some((binding_name, binding)) = name_record(program, *local) else {
                continue;
            };
            if binding.symbol().is_some() {
                continue;
            }
            let Some(imported) = module_name_text(program, *imported) else {
                continue;
            };
            let generated_helper = if static_dom {
                matches!(
                    imported.as_str(),
                    "jsxStatic" | "jsxStaticAttrs" | "jsxText" | "domTemplate"
                )
            } else {
                matches!(imported.as_str(), "jsx" | "jsxs" | "jsxDEV" | "Fragment")
                    || (matches!(
                        imported.as_str(),
                        "jsxBasic"
                            | "jsxBasicAttrs"
                            | "jsxFields"
                            | "jsxHtml"
                            | "jsxRows"
                            | "jsxTemplate"
                            | "jsxRecord"
                    ) && source == "@crab-dev/aot-dom/jsx-runtime")
                    || (matches!(imported.as_str(), "mergeProps" | "derive" | "hookArgs")
                        && matches!(
                            source,
                            "@crab-dev/aot-dom/jsx-runtime" | "@crab-dev/aot-dom/jsx-dev-runtime"
                        ))
            };
            if !generated_helper {
                continue;
            }
            repairs.push(Repair {
                binding_name,
                local: binding.original().to_owned(),
                imported,
            });
        }
    }
    if repairs.is_empty() {
        return Ok(false);
    }

    for repair in repairs {
        let references = program
            .preorder_validated()?
            .into_iter()
            .filter_map(|node| {
                let record = program.node(node)?;
                let IrNodeData::Identifier { .. } = record.data() else {
                    return None;
                };
                let (name, occurrence) = name_record(program, node)?;
                if occurrence.role() != NameRole::Reference || occurrence.original() != repair.local
                {
                    return None;
                }
                let generated = if repair.imported == "Fragment" {
                    matches!(
                        record.origin(),
                        IrOrigin::Source(span) if span.lo == span.hi
                    ) || matches!(
                        record.origin(),
                        IrOrigin::Derived {
                            kind: DerivedOriginKind::ParserLowering,
                            ..
                        }
                    )
                } else if repair.imported == "hookArgs" {
                    record.parent().is_some_and(|parent| program.node(parent.parent()).is_some_and(|member| {
                        member.origin()==record.origin() && matches!(member.data(),IrNodeData::MemberExpression{object,..} if *object==node)
                    }))
                } else {
                    record.parent().is_some_and(|parent| {
                        parent.role() == ChildRole::Callee
                            && matches!(
                                program.node(parent.parent()).map(|node| node.data()),
                                Some(IrNodeData::CallExpression { .. })
                            )
                            && program
                                .node(parent.parent())
                                .is_some_and(|call| call.origin() == record.origin())
                    })
                };
                generated.then_some((name, occurrence.symbol()))
            })
            .collect::<Vec<_>>();
        let existing_imports = references
            .iter()
            .filter_map(|(_, symbol)| *symbol)
            .filter(|&symbol| {
                program.symbol(symbol).is_some_and(|record| {
                    record.decl_kind() == DeclKind::Import && record.original_name() == repair.local
                })
            })
            .collect::<BTreeSet<_>>();
        let symbol = if existing_imports.is_empty() {
            program.allocate_symbol(repair.local.clone(), DeclKind::Import)?
        } else if existing_imports.len() == 1 {
            *existing_imports
                .first()
                .expect("one existing JSX import symbol")
        } else {
            return Err(module_error(
                TypedModulePhase::Plan,
                None,
                format!(
                    "parser-lowered JSX binding `{}` resolved to ambiguous import symbols {existing_imports:?}",
                    repair.local
                ),
            ));
        };
        program.set_name_symbol(repair.binding_name, Some(symbol))?;
        for (reference, current) in references {
            if current.is_none() {
                program.set_name_symbol(reference, Some(symbol))?;
            }
        }
    }
    Ok(true)
}

/// Replace every plan-owned abstract request using final linker/chunk facts.
///
/// Program and plan commit together. A missing fact means a conservative external dependency;
/// duplicate or malformed facts, stale revisions and unresolved sentinels are diagnosed.
pub fn finalize_typed_modules(
    program: &mut TypedProgram,
    plan: &mut TypedModulePlan,
    facts: &TypedFinalModuleFacts,
) -> Result<TypedFinalModuleReport, TypedModuleError> {
    let (finalized, report) = finalize_owned_typed_modules(program.clone(), plan.clone(), facts)?;
    *program = finalized.program;
    *plan = finalized.plan;
    Ok(report)
}

/// Consume one optimizer-owned program and sealed module plan, discarding both on failure.
///
/// Unlike [`finalize_typed_modules`], this boundary does not need a transactional arena clone:
/// callers have surrendered ownership, so a failed partial rewrite cannot be observed. Success
/// returns an unforgeable finalized type which typed codegen can emit without another whole-arena
/// validation.
pub fn finalize_owned_typed_modules(
    mut program: TypedProgram,
    mut plan: TypedModulePlan,
    facts: &TypedFinalModuleFacts,
) -> Result<(FinalizedTypedProgram, TypedFinalModuleReport), TypedModuleError> {
    let mut generated_module_requests = Vec::new();
    let report = finalize_typed_modules_in_place(
        &mut program,
        &mut plan,
        facts,
        &mut generated_module_requests,
    )?;
    Ok((
        FinalizedTypedProgram {
            program,
            plan,
            generated_module_requests,
            parameters: None,
        },
        report,
    ))
}

#[cfg(test)]
thread_local! {
    pub(crate) static REQUEST_SCANS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    pub(crate) static FINALIZATION_PASSES: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

fn finalize_typed_modules_in_place(
    program: &mut TypedProgram,
    plan: &mut TypedModulePlan,
    facts: &TypedFinalModuleFacts,
    generated_module_requests: &mut Vec<TypedGeneratedModuleRequest>,
) -> Result<TypedFinalModuleReport, TypedModuleError> {
    let Some(sealed_revision) = plan.sealed_revision else {
        return Err(TypedModuleError::InvalidInput {
            phase: TypedModulePhase::Finalize,
            message: "module plan must be sealed after optimization and mangle".into(),
        });
    };
    if program.revision() != sealed_revision {
        return Err(TypedModuleError::StalePlan {
            program_revision: program.revision(),
            plan_revision: sealed_revision,
        });
    }
    if plan.finalized {
        validate_no_pending_module_requests(program, plan)?;
        return Err(TypedModuleError::InvalidInput {
            phase: TypedModulePhase::Finalize,
            message: "module plan was already finalized".into(),
        });
    }
    #[cfg(test)]
    FINALIZATION_PASSES.set(FINALIZATION_PASSES.get() + 1);
    let resolved = validate_final_facts(facts)?;
    let mut report = TypedFinalModuleReport {
        requires_async_module: plan.has_top_level_await,
        ..TypedFinalModuleReport::default()
    };

    let native_gate = finalize_requests(
        program,
        plan,
        &resolved,
        facts,
        &mut report,
        generated_module_requests,
    )?;
    rewrite_native_specifiers(program, facts, &mut report)?;
    rewrite_resource_urls(program, facts)?;
    insert_esmodule_marker(program, plan, facts.no_esmodule)?;
    finalize_runtime_sentinels(program, plan, facts.ordered_async_evaluation)?;
    if facts.ordered_async_evaluation {
        // Keep the whole lexical environment, including export getters and TDZ
        // bindings, alive across the single dependency suspension. A generator
        // lets the runtime resume synchronous ancestors without a Promise job.
        let list = program_body(program)?;
        let statements = program.take_program_statements(list);
        let f = SyntheticFactory::new(program);
        let function = f.function_expression(&[], statements)?;
        let mut data = f.program.borrow().node(function).unwrap().data().clone();
        if let IrNodeData::Function {
            is_generator,
            is_async,
            ..
        } = &mut data
        {
            *is_generator = true;
            *is_async = native_gate.is_some();
        }
        f.program.borrow_mut().replace_node_data(function, data)?;
        let module = binding_reference(&f, &plan.runtime.module)?;
        let steps = f.member(module, "steps")?;
        let install = f.expression_statement(f.assignment(steps, function)?)?;
        if let Some(gate) = native_gate {
            program.splice_list(list, 0..0, &[gate, install])?;
        } else {
            program.splice_list(list, 0..0, &[install])?;
        }
    }
    validate_no_pending_module_requests(program, plan)?;
    plan.finalized = true;
    plan.sealed_revision = Some(program.revision());
    Ok(report)
}

/// Emission boundary invariant: no live request/default sentinel may reach typed codegen.
fn validate_no_pending_module_requests(
    program: &TypedProgram,
    plan: &TypedModulePlan,
) -> Result<(), TypedModuleError> {
    check_pending_symbols(program, plan, false)
}

fn validate_no_pending_module_requests_after_validation(
    program: &TypedProgram,
    plan: &TypedModulePlan,
) -> Result<(), TypedModuleError> {
    check_pending_symbols(program, plan, true)
}

fn check_pending_symbols(
    program: &TypedProgram,
    plan: &TypedModulePlan,
    validated: bool,
) -> Result<(), TypedModuleError> {
    let sentinels = plan
        .pending_bindings()
        .map(|binding| binding.map(|b| b.symbol));
    let mut count = 0_usize;
    let mut found = BTreeSet::new();
    let mut check = |symbol| {
        if sentinels.contains(&Some(symbol)) {
            count += 1;
            found.insert(symbol);
        }
    };
    if validated {
        program.collect_subtree(
            program.root(),
            |_| true,
            |node| {
                if let IrNodeData::Name { name } = program.node(node)?.data()
                    && let Some(symbol) = program.name(*name)?.symbol()
                {
                    check(symbol);
                }
                None::<()>
            },
        )?;
    } else {
        program.validate_with_symbols(true, check)?;
    }
    if count == 0 {
        Ok(())
    } else {
        Err(TypedModuleError::PendingRequests {
            count,
            symbols: found.into_iter().collect(),
        })
    }
}

/// Seal a plan against the post-fixed-point, post-mangle tree.
///
/// Request edges are rebuilt from the live root, so eliminated requests and tombstones never keep
/// dependencies alive. The seal deliberately runs after all ordinary optimizer mutations.
pub fn seal_typed_module_plan(
    program: &TypedProgram,
    plan: &mut TypedModulePlan,
) -> Result<(), TypedModuleError> {
    if plan.finalized {
        return Err(TypedModuleError::InvalidInput {
            phase: TypedModulePhase::Plan,
            message: "a finalized module plan cannot be resealed".into(),
        });
    }
    // Collect all facts from one immutable revision. Keep the first shape
    // error pending so malformed requests still take diagnostic precedence.
    let mut request_sites = Vec::new();
    let mut requests = Vec::new();
    let mut capabilities = TypedModuleRuntimeCapabilities::default();
    let mut live_symbols = if plan.retained_liveness.is_empty() {
        Vec::new()
    } else {
        vec![false; program.symbols().len()]
    };
    let sentinels = plan
        .pending_bindings()
        .map(|binding| binding.map(|b| b.symbol));
    let mut request_status = Ok(());
    let mut shape_status = Ok(());
    program.collect_subtree(
        program.root(),
        |_| true,
        |node| {
            let record = program.node(node).expect("validated live node");
            match record.data() {
                IrNodeData::Name { .. } if shape_status.is_ok() => {
                    shape_status = check_request_name(program, node, &sentinels, &mut live_symbols);
                }
                IrNodeData::MemberExpression {
                    object,
                    property,
                    property_kind: PropertyKeyKind::Identifier,
                    ..
                } if !capabilities.meta_url
                    && identifier_symbol(program, *object)
                        == Some(plan.runtime.internal_require.symbol) =>
                {
                    capabilities.meta_url = name_record(program, *property)
                        .is_some_and(|(_, name)| name.original() == "metaUrl");
                }
                IrNodeData::ImportDeclaration { .. }
                | IrNodeData::ExportAllDeclaration { .. }
                | IrNodeData::ExportNamedDeclaration { .. }
                | IrNodeData::CallExpression { .. }
                    if request_status.is_ok() =>
                {
                    request_status = collect_module_request(
                        program,
                        plan,
                        node,
                        &mut requests,
                        &mut request_sites,
                    );
                }
                _ => {}
            }
            None::<()>
        },
    )?;
    request_status?;
    shape_status?;
    plan.runtime_capabilities = capabilities;
    plan.requests = requests;
    // The effect-only planner already carries its own statement index.
    plan.request_sites = plan
        .effect_sites
        .is_none()
        .then(|| request_sites.into_boxed_slice());
    plan.retained_liveness
        .retain(|root| live_symbols.get(root.symbol as usize) == Some(&true));
    plan.sealed_revision = Some(program.revision());
    Ok(())
}

fn collect_module_request(
    program: &TypedProgram,
    plan: &TypedModulePlan,
    node: NodeId,
    output: &mut Vec<TypedModuleRequestEdge>,
    sites: &mut Vec<NodeId>,
) -> Result<(), TypedModuleError> {
    let record = program.node(node).expect("validated live node");
    match record.data() {
        IrNodeData::ImportDeclaration { source, .. }
        | IrNodeData::ExportAllDeclaration { source, .. }
        | IrNodeData::ExportNamedDeclaration {
            source: Some(source),
            ..
        } => {
            let specifier = match native_module_source(program, *source) {
                Some(NativeModuleSource::Utf8(specifier)) => specifier,
                Some(NativeModuleSource::Unrepresentable) => return Ok(()),
                None => {
                    return Err(module_error(
                        TypedModulePhase::Plan,
                        Some(*source),
                        "live native module source is not a string literal",
                    ));
                }
            };
            output.push(TypedModuleRequestEdge {
                specifier: specifier.to_owned(),
                kind: TypedModuleRequestKind::StaticImport,
                origin: record.origin(),
            });
        }
        IrNodeData::CallExpression {
            callee, arguments, ..
        } => {
            let Some(symbol) = identifier_symbol(program, *callee) else {
                return Ok(());
            };
            let kind = if symbol == plan.static_import_request.symbol {
                Some(TypedModuleRequestKind::StaticImport)
            } else if plan
                .require_request
                .as_ref()
                .is_some_and(|b| symbol == b.symbol)
            {
                Some(TypedModuleRequestKind::Require)
            } else if plan
                .dynamic_request
                .as_ref()
                .is_some_and(|b| symbol == b.symbol)
            {
                Some(TypedModuleRequestKind::DynamicImport)
            } else {
                None
            };
            if kind.is_some()
                || plan
                    .default_read
                    .as_ref()
                    .is_some_and(|b| symbol == b.symbol)
                || plan
                    .namespace_read
                    .as_ref()
                    .is_some_and(|b| symbol == b.symbol)
            {
                sites.push(node);
            }
            let Some(kind) = kind else { return Ok(()) };
            let arguments = program
                .list(*arguments)
                .expect("validated request arguments")
                .items();
            let Some(&source) = arguments.first() else {
                return Err(module_error(
                    TypedModulePhase::Plan,
                    Some(node),
                    "live module sentinel has no source argument",
                ));
            };
            let specifier = string_value(program, source).ok_or_else(|| {
                module_error(
                    TypedModulePhase::Plan,
                    Some(source),
                    "live module sentinel source is not a string literal",
                )
            })?;
            output.push(TypedModuleRequestEdge {
                specifier: specifier.to_owned(),
                kind,
                origin: record.origin(),
            });
        }
        _ => {}
    }

    Ok(())
}

fn check_request_name(
    program: &TypedProgram,
    node: NodeId,
    sentinels: &[Option<SymbolId>],
    live_symbols: &mut [bool],
) -> Result<(), TypedModuleError> {
    let IrNodeData::Name { name } = program.node(node).expect("validated node").data() else {
        return Ok(());
    };
    let record = program.name(*name).expect("validated name");
    let Some(symbol) = record.symbol() else {
        return Ok(());
    };
    if let Some(live) = live_symbols.get_mut(symbol as usize) {
        *live = true;
    }
    if !sentinels.contains(&Some(symbol)) {
        return Ok(());
    }
    let Some(identifier) = program.node(node).and_then(|node| node.parent()) else {
        return Err(module_error(
            TypedModulePhase::Plan,
            Some(node),
            "module sentinel name is detached from an identifier",
        ));
    };
    let Some(call) = program
        .node(identifier.parent())
        .and_then(|node| node.parent())
    else {
        return Err(module_error(
            TypedModulePhase::Plan,
            Some(node),
            "module sentinel identifier is not a call callee",
        ));
    };
    if identifier.role() != ChildRole::IdentifierName
        || call.role() != ChildRole::Callee
        || !matches!(
            program.node(call.parent()).map(|node| node.data()),
            Some(IrNodeData::CallExpression { .. })
        )
    {
        return Err(module_error(
            TypedModulePhase::Plan,
            Some(node),
            "module sentinel occurs outside a direct call callee",
        ));
    }

    Ok(())
}

fn validate_liveness(
    program: &TypedProgram,
    options: &TypedModuleOptions,
) -> Result<(), TypedModuleError> {
    for root in &options.linker_liveness.roots {
        if root.module == options.module_id && program.symbol(root.symbol).is_none() {
            return Err(TypedModuleError::InvalidInput {
                phase: TypedModulePhase::Plan,
                message: format!(
                    "linker liveness references unknown symbol {} in module {}",
                    root.symbol, root.module.0
                ),
            });
        }
    }
    Ok(())
}

// Every generated binding is a wrapper name or a Wake helper. Appending a
// collision suffix preserves the prefix, including for namespace ordinals.
fn is_runtime_name(name: &str) -> bool {
    name.starts_with("__wake_") || name.starts_with("module") || name.starts_with("exports")
}

fn collect_reserved_names(program: &TypedProgram) -> HashSet<String> {
    let mut names = HashSet::new();
    let mut reserve = |name: &str| {
        if is_runtime_name(name) {
            names.insert(name.to_owned());
        }
    };
    for name in program.names() {
        reserve(name.original());
        if name.original() != name.emitted() {
            reserve(name.emitted());
        }
    }
    for symbol in program.symbols() {
        reserve(symbol.original_name());
    }
    names
}

fn allocate_runtime_binding(
    program: &mut TypedProgram,
    reserved: &mut HashSet<String>,
    requested: &str,
    kind: DeclKind,
) -> Result<TypedRuntimeBinding, TypedModuleError> {
    debug_assert!(is_runtime_name(requested));
    let mut name = requested.to_owned();
    let mut suffix = 1_u32;
    while reserved.contains(&name) {
        name = format!("{requested}${suffix}");
        suffix = suffix
            .checked_add(1)
            .ok_or_else(|| TypedModuleError::InvalidInput {
                phase: TypedModulePhase::Plan,
                message: "module runtime binding suffix overflow".into(),
            })?;
    }
    reserved.insert(name.clone());
    let symbol = program.allocate_symbol(name.clone(), kind)?;
    Ok(TypedRuntimeBinding {
        symbol,
        original_name: name,
    })
}

fn allocate_exact_runtime_binding(
    program: &mut TypedProgram,
    name: std::sync::Arc<str>,
    kind: DeclKind,
) -> Result<TypedRuntimeBinding, TypedModuleError> {
    let original_name = name.to_string();
    let symbol = program.allocate_shared_symbol(name, kind)?;
    Ok(TypedRuntimeBinding {
        symbol,
        original_name,
    })
}

fn allocate_namespace_binding(
    program: &mut TypedProgram,
    reserved: &mut HashSet<String>,
    ordinal: usize,
) -> Result<Binding, TypedModuleError> {
    let runtime = allocate_runtime_binding(
        program,
        reserved,
        &format!("__wake_namespace_{ordinal}"),
        DeclKind::Const,
    )?;
    Ok(Binding::from(&runtime))
}

// The first generator suspension must install live bindings synchronously.
// Drive subsequent module awaits with promise reactions. Native for-await
// needs the host async iterator protocol, including abrupt iterator closing.
fn prepare_module_awaits(program: &mut TypedProgram) -> Result<bool, TypedModuleError> {
    let mut sites = Vec::new();
    for node in program.preorder_validated()? {
        match program.node(node).unwrap().data() {
            IrNodeData::ForOfStatement { is_await: true, .. } if at_module_level(program, node) => {
                return Ok(true);
            }
            IrNodeData::AwaitExpression { .. } if at_module_level(program, node) => {
                sites.push(node)
            }
            _ => {}
        }
    }
    for node in sites {
        program.suspend_await(node)?;
    }
    Ok(false)
}

fn at_module_level(program: &TypedProgram, mut node: NodeId) -> bool {
    while let Some(parent) = program.node(node).and_then(|node| node.parent()) {
        node = parent.parent();
        if matches!(
            program.node(node).expect("validated parent").data(),
            IrNodeData::Function { .. } | IrNodeData::ArrowFunction { .. }
        ) {
            return false;
        }
    }
    true
}

fn contains_top_level_await(program: &TypedProgram) -> Result<bool, TypedModuleError> {
    // Arena order cannot establish reachability, but absence proves that no
    // live node can match. Only walk from the root when there is a candidate.
    if !program.nodes().iter().any(|node| {
        matches!(
            node.data(),
            IrNodeData::AwaitExpression { .. } | IrNodeData::ForOfStatement { is_await: true, .. }
        )
    }) {
        return Ok(false);
    }
    for node in program.preorder_validated()? {
        if !matches!(
            program.node(node).expect("validated node").data(),
            IrNodeData::AwaitExpression { .. } | IrNodeData::ForOfStatement { is_await: true, .. }
        ) {
            continue;
        }
        if at_module_level(program, node) {
            return Ok(true);
        }
    }
    Ok(false)
}

fn program_body(program: &TypedProgram) -> Result<ListId, TypedModuleError> {
    let IrNodeData::Program { body, .. } = program
        .node(program.root())
        .ok_or_else(|| TypedModuleError::InvalidInput {
            phase: TypedModulePhase::Plan,
            message: "program root is missing".into(),
        })?
        .data()
    else {
        return Err(TypedModuleError::InvalidInput {
            phase: TypedModulePhase::Plan,
            message: "typed module planning requires a Program root".into(),
        });
    };
    Ok(*body)
}

fn string_value(program: &TypedProgram, node: NodeId) -> Option<&str> {
    match program.node(node)?.data() {
        IrNodeData::StringLiteral { value } => value.as_str(),
        IrNodeData::Name { name } => {
            let name = program.name(*name)?;
            (name.syntax() == NameSyntax::String).then(|| name.original())
        }
        _ => None,
    }
}

/// Native ESM syntax can preserve a module source that has no UTF-8 representation. Such a
/// source has no key in the UTF-8 linker/rewriter plan, but remains in the owned IR for emission.
enum NativeModuleSource<'a> {
    Utf8(&'a str),
    Unrepresentable,
}

fn native_module_source(program: &TypedProgram, node: NodeId) -> Option<NativeModuleSource<'_>> {
    match program.node(node)?.data() {
        IrNodeData::StringLiteral { value } => Some(match value.as_str() {
            Some(text) => NativeModuleSource::Utf8(text),
            None => NativeModuleSource::Unrepresentable,
        }),
        IrNodeData::Name { name } => {
            let name = program.name(*name)?;
            (name.syntax() == NameSyntax::String).then(|| NativeModuleSource::Utf8(name.original()))
        }
        _ => None,
    }
}

fn name_record(program: &TypedProgram, node: NodeId) -> Option<(NameId, &crate::typed_ir::IrName)> {
    let node = match program.node(node)?.data() {
        IrNodeData::Identifier { name } => *name,
        IrNodeData::Name { .. } => node,
        _ => return None,
    };
    let IrNodeData::Name { name } = program.node(node)?.data() else {
        return None;
    };
    Some((*name, program.name(*name)?))
}

fn module_name_text(program: &TypedProgram, name: IrModuleName) -> Option<String> {
    match name.kind {
        ModuleNameKind::Identifier => {
            name_record(program, name.value).map(|(_, record)| record.original().to_owned())
        }
        ModuleNameKind::String => string_value(program, name.value).map(str::to_owned),
    }
}

fn set_derived_origin(
    factory: &SyntheticFactory<'_>,
    node: NodeId,
    origin: IrOrigin,
) -> Result<NodeId, TypedModuleError> {
    factory
        .program
        .borrow_mut()
        .set_origin(node, derived_origin(origin))?;
    Ok(node)
}

fn binding_reference(
    factory: &SyntheticFactory<'_>,
    binding: &TypedRuntimeBinding,
) -> Result<NodeId, TypedModuleError> {
    symbol_reference(factory, binding.symbol, &binding.original_name)
}

fn symbol_reference(
    factory: &SyntheticFactory<'_>,
    symbol: SymbolId,
    original_name: &str,
) -> Result<NodeId, TypedModuleError> {
    let emitted = {
        let program = factory.program.borrow();
        let emitted = program
            .symbol(symbol)
            .ok_or_else(|| {
                module_error(
                    TypedModulePhase::Finalize,
                    None,
                    format!("unknown symbol {symbol} while creating a module reference"),
                )
            })?
            .emitted_name();
        (emitted != original_name).then(|| emitted.to_owned())
    };
    let identifier = factory.identifier(original_name, NameRole::Reference, Some(symbol))?;
    if let Some(emitted) = emitted {
        let occurrence = {
            let program = factory.program.borrow();
            let IrNodeData::Identifier { name } =
                program.node(identifier).expect("new identifier").data()
            else {
                unreachable!()
            };
            let IrNodeData::Name { name } = program.node(*name).expect("new name").data() else {
                unreachable!()
            };
            *name
        };
        factory
            .program
            .borrow_mut()
            .set_emitted_name(occurrence, emitted)?;
    }
    Ok(identifier)
}

fn binding_from_identifier(
    program: &TypedProgram,
    node: NodeId,
) -> Result<Binding, TypedModuleError> {
    let (_, name) = name_record(program, node).ok_or_else(|| {
        module_error(
            TypedModulePhase::Plan,
            Some(node),
            "module binding is not an identifier",
        )
    })?;
    let symbol = name.symbol().ok_or_else(|| {
        module_error(
            TypedModulePhase::Plan,
            Some(node),
            "module binding has no owned SymbolId",
        )
    })?;
    Ok(Binding {
        name: name.original().to_owned(),
        symbol,
    })
}

fn variable_declaration(
    factory: &SyntheticFactory<'_>,
    kind: VarKind,
    binding: &Binding,
    initializer: NodeId,
    origin: IrOrigin,
) -> Result<NodeId, TypedModuleError> {
    let binding_node = factory.binding_pattern(binding)?;
    let declarator =
        factory
            .program
            .borrow_mut()
            .append_detached_node_with(derived_origin(origin), |_| {
                Ok(IrNodeData::VariableDeclarator {
                    binding: binding_node,
                    initializer: Some(initializer),
                })
            })?;
    let declaration = factory.program.borrow_mut().append_detached_node_with(
        derived_origin(origin),
        |builder| {
            let declarations = builder.list(ChildRole::DeclarationItems, [declarator])?;
            Ok(IrNodeData::VariableDeclaration { kind, declarations })
        },
    )?;
    Ok(declaration)
}

fn request_call(
    factory: &SyntheticFactory<'_>,
    binding: &TypedRuntimeBinding,
    arguments: Vec<NodeId>,
    origin: IrOrigin,
) -> Result<NodeId, TypedModuleError> {
    let callee = binding_reference(factory, binding)?;
    let call = factory.call(callee, arguments)?;
    set_derived_origin(factory, call, origin)
}

fn request_statement(
    factory: &SyntheticFactory<'_>,
    binding: &TypedRuntimeBinding,
    specifier: impl Into<wake_common::JsString>,
    origin: IrOrigin,
) -> Result<NodeId, TypedModuleError> {
    let source = factory.string(specifier)?;
    let call = request_call(factory, binding, vec![source], origin)?;
    let statement = factory.expression_statement(call)?;
    set_derived_origin(factory, statement, origin)
}

fn request_declaration(
    factory: &SyntheticFactory<'_>,
    request: &TypedRuntimeBinding,
    namespace: &Binding,
    specifier: &str,
    origin: IrOrigin,
) -> Result<NodeId, TypedModuleError> {
    let source = factory.string(specifier)?;
    let initializer = request_call(factory, request, vec![source], origin)?;
    variable_declaration(factory, VarKind::Const, namespace, initializer, origin)
}

fn collect_native_module_requests(
    program: &TypedProgram,
    plan: &mut TypedModulePlan,
) -> Result<(), TypedModuleError> {
    let body = program_body(program)?;
    for &statement in program.list(body).expect("validated body list").items() {
        let record = program.node(statement).expect("validated statement");
        if matches!(
            record.data(),
            IrNodeData::ImportDeclaration { .. }
                | IrNodeData::ExportAllDeclaration { .. }
                | IrNodeData::ExportNamedDeclaration { .. }
                | IrNodeData::ExportDefaultDeclaration { .. }
        ) {
            plan.had_esm = true;
        }
        let source = match record.data() {
            IrNodeData::ImportDeclaration { source, .. }
            | IrNodeData::ExportAllDeclaration { source, .. } => Some(*source),
            IrNodeData::ExportNamedDeclaration {
                source: Some(source),
                ..
            } => Some(*source),
            _ => None,
        };
        let Some(source) = source else { continue };
        let specifier = match native_module_source(program, source) {
            Some(NativeModuleSource::Utf8(specifier)) => specifier,
            Some(NativeModuleSource::Unrepresentable) => continue,
            None => {
                return Err(module_error(
                    TypedModulePhase::Plan,
                    Some(source),
                    "module source is not a string literal",
                ));
            }
        };
        plan.requests.push(TypedModuleRequestEdge {
            specifier: specifier.to_owned(),
            kind: TypedModuleRequestKind::StaticImport,
            origin: record.origin(),
        });
    }
    Ok(())
}

fn apply_import_edits(
    program: &mut TypedProgram,
    body: ListId,
    edits: &[(usize, Vec<NodeId>)],
) -> Result<(), TypedModuleError> {
    match edits {
        [] => {}
        [(position, replacements)] => {
            program.splice_list(body, *position..*position + 1, replacements)?;
        }
        edits => program.replace_imports(body, edits)?,
    }

    Ok(())
}

/// Only ordinary reads need rewriting. For static modules the owned IR already
/// carries symbol identity, including references captured by nested functions.
#[derive(Default)]
struct ModuleFacts<'a> {
    bindings: Option<&'a TypedBindings>,
    reads: HashMap<SymbolId, Vec<(NameId, NodeId)>>,
}

impl<'a> ModuleFacts<'a> {
    fn bound(bindings: &'a TypedBindings) -> Self {
        Self {
            bindings: Some(bindings),
            ..Default::default()
        }
    }

    fn index(program: &TypedProgram) -> Option<Self> {
        let mut facts = Self::default();
        let strict = matches!(
            program.node(program.root())?.data(),
            IrNodeData::Program { strict: true, .. }
        );
        for node in program.nodes() {
            if node.is_tombstone() {
                continue;
            }
            match *node.data() {
                IrNodeData::WithStatement { .. } => return None,
                IrNodeData::ImportSpecifier { local, .. } => {
                    let (_, binding) = name_record(program, local)?;
                    let symbol = program.symbol(binding.symbol()?)?;
                    // The scope walk also handles legacy functions and frozen names.
                    if !strict
                        || symbol.decl_kind() != DeclKind::Import
                        || symbol.original_name() == "arguments"
                    {
                        return None;
                    }
                }
                IrNodeData::Name { name } => {
                    let occurrence = program.name(name)?;
                    let Some(symbol) = occurrence.symbol() else {
                        // Missing export IDs need the top-level declaration map.
                        if occurrence.role() == NameRole::ExportLocal
                            || (occurrence.role() == NameRole::Reference
                                && occurrence.original() == "eval")
                        {
                            return None;
                        }
                        continue;
                    };
                    if program.symbol(symbol)?.decl_kind() != DeclKind::Import {
                        continue;
                    }
                    match occurrence.role() {
                        NameRole::ImportBinding => continue,
                        NameRole::ExportLocal => {}
                        NameRole::Reference => {
                            let identifier = program.node(node.parent()?.parent())?;
                            if !matches!(identifier.data(), IrNodeData::Identifier { .. }) {
                                return None;
                            }
                            let link = identifier.parent()?;
                            if matches!(link.role(), ChildRole::UpdateArgument | ChildRole::ForLeft)
                                || (link.role() == ChildRole::Left
                                    && matches!(
                                        program.node(link.parent())?.data(),
                                        IrNodeData::AssignmentExpression { .. }
                                    ))
                            {
                                return None;
                            }
                        }
                        _ => return None,
                    }
                    facts
                        .reads
                        .entry(symbol)
                        .or_default()
                        .push((name, node.id()));
                }
                _ => {}
            }
        }
        // Detached edits may allocate nodes in a different order from NameIds.
        for reads in facts.reads.values_mut() {
            reads.sort_unstable_by_key(|&(name, _)| name);
            if reads.windows(2).any(|w| w[0].0 == w[1].0) {
                return None;
            }
        }
        Some(facts)
    }

    fn has_reads(&self, symbol: SymbolId) -> bool {
        self.reads.contains_key(&symbol)
            || self
                .bindings
                .and_then(|b| b.symbol(symbol))
                .is_some_and(|s| !s.reads().is_empty())
    }

    fn read_nodes(&self, symbol: SymbolId) -> impl Iterator<Item = NodeId> + '_ {
        let indexed = self
            .reads
            .get(&symbol)
            .into_iter()
            .flatten()
            .map(|&(_, node)| node);
        let bound = self.bindings.into_iter().flat_map(move |b| {
            b.symbol(symbol)
                .into_iter()
                .flat_map(|f| f.reads())
                .filter_map(move |&id| {
                    let usage = b.name_use(id)?;
                    // Rewriting a read-write target would mutate the export.
                    (usage.access() == NameAccess::Read).then_some(usage.node())
                })
        });
        indexed.chain(bound)
    }
}

fn lower_esm_to_common_js(
    program: &mut TypedProgram,
    analysis: &ModuleFacts<'_>,
    options: &TypedModuleOptions,
    plan: &mut TypedModulePlan,
    reserved: &mut HashSet<String>,
) -> Result<(), TypedModuleError> {
    let body = program_body(program)?;
    if plan.mode == TypedModuleMode::BundledCommonJs {
        program.hoist_static_requests(body);
    }
    let original = program
        .list(body)
        .expect("validated body list")
        .items()
        .to_vec();
    let had_esm = original.iter().any(|&node| {
        matches!(
            program.node(node).expect("validated statement").data(),
            IrNodeData::ImportDeclaration { .. }
                | IrNodeData::ExportNamedDeclaration { .. }
                | IrNodeData::ExportDefaultDeclaration { .. }
                | IrNodeData::ExportAllDeclaration { .. }
        )
    });
    plan.had_esm = had_esm;
    let local_export_names = collect_local_export_names(program, &original)?;
    let module_bindings = analysis
        .bindings
        .and_then(|b| b.scopes().first())
        .into_iter()
        .flat_map(|scope| scope.symbols().iter().copied())
        .filter_map(|symbol| {
            program
                .symbol(symbol)
                .map(|record| (record.original_name().to_owned(), symbol))
        })
        .collect::<HashMap<_, _>>();
    let mut imports = HashMap::<SymbolId, ImportedBinding>::new();
    let mut eval_snapshots = Vec::<ImportedBinding>::new();
    let mut namespace_ordinal = 0_usize;
    let mut export_star_ordinal = 0_usize;

    let mut import_edits = Vec::new();
    for (position, statement) in original.iter().copied().enumerate() {
        if !matches!(
            program.node(statement).map(|node| node.data()),
            Some(IrNodeData::ImportDeclaration { .. })
        ) {
            continue;
        }
        let replacements = lower_import_declaration(
            program,
            analysis,
            options,
            plan,
            reserved,
            statement,
            &mut namespace_ordinal,
            &local_export_names,
            &mut imports,
            &mut eval_snapshots,
        )?;
        import_edits.push((position, replacements));
    }
    apply_import_edits(program, body, &import_edits)?;

    if let Some(bindings) = analysis.bindings {
        refresh_imports_before_direct_eval(
            program,
            bindings,
            plan.default_read.as_ref().expect("general module plan"),
            &eval_snapshots,
        )?;
    }
    for statement in original.iter().copied() {
        if !matches!(
            program.node(statement).map(|node| node.data()),
            Some(
                IrNodeData::ExportNamedDeclaration { .. }
                    | IrNodeData::ExportDefaultDeclaration { .. }
                    | IrNodeData::ExportAllDeclaration { .. }
            )
        ) {
            continue;
        }
        let replacements = lower_export_declaration(
            program,
            options,
            plan,
            reserved,
            statement,
            &mut namespace_ordinal,
            &mut export_star_ordinal,
            &imports,
            &module_bindings,
        )?;
        replace_program_statement(program, statement, &replacements)?;
    }

    if let Some(specifier) = &options.associated_request {
        let factory = SyntheticFactory::new(program);
        let statement = request_statement(
            &factory,
            &plan.static_import_request,
            specifier,
            MODULE_ORIGIN,
        )?;
        let end = program.list(body).expect("validated body").items().len();
        program.splice_list(body, end..end, &[statement])?;
        plan.requests.push(TypedModuleRequestEdge {
            specifier: specifier.clone(),
            kind: TypedModuleRequestKind::StaticImport,
            origin: MODULE_ORIGIN,
        });
    }

    if !options.export_stars.is_empty() && export_star_ordinal != options.export_stars.len() {
        return Err(module_error(
            TypedModulePhase::Plan,
            None,
            "linker export-star plan count does not match the module syntax",
        ));
    }

    Ok(())
}

fn collect_local_export_names(
    program: &TypedProgram,
    statements: &[NodeId],
) -> Result<HashSet<String>, TypedModuleError> {
    let mut names = HashSet::new();
    for &statement in statements {
        let Some(IrNodeData::ExportNamedDeclaration {
            declaration: None,
            specifiers,
            source: None,
            ..
        }) = program.node(statement).map(|node| node.data())
        else {
            continue;
        };
        for &specifier in program
            .list(*specifiers)
            .expect("validated export specifiers")
            .items()
        {
            let IrNodeData::ExportSpecifier { local, .. } =
                program.node(specifier).expect("export specifier").data()
            else {
                return Err(module_error(
                    TypedModulePhase::Plan,
                    Some(specifier),
                    "export specifier list contains non-specifier syntax",
                ));
            };
            let local_name = module_name_text(program, *local).ok_or_else(|| {
                module_error(
                    TypedModulePhase::Plan,
                    Some(local.value),
                    "local export name is malformed",
                )
            })?;
            names.insert(local_name);
        }
    }
    Ok(names)
}

fn lower_import_declaration(
    program: &mut TypedProgram,
    analysis: &ModuleFacts<'_>,
    options: &TypedModuleOptions,
    plan: &mut TypedModulePlan,
    reserved: &mut HashSet<String>,
    statement: NodeId,
    namespace_ordinal: &mut usize,
    local_export_names: &HashSet<String>,
    imported_bindings: &mut HashMap<SymbolId, ImportedBinding>,
    eval_snapshots: &mut Vec<ImportedBinding>,
) -> Result<Vec<NodeId>, TypedModuleError> {
    let origin = program.node(statement).expect("validated import").origin();
    let (specifiers, source, attributes) =
        match program.node(statement).expect("validated import").data() {
            IrNodeData::ImportDeclaration {
                specifiers,
                source,
                attributes,
            } => (*specifiers, *source, *attributes),
            _ => unreachable!("caller filtered imports"),
        };
    if attributes.is_some() && options.mode == TypedModuleMode::PreserveCommonJs {
        return Err(module_error(
            TypedModulePhase::Plan,
            Some(statement),
            "CommonJS lowering of import attributes is not semantics preserving",
        ));
    }
    let specifier = string_value(program, source)
        .ok_or_else(|| {
            module_error(
                TypedModulePhase::Plan,
                Some(source),
                "import source cannot be represented as UTF-8 for CommonJS lowering",
            )
        })?
        .to_owned();
    plan.requests.push(TypedModuleRequestEdge {
        specifier: specifier.clone(),
        kind: TypedModuleRequestKind::StaticImport,
        origin,
    });

    #[derive(Clone)]
    struct Specifier {
        kind: ImportSpecifierKind,
        binding: Binding,
        imported: Option<String>,
        live: bool,
        frozen: bool,
    }
    let mut entries = Vec::new();
    for &node in program
        .list(specifiers)
        .expect("validated import specifiers")
        .items()
    {
        let (kind, imported, local) = match program.node(node).expect("specifier").data() {
            IrNodeData::ImportSpecifier {
                kind,
                imported,
                local,
            } => (*kind, *imported, *local),
            _ => {
                return Err(module_error(
                    TypedModulePhase::Plan,
                    Some(node),
                    "import specifier list contains non-specifier syntax",
                ));
            }
        };
        let binding = binding_from_identifier(program, local)?;
        let imported = match imported {
            Some(name) => Some(module_name_text(program, name).ok_or_else(|| {
                module_error(
                    TypedModulePhase::Plan,
                    Some(name.value),
                    "imported module name is malformed",
                )
            })?),
            None => None,
        };
        let frozen = analysis
            .bindings
            .and_then(|b| b.symbol(binding.symbol))
            .is_some_and(|facts| facts.is_frozen());
        let live = frozen
            || analysis.has_reads(binding.symbol)
            || options
                .linker_liveness
                .contains(options.module_id, binding.symbol)
            || (local_export_names.contains(&binding.name)
                && exported_symbol_live(options, binding.symbol));
        entries.push(Specifier {
            kind,
            binding,
            imported,
            live,
            frozen,
        });
    }

    let has_live = entries.iter().any(|entry| entry.live);
    if !has_live {
        if !entries.is_empty() && options.removable_requests.contains(&specifier) {
            plan.requests.pop();
            return Ok(Vec::new());
        }
        let factory = SyntheticFactory::new(program);
        return Ok(vec![request_statement(
            &factory,
            &plan.static_import_request,
            &specifier,
            origin,
        )?]);
    }

    let namespace = entries
        .iter()
        .find(|entry| entry.live && entry.kind == ImportSpecifierKind::Namespace)
        .map(|entry| entry.binding.clone())
        .unwrap_or_else(|| {
            // Placeholder is overwritten immediately below; allocation is fallible and cannot be
            // expressed by `unwrap_or_else`.
            Binding {
                name: String::new(),
                symbol: SymbolId::MAX,
            }
        });
    let namespace = if namespace.symbol == SymbolId::MAX {
        let result = allocate_namespace_binding(program, reserved, *namespace_ordinal)?;
        *namespace_ordinal += 1;
        result
    } else {
        namespace
    };
    // Namespace interop must never overwrite the raw request binding used by default/named
    // imports. For plain CommonJS, `* as namespace` is a stable wrapper whose `.default` points
    // at raw `module.exports`; a simultaneous default import must still receive the raw value.
    // Allocate both identities before mangle so finalization only fills the structured sentinel
    // and every post-mangle reference can reuse the already committed spelling.
    let requires_namespace_interop = entries
        .iter()
        .any(|entry| entry.live && entry.kind == ImportSpecifierKind::Namespace);
    let request_namespace = if requires_namespace_interop {
        let result = allocate_namespace_binding(program, reserved, *namespace_ordinal)?;
        *namespace_ordinal += 1;
        result
    } else {
        namespace.clone()
    };
    plan.namespace_requests.push(NamespaceRequest {
        symbol: request_namespace.symbol,
        specifier: specifier.clone(),
        requires_namespace_interop: false,
    });
    let has_direct_eval = analysis
        .bindings
        .is_some_and(|b| b.scopes().iter().any(|scope| scope.contains_direct_eval()));

    for entry in &entries {
        if !entry.live {
            continue;
        }
        let entry_namespace = if entry.kind == ImportSpecifierKind::Namespace {
            namespace.clone()
        } else {
            request_namespace.clone()
        };
        let imported = ImportedBinding {
            symbol: entry.binding.symbol,
            local_name: entry.binding.name.clone(),
            imported_name: entry.imported.clone(),
            kind: entry.kind,
            namespace: entry_namespace,
        };
        // A dynamic-scope-visible binding remains a real lexical name for eval/with lookup.
        // Ordinary source reads still use the live namespace expression; direct eval refreshes
        // the local slot immediately before evaluation so an intervening dependency mutation is
        // observable without freezing unrelated scopes.
        replace_import_reads(
            program,
            analysis,
            plan.default_read.as_ref().expect("general module plan"),
            &imported,
            entry.frozen,
        )?;
        imported_bindings.insert(entry.binding.symbol, imported.clone());
        if entry.frozen && has_direct_eval && entry.kind != ImportSpecifierKind::Namespace {
            eval_snapshots.push(imported);
        }
    }

    let factory = SyntheticFactory::new(program);
    let mut declarations = vec![request_declaration(
        &factory,
        &plan.static_import_request,
        &request_namespace,
        &specifier,
        origin,
    )?];
    if requires_namespace_interop {
        let raw = factory.reference(&request_namespace)?;
        let initializer = request_call(
            &factory,
            plan.namespace_read.as_ref().expect("general module plan"),
            vec![raw],
            origin,
        )?;
        declarations.push(variable_declaration(
            &factory,
            VarKind::Const,
            &namespace,
            initializer,
            origin,
        )?);
    }
    for entry in entries
        .iter()
        .filter(|entry| entry.live && entry.frozen && entry.kind != ImportSpecifierKind::Namespace)
    {
        let imported = ImportedBinding {
            symbol: entry.binding.symbol,
            local_name: entry.binding.name.clone(),
            imported_name: entry.imported.clone(),
            kind: entry.kind,
            namespace: request_namespace.clone(),
        };
        let initializer = import_value_expression(
            &factory,
            plan.default_read.as_ref().expect("general module plan"),
            &imported,
            origin,
        )?;
        declarations.push(variable_declaration(
            &factory,
            if has_direct_eval {
                VarKind::Let
            } else {
                VarKind::Const
            },
            &entry.binding,
            initializer,
            origin,
        )?);
    }
    Ok(declarations)
}

fn import_value_expression(
    factory: &SyntheticFactory<'_>,
    default_read: &TypedRuntimeBinding,
    imported: &ImportedBinding,
    origin: IrOrigin,
) -> Result<NodeId, TypedModuleError> {
    let namespace = import_namespace_reference(factory, imported, origin)?;
    match imported.kind {
        ImportSpecifierKind::Namespace => Ok(namespace),
        ImportSpecifierKind::Named => {
            let property = factory.string(
                imported
                    .imported_name
                    .as_deref()
                    .unwrap_or(imported.local_name.as_str()),
            )?;
            Ok(factory.computed_member(namespace, property)?)
        }
        ImportSpecifierKind::Default => {
            request_call(factory, default_read, vec![namespace], origin)
        }
    }
}

fn import_namespace_reference(
    factory: &SyntheticFactory<'_>,
    imported: &ImportedBinding,
    origin: IrOrigin,
) -> Result<NodeId, TypedModuleError> {
    // The generated identifier carries the namespace SymbolId and final namespace spelling, but
    // its source-map identity is the source import occurrence being replaced. Keeping those two
    // identities separate lets `(0, namespace.member)()` map `namespace` back to an aliased local
    // such as `local` without reintroducing a span/name side table.
    let identifier = factory.identifier(
        &imported.local_name,
        NameRole::Reference,
        Some(imported.namespace.symbol),
    )?;
    let (name_node, name) = {
        let program = factory.program.borrow();
        let IrNodeData::Identifier { name: name_node } = program
            .node(identifier)
            .expect("new import reference")
            .data()
        else {
            unreachable!("SyntheticFactory::identifier returned non-identifier syntax")
        };
        let IrNodeData::Name { name } = program
            .node(*name_node)
            .expect("new import reference name")
            .data()
        else {
            unreachable!("identifier child is not a name")
        };
        (*name_node, *name)
    };
    let mut program = factory.program.borrow_mut();
    program.set_emitted_name(name, imported.namespace.name.clone())?;
    program.set_origin(name_node, derived_origin(origin))?;
    program.set_origin(identifier, derived_origin(origin))?;
    Ok(identifier)
}

fn replace_import_reads(
    program: &mut TypedProgram,
    analysis: &ModuleFacts<'_>,
    default_read: &TypedRuntimeBinding,
    imported: &ImportedBinding,
    preserve_with_body_reads: bool,
) -> Result<(), TypedModuleError> {
    if imported.kind == ImportSpecifierKind::Namespace
        && imported.symbol == imported.namespace.symbol
    {
        return Ok(());
    }
    for name_node in analysis.read_nodes(imported.symbol) {
        let Some(identifier) = program
            .node(name_node)
            .and_then(|node| node.parent())
            .map(|parent| parent.parent())
            .filter(|&identifier| {
                matches!(
                    program.node(identifier).map(|node| node.data()),
                    Some(IrNodeData::Identifier { name }) if *name == name_node
                )
            })
        else {
            // Export-local module names are handled while lowering their enclosing declaration.
            continue;
        };
        if program
            .node(identifier)
            .is_none_or(|node| node.is_tombstone())
            || ancestor_matches(program, identifier, |data| {
                matches!(
                    data,
                    IrNodeData::ImportSpecifier { .. } | IrNodeData::ExportSpecifier { .. }
                )
            })
            || (preserve_with_body_reads && is_inside_with_body(program, identifier))
        {
            continue;
        }
        let origin = program.node(identifier).expect("live identifier").origin();
        let strip_receiver = is_receiver_position(program, identifier);
        let factory = SyntheticFactory::new(program);
        let namespace = import_namespace_reference(&factory, imported, origin)?;
        let replacement = match imported.kind {
            ImportSpecifierKind::Namespace => namespace,
            ImportSpecifierKind::Named => {
                let property = factory.string(
                    imported
                        .imported_name
                        .as_deref()
                        .unwrap_or(imported.local_name.as_str()),
                )?;
                factory.computed_member(namespace, property)?
            }
            ImportSpecifierKind::Default => {
                request_call(&factory, default_read, vec![namespace], origin)?
            }
        };
        let replacement = if strip_receiver {
            sequence_zero(&factory, replacement, origin)?
        } else {
            set_derived_origin(&factory, replacement, origin)?
        };
        replace_expression_occurrence(&factory, identifier, replacement)?;
    }
    Ok(())
}

/// Refresh each imported lexical slot immediately before a direct eval which can resolve that
/// name. The generated `let` binding keeps the source spelling (mangling sees the same frozen
/// symbol), while ordinary statically visible reads continue to use namespace-backed live reads.
/// A nearer lexical declaration with the same spelling shadows the import, so that eval site must
/// not update the outer module slot.
fn refresh_imports_before_direct_eval(
    program: &mut TypedProgram,
    analysis: &TypedBindings,
    default_read: &TypedRuntimeBinding,
    imports: &[ImportedBinding],
) -> Result<(), TypedModuleError> {
    if imports.is_empty() {
        return Ok(());
    }
    let evals = program
        .preorder_validated()?
        .into_iter()
        .filter(|&node| is_direct_eval_call(program, node))
        .collect::<Vec<_>>();
    for eval in evals.into_iter().rev() {
        if program.node(eval).is_none_or(|node| node.is_tombstone()) {
            continue;
        }
        let visible = imports
            .iter()
            .filter(|imported| import_is_visible_at(analysis, program, imported, eval))
            .cloned()
            .collect::<Vec<_>>();
        if visible.is_empty() {
            continue;
        }
        let origin = program.node(eval).expect("live direct eval").origin();
        let original_eval = program.clone_detached_subtree(eval)?;
        let factory = SyntheticFactory::new(program);
        let mut expressions = Vec::with_capacity(visible.len() + 1);
        for imported in visible {
            let current = import_value_expression(&factory, default_read, &imported, origin)?;
            let target = factory.reference(&Binding {
                name: imported.local_name.clone(),
                symbol: imported.symbol,
            })?;
            let assignment = factory.assignment(target, current)?;
            expressions.push(set_derived_origin(&factory, assignment, origin)?);
        }
        expressions.push(original_eval);
        let sequence = factory.program.borrow_mut().append_detached_node_with(
            derived_origin(origin),
            |builder| {
                let expressions = builder.list(ChildRole::SequenceItems, expressions)?;
                Ok(IrNodeData::SequenceExpression { expressions })
            },
        )?;
        replace_expression_occurrence(&factory, eval, sequence)?;
    }
    Ok(())
}

fn is_direct_eval_call(program: &TypedProgram, node: NodeId) -> bool {
    let Some(IrNodeData::CallExpression {
        callee,
        optional: false,
        ..
    }) = program.node(node).map(|node| node.data())
    else {
        return false;
    };
    name_record(program, *callee).is_some_and(|(_, name)| {
        name.role() == NameRole::Reference
            && name.syntax() == NameSyntax::Identifier
            && name.symbol().is_none()
            && name.original() == "eval"
    })
}

fn import_is_visible_at(
    analysis: &TypedBindings,
    program: &TypedProgram,
    imported: &ImportedBinding,
    node: NodeId,
) -> bool {
    let Some(declaration_scope) = analysis
        .symbol(imported.symbol)
        .and_then(crate::typed_analysis::TypedSymbolFacts::declaration_scope)
    else {
        return false;
    };
    let Some(mut scope) = analysis.node_scope(node) else {
        return false;
    };
    while scope != declaration_scope {
        let Some(facts) = analysis.scope(scope) else {
            return false;
        };
        if facts.symbols().iter().copied().any(|symbol| {
            symbol != imported.symbol
                && program
                    .symbol(symbol)
                    .is_some_and(|record| record.original_name() == imported.local_name)
        }) {
            return false;
        }
        let Some(parent) = facts.parent() else {
            return false;
        };
        scope = parent;
    }
    true
}

fn is_inside_with_body(program: &TypedProgram, mut node: NodeId) -> bool {
    while let Some(parent) = program.node(node).and_then(|node| node.parent()) {
        if parent.role() == ChildRole::WithBody {
            return true;
        }
        node = parent.parent();
    }
    false
}

fn ancestor_matches(
    program: &TypedProgram,
    mut node: NodeId,
    predicate: impl Fn(&IrNodeData) -> bool,
) -> bool {
    while let Some(parent) = program.node(node).and_then(|node| node.parent()) {
        node = parent.parent();
        if predicate(program.node(node).expect("validated ancestor").data()) {
            return true;
        }
    }
    false
}

fn is_receiver_position(program: &TypedProgram, node: NodeId) -> bool {
    let Some(link) = program.node(node).and_then(|node| node.parent()) else {
        return false;
    };
    matches!(
        (
            program.node(link.parent()).map(|node| node.data()),
            link.role()
        ),
        (Some(IrNodeData::CallExpression { .. }), ChildRole::Callee)
            | (
                Some(IrNodeData::TaggedTemplateExpression { .. }),
                ChildRole::Tag
            )
    )
}

fn sequence_zero(
    factory: &SyntheticFactory<'_>,
    expression: NodeId,
    origin: IrOrigin,
) -> Result<NodeId, TypedModuleError> {
    let zero = factory.number(0.0)?;
    let sequence = factory.program.borrow_mut().append_detached_node_with(
        derived_origin(origin),
        |builder| {
            let expressions = builder.list(ChildRole::SequenceItems, [zero, expression])?;
            Ok(IrNodeData::SequenceExpression { expressions })
        },
    )?;
    Ok(sequence)
}

fn replace_expression_occurrence(
    factory: &SyntheticFactory<'_>,
    target: NodeId,
    replacement: NodeId,
) -> Result<(), TypedModuleError> {
    let shorthand_property = {
        let program = factory.program.borrow();
        if let Some(link) = program.node(target).and_then(|node| node.parent())
            && link.role() == ChildRole::PropertyValue
        {
            match program.node(link.parent()).map(|node| node.data()) {
                Some(IrNodeData::ObjectProperty {
                    key,
                    kind,
                    method,
                    shorthand: true,
                    computed,
                    prototype_setter,
                    ..
                }) => Some((
                    link.parent(),
                    *key,
                    *kind,
                    *method,
                    *computed,
                    *prototype_setter,
                    program.node(link.parent()).expect("property").origin(),
                )),
                _ => None,
            }
        } else {
            None
        }
    };
    if let Some((property, key, kind, method, computed, prototype_setter, origin)) =
        shorthand_property
    {
        let key_value = factory
            .program
            .borrow_mut()
            .clone_detached_subtree(key.value)?;
        let rebuilt = factory.program.borrow_mut().append_detached_node_with(
            derived_origin(origin),
            |_| {
                Ok(IrNodeData::ObjectProperty {
                    key: IrPropertyKey {
                        kind: key.kind,
                        value: key_value,
                    },
                    value: replacement,
                    kind,
                    method,
                    shorthand: false,
                    computed,
                    prototype_setter,
                })
            },
        )?;
        factory
            .program
            .borrow_mut()
            .replace_node(property, rebuilt)?;
    } else {
        factory
            .program
            .borrow_mut()
            .replace_node(target, replacement)?;
    }
    Ok(())
}

fn replace_program_statement(
    program: &mut TypedProgram,
    target: NodeId,
    replacements: &[NodeId],
) -> Result<(), TypedModuleError> {
    let link = program
        .node(target)
        .and_then(|node| node.parent())
        .ok_or_else(|| {
            module_error(
                TypedModulePhase::Plan,
                Some(target),
                "module declaration is detached",
            )
        })?;
    if link.role() != ChildRole::ProgramBody {
        return Err(module_error(
            TypedModulePhase::Plan,
            Some(target),
            "nested module declaration is not legal",
        ));
    }
    let list = link.list().expect("program body relation is a list");
    let index = program
        .list(list)
        .expect("validated program body")
        .items()
        .iter()
        .position(|&item| item == target)
        .expect("attached target occurs in body");
    program.splice_list(list, index..index + 1, replacements)?;
    Ok(())
}

fn directive_prefix_len(program: &TypedProgram, body: ListId) -> usize {
    program
        .list(body)
        .expect("validated body")
        .items()
        .iter()
        .take_while(|&&statement| {
            matches!(
                program.node(statement).expect("statement").data(),
                IrNodeData::ExpressionStatement {
                    directive: true,
                    ..
                }
            )
        })
        .count()
}

#[allow(clippy::too_many_arguments)]
fn lower_export_declaration(
    program: &mut TypedProgram,
    options: &TypedModuleOptions,
    plan: &mut TypedModulePlan,
    reserved: &mut HashSet<String>,
    statement: NodeId,
    namespace_ordinal: &mut usize,
    export_star_ordinal: &mut usize,
    imports: &HashMap<SymbolId, ImportedBinding>,
    module_bindings: &HashMap<String, SymbolId>,
) -> Result<Vec<NodeId>, TypedModuleError> {
    let origin = program.node(statement).expect("validated export").origin();
    let data = program
        .node(statement)
        .expect("validated export")
        .data()
        .clone();
    match data {
        IrNodeData::ExportNamedDeclaration {
            declaration,
            specifiers,
            source,
            attributes,
        } => {
            if attributes.is_some() && options.mode == TypedModuleMode::PreserveCommonJs {
                return Err(module_error(
                    TypedModulePhase::Plan,
                    Some(statement),
                    "CommonJS lowering of export attributes is not semantics preserving",
                ));
            }
            if let Some(declaration) = declaration {
                let bindings = declared_bindings(program, declaration)?;
                let declaration = program.take_export_declaration(statement)?;
                let factory = SyntheticFactory::new(program);
                let mut output = vec![declaration];
                for binding in bindings {
                    if exported_symbol_live(options, binding.symbol)
                        && exported_name_live(options, &binding.name)
                    {
                        let value = factory.reference(&binding)?;
                        output.push(export_live_statement(
                            &factory,
                            plan,
                            &binding.name,
                            value,
                            origin,
                        )?);
                    }
                }
                return Ok(output);
            }

            let source_specifier = source
                .map(|source| {
                    string_value(program, source)
                        .map(str::to_owned)
                        .ok_or_else(|| {
                            module_error(
                                TypedModulePhase::Plan,
                                Some(source),
                                "re-export source cannot be represented as UTF-8 for CommonJS lowering",
                            )
                        })
                })
                .transpose()?;
            let items = program
                .list(specifiers)
                .expect("validated export specifiers")
                .items()
                .to_vec();
            let mut retained = Vec::new();
            for specifier in items {
                let (local, exported) =
                    match program.node(specifier).expect("export specifier").data() {
                        IrNodeData::ExportSpecifier { local, exported } => (*local, *exported),
                        _ => {
                            return Err(module_error(
                                TypedModulePhase::Plan,
                                Some(specifier),
                                "export specifier list contains non-specifier syntax",
                            ));
                        }
                    };
                let exported_name = module_name_text(program, exported).ok_or_else(|| {
                    module_error(
                        TypedModulePhase::Plan,
                        Some(exported.value),
                        "exported name is malformed",
                    )
                })?;
                let local_name = source_specifier
                    .as_ref()
                    .map(|_| {
                        module_name_text(program, local).ok_or_else(|| {
                            module_error(
                                TypedModulePhase::Plan,
                                Some(local.value),
                                "re-export local name is malformed",
                            )
                        })
                    })
                    .transpose()?;
                let binding_live = if source_specifier.is_none() {
                    let binding =
                        resolve_local_export_binding(program, local, imports, module_bindings)?;
                    exported_symbol_live(options, binding.symbol)
                } else {
                    true
                };
                if exported_name_live(options, &exported_name) && binding_live {
                    retained.push((local, exported_name, local_name));
                }
            }

            if let Some(specifier) = source_specifier.as_deref() {
                plan.requests.push(TypedModuleRequestEdge {
                    specifier: specifier.to_owned(),
                    kind: TypedModuleRequestKind::StaticImport,
                    origin,
                });
                if retained.is_empty() {
                    if options.removable_requests.iter().any(|s| s == specifier) {
                        plan.requests.pop();
                        return Ok(Vec::new());
                    }
                    let factory = SyntheticFactory::new(program);
                    return Ok(vec![request_statement(
                        &factory,
                        &plan.static_import_request,
                        specifier,
                        origin,
                    )?]);
                }
            }

            let namespace = if let Some(specifier) = source_specifier.as_deref() {
                let namespace = allocate_namespace_binding(program, reserved, *namespace_ordinal)?;
                *namespace_ordinal += 1;
                plan.namespace_requests.push(NamespaceRequest {
                    symbol: namespace.symbol,
                    specifier: specifier.to_owned(),
                    requires_namespace_interop: false,
                });
                Some(namespace)
            } else {
                None
            };
            let factory = SyntheticFactory::new(program);
            let mut output = Vec::new();
            if let (Some(namespace), Some(specifier)) =
                (namespace.as_ref(), source_specifier.as_deref())
            {
                output.push(request_declaration(
                    &factory,
                    &plan.static_import_request,
                    namespace,
                    specifier,
                    origin,
                )?);
            }
            for (local, exported_name, local_name) in retained {
                let value = if let Some(namespace) = namespace.as_ref() {
                    let local_name = local_name.expect("source re-export local name");
                    let object = factory.reference(namespace)?;
                    if local_name == "default" {
                        request_call(
                            &factory,
                            plan.default_read.as_ref().expect("general module plan"),
                            vec![object],
                            origin,
                        )?
                    } else {
                        let property = factory.string(&local_name)?;
                        factory.computed_member(object, property)?
                    }
                } else {
                    export_local_value(&factory, plan, local, imports, module_bindings, origin)?
                };
                output.push(export_live_statement(
                    &factory,
                    plan,
                    &exported_name,
                    value,
                    origin,
                )?);
            }
            Ok(output)
        }
        IrNodeData::ExportAllDeclaration {
            exported,
            source,
            attributes,
        } => {
            if attributes.is_some() && options.mode == TypedModuleMode::PreserveCommonJs {
                return Err(module_error(
                    TypedModulePhase::Plan,
                    Some(statement),
                    "CommonJS lowering of export-all attributes is not semantics preserving",
                ));
            }
            let specifier = string_value(program, source)
                .ok_or_else(|| {
                    module_error(
                        TypedModulePhase::Plan,
                        Some(source),
                        "export-all source cannot be represented as UTF-8 for CommonJS lowering",
                    )
                })?
                .to_owned();
            plan.requests.push(TypedModuleRequestEdge {
                specifier: specifier.clone(),
                kind: TypedModuleRequestKind::StaticImport,
                origin,
            });
            let exported_name = exported
                .map(|exported| {
                    module_name_text(program, exported).ok_or_else(|| {
                        module_error(
                            TypedModulePhase::Plan,
                            Some(exported.value),
                            "export-all namespace name is malformed",
                        )
                    })
                })
                .transpose()?;
            let star_resolution = if exported_name.is_none() {
                let planned = options.export_stars.get(*export_star_ordinal);
                *export_star_ordinal += 1;
                if let Some(planned) = planned
                    && planned.specifier() != specifier
                {
                    return Err(module_error(
                        TypedModulePhase::Plan,
                        Some(statement),
                        "linker export-star plan specifier does not match the module syntax",
                    ));
                }
                Some(
                    planned
                        .map(LinkerExportStar::resolution)
                        .cloned()
                        .unwrap_or(LinkerExportStarResolution::Runtime {
                            excluded: Vec::new(),
                        }),
                )
            } else {
                None
            };
            if let Some(name) = exported_name.as_deref()
                && !exported_name_live(options, name)
            {
                if options.removable_requests.contains(&specifier) {
                    plan.requests.pop();
                    return Ok(Vec::new());
                }
                let factory = SyntheticFactory::new(program);
                return Ok(vec![request_statement(
                    &factory,
                    &plan.static_import_request,
                    &specifier,
                    origin,
                )?]);
            }
            let star_resolution = star_resolution.map(|resolution| match resolution {
                LinkerExportStarResolution::Exact(names) if !options.preserve_all_exports => {
                    LinkerExportStarResolution::Exact(
                        names
                            .into_iter()
                            .filter(|name| options.observed_export_names.contains(name))
                            .collect(),
                    )
                }
                other => other,
            });
            let keep_runtime = match star_resolution.as_ref() {
                Some(LinkerExportStarResolution::Runtime { excluded }) => {
                    options.preserve_all_exports
                        || options
                            .observed_export_names
                            .iter()
                            .any(|name| !excluded.contains(name))
                }
                _ => true,
            };
            let keep_exact = !matches!(
                star_resolution.as_ref(),
                Some(LinkerExportStarResolution::Exact(names)) if names.is_empty()
            );
            if !keep_runtime || !keep_exact {
                if options.removable_requests.contains(&specifier) {
                    plan.requests.pop();
                    return Ok(Vec::new());
                }
                let factory = SyntheticFactory::new(program);
                return Ok(vec![request_statement(
                    &factory,
                    &plan.static_import_request,
                    &specifier,
                    origin,
                )?]);
            }
            let namespace = allocate_namespace_binding(program, reserved, *namespace_ordinal)?;
            *namespace_ordinal += 1;
            plan.namespace_requests.push(NamespaceRequest {
                symbol: namespace.symbol,
                specifier: specifier.clone(),
                requires_namespace_interop: exported_name.is_some(),
            });
            let factory = SyntheticFactory::new(program);
            let mut output = vec![request_declaration(
                &factory,
                &plan.static_import_request,
                &namespace,
                &specifier,
                origin,
            )?];
            if let Some(name) = exported_name {
                let value = factory.reference(&namespace)?;
                output.push(export_live_statement(&factory, plan, &name, value, origin)?);
            } else if let Some(LinkerExportStarResolution::Exact(names)) = star_resolution {
                if names.len() < 3 {
                    for name in names {
                        let namespace_value = factory.reference(&namespace)?;
                        let property = factory.string(&name)?;
                        let value = factory.computed_member(namespace_value, property)?;
                        output.push(export_live_statement(&factory, plan, &name, value, origin)?);
                    }
                } else {
                    let mut arguments = vec![
                        binding_reference(&factory, &plan.runtime.exports)?,
                        factory.reference(&namespace)?,
                        factory.boolean(true)?,
                    ];
                    for name in names {
                        arguments.push(factory.string(&name)?);
                    }
                    let call = request_call(&factory, &plan.runtime.export_all, arguments, origin)?;
                    let statement = factory.expression_statement(call)?;
                    output.push(set_derived_origin(&factory, statement, origin)?);
                }
            } else if let Some(LinkerExportStarResolution::Runtime { excluded }) = star_resolution {
                let mut arguments = vec![
                    binding_reference(&factory, &plan.runtime.exports)?,
                    factory.reference(&namespace)?,
                    factory.boolean(false)?,
                ];
                for name in excluded {
                    arguments.push(factory.string(&name)?);
                }
                let call = request_call(&factory, &plan.runtime.export_all, arguments, origin)?;
                let statement = factory.expression_statement(call)?;
                output.push(set_derived_origin(&factory, statement, origin)?);
            }
            Ok(output)
        }
        IrNodeData::ExportDefaultDeclaration { value, kind } => {
            lower_export_default(program, options, plan, reserved, value, kind, origin)
        }
        _ => Err(module_error(
            TypedModulePhase::Plan,
            Some(statement),
            "expected an export declaration",
        )),
    }
}

fn declared_bindings(
    program: &TypedProgram,
    declaration: NodeId,
) -> Result<Vec<Binding>, TypedModuleError> {
    let mut output = Vec::new();
    let mut seen = HashSet::new();
    match program
        .node(declaration)
        .expect("validated declaration")
        .data()
    {
        IrNodeData::VariableDeclaration { declarations, .. } => {
            for &declarator in program
                .list(*declarations)
                .expect("validated variable declarators")
                .items()
            {
                let IrNodeData::VariableDeclarator { binding, .. } = program
                    .node(declarator)
                    .expect("variable declarator")
                    .data()
                else {
                    return Err(module_error(
                        TypedModulePhase::Plan,
                        Some(declarator),
                        "variable declaration contains a non-declarator",
                    ));
                };
                collect_pattern_bindings(program, *binding, &mut seen, &mut output)?;
            }
        }
        IrNodeData::Function {
            name: Some(name), ..
        }
        | IrNodeData::Class {
            name: Some(name), ..
        } => push_owned_binding(program, *name, &mut seen, &mut output)?,
        IrNodeData::Function { name: None, .. } | IrNodeData::Class { name: None, .. } => {}
        _ => {
            return Err(module_error(
                TypedModulePhase::Plan,
                Some(declaration),
                "export declaration is not a variable, function or class declaration",
            ));
        }
    }
    Ok(output)
}

fn collect_pattern_bindings(
    program: &TypedProgram,
    pattern: NodeId,
    seen: &mut HashSet<SymbolId>,
    output: &mut Vec<Binding>,
) -> Result<(), TypedModuleError> {
    match program
        .node(pattern)
        .expect("validated binding pattern")
        .data()
    {
        IrNodeData::Identifier { .. } => push_owned_binding(program, pattern, seen, output),
        IrNodeData::ArrayPattern { elements } => {
            for &element in program
                .list(*elements)
                .expect("validated array pattern")
                .items()
            {
                collect_pattern_bindings(program, element, seen, output)?;
            }
            Ok(())
        }
        IrNodeData::ObjectPattern { properties, rest } => {
            for &property in program
                .list(*properties)
                .expect("validated object pattern")
                .items()
            {
                collect_pattern_bindings(program, property, seen, output)?;
            }
            if let Some(rest) = rest {
                collect_pattern_bindings(program, *rest, seen, output)?;
            }
            Ok(())
        }
        IrNodeData::ObjectPatternProperty { value, .. } => {
            collect_pattern_bindings(program, *value, seen, output)
        }
        IrNodeData::AssignmentPattern { left, .. } => {
            collect_pattern_bindings(program, *left, seen, output)
        }
        IrNodeData::RestPattern { argument } => {
            collect_pattern_bindings(program, *argument, seen, output)
        }
        other => Err(module_error(
            TypedModulePhase::Plan,
            Some(pattern),
            format!("unsupported exported binding pattern {other:?}"),
        )),
    }
}

fn push_owned_binding(
    program: &TypedProgram,
    identifier: NodeId,
    seen: &mut HashSet<SymbolId>,
    output: &mut Vec<Binding>,
) -> Result<(), TypedModuleError> {
    let (_, name) = name_record(program, identifier).ok_or_else(|| {
        module_error(
            TypedModulePhase::Plan,
            Some(identifier),
            "exported declaration binding is not an identifier",
        )
    })?;
    let symbol = name.symbol().ok_or_else(|| {
        module_error(
            TypedModulePhase::Plan,
            Some(identifier),
            format!(
                "exported binding `{}` has no owned SymbolId",
                name.original()
            ),
        )
    })?;
    if seen.insert(symbol) {
        output.push(Binding {
            name: name.original().to_owned(),
            symbol,
        });
    }
    Ok(())
}

fn exported_symbol_live(options: &TypedModuleOptions, symbol: SymbolId) -> bool {
    options.preserve_all_exports || options.linker_liveness.contains(options.module_id, symbol)
}

fn exported_name_live(options: &TypedModuleOptions, name: &str) -> bool {
    options.preserve_all_exports || options.observed_export_names.contains(name)
}

fn export_local_value(
    factory: &SyntheticFactory<'_>,
    plan: &TypedModulePlan,
    local: IrModuleName,
    imports: &HashMap<SymbolId, ImportedBinding>,
    module_bindings: &HashMap<String, SymbolId>,
    origin: IrOrigin,
) -> Result<NodeId, TypedModuleError> {
    let binding =
        resolve_local_export_binding(&factory.program.borrow(), local, imports, module_bindings)?;
    let Some(imported) = imports.get(&binding.symbol) else {
        return Ok(factory.reference(&binding)?);
    };
    let namespace = import_namespace_reference(factory, imported, origin)?;
    match imported.kind {
        ImportSpecifierKind::Namespace => Ok(namespace),
        ImportSpecifierKind::Named => {
            let property = factory.string(
                imported
                    .imported_name
                    .as_deref()
                    .unwrap_or(imported.local_name.as_str()),
            )?;
            Ok(factory.computed_member(namespace, property)?)
        }
        ImportSpecifierKind::Default => request_call(
            factory,
            plan.default_read.as_ref().expect("general module plan"),
            vec![namespace],
            origin,
        ),
    }
}

fn resolve_local_export_binding(
    program: &TypedProgram,
    local: IrModuleName,
    imports: &HashMap<SymbolId, ImportedBinding>,
    module_bindings: &HashMap<String, SymbolId>,
) -> Result<Binding, TypedModuleError> {
    let (_, name) = name_record(program, local.value).ok_or_else(|| {
        module_error(
            TypedModulePhase::Plan,
            Some(local.value),
            "local export name has no semantic occurrence",
        )
    })?;
    let original = name.original();
    let symbol = name
        .symbol()
        .or_else(|| module_bindings.get(original).copied())
        .or_else(|| {
            let mut matches = imports
                .values()
                .filter(|imported| imported.local_name == original)
                .map(|imported| imported.symbol);
            let symbol = matches.next()?;
            matches
                .all(|candidate| candidate == symbol)
                .then_some(symbol)
        })
        .ok_or_else(|| {
            module_error(
                TypedModulePhase::Plan,
                Some(local.value),
                format!("local export `{original}` has no unambiguous owned SymbolId"),
            )
        })?;
    Ok(Binding {
        name: original.to_owned(),
        symbol,
    })
}

fn export_live_statement(
    factory: &SyntheticFactory<'_>,
    plan: &TypedModulePlan,
    exported: &str,
    value: NodeId,
    origin: IrOrigin,
) -> Result<NodeId, TypedModuleError> {
    let getter = ordinary_function_expression(factory, &[], value)?;
    let exports = binding_reference(factory, &plan.runtime.exports)?;
    let name = factory.string(exported)?;
    let callee = binding_reference(factory, &plan.runtime.export_live)?;
    let call = factory.call(callee, vec![exports, name, getter])?;
    let call = set_derived_origin(factory, call, origin)?;
    let statement = factory.expression_statement(call)?;
    set_derived_origin(factory, statement, origin)
}

fn lower_export_default(
    program: &mut TypedProgram,
    options: &TypedModuleOptions,
    plan: &mut TypedModulePlan,
    reserved: &mut HashSet<String>,
    value: NodeId,
    kind: ExportDefaultValueKind,
    origin: IrOrigin,
) -> Result<Vec<NodeId>, TypedModuleError> {
    let named = match program.node(value).expect("default value").data() {
        IrNodeData::Function { name, .. } | IrNodeData::Class { name, .. } => {
            name.and_then(|name| binding_from_identifier(program, name).ok())
        }
        _ => None,
    };
    if let Some(binding) = named {
        let declaration = match kind {
            ExportDefaultValueKind::Function => {
                clone_function_context(program, value, FunctionContext::Declaration)?
            }
            ExportDefaultValueKind::Class => {
                clone_class_context(program, value, ClassContext::Declaration)?
            }
            ExportDefaultValueKind::Expression => {
                return Err(module_error(
                    TypedModulePhase::Plan,
                    Some(value),
                    "default expression unexpectedly carries a declaration name",
                ));
            }
        };
        if exported_symbol_live(options, binding.symbol) && exported_name_live(options, "default") {
            let factory = SyntheticFactory::new(program);
            let reference = factory.reference(&binding)?;
            let getter = export_live_statement(&factory, plan, "default", reference, origin)?;
            return Ok(vec![declaration, getter]);
        }
        return Ok(vec![declaration]);
    }

    let runtime =
        allocate_runtime_binding(program, reserved, "__wake_default_export", DeclKind::Const)?;
    plan.default_snapshot = Some(runtime.symbol);
    plan.local_bindings.push(runtime.clone());
    let binding = Binding::from(&runtime);
    let initializer = match kind {
        ExportDefaultValueKind::Function => {
            clone_function_context(program, value, FunctionContext::Expression)?
        }
        ExportDefaultValueKind::Class => {
            clone_class_context(program, value, ClassContext::Expression)?
        }
        ExportDefaultValueKind::Expression => program.clone_detached_subtree(value)?,
    };
    let factory = SyntheticFactory::new(program);
    let declaration =
        variable_declaration(&factory, VarKind::Const, &binding, initializer, origin)?;
    if exported_name_live(options, "default") {
        let reference = factory.reference(&binding)?;
        let getter = export_live_statement(&factory, plan, "default", reference, origin)?;
        Ok(vec![declaration, getter])
    } else {
        Ok(vec![declaration])
    }
}

fn clone_function_context(
    program: &mut TypedProgram,
    source: NodeId,
    context: FunctionContext,
) -> Result<NodeId, TypedModuleError> {
    let (name, parameters, body, is_async, is_generator, origin) =
        match program.node(source).expect("function source").data() {
            IrNodeData::Function {
                name,
                parameters,
                body,
                is_async,
                is_generator,
                ..
            } => (
                *name,
                *parameters,
                *body,
                *is_async,
                *is_generator,
                program.node(source).expect("function source").origin(),
            ),
            _ => {
                return Err(module_error(
                    TypedModulePhase::Plan,
                    Some(source),
                    "default function payload is not a Function node",
                ));
            }
        };
    let name = name
        .map(|node| program.clone_detached_subtree(node))
        .transpose()?;
    let parameters = program
        .list(parameters)
        .expect("function parameters")
        .items()
        .to_vec()
        .into_iter()
        .map(|node| program.clone_detached_subtree(node))
        .collect::<Result<Vec<_>, _>>()?;
    let body = body
        .map(|node| program.clone_detached_subtree(node))
        .transpose()?;
    Ok(
        program.append_detached_node_with(derived_origin(origin), |builder| {
            let parameters = builder.list(ChildRole::FunctionParameters, parameters)?;
            Ok(IrNodeData::Function {
                context,
                name,
                parameters,
                body,
                is_async,
                is_generator,
            })
        })?,
    )
}

fn clone_class_context(
    program: &mut TypedProgram,
    source: NodeId,
    context: ClassContext,
) -> Result<NodeId, TypedModuleError> {
    let (name, super_class, members, decorators, origin) =
        match program.node(source).expect("class source").data() {
            IrNodeData::Class {
                name,
                super_class,
                members,
                decorators,
                ..
            } => (
                *name,
                *super_class,
                *members,
                *decorators,
                program.node(source).expect("class source").origin(),
            ),
            _ => {
                return Err(module_error(
                    TypedModulePhase::Plan,
                    Some(source),
                    "default class payload is not a Class node",
                ));
            }
        };
    let name = name
        .map(|node| program.clone_detached_subtree(node))
        .transpose()?;
    let super_class = super_class
        .map(|node| program.clone_detached_subtree(node))
        .transpose()?;
    let members = program
        .list(members)
        .expect("class members")
        .items()
        .to_vec()
        .into_iter()
        .map(|node| program.clone_detached_subtree(node))
        .collect::<Result<Vec<_>, _>>()?;
    let decorators = program
        .list(decorators)
        .expect("class decorators")
        .items()
        .to_vec()
        .into_iter()
        .map(|node| program.clone_detached_subtree(node))
        .collect::<Result<Vec<_>, _>>()?;
    Ok(
        program.append_detached_node_with(derived_origin(origin), |builder| {
            let members = builder.list(ChildRole::ClassMembers, members)?;
            let decorators = builder.list(ChildRole::Decorators, decorators)?;
            Ok(IrNodeData::Class {
                context,
                name,
                super_class,
                members,
                decorators,
            })
        })?,
    )
}

fn abstractify_runtime_requests(
    program: &mut TypedProgram,
    plan: &mut TypedModulePlan,
) -> Result<(), TypedModuleError> {
    if !program
        .names()
        .iter()
        .any(|name| name.original() == "require")
        && !program
            .nodes()
            .iter()
            .any(|node| matches!(node.data(), IrNodeData::ImportExpression { .. }))
    {
        return Ok(());
    }
    let nodes = program.preorder_validated()?;
    for node in nodes.into_iter().rev() {
        let Some(record) = program.node(node) else {
            continue;
        };
        if record.is_tombstone() {
            continue;
        }
        let origin = record.origin();
        match *record.data() {
            IrNodeData::CallExpression {
                callee,
                arguments,
                optional: false,
            } if is_unresolved_require(program, callee) => {
                let items = program
                    .list(arguments)
                    .expect("validated call arguments")
                    .items();
                if items.len() != 1 {
                    continue;
                }
                let Some(specifier) = string_value(program, items[0]).map(str::to_owned) else {
                    continue;
                };
                let source = program.clone_detached_subtree(items[0])?;
                let factory = SyntheticFactory::new(program);
                let replacement = request_call(
                    &factory,
                    plan.require_request.as_ref().expect("general module plan"),
                    vec![source],
                    origin,
                )?;
                factory
                    .program
                    .borrow_mut()
                    .replace_node(node, replacement)?;
                plan.requests.push(TypedModuleRequestEdge {
                    specifier,
                    kind: TypedModuleRequestKind::Require,
                    origin,
                });
            }
            IrNodeData::ImportExpression { source, options } => {
                let Some(specifier) = string_value(program, source).map(str::to_owned) else {
                    continue;
                };
                let source = program.clone_detached_subtree(source)?;
                let options = options
                    .map(|options| program.clone_detached_subtree(options))
                    .transpose()?;
                let mut arguments = vec![source];
                if let Some(options) = options {
                    arguments.push(options);
                }
                let factory = SyntheticFactory::new(program);
                let replacement = request_call(
                    &factory,
                    plan.dynamic_request.as_ref().expect("general module plan"),
                    arguments,
                    origin,
                )?;
                factory
                    .program
                    .borrow_mut()
                    .replace_node(node, replacement)?;
                plan.requests.push(TypedModuleRequestEdge {
                    specifier,
                    kind: TypedModuleRequestKind::DynamicImport,
                    origin,
                });
            }
            _ => {}
        }
    }
    Ok(())
}

/// Attach every free bundled-wrapper reference to the exact runtime symbol whose final spelling
/// codegen will report to the enclosing factory. Source bindings with the same text already carry
/// their own `SymbolId` and are deliberately untouched, including bindings observed by direct
/// eval. This avoids both wrapper-parameter collisions and generated-text renaming.
fn bind_bundled_wrapper_references(
    program: &mut TypedProgram,
    plan: &TypedModulePlan,
) -> Result<(), TypedModuleError> {
    let bindings = [
        ("module", &plan.runtime.module),
        ("exports", &plan.runtime.exports),
        ("__wake_require__", &plan.runtime.internal_require),
    ];
    if !program.names().iter().any(|name| {
        name.symbol().is_none() && bindings.iter().any(|(text, _)| name.original() == *text)
    }) {
        return Ok(());
    }
    let occurrences = program
        .preorder_validated()?
        .into_iter()
        .filter_map(|node| {
            let IrNodeData::Name { name } = program.node(node)?.data() else {
                return None;
            };
            let occurrence = program.name(*name)?;
            if !matches!(
                occurrence.role(),
                NameRole::Reference | NameRole::AssignmentTarget
            ) || occurrence.syntax() != NameSyntax::Identifier
                || occurrence.symbol().is_some()
            {
                return None;
            }
            let &(original, binding) = bindings
                .iter()
                .find(|(text, _)| *text == occurrence.original())?;
            Some((*name, original, binding))
        })
        .collect::<Vec<_>>();
    for (name, original, binding) in occurrences {
        program.set_name_symbol(name, Some(binding.symbol))?;
        if binding.original_name != original {
            program.set_emitted_name(name, binding.original_name.clone())?;
        }
    }
    Ok(())
}

fn is_unresolved_require(program: &TypedProgram, callee: NodeId) -> bool {
    let Some((_, name)) = name_record(program, callee) else {
        return false;
    };
    name.role() == NameRole::Reference
        && name.syntax() == NameSyntax::Identifier
        && name.symbol().is_none()
        && name.original() == "require"
}

fn insert_esmodule_marker(
    program: &mut TypedProgram,
    plan: &TypedModulePlan,
    no_esmodule: bool,
) -> Result<(), TypedModuleError> {
    if no_esmodule || !plan.had_esm || plan.mode == TypedModuleMode::PreserveEsm {
        return Ok(());
    }
    let body = program_body(program)?;
    let factory = SyntheticFactory::new(program);
    let exports = binding_reference(&factory, &plan.runtime.exports)?;
    let call = request_call(
        &factory,
        &plan.runtime.mark_esmodule,
        vec![exports],
        MODULE_ORIGIN,
    )?;
    let marker = factory.expression_statement(call)?;
    let marker = set_derived_origin(&factory, marker, MODULE_ORIGIN)?;
    let insert = directive_prefix_len(&factory.program.borrow(), body);
    factory
        .program
        .borrow_mut()
        .splice_list(body, insert..insert, &[marker])?;
    Ok(())
}

// Keep the ordinary closure throughout optimization. At the final boundary only a
// plain read of the exact synthetic const can move out of that closure. In particular,
// never evaluate a user expression, namespace getter or live binding early.
fn default_snapshot_read(
    program: &TypedProgram,
    plan: &TypedModulePlan,
    name: NodeId,
    getter: NodeId,
) -> Option<NodeId> {
    let snapshot = plan.default_snapshot?;
    if string_value(program, name) != Some("default") || !compact_exports(program, plan) {
        return None;
    }
    let IrNodeData::Function {
        context: FunctionContext::Expression,
        name: None,
        parameters,
        body: Some(body),
        is_async: false,
        is_generator: false,
    } = *program.node(getter)?.data()
    else {
        return None;
    };
    if !program.list(parameters)?.items().is_empty() {
        return None;
    }
    let IrNodeData::FunctionBody { statements, .. } = *program.node(body)?.data() else {
        return None;
    };
    let &[statement] = program.list(statements)?.items() else {
        return None;
    };
    let IrNodeData::ReturnStatement {
        argument: Some(value),
    } = *program.node(statement)?.data()
    else {
        return None;
    };
    (identifier_symbol(program, value) == Some(snapshot)).then_some(value)
}

fn finalize_runtime_sentinels(
    program: &mut TypedProgram,
    plan: &mut TypedModulePlan,
    ordered: bool,
) -> Result<(), TypedModuleError> {
    // The ordinary synchronous internal loader is already final. Only
    // materialize the reverse traversal when a sentinel can be present.
    let runtime = &plan.runtime;
    let symbols = [
        runtime.export_live.symbol,
        runtime.mark_esmodule.symbol,
        runtime.export_all.symbol,
        runtime.internal_require_async.symbol,
        runtime.internal_import.symbol,
        runtime.external_require.symbol,
    ];
    if !program
        .names()
        .iter()
        .any(|name| name.symbol().is_some_and(|id| symbols.contains(&id)))
    {
        return Ok(());
    }
    let mut getters = Vec::new();
    let nodes = program.preorder_validated()?;
    for node in nodes.into_iter().rev() {
        let Some(record) = program.node(node) else {
            continue;
        };
        if record.is_tombstone() {
            continue;
        }
        let IrNodeData::CallExpression {
            callee, arguments, ..
        } = record.data()
        else {
            continue;
        };
        let Some(symbol) = identifier_symbol(program, *callee) else {
            continue;
        };
        let origin = record.origin();
        let arguments = program
            .list(*arguments)
            .expect("validated runtime arguments")
            .items();
        let replacement = if symbol == plan.runtime.export_live.symbol {
            let &[exports, name, getter] = arguments else {
                return Err(module_error(
                    TypedModulePhase::Finalize,
                    Some(node),
                    "export-live sentinel must have exports, name and getter arguments",
                ));
            };
            if !ordered && let Some(read) = default_snapshot_read(program, plan, name, getter) {
                let exports = program.clone_detached_subtree(exports)?;
                let value = program.clone_detached_subtree(read)?;
                let factory = SyntheticFactory::new(program);
                plan.runtime_capabilities.object_define_property = true;
                let require = binding_reference(&factory, &plan.runtime.internal_require)?;
                let define = factory.member(require, "d")?;
                let call = factory.call(define, vec![exports, value])?;
                set_derived_origin(&factory, call, origin)?
            } else {
                let [exports, name, getter] = program.take_call_arguments(node)?;
                let factory = SyntheticFactory::new(program);
                object_define_property(&factory, plan, exports, name, getter, true, origin)?
            }
        } else if symbol == plan.runtime.mark_esmodule.symbol {
            if arguments.len() != 1 {
                return Err(module_error(
                    TypedModulePhase::Finalize,
                    Some(node),
                    "ES-module marker sentinel must have one exports argument",
                ));
            }
            let [exports] = program.take_call_arguments(node)?;
            let factory = SyntheticFactory::new(program);
            let name = factory.string("__esModule")?;
            let value = factory.boolean(true)?;
            let descriptor = factory.object(vec![factory.data_property("value", value)?])?;
            let define = if plan.mode == TypedModuleMode::BundledCommonJs {
                plan.runtime_capabilities.object_define_property = true;
                let require = binding_reference(&factory, &plan.runtime.internal_require)?;
                factory.member(require, "objectDefineProperty")?
            } else {
                let object = preserved_host_global(&factory, plan, "Object")?;
                factory.member(object, "defineProperty")?
            };
            let call = factory.call(define, vec![exports, name, descriptor])?;
            set_derived_origin(&factory, call, origin)?
        } else if symbol == plan.runtime.export_all.symbol {
            let arguments = arguments.to_vec();
            if arguments.len() < 3 {
                return Err(module_error(
                    TypedModulePhase::Finalize,
                    Some(node),
                    "export-all sentinel must have exports, namespace, mode and names",
                ));
            }
            let exact = match program.node(arguments[2]).map(IrNode::data) {
                Some(IrNodeData::BooleanLiteral { value }) => *value,
                _ => {
                    return Err(module_error(
                        TypedModulePhase::Finalize,
                        Some(arguments[2]),
                        "export-all mode must be a boolean literal",
                    ));
                }
            };
            let exports = program.clone_detached_subtree(arguments[0])?;
            let exports_for_keys = program.clone_detached_subtree(arguments[0])?;
            let namespace_for_keys = program.clone_detached_subtree(arguments[1])?;
            let namespace_for_getter = program.clone_detached_subtree(arguments[1])?;
            let names = arguments[3..]
                .iter()
                .map(|argument| {
                    string_value(program, *argument)
                        .map(str::to_owned)
                        .ok_or_else(|| {
                            module_error(
                                TypedModulePhase::Finalize,
                                Some(*argument),
                                "export-all name must be a string literal",
                            )
                        })
                })
                .collect::<Result<Vec<_>, _>>()?;
            let mut reserved = collect_reserved_names(program);
            let key_runtime = allocate_runtime_binding(
                program,
                &mut reserved,
                "__wake_export_key",
                DeclKind::Param,
            )?;
            plan.local_bindings.push(key_runtime.clone());
            let key = Binding::from(&key_runtime);
            let factory = SyntheticFactory::new(program);

            let keys = if exact {
                let names = names
                    .iter()
                    .map(|name| factory.string(name))
                    .collect::<Result<Vec<_>, _>>()?;
                factory.array(names)?
            } else {
                let keys = if plan.mode == TypedModuleMode::BundledCommonJs {
                    plan.runtime_capabilities.object_keys = true;
                    let require = binding_reference(&factory, &plan.runtime.internal_require)?;
                    factory.member(require, "objectKeys")?
                } else {
                    let object = preserved_host_global(&factory, plan, "Object")?;
                    factory.member(object, "keys")?
                };
                factory.call(keys, vec![namespace_for_keys])?
            };
            let for_each = factory.member(keys, "forEach")?;

            let key_for_member = factory.reference(&key)?;
            let value = factory.computed_member(namespace_for_getter, key_for_member)?;
            let getter = ordinary_function_expression(&factory, &[], value)?;
            let key_for_define = factory.reference(&key)?;
            let define = object_define_property(
                &factory,
                plan,
                exports,
                key_for_define,
                getter,
                true,
                origin,
            )?;
            let body = if exact {
                define
            } else {
                let key_default = factory.reference(&key)?;
                let default = factory.string("default")?;
                let not_default = binary_expression(
                    &factory,
                    BinaryOperator::StrictNotEq,
                    key_default,
                    default,
                    origin,
                )?;
                let key_marker = factory.reference(&key)?;
                let marker = factory.string("__esModule")?;
                let not_marker = binary_expression(
                    &factory,
                    BinaryOperator::StrictNotEq,
                    key_marker,
                    marker,
                    origin,
                )?;
                let mut condition =
                    factory.logical(LogicalOperator::And, not_default, not_marker)?;
                for excluded in &names {
                    let key_excluded = factory.reference(&key)?;
                    let excluded = factory.string(excluded)?;
                    let not_excluded = binary_expression(
                        &factory,
                        BinaryOperator::StrictNotEq,
                        key_excluded,
                        excluded,
                        origin,
                    )?;
                    condition = factory.logical(LogicalOperator::And, condition, not_excluded)?;
                }
                let export_keys = if plan.mode == TypedModuleMode::BundledCommonJs {
                    plan.runtime_capabilities.object_keys = true;
                    let require = binding_reference(&factory, &plan.runtime.internal_require)?;
                    factory.member(require, "objectKeys")?
                } else {
                    let object = preserved_host_global(&factory, plan, "Object")?;
                    factory.member(object, "keys")?
                };
                let export_keys = factory.call(export_keys, vec![exports_for_keys])?;
                let index_of = factory.member(export_keys, "indexOf")?;
                let key_for_index = factory.reference(&key)?;
                let index = factory.call(index_of, vec![key_for_index])?;
                let missing = binary_expression(
                    &factory,
                    BinaryOperator::StrictEq,
                    index,
                    factory.number(-1.0)?,
                    origin,
                )?;
                condition = factory.logical(LogicalOperator::And, condition, missing)?;
                factory.logical(LogicalOperator::And, condition, define)?
            };
            let callback =
                ordinary_function_expression(&factory, std::slice::from_ref(&key), body)?;
            let call = factory.call(for_each, vec![callback])?;
            set_derived_origin(&factory, call, origin)?
        } else if symbol == plan.runtime.internal_require_async.symbol
            || symbol == plan.runtime.internal_import.symbol
            || symbol == plan.runtime.external_require.symbol
        {
            return Err(module_error(
                TypedModulePhase::Finalize,
                Some(node),
                "obsolete runtime sentinel survived request finalization",
            ));
        } else {
            continue;
        };
        if ordered && symbol == plan.runtime.export_live.symbol {
            // Install getter closures before traversing the SCC. Hoisted
            // functions are usable immediately, while lexical reads retain
            // their native TDZ. Optimizers may have merged the call into a
            // sequence; leave its discarded position side-effect free.
            let f = SyntheticFactory::new(program);
            getters.push(f.expression_statement(replacement)?);
            let empty = f.number(0.0)?;
            program.replace_node(node, empty)?;
        } else {
            program.replace_node(node, replacement)?;
        }
    }
    if !getters.is_empty() {
        getters.reverse();
        let body = program_body(program)?;
        let insert = directive_prefix_len(program, body);
        program.splice_list(body, insert..insert, &getters)?;
    }
    Ok(())
}

fn compact_exports(program: &TypedProgram, plan: &TypedModulePlan) -> bool {
    plan.mode == TypedModuleMode::BundledCommonJs
        && program
            .symbol(plan.runtime.internal_require.symbol)
            .is_some_and(|symbol| symbol.emitted_name() == crate::COMPACT_BUNDLED_REQUIRE)
}

/// Bundled modules may share the descriptor boilerplate. Each live export
/// still owns its getter (including its inferred name), never a value snapshot.
fn object_define_property(
    factory: &SyntheticFactory<'_>,
    plan: &mut TypedModulePlan,
    object_value: NodeId,
    name: NodeId,
    getter: NodeId,
    enumerable: bool,
    origin: IrOrigin,
) -> Result<NodeId, TypedModuleError> {
    // Keep the anonymous function as the value of a "get" property so JS still infers
    // its observable name. Four observed exports amortize the readable
    // loader helper even in a single chunk (37 bytes saved per descriptor).
    let compact = compact_exports(&factory.program.borrow(), plan);
    let share = plan.mode == TypedModuleMode::BundledCommonJs
        && !plan.preserve_all_exports
        && plan.observed_export_names.len() >= 4;
    if enumerable && (compact || share) {
        plan.runtime_capabilities.live_export_getter |= !compact;
        plan.runtime_capabilities.object_define_property = true;
        let require = binding_reference(factory, &plan.runtime.internal_require)?;
        let define = factory.member(require, "d")?;
        let getter = factory.data_property("get", getter)?;
        let descriptor = factory.object(vec![getter])?;
        let call = factory.call(define, vec![object_value, name, descriptor])?;
        return set_derived_origin(factory, call, origin);
    }
    let enumerable = factory.boolean(enumerable)?;
    let enumerable = factory.data_property("enumerable", enumerable)?;
    let getter = factory.data_property("get", getter)?;
    let descriptor = factory.object(vec![enumerable, getter])?;
    let define = if plan.mode == TypedModuleMode::BundledCommonJs {
        plan.runtime_capabilities.object_define_property = true;
        let require = binding_reference(factory, &plan.runtime.internal_require)?;
        factory.member(require, "objectDefineProperty")?
    } else {
        let object = preserved_host_global(factory, plan, "Object")?;
        factory.member(object, "defineProperty")?
    };
    let call = factory.call(define, vec![object_value, name, descriptor])?;
    set_derived_origin(factory, call, origin)
}

/// Preserve output intentionally executes against its host module globals and has no bundle-owned
/// service prelude. Keep that escape hatch explicit so a bundled finalizer cannot accidentally
/// manufacture a capturable compiler intrinsic.
fn preserved_host_global(
    factory: &SyntheticFactory<'_>,
    plan: &TypedModulePlan,
    name: &str,
) -> Result<NodeId, TypedModuleError> {
    if plan.mode == TypedModuleMode::BundledCommonJs {
        return Err(TypedModuleError::InvalidInput {
            phase: TypedModulePhase::Finalize,
            message: format!(
                "bundled compiler intrinsic `{name}` must use a typed runtime service"
            ),
        });
    }
    Ok(factory.global(name)?)
}

/// Module-runtime closures are created after target lowering has already run. Emit syntax that is
/// valid for every supported target instead of manufacturing a fresh arrow that an ES5-targeted
/// build can no longer transform. These closures never observe lexical `this`/`arguments`.
fn ordinary_function_expression(
    factory: &SyntheticFactory<'_>,
    parameters: &[Binding],
    value: NodeId,
) -> Result<NodeId, TypedModuleError> {
    let return_value = factory.return_statement(Some(value))?;
    Ok(factory.function_expression(parameters, vec![return_value])?)
}

fn binary_expression(
    factory: &SyntheticFactory<'_>,
    operator: BinaryOperator,
    left: NodeId,
    right: NodeId,
    origin: IrOrigin,
) -> Result<NodeId, TypedModuleError> {
    Ok(factory
        .program
        .borrow_mut()
        .append_detached_node_with(derived_origin(origin), |_| {
            Ok(IrNodeData::BinaryExpression {
                operator,
                left,
                right,
            })
        })?)
}

#[cfg(test)]
mod tests;
