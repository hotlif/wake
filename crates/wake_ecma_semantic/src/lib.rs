//! 作用域 / 符号 / 引用分析（PLAN §2.5，DESIGN §4.5）。
//!
//! Phase 2 先做 **后置遍历** 版（一遍 Visit 建 scope 树 + symbol 表 + 解析引用）。DESIGN 目标是
//! 保持独立语义所有权，供 tree-shaking（P6）与 minifier（P7）复用。是否融合遍历属于未来
//! 性能实验，不能重新引入 parser façade 或反向依赖。
//!
//! 独立 crate 边界避免 parser 改动触发 minifier 与 codegen 的级联重编译。
//!
//! 覆盖：作用域层级（module/function/block/catch）、var/function 提升（hoisting）、
//! let/const/class 块级绑定、参数/导入/catch 绑定、标识符引用解析（解析不到 = 全局/未声明）。
//! 具名类表达式的名字仅在类的 extends、成员与方法中可见，不泄漏到外层。
//! 严格模式的块级函数声明在所属块、switch 或 try/catch/finally 词法环境中提前绑定，
//! 不提升到外层函数/模块；普通 var 仍穿透块提升。函数自身 strict 指令和类的严格上下文被继承。
//! 类静态块拥有独立 var 环境；其 var/function/lexical 声明在遍历前绑定，不泄漏到其它静态块。
//! 无参数表达式时，参数与同名 var/function 共享绑定。含默认值或计算解构键时，函数体拥有
//! 子 var 环境，参数初始化闭包不能看到函数体声明；声明 occurrence 保留各自的声明类别。
//! 具名函数表达式的自引用名称位于参数环境外侧；参数和函数体声明不能与其合并。
//! 非严格脚本中的块级普通函数同样有词法绑定；Annex B 的可选外层 var 与声明求值时的复制
//! 分别记录，参数和沿途词法冲突会阻止复制。隐式 var 不伪造原始声明 occurrence。

use wake_common::{Atom, FxHashMap, FxHashSet, Interner, Span};
use wake_ecma_ast::*;

fn parameter_contains_expression(pattern: &Pattern<'_>) -> bool {
    match pattern {
        Pattern::Ident(_) => false,
        Pattern::Assignment(_) => true,
        Pattern::Rest(rest) => parameter_contains_expression(&rest.argument),
        Pattern::Array(array) => array
            .elements
            .iter()
            .flatten()
            .any(parameter_contains_expression),
        Pattern::Object(object) => {
            object
                .properties
                .iter()
                .any(|property| property.computed || parameter_contains_expression(&property.value))
                || object
                    .rest
                    .is_some_and(|rest| parameter_contains_expression(&rest.argument))
        }
    }
}

mod annex_b;
mod call_execution;
mod control_flow;
mod source_bindings;
mod source_exports;
mod source_queries;
mod source_types;
pub use call_execution::{
    CallExecution, CallExecutionError, CallExecutionFacts, CallExecutionLimits,
    ExecutionRegionKind, analyze_call_execution, analyze_call_execution_with_limits,
};
pub use control_flow::{ControlFlowFacts, Fallthrough, FunctionFlow, analyze_control_flow};
pub use source_bindings::analyze_source;
use source_exports::ExportCollector;
use source_queries::QueryCollector;
pub use source_types::{
    SourceTypeInput, SourceTypeModel, TypeDeclaration, TypeDeclarationKind, TypeReference,
    TypeResolution, TypeScope, TypeScopeId, TypeScopeKind, TypeSymbol, TypeSymbolId,
    analyze_source_types,
};

fn pattern_binds_name(pattern: &Pattern<'_>, name: Atom) -> bool {
    match pattern {
        Pattern::Ident(id) => id.name == name,
        Pattern::Assignment(assignment) => pattern_binds_name(&assignment.left, name),
        Pattern::Rest(rest) => pattern_binds_name(&rest.argument, name),
        Pattern::Array(array) => array
            .elements
            .iter()
            .flatten()
            .any(|pattern| pattern_binds_name(pattern, name)),
        Pattern::Object(object) => {
            object
                .properties
                .iter()
                .any(|property| pattern_binds_name(&property.value, name))
                || object
                    .rest
                    .is_some_and(|rest| pattern_binds_name(&rest.argument, name))
        }
    }
}

/// 作用域 id（`scopes` 索引）。
pub type ScopeId = u32;
/// 符号 id（`symbols` 索引）。
pub type SymbolId = u32;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ScopeKind {
    /// 模块/脚本顶层。
    Module,
    /// 函数体（var 提升到此）。
    Function,
    /// Immutable self-name environment surrounding a named function expression's parameters.
    FunctionName,
    /// Body var environment below parameters which contain expressions.
    FunctionBody,
    /// 块 `{}` / for / switch 等。
    Block,
    /// catch 子句。
    Catch,
    /// Class static initialization block: a separate var environment, without function parameters.
    StaticBlock,
}

/// 声明类型。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DeclKind {
    Var,
    Let,
    Const,
    Function,
    Class,
    Param,
    /// Implicit function arguments object; no source declaration occurrence is fabricated.
    Arguments,
    Import,
    CatchParam,
    /// `using` / `await using` 绑定。作用域规则同 `Const`，但**带副作用**（离开作用域时
    /// 调用 dispose），故 minify 的「无引用即删」「单次引用内联」都必须放过它。
    Using,
}

#[derive(Debug)]
pub struct Scope {
    pub kind: ScopeKind,
    pub parent: Option<ScopeId>,
    /// 名字 → 符号（本作用域直接绑定）。
    pub bindings: FxHashMap<Atom, SymbolId>,
}

#[derive(Debug)]
pub struct Symbol {
    pub name: Atom,
    pub decl_kind: DeclKind,
    pub scope: ScopeId,
    pub span: Span,
}

/// One concrete declaration occurrence and the stable symbol it contributes to.
///
/// [`Symbol::span`] is the canonical declaration location.  JavaScript permits the same `var` or
/// function binding to be declared more than once, however, and parser transforms can preserve
/// each occurrence at a different source anchor.  Consumers which attach semantic identity to an
/// owned syntax tree must therefore use this occurrence table instead of guessing that every
/// declaration has the canonical span.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BindingOccurrence {
    pub name: Atom,
    pub span: Span,
    pub scope: ScopeId,
    pub symbol: SymbolId,
    pub decl_kind: DeclKind,
}

#[derive(Debug)]
pub struct Reference {
    pub name: Atom,
    pub span: Span,
    pub scope: ScopeId,
    /// 解析到的符号；`None` 表示全局/未声明。
    pub resolved: Option<SymbolId>,
    pub access: ReferenceAccess,
}

/// Evaluation of an identifier occurrence; member bases and computed keys are always reads.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ReferenceAccess {
    Read,
    Write,
    ReadWrite,
}

impl ReferenceAccess {
    pub fn is_read(self) -> bool {
        matches!(self, Self::Read | Self::ReadWrite)
    }
    pub fn is_write(self) -> bool {
        matches!(self, Self::Write | Self::ReadWrite)
    }
}

/// Resolved bindings belong to exactly one immutable parser generation.
/// Equal source text or structure hashes alone do not establish symbol identity.
#[derive(Debug)]
pub struct BoundModule {
    owner: std::sync::Weak<ModuleAst>,
    model: SemanticModel,
}

impl BoundModule {
    pub fn bind(ast: &std::sync::Arc<ModuleAst>, interner: &Interner) -> Self {
        assert_eq!(ast.interner_identity(), Some(interner.identity()));
        Self {
            owner: std::sync::Arc::downgrade(ast),
            model: ast.with_ast(|program| analyze(program, interner)),
        }
    }

    pub fn model_for(&self, ast: &ModuleAst, interner: &Interner) -> Option<&SemanticModel> {
        (std::ptr::eq(self.owner.as_ptr(), ast)
            && ast.interner_identity() == Some(interner.identity()))
        .then_some(&self.model)
    }
}

/// 语义模型：作用域树 + 符号表 + 引用列表。
#[derive(Debug)]
pub struct SemanticModel {
    pub scopes: Vec<Scope>,
    pub symbols: Vec<Symbol>,
    pub binding_occurrences: Vec<BindingOccurrence>,
    pub references: Vec<Reference>,
    /// Implicit parameter-to-body-var initialization, without an evaluated source reference.
    pub parameter_copies: Vec<ParameterCopy>,
    /// Name-sensitive compatibility copy executed at a sloppy block function declaration.
    pub annex_b_copies: Vec<AnnexBCopy>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AnnexBCopy {
    pub span: Span,
    pub lexical: SymbolId,
    /// None when a non-strict SetMutableBinding creates the body binding at runtime.
    pub outer: Option<SymbolId>,
    pub target_scope: ScopeId,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ParameterCopy {
    pub parameter: SymbolId,
    pub body: SymbolId,
}

/// Original-source occurrences projected onto the same semantic symbol IDs used by compilation.
/// Erased declarations without a represented value scope remain unavailable. Type queries are
/// separate from evaluated references and retain an explicit Unavailable result when source
/// scopes are incomplete.
/// Export uses are separate from evaluated reads: exporting a live binding does not evaluate
/// its value or trigger its temporal dead zone. Only parser-owned local value exports count.
#[derive(Debug)]
pub struct SourceSemanticModel {
    pub model: SemanticModel,
    pub source_symbols: FxHashSet<SymbolId>,
    /// Symbols restored from erased declarations or source-only scopes. They have source identity
    /// for value resolution, but no executable body that rules such as Hooks can inspect.
    pub ambient_value_symbols: FxHashSet<SymbolId>,
    /// Original value declarations erased or otherwise absent from the compilation binding table.
    /// Until their complete scopes are represented, consumers must not assume these names have
    /// no value binding. Resolution applies the guard conservatively, with an exception for a
    /// separately represented local value shadowing a string ambient module declaration.
    pub incomplete_value_names: FxHashSet<Atom>,
    pub references: Vec<usize>,
    pub exports: Vec<SourceExportUse>,
    pub type_queries: Vec<SourceTypeQuery>,
}

impl SourceSemanticModel {
    /// Project source-only global ambient declarations from another file in the same lint graph.
    ///
    /// The project graph owns the cross-file name set; this method only adds synthetic ambient
    /// symbols to the current module scope and re-resolves otherwise unresolved source reads.
    /// No binding occurrence is fabricated, so declaration rules cannot report the external value
    /// as a local declaration.
    pub fn project_external_ambient_values(&mut self, names: &[String], interner: &Interner) {
        let mut projected = FxHashMap::default();
        for name in names {
            let atom = interner.intern(name);
            if self.model.scopes[0].bindings.contains_key(&atom) {
                continue;
            }
            let symbol = self.model.symbols.len() as SymbolId;
            self.model.symbols.push(Symbol {
                name: atom,
                decl_kind: DeclKind::Const,
                scope: 0,
                span: Span::DUMMY,
            });
            self.model.scopes[0].bindings.insert(atom, symbol);
            self.ambient_value_symbols.insert(symbol);
            projected.insert(atom, symbol);
        }
        if projected.is_empty() {
            return;
        }
        for index in 0..self.model.references.len() {
            let (scope, name, unresolved) = {
                let reference = &self.model.references[index];
                (
                    reference.scope,
                    reference.name,
                    reference.resolved.is_none(),
                )
            };
            if unresolved
                && let Some(symbol) = self.model.resolve_in(scope, name)
                && projected.get(&name) == Some(&symbol)
            {
                self.model.references[index].resolved = Some(symbol);
            }
        }
        for query in &mut self.type_queries {
            if query.scope.is_some()
                && !matches!(query.resolution, SourceTypeQueryResolution::Resolved(_))
                && let Some(&symbol) = projected.get(&query.name)
            {
                query.resolution = SourceTypeQueryResolution::Resolved(symbol);
            }
        }
    }
}

#[derive(Clone, Copy)]
pub struct SourceSemanticInput<'a> {
    pub identifiers: &'a [SourceIdentifier],
    pub exports: &'a [SourceExport],
    pub syntax: &'a [SourceNode],
    pub functions: &'a [SourceFunction],
    pub namespaces: &'a [SourceNamespace],
}

/// Unresolved only describes represented value environments; it is not proof of an undeclared
/// TypeScript name. Unavailable must never fall back to an identically named outer binding.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SourceTypeQueryResolution {
    Resolved(SymbolId),
    Unresolved,
    Unavailable,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SourceTypeQuery {
    pub name: Atom,
    pub span: Span,
    pub scope: Option<ScopeId>,
    pub resolution: SourceTypeQueryResolution,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SourceExportUseKind {
    Named,
    Declaration,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SourceExportUse {
    pub name: Atom,
    pub span: Span,
    pub scope: ScopeId,
    pub resolved: Option<SymbolId>,
    pub kind: SourceExportUseKind,
}

impl SemanticModel {
    /// 未解析（全局/未声明）的引用数。
    pub fn unresolved_count(&self) -> usize {
        self.references
            .iter()
            .filter(|r| r.resolved.is_none())
            .count()
    }

    /// 在 `scope` 及其祖先中查找名字对应的符号。
    pub fn resolve_in(&self, mut scope: ScopeId, name: Atom) -> Option<SymbolId> {
        loop {
            if let Some(&sym) = self.scopes[scope as usize].bindings.get(&name) {
                return Some(sym);
            }
            scope = self.scopes[scope as usize].parent?;
        }
    }
}

/// Analyze using the program's Interner, including language-defined implicit bindings.
pub fn analyze(program: &Program, interner: &Interner) -> SemanticModel {
    analyze_with_exports(program, interner, None, None, None).0
}

/// Capture source extents only for consumers building debugger scope trees.
pub fn analyze_with_regions(
    program: &Program,
    interner: &Interner,
) -> (SemanticModel, FxHashMap<ScopeId, Span>) {
    let mut regions = FxHashMap::default();
    let model = analyze_with_exports(program, interner, None, None, Some(&mut regions)).0;
    (model, regions)
}

fn analyze_with_exports(
    program: &Program,
    interner: &Interner,
    exports: Option<ExportCollector>,
    queries: Option<QueryCollector>,
    regions: Option<&mut FxHashMap<ScopeId, Span>>,
) -> (
    SemanticModel,
    Option<ExportCollector>,
    Option<QueryCollector>,
) {
    let mut r = Resolver {
        scopes: Vec::new(),
        symbols: Vec::new(),
        binding_occurrences: Vec::new(),
        binding_occurrence_keys: FxHashSet::default(),
        references: Vec::new(),
        parameter_copies: Vec::new(),
        annex_b_copies: Vec::new(),
        annex_b_targets: FxHashMap::default(),
        stack: Vec::new(),
        exports,
        queries,
        regions,
        strict: program.strict,
        arguments_name: interner.intern("arguments"),
    };
    let module = r.push_scope(ScopeKind::Module, None);
    r.stack.push(module);
    // 顶层提升。
    r.hoist(&program.body, module);
    // Lexical/module bindings are instantiated before any statement executes. Besides ordinary
    // TDZ correctness, this is required by transform-generated dormant declarations whose
    // binding deliberately affects expressions that precede the declaration node.
    r.predeclare_lexical(&program.body, module);
    r.prepare_annex_b(&program.body, module, &[]);
    for stmt in program.body.iter() {
        r.visit_statement(stmt);
    }
    r.stack.pop();
    (
        SemanticModel {
            scopes: r.scopes,
            symbols: r.symbols,
            binding_occurrences: r.binding_occurrences,
            references: r.references,
            parameter_copies: r.parameter_copies,
            annex_b_copies: r.annex_b_copies,
        },
        r.exports,
        r.queries,
    )
}

struct Resolver<'r> {
    regions: Option<&'r mut FxHashMap<ScopeId, Span>>,
    scopes: Vec<Scope>,
    symbols: Vec<Symbol>,
    binding_occurrences: Vec<BindingOccurrence>,
    binding_occurrence_keys: FxHashSet<(Atom, Span, ScopeId, SymbolId)>,
    references: Vec<Reference>,
    parameter_copies: Vec<ParameterCopy>,
    annex_b_copies: Vec<AnnexBCopy>,
    annex_b_targets: FxHashMap<Span, (ScopeId, Option<SymbolId>)>,
    stack: Vec<ScopeId>,
    exports: Option<ExportCollector>,
    queries: Option<QueryCollector>,
    strict: bool,
    arguments_name: Atom,
}

impl Resolver<'_> {
    fn cur_scope(&self) -> ScopeId {
        *self.stack.last().unwrap()
    }

    fn push_scope(&mut self, kind: ScopeKind, parent: Option<ScopeId>) -> ScopeId {
        let id = self.scopes.len() as ScopeId;
        self.scopes.push(Scope {
            kind,
            parent,
            bindings: FxHashMap::default(),
        });
        id
    }

    fn enter(&mut self, kind: ScopeKind) -> ScopeId {
        let parent = self.cur_scope();
        let id = self.push_scope(kind, Some(parent));
        self.stack.push(id);
        id
    }

    fn exit(&mut self) {
        self.stack.pop();
    }

    fn source_region(&mut self, span: Span) {
        let scope = self.cur_scope();
        if let Some(regions) = &mut self.regions {
            regions.entry(scope).or_insert(span);
        }
        let depth = self.stack.len();
        if let Some(queries) = &mut self.queries {
            queries.region(span, scope, depth);
        }
    }

    fn source_function_region(&mut self, span: Span, separate_body: bool, is_arrow: bool) {
        let scope = self.cur_scope();
        if let Some(regions) = &mut self.regions {
            regions.insert(scope, span);
        }
        let depth = self.stack.len();
        if let Some(queries) = &mut self.queries {
            queries.function(span, scope, depth, separate_body, is_arrow);
        }
    }

    /// 最近的函数/模块作用域（var 提升目标）。
    fn nearest_var_scope(&self) -> ScopeId {
        for &s in self.stack.iter().rev() {
            if matches!(
                self.scopes[s as usize].kind,
                ScopeKind::Function
                    | ScopeKind::FunctionBody
                    | ScopeKind::Module
                    | ScopeKind::StaticBlock
            ) {
                return s;
            }
        }
        self.stack[0]
    }

    fn declare(&mut self, scope: ScopeId, name: Atom, decl_kind: DeclKind, span: Span) -> SymbolId {
        // 已存在同名绑定（如 var 重复声明）时复用，避免重复。
        let symbol = if let Some(&existing) = self.scopes[scope as usize].bindings.get(&name)
            && (self.symbols[existing as usize].decl_kind == decl_kind
                || matches!(
                    (self.symbols[existing as usize].decl_kind, decl_kind),
                    (DeclKind::Var, DeclKind::Function)
                        | (DeclKind::Function, DeclKind::Var)
                        | (DeclKind::Param, DeclKind::Var | DeclKind::Function)
                        | (DeclKind::Arguments, DeclKind::Var | DeclKind::Function)
                )) {
            existing
        } else {
            let id = self.symbols.len() as SymbolId;
            self.symbols.push(Symbol {
                name,
                decl_kind,
                scope,
                span,
            });
            self.scopes[scope as usize].bindings.insert(name, id);
            id
        };
        if self
            .binding_occurrence_keys
            .insert((name, span, scope, symbol))
        {
            self.binding_occurrences.push(BindingOccurrence {
                name,
                span,
                scope,
                symbol,
                decl_kind,
            });
        }
        symbol
    }

    fn reference(&mut self, name: Atom, span: Span) {
        self.reference_access(name, span, ReferenceAccess::Read);
    }

    fn reference_access(&mut self, name: Atom, span: Span, access: ReferenceAccess) {
        let scope = self.cur_scope();
        if let Some(exports) = &mut self.exports
            && exports.is_named(span, name)
        {
            exports.record(Ident::new(span, name), scope, SourceExportUseKind::Named);
        }
        let resolved = SemanticModel::resolve_in_impl(&self.scopes, scope, name);
        self.references.push(Reference {
            access,
            name,
            span,
            scope,
            resolved,
        });
    }

    // ==================================================================
    // 提升（hoisting）：把 var / function 声明预绑定到目标作用域
    // ==================================================================

    /// 在 `func_scope` 上提升语句列表里的 var（穿透块，不穿透函数）与 function 声明（当前块）。
    fn hoist(&mut self, stmts: &AVec<Statement>, func_scope: ScopeId) {
        for stmt in stmts.iter() {
            self.hoist_stmt(stmt, func_scope, true);
        }
    }

    fn hoist_nested(&mut self, stmts: &[Statement], func_scope: ScopeId) {
        for stmt in stmts {
            self.hoist_stmt(stmt, func_scope, false);
        }
    }

    fn prepare_annex_b(
        &mut self,
        statements: &[Statement],
        scope: ScopeId,
        parameters: &[Pattern],
    ) {
        if self.strict {
            return;
        }
        for id in annex_b::candidates(statements, parameters) {
            let existing = self.scopes[scope as usize].bindings.get(&id.name).copied();
            let dynamic_arguments = id.name == self.arguments_name
                && self.scopes[scope as usize].kind == ScopeKind::FunctionBody;
            let outer = if let Some(existing) = existing {
                Some(existing)
            } else if dynamic_arguments {
                None
            } else {
                let symbol = self.symbols.len() as SymbolId;
                self.symbols.push(Symbol {
                    name: id.name,
                    decl_kind: DeclKind::Var,
                    scope,
                    span: Span::DUMMY,
                });
                self.scopes[scope as usize].bindings.insert(id.name, symbol);
                Some(symbol)
            };
            self.annex_b_targets.insert(id.span, (scope, outer));
        }
    }

    fn visit_if_arm(&mut self, statement: &Statement) {
        if !self.strict
            && let Statement::FunctionDeclaration(function) = statement
            && !function.is_async
            && !function.is_generator
        {
            let scope = self.enter(ScopeKind::Block);
            self.source_region(function.span);
            self.predeclare_statement_lexical(statement, scope);
            self.visit_statement(statement);
            self.exit();
        } else {
            self.visit_statement(statement);
        }
    }

    fn hoist_stmt(&mut self, stmt: &Statement, func_scope: ScopeId, functions: bool) {
        match stmt {
            Statement::VariableDeclaration(d) if d.kind == VarKind::Var => {
                for decl in d.declarations.iter() {
                    self.declare_pattern(func_scope, &decl.id, DeclKind::Var);
                }
            }
            Statement::FunctionDeclaration(f) if functions => {
                if let Some(id) = f.id {
                    self.declare(func_scope, id.name, DeclKind::Function, id.span);
                }
            }
            // var 穿透以下控制流结构（但不穿透嵌套函数/类）。
            Statement::Block(b) => self.hoist_nested(&b.body, func_scope),
            Statement::If(s) => {
                self.hoist_stmt(&s.consequent, func_scope, false);
                if let Some(a) = &s.alternate {
                    self.hoist_stmt(a, func_scope, false);
                }
            }
            Statement::For(s) => {
                if let Some(ForInit::Variable(d)) = &s.init
                    && d.kind == VarKind::Var
                {
                    for decl in d.declarations.iter() {
                        self.declare_pattern(func_scope, &decl.id, DeclKind::Var);
                    }
                }
                self.hoist_stmt(&s.body, func_scope, false);
            }
            Statement::ForIn(s) => self.hoist_for_left(&s.left, &s.body, func_scope),
            Statement::ForOf(s) => self.hoist_for_left(&s.left, &s.body, func_scope),
            Statement::While(s) => self.hoist_stmt(&s.body, func_scope, false),
            Statement::DoWhile(s) => self.hoist_stmt(&s.body, func_scope, false),
            Statement::Switch(s) => {
                for case in s.cases.iter() {
                    self.hoist_nested(&case.consequent, func_scope);
                }
            }
            Statement::Try(s) => {
                self.hoist_nested(&s.block.body, func_scope);
                if let Some(h) = &s.handler {
                    self.hoist_nested(&h.body.body, func_scope);
                }
                if let Some(f) = &s.finalizer {
                    self.hoist_nested(&f.body, func_scope);
                }
            }
            Statement::Labeled(s) => self.hoist_stmt(&s.body, func_scope, !self.strict),
            // `export function/var …`：把被包裹声明按同规则提升到 enclosing scope（否则 export 函数名
            // 只落在 own scope，兄弟 export 函数 mangle 时同名碰撞）。const/let 不提升（visit 时声明）。
            Statement::ExportNamed(s) => {
                if let Some(d) = &s.declaration {
                    self.hoist_stmt(d, func_scope, functions);
                }
            }
            // `export default function foo`：foo 是模块作用域的提升声明（供内部/导出引用一致解析）。
            Statement::ExportDefault(s) => {
                if let ExportDefaultKind::Function(f) = &s.declaration
                    && let Some(id) = f.id
                {
                    self.declare(func_scope, id.name, DeclKind::Function, id.span);
                }
            }
            _ => {}
        }
    }

    fn hoist_for_left(&mut self, left: &ForLeft, body: &Statement, func_scope: ScopeId) {
        if let ForLeft::Variable(d) = left
            && d.kind == VarKind::Var
        {
            for decl in d.declarations.iter() {
                self.declare_pattern(func_scope, &decl.id, DeclKind::Var);
            }
        }
        self.hoist_stmt(body, func_scope, false);
    }

    /// Predeclare direct lexical bindings for one statement list.
    ///
    /// ECMAScript creates `let`/`const`/`class`/`using` and import bindings when entering their
    /// scope, not when execution reaches the declaration. Keeping this phase separate from
    /// [`Self::hoist`] is useful: these bindings resolve earlier references, but retain TDZ
    /// runtime behavior and must never be treated as `var`/function declarations.
    fn predeclare_lexical(&mut self, stmts: &[Statement], scope: ScopeId) {
        for statement in stmts {
            self.predeclare_statement_lexical(statement, scope);
        }
    }

    fn predeclare_statement_lexical(&mut self, statement: &Statement, scope: ScopeId) {
        match statement {
            Statement::FunctionDeclaration(function) => {
                if let Some(id) = function.id {
                    self.declare(scope, id.name, DeclKind::Function, id.span);
                }
            }
            Statement::VariableDeclaration(declaration) if declaration.kind != VarKind::Var => {
                let kind = match declaration.kind {
                    VarKind::Let => DeclKind::Let,
                    VarKind::Const => DeclKind::Const,
                    VarKind::Using | VarKind::AwaitUsing => DeclKind::Using,
                    VarKind::Var => unreachable!("var was excluded by the match guard"),
                };
                for declarator in declaration.declarations.iter() {
                    self.declare_pattern(scope, &declarator.id, kind);
                }
            }
            Statement::ClassDeclaration(class) => {
                if let Some(id) = class.id {
                    self.declare(scope, id.name, DeclKind::Class, id.span);
                }
            }
            Statement::Import(declaration) => {
                for specifier in declaration.specifiers.iter() {
                    let local = match specifier {
                        ImportSpecifier::Named { local, .. }
                        | ImportSpecifier::Default { local, .. }
                        | ImportSpecifier::Namespace { local, .. } => local,
                    };
                    self.declare(scope, local.name, DeclKind::Import, local.span);
                }
            }
            Statement::ExportNamed(export) => {
                if let Some(declaration) = &export.declaration {
                    self.predeclare_statement_lexical(declaration, scope);
                }
            }
            Statement::ExportDefault(export) => {
                if let ExportDefaultKind::Class(class) = export.declaration
                    && let Some(id) = class.id
                {
                    self.declare(scope, id.name, DeclKind::Class, id.span);
                }
            }
            _ => {}
        }
    }

    // ==================================================================
    // 绑定模式
    // ==================================================================

    fn declare_pattern(&mut self, scope: ScopeId, pat: &Pattern, kind: DeclKind) {
        match pat {
            Pattern::Ident(id) => {
                self.declare(scope, id.name, kind, id.span);
            }
            Pattern::Array(a) => {
                for el in a.elements.iter().flatten() {
                    self.declare_pattern(scope, el, kind);
                }
            }
            Pattern::Object(o) => {
                for p in o.properties.iter() {
                    self.declare_pattern(scope, &p.value, kind);
                }
                if let Some(rest) = &o.rest {
                    self.declare_pattern(scope, &rest.argument, kind);
                }
            }
            Pattern::Assignment(a) => self.declare_pattern(scope, &a.left, kind),
            Pattern::Rest(r) => self.declare_pattern(scope, &r.argument, kind),
        }
    }

    /// 参数模式里的默认值表达式需要在函数作用域内解析引用。
    fn visit_pattern_defaults(&mut self, pat: &Pattern) {
        match pat {
            Pattern::Ident(_) => {}
            Pattern::Array(a) => {
                for el in a.elements.iter().flatten() {
                    self.visit_pattern_defaults(el);
                }
            }
            Pattern::Object(o) => {
                for p in o.properties.iter() {
                    if let PropertyKey::Computed(e) = &p.key {
                        self.visit_expression(e);
                    }
                    self.visit_pattern_defaults(&p.value);
                }
                if let Some(rest) = &o.rest {
                    self.visit_pattern_defaults(&rest.argument);
                }
            }
            Pattern::Assignment(a) => {
                self.visit_pattern_defaults(&a.left);
                self.visit_expression(&a.right);
            }
            Pattern::Rest(r) => self.visit_pattern_defaults(&r.argument),
        }
    }

    // ==================================================================
    // 遍历
    // ==================================================================

    fn visit_statement(&mut self, stmt: &Statement) {
        if self
            .exports
            .as_ref()
            .is_some_and(|exports| exports.is_declaration(stmt.span()))
        {
            match stmt {
                Statement::VariableDeclaration(declaration) => {
                    let scope = if declaration.kind == VarKind::Var {
                        self.nearest_var_scope()
                    } else {
                        self.cur_scope()
                    };
                    for declarator in &declaration.declarations {
                        self.export_pattern(&declarator.id, scope);
                    }
                }
                Statement::FunctionDeclaration(function) => {
                    if let Some(id) = function.id {
                        self.export_binding(id, self.cur_scope());
                    }
                }
                Statement::ClassDeclaration(class) => {
                    if let Some(id) = class.id {
                        self.export_binding(id, self.cur_scope());
                    }
                }
                _ => {}
            }
        }
        match stmt {
            Statement::VariableDeclaration(d) => {
                let scope = if d.kind == VarKind::Var {
                    self.nearest_var_scope()
                } else {
                    self.cur_scope()
                };
                for decl in d.declarations.iter() {
                    // let/const 在当前作用域绑定（var 已在 hoist 阶段绑定，这里重复 declare 会命中复用）。
                    let kind = match d.kind {
                        VarKind::Var => DeclKind::Var,
                        VarKind::Let => DeclKind::Let,
                        VarKind::Const => DeclKind::Const,
                        VarKind::Using | VarKind::AwaitUsing => DeclKind::Using,
                    };
                    self.declare_pattern(scope, &decl.id, kind);
                    // 默认值/computed key 里的引用。
                    self.visit_pattern_defaults(&decl.id);
                    if let Some(init) = &decl.init {
                        self.visit_expression(init);
                    }
                }
            }
            // 函数声明：名字已由外层 hoist 声明在 enclosing scope → 传 true 跳过 own-scope 重复声明。
            Statement::FunctionDeclaration(f) => {
                if let Some(id) = f.id
                    && let Some(&(target_scope, outer)) = self.annex_b_targets.get(&id.span)
                    && let Some(&lexical) = self.scopes[self.cur_scope() as usize]
                        .bindings
                        .get(&id.name)
                {
                    self.annex_b_copies.push(AnnexBCopy {
                        span: f.span,
                        lexical,
                        outer,
                        target_scope,
                    });
                }
                self.visit_function(f, true);
            }
            Statement::ClassDeclaration(c) => {
                if let Some(id) = c.id {
                    self.declare(self.cur_scope(), id.name, DeclKind::Class, id.span);
                }
                self.visit_class(c, false);
            }
            Statement::Block(b) => {
                let scope = self.enter(ScopeKind::Block);
                self.source_region(b.span);
                self.predeclare_lexical(&b.body, scope);
                for s in b.body.iter() {
                    self.visit_statement(s);
                }
                self.exit();
            }
            Statement::Expression(e) => self.visit_expression(&e.expression),
            Statement::If(s) => {
                self.visit_expression(&s.test);
                self.visit_if_arm(&s.consequent);
                if let Some(a) = &s.alternate {
                    self.visit_if_arm(a);
                }
            }
            Statement::For(s) => {
                self.enter(ScopeKind::Block);
                self.source_region(s.span);
                if let Some(init) = &s.init {
                    match init {
                        ForInit::Variable(d) => {
                            self.visit_statement(&Statement::VariableDeclaration(d))
                        }
                        ForInit::Expression(e) => self.visit_expression(e),
                    }
                }
                if let Some(t) = &s.test {
                    self.visit_expression(t);
                }
                if let Some(u) = &s.update {
                    self.visit_expression(u);
                }
                self.visit_statement(&s.body);
                self.exit();
            }
            Statement::ForIn(s) => self.visit_for_in_of(s.span, &s.left, &s.right, &s.body),
            Statement::ForOf(s) => self.visit_for_in_of(s.span, &s.left, &s.right, &s.body),
            Statement::While(s) => {
                self.visit_expression(&s.test);
                self.visit_statement(&s.body);
            }
            Statement::DoWhile(s) => {
                self.visit_statement(&s.body);
                self.visit_expression(&s.test);
            }
            Statement::Switch(s) => {
                self.visit_expression(&s.discriminant);
                let scope = self.enter(ScopeKind::Block);
                if let Some(case) = s.cases.first() {
                    self.source_region(Span::new(case.span.lo, s.span.hi));
                }
                for case in s.cases.iter() {
                    self.predeclare_lexical(&case.consequent, scope);
                }
                for case in s.cases.iter() {
                    if let Some(t) = &case.test {
                        self.visit_expression(t);
                    }
                    for st in case.consequent.iter() {
                        self.visit_statement(st);
                    }
                }
                self.exit();
            }
            Statement::Return(s) => {
                if let Some(a) = &s.argument {
                    self.visit_expression(a);
                }
            }
            Statement::Throw(s) => self.visit_expression(&s.argument),
            Statement::Try(s) => {
                let scope = self.enter(ScopeKind::Block);
                self.source_region(s.block.span);
                self.predeclare_lexical(&s.block.body, scope);
                for st in s.block.body.iter() {
                    self.visit_statement(st);
                }
                self.exit();
                if let Some(h) = &s.handler {
                    self.enter(ScopeKind::Catch);
                    self.source_region(h.span);
                    // The parser-owned JsBlock for a catch body is the source container that
                    // erased declarations inhabit. Keep the catch region for parameter facts,
                    // and attach the exact body span so source projection can reuse this scope.
                    self.source_region(h.body.span);
                    if let Some(p) = &h.param {
                        self.declare_pattern(self.cur_scope(), p, DeclKind::CatchParam);
                        self.visit_pattern_defaults(p);
                    }
                    self.predeclare_lexical(&h.body.body, self.cur_scope());
                    for st in h.body.body.iter() {
                        self.visit_statement(st);
                    }
                    self.exit();
                }
                if let Some(f) = &s.finalizer {
                    let scope = self.enter(ScopeKind::Block);
                    self.source_region(f.span);
                    self.predeclare_lexical(&f.body, scope);
                    for st in f.body.iter() {
                        self.visit_statement(st);
                    }
                    self.exit();
                }
            }
            Statement::Labeled(s) => self.visit_statement(&s.body),
            Statement::With(s) => {
                self.visit_expression(&s.object);
                self.visit_statement(&s.body);
            }
            Statement::ExportNamed(s) => {
                let scope = self.cur_scope();
                if s.source.is_none()
                    && let Some(exports) = &mut self.exports
                {
                    for specifier in &s.specifiers {
                        if let ModuleExportName::Ident(id) = specifier.local
                            && exports.is_named(id.span, id.name)
                        {
                            exports.record(id, scope, SourceExportUseKind::Named);
                        }
                    }
                }
                if let Some(d) = &s.declaration {
                    self.visit_statement(d);
                }
            }
            Statement::ExportDefault(s) => {
                if self
                    .exports
                    .as_ref()
                    .is_some_and(|exports| exports.is_default(s.span))
                {
                    let id = match s.declaration {
                        ExportDefaultKind::Function(function) => function.id,
                        ExportDefaultKind::Class(class) => class.id,
                        _ => None,
                    };
                    if let Some(id) = id {
                        self.export_binding(id, self.cur_scope());
                    }
                }
                match s.declaration {
                    // 默认导出的命名函数：名字已由 hoist 提升到模块作用域 → true 跳过 own-scope 重复声明。
                    ExportDefaultKind::Function(f) => self.visit_function(f, true),
                    ExportDefaultKind::Class(c) => self.visit_class(c, false),
                    ExportDefaultKind::Expression(e) => self.visit_expression(&e),
                }
            }
            Statement::Import(d) => {
                for spec in d.specifiers.iter() {
                    let (span, name) = match spec {
                        ImportSpecifier::Named { local, .. }
                        | ImportSpecifier::Default { local, .. }
                        | ImportSpecifier::Namespace { local, .. } => (local.span, local.name),
                    };
                    self.declare(self.cur_scope(), name, DeclKind::Import, span);
                }
            }
            Statement::Empty(_)
            | Statement::Debugger(_)
            | Statement::Break(_)
            | Statement::Continue(_)
            | Statement::ExportAll(_) => {}
        }
    }

    fn visit_for_in_of(
        &mut self,
        span: Span,
        left: &ForLeft,
        right: &Expression,
        body: &Statement,
    ) {
        self.enter(ScopeKind::Block);
        self.source_region(span);
        match left {
            ForLeft::Variable(d) => self.visit_statement(&Statement::VariableDeclaration(d)),
            ForLeft::Target(e) => self.visit_assignment_target(e, ReferenceAccess::Write),
        }
        self.visit_expression(right);
        self.visit_statement(body);
        self.exit();
    }

    fn export_binding(&mut self, id: Ident, scope: ScopeId) {
        if let Some(exports) = &mut self.exports {
            exports.record(id, scope, SourceExportUseKind::Declaration);
        }
    }

    fn export_pattern(&mut self, pattern: &Pattern, scope: ScopeId) {
        match pattern {
            Pattern::Ident(id) => self.export_binding(**id, scope),
            Pattern::Array(array) => {
                for pattern in array.elements.iter().flatten() {
                    self.export_pattern(pattern, scope);
                }
            }
            Pattern::Object(object) => {
                for property in &object.properties {
                    self.export_pattern(&property.value, scope);
                }
                if let Some(rest) = object.rest {
                    self.export_pattern(&rest.argument, scope);
                }
            }
            Pattern::Assignment(assignment) => self.export_pattern(&assignment.left, scope),
            Pattern::Rest(rest) => self.export_pattern(&rest.argument, scope),
        }
    }

    /// `name_hoisted`：函数**声明**的名字已由外层 `hoist` 声明在 enclosing scope（true）——此时**不得**
    /// 在函数自身作用域再声明一次，否则各函数自作用域名字计数各自从 0 → mangle 时兄弟函数同名碰撞
    /// （`function a`/`function a`）。具名函数表达式拥有参数环境外侧的自引用名字环境。
    fn visit_function(&mut self, f: &Function, name_hoisted: bool) {
        let saved_strict = self.strict;
        self.strict |= f.body.is_some_and(|body| body.strict);
        let name_environment = f.id.is_some() && !name_hoisted;
        if let Some(id) = f.id
            && !name_hoisted
        {
            let scope = self.enter(ScopeKind::FunctionName);
            self.declare(scope, id.name, DeclKind::Function, id.span);
        }
        self.enter(ScopeKind::Function);
        let fscope = self.cur_scope();
        for p in f.params.iter() {
            self.declare_pattern(fscope, p, DeclKind::Param);
        }
        let separate_body = f.params.iter().any(parameter_contains_expression);
        self.source_function_region(f.span, separate_body, false);
        let arguments_name = self.arguments_name;
        let arguments_shadowed = !separate_body
            && f.body.is_some_and(|body| {
                body.statements.iter().any(|statement| match statement {
                    Statement::FunctionDeclaration(function) => {
                        function.id.is_some_and(|id| id.name == arguments_name)
                    }
                    Statement::ClassDeclaration(class) => {
                        class.id.is_some_and(|id| id.name == arguments_name)
                    }
                    Statement::VariableDeclaration(declaration)
                        if declaration.kind != VarKind::Var =>
                    {
                        declaration
                            .declarations
                            .iter()
                            .any(|declaration| pattern_binds_name(&declaration.id, arguments_name))
                    }
                    _ => false,
                })
            });
        if !self.scopes[fscope as usize]
            .bindings
            .contains_key(&arguments_name)
            && !arguments_shadowed
        {
            let symbol = self.symbols.len() as SymbolId;
            self.symbols.push(Symbol {
                name: arguments_name,
                decl_kind: DeclKind::Arguments,
                scope: fscope,
                span: Span::DUMMY,
            });
            self.scopes[fscope as usize]
                .bindings
                .insert(arguments_name, symbol);
        }
        for p in f.params.iter() {
            self.visit_pattern_defaults(p);
        }
        if let Some(body) = f.body {
            let body_scope = if separate_body {
                self.enter(ScopeKind::FunctionBody)
            } else {
                fscope
            };
            self.source_region(body.span);
            let first_binding = self.binding_occurrences.len();
            self.hoist(&body.statements, body_scope);
            if separate_body {
                self.record_parameter_copies(fscope, body_scope, first_binding);
            }
            self.predeclare_lexical(&body.statements, body_scope);
            self.prepare_annex_b(&body.statements, body_scope, &f.params);
            for st in body.statements.iter() {
                self.visit_statement(st);
            }
            if separate_body {
                self.exit();
            }
        }
        self.exit();
        if name_environment {
            self.exit();
        }
        self.strict = saved_strict;
    }

    fn record_parameter_copies(
        &mut self,
        parameters: ScopeId,
        body: ScopeId,
        first_binding: usize,
    ) {
        let functions = self.binding_occurrences[first_binding..]
            .iter()
            .filter(|binding| binding.scope == body && binding.decl_kind == DeclKind::Function)
            .map(|binding| binding.name)
            .collect::<FxHashSet<_>>();
        let mut copies = self.scopes[body as usize]
            .bindings
            .iter()
            .filter_map(|(name, &symbol)| {
                if functions.contains(name) {
                    return None;
                }
                let parameter = *self.scopes[parameters as usize].bindings.get(name)?;
                matches!(
                    self.symbols[parameter as usize].decl_kind,
                    DeclKind::Param | DeclKind::Arguments
                )
                .then_some(ParameterCopy {
                    parameter,
                    body: symbol,
                })
            })
            .collect::<Vec<_>>();
        copies.sort_by_key(|copy| (copy.parameter, copy.body));
        self.parameter_copies.extend(copies);
    }

    fn visit_class(&mut self, c: &Class, expression: bool) {
        // 装饰器表达式是真实运行时引用，必须计入作用域分析——否则 mangler 重命名被引用的
        // 装饰器函数后，装饰器处仍写旧名（ReferenceError），tree-shaking 也会误删它们。
        for d in c.decorators.iter() {
            self.visit_expression(d);
        }
        let saved_strict = self.strict;
        self.strict = true;
        if expression {
            let scope = self.enter(ScopeKind::Block);
            self.source_region(Span::new(
                c.id.map_or(c.span.lo, |id| id.span.lo),
                c.span.hi,
            ));
            if let Some(id) = c.id {
                self.declare(scope, id.name, DeclKind::Class, id.span);
            }
        }
        if let Some(sc) = &c.super_class {
            self.visit_expression(sc);
        }
        for member in c.body.iter() {
            match member {
                ClassMember::Method(m) => {
                    for d in m.decorators.iter() {
                        self.visit_expression(d);
                    }
                    if let PropertyKey::Computed(e) = &m.key {
                        self.visit_expression(e);
                    }
                    // 方法：其函数无独立声明名进入 enclosing，own-scope 处理即可。
                    self.visit_function(m.value, false);
                }
                ClassMember::Property(p) => {
                    for d in p.decorators.iter() {
                        self.visit_expression(d);
                    }
                    if let PropertyKey::Computed(e) = &p.key {
                        self.visit_expression(e);
                    }
                    if let Some(v) = &p.value {
                        self.visit_expression(v);
                    }
                }
                ClassMember::StaticBlock(b) => {
                    let scope = self.enter(ScopeKind::StaticBlock);
                    self.source_region(b.span);
                    self.hoist(&b.body, scope);
                    self.predeclare_lexical(&b.body, scope);
                    for st in b.body.iter() {
                        self.visit_statement(st);
                    }
                    self.exit();
                }
            }
        }
        if expression {
            self.exit();
        }
        self.strict = saved_strict;
    }

    fn visit_expression(&mut self, expr: &Expression) {
        match expr {
            Expression::Identifier(id) => self.reference(id.name, id.span),
            Expression::NumberLiteral(_)
            | Expression::StringLiteral(_)
            | Expression::BooleanLiteral(_)
            | Expression::NullLiteral(_)
            | Expression::BigIntLiteral(_)
            | Expression::RegExpLiteral(_)
            | Expression::This(_)
            | Expression::Super(_)
            | Expression::MetaProperty(_) => {}
            Expression::TemplateLiteral(t) => {
                for e in t.expressions.iter() {
                    self.visit_expression(e);
                }
            }
            Expression::Array(a) => {
                for el in a.elements.iter().flatten() {
                    self.visit_expression(el);
                }
            }
            Expression::Object(o) => {
                for m in o.properties.iter() {
                    match m {
                        ObjectMember::Property(p) => {
                            if let PropertyKey::Computed(e) = &p.key {
                                self.visit_expression(e);
                            }
                            self.visit_expression(&p.value);
                        }
                        ObjectMember::Spread(s) => self.visit_expression(&s.argument),
                    }
                }
            }
            // 具名函数表达式：名字仅在函数自身作用域可见（供自引用）→ false，own-scope 声明。
            Expression::Function(f) => self.visit_function(f, false),
            Expression::Arrow(a) => {
                let saved_strict = self.strict;
                self.strict |= matches!(a.body, ArrowBody::Block(body) if body.strict);
                self.enter(ScopeKind::Function);
                let fscope = self.cur_scope();
                for p in a.params.iter() {
                    self.declare_pattern(fscope, p, DeclKind::Param);
                }
                for p in a.params.iter() {
                    self.visit_pattern_defaults(p);
                }
                let separate_body = a.params.iter().any(parameter_contains_expression);
                self.source_function_region(a.span, separate_body, true);
                let body_scope = if separate_body {
                    self.enter(ScopeKind::FunctionBody)
                } else {
                    fscope
                };
                match a.body {
                    ArrowBody::Block(b) => {
                        self.source_region(b.span);
                        let first_binding = self.binding_occurrences.len();
                        self.hoist(&b.statements, body_scope);
                        if separate_body {
                            self.record_parameter_copies(fscope, body_scope, first_binding);
                        }
                        self.predeclare_lexical(&b.statements, body_scope);
                        self.prepare_annex_b(&b.statements, body_scope, &a.params);
                        for st in b.statements.iter() {
                            self.visit_statement(st);
                        }
                    }
                    ArrowBody::Expression(e) => self.visit_expression(&e),
                }
                if separate_body {
                    self.exit();
                }
                self.exit();
                self.strict = saved_strict;
            }
            Expression::Class(c) => self.visit_class(c, true),
            Expression::Unary(u) => self.visit_expression(&u.argument),
            Expression::Update(u) => {
                self.visit_assignment_target(&u.argument, ReferenceAccess::ReadWrite)
            }
            Expression::Binary(b) => {
                self.visit_expression(&b.left);
                self.visit_expression(&b.right);
            }
            Expression::PrivateIn(p) => self.visit_expression(&p.right),
            Expression::Logical(l) => {
                self.visit_expression(&l.left);
                self.visit_expression(&l.right);
            }
            Expression::Assignment(a) => {
                self.visit_assignment_target(
                    &a.left,
                    if a.operator == AssignmentOperator::Assign {
                        ReferenceAccess::Write
                    } else {
                        ReferenceAccess::ReadWrite
                    },
                );
                self.visit_expression(&a.right);
            }
            Expression::Conditional(c) => {
                self.visit_expression(&c.test);
                self.visit_expression(&c.consequent);
                self.visit_expression(&c.alternate);
            }
            Expression::Jsx(e) => {
                self.visit_expression(&e.tag);
                self.visit_expression(&e.props);
                for child in &e.children {
                    self.visit_expression(child);
                }
            }
            Expression::Call(c) => {
                self.visit_expression(&c.callee);
                for arg in c.arguments.iter() {
                    self.visit_expression(arg);
                }
            }
            Expression::New(n) => {
                self.visit_expression(&n.callee);
                for arg in n.arguments.iter() {
                    self.visit_expression(arg);
                }
            }
            Expression::Member(m) => {
                self.visit_expression(&m.object);
                if let MemberProperty::Computed(e) = &m.property {
                    self.visit_expression(e);
                }
            }
            Expression::Sequence(s) => {
                for e in s.expressions.iter() {
                    self.visit_expression(e);
                }
            }
            Expression::TaggedTemplate(t) => {
                self.visit_expression(&t.tag);
                for e in t.quasi.expressions.iter() {
                    self.visit_expression(e);
                }
            }
            Expression::Spread(s) => self.visit_expression(&s.argument),
            Expression::Await(a) => self.visit_expression(&a.argument),
            Expression::Yield(y) => {
                if let Some(a) = &y.argument {
                    self.visit_expression(a);
                }
            }
            Expression::Import(i) => {
                self.visit_expression(&i.source);
                if let Some(o) = &i.options {
                    self.visit_expression(o);
                }
            }
        }
    }

    fn visit_assignment_target(&mut self, target: &Expression, access: ReferenceAccess) {
        match target {
            Expression::Identifier(identifier) => {
                self.reference_access(identifier.name, identifier.span, access)
            }
            Expression::Member(member) => {
                self.visit_expression(&member.object);
                if let MemberProperty::Computed(key) = &member.property {
                    self.visit_expression(key);
                }
            }
            Expression::Array(array) => {
                for element in array.elements.iter().flatten() {
                    self.visit_assignment_target(element, access);
                }
            }
            Expression::Object(object) => {
                for member in &object.properties {
                    match member {
                        ObjectMember::Property(property) => {
                            if let PropertyKey::Computed(key) = &property.key {
                                self.visit_expression(key);
                            }
                            self.visit_assignment_target(&property.value, access);
                        }
                        ObjectMember::Spread(spread) => {
                            self.visit_assignment_target(&spread.argument, access)
                        }
                    }
                }
            }
            Expression::Spread(spread) => self.visit_assignment_target(&spread.argument, access),
            Expression::Assignment(default) if default.operator == AssignmentOperator::Assign => {
                self.visit_assignment_target(&default.left, access);
                self.visit_expression(&default.right);
            }
            // Invalid/recovered assignment shapes retain the old traversal, without inventing
            // writes to expression operands that are only evaluated.
            _ => self.visit_expression(target),
        }
    }
}

impl SemanticModel {
    fn resolve_in_impl(scopes: &[Scope], mut scope: ScopeId, name: Atom) -> Option<SymbolId> {
        loop {
            if let Some(&sym) = scopes[scope as usize].bindings.get(&name) {
                return Some(sym);
            }
            scope = scopes[scope as usize].parent?;
        }
    }
}
