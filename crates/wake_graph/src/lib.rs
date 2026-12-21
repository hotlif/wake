//! # wake_graph — 模块图分析：符号级 Tree Shaking（DESIGN §5.3）
//!
//! Tree Shaking v1（PLAN §6.6）：**跨模块导出可达性**——从入口出发，计算每个模块「哪些导出
//! 名被别的模块真正 import」，未被任何可达模块使用的导出交给 codegen 移除。
//!
//! 保守而安全的取舍（第一版）：
//! - 入口模块 → **全部导出保留**（它是 bundle 的公共面）；
//! - `import * as ns` / 动态 `import()` / `require()` / `export *` → 目标模块**全部导出视为已用**；
//! - `import { a, b }` → 用 `{a, b}`；`import D` → 用 `default`；`import "x"`（仅副作用）→ 用空集
//!   （模块仍进图运行，只是它的未用导出可被剪）；
//! - `export { a } from 'm'` / re-export → 保守地把 `a` 记为 m 的已用导出（不做跨链传播）。
//!
//! 「移除」的**安全性**由 codegen 侧兜底：只移除「外部未用 + 模块内也未引用 + 无副作用」的
//! 导出声明；否则仅移除 `exports.x = ...` 绑定行（永远安全）。模块的顶层副作用语句一律保留。

use wake_common::{Atom, FxHashMap, FxHashSet, Interner, JsAtom};
use wake_ecma_ast::{
    ExportDefaultKind, Expression, ImportSpecifier, ModuleExportName, Pattern, Program, Statement,
    Visit, walk_expression,
};

/// 一个模块对某个 import/export-from 说明符的使用方式。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ImportUse {
    /// 具名使用（`default` 以字符串 `"default"` 表示）。
    Names(Vec<String>),
    /// 整体使用（namespace / 动态 import / require）——不可 shake。
    All,
    /// `export * from 'm'` re-export 全量——仅当下游消费本模块导出时才传播至目标。
    ReexportAll,
}

// CompilerBackend diagnoses non-UTF-8 requests before the module graph is built. Direct AST
// analysis can only omit such a source fact; it must never invent a scalar-string identity.
fn utf8_module_source(interner: &Interner, source: JsAtom) -> Option<String> {
    interner.resolve_js(source).as_str().map(str::to_owned)
}

/// 一个模块的已用导出集合。
#[derive(Debug, Clone, Default, PartialEq)]
pub enum Used {
    /// 尚无已知使用（初值）。
    #[default]
    None,
    /// 仅这些具名导出被使用。
    Names(FxHashSet<String>),
    /// 全部导出被使用——不 shake。
    All,
}

impl Used {
    /// 合并一条使用记录。`All` 吸收一切。
    pub fn merge(&mut self, u: &ImportUse) {
        match (&mut *self, u) {
            (Used::All, _) => {}
            (_, ImportUse::All | ImportUse::ReexportAll) => *self = Used::All,
            (Used::None, ImportUse::Names(ns)) => {
                *self = Used::Names(ns.iter().cloned().collect());
            }
            (Used::Names(set), ImportUse::Names(ns)) => {
                set.extend(ns.iter().cloned());
            }
        }
    }

    /// 转成传给 codegen 的「保留导出名」列表：
    /// - `All` → `None`（不 shake，全保留）；
    /// - `Names`/`None` → `Some(已排序去重名单)`（只保留这些）。
    pub fn to_keep_list(&self) -> Option<Vec<String>> {
        match self {
            Used::All => None,
            Used::None => Some(Vec::new()),
            Used::Names(set) => {
                let mut v: Vec<String> = set.iter().cloned().collect();
                v.sort_unstable();
                Some(v)
            }
        }
    }
}

/// 从一个模块的 AST 提取它对每个**静态** import / export-from 说明符的使用。
///
/// 动态 `import()` / `require()` 不在此处（它们是表达式，且说明符经 [`Used::All`] 处理更简单）——
/// 调用方据依赖种类（`DynamicImport`/`Require`）直接把目标标 `All`。
pub fn collect_static_uses(program: &Program, interner: &Interner) -> Vec<(String, ImportUse)> {
    let mut out: Vec<(String, ImportUse)> = Vec::new();
    for stmt in program.body.iter() {
        match stmt {
            Statement::Import(d) => {
                let Some(source) = utf8_module_source(interner, d.source) else {
                    continue;
                };
                let mut names = Vec::new();
                let mut all = false;
                for spec in d.specifiers.iter() {
                    match spec {
                        ImportSpecifier::Default { .. } => names.push("default".to_string()),
                        ImportSpecifier::Namespace { .. } => all = true,
                        ImportSpecifier::Named { imported, .. } => {
                            names.push(export_name_string(imported, interner));
                        }
                    }
                }
                out.push((
                    source,
                    if all {
                        ImportUse::All
                    } else {
                        ImportUse::Names(names)
                    },
                ));
            }
            Statement::ExportNamed(s) => {
                if let Some(src) = s.source {
                    let Some(source) = utf8_module_source(interner, src) else {
                        continue;
                    };
                    let names = s
                        .specifiers
                        .iter()
                        .map(|sp| export_name_string(&sp.local, interner))
                        .collect();
                    out.push((source, ImportUse::Names(names)));
                }
            }
            Statement::ExportAll(s) => {
                if let Some(source) = utf8_module_source(interner, s.source) {
                    out.push((source, ImportUse::ReexportAll));
                }
            }
            _ => {}
        }
    }
    out
}

fn export_name_string(n: &ModuleExportName, interner: &Interner) -> String {
    match n {
        ModuleExportName::Ident(id) => interner.resolve(id.name),
        ModuleExportName::String(a) => interner.resolve(*a),
    }
}

fn export_name_atom(n: &ModuleExportName) -> Atom {
    match n {
        ModuleExportName::Ident(id) => id.name,
        ModuleExportName::String(a) => *a,
    }
}

// ======================================================================
// 绑定级全程序活跃性（PLAN §6.6 增量）：把 Tree Shaking 从「模块 + import 名」粒度细化到
// 「绑定」粒度，识别「被 import 但引用它的代码本身是死代码」的传递性死亡导出。
//
// **安全第一（过近似）**：free-var 不做作用域分析，直接收集声明体内**所有**标识符引用；纯性
// 判断存疑即判「不纯」→ 归为副作用根（恒保留）。两者都只会**多保留**、绝不误删活代码。
// 跨模块的 re-export / 命名空间 / 动态 import 均保守处理（门控于「本模块被消费」→ 目标全保留）。
// ======================================================================

/// 一个模块的绑定级活跃性信息。名字用 `Atom`（bundler 全程共享同一 interner，跨模块可比）；
/// 说明符用 `String`（与 `dep_ids` 的说明符匹配）。
#[derive(Debug, Default)]
pub struct ModuleLiveness {
    /// 顶层**纯声明**绑定：绑定名 → 该声明体内引用到的标识符集合（过近似）。仅这些可被 DCE。
    pub decls: Vec<(Atom, FxHashSet<Atom>)>,
    /// 顶层**副作用**代码引用到的标识符（活跃性的「根」：这些语句在模块被 require 时执行）。
    pub root_refs: FxHashSet<Atom>,
    /// 绑定门控的具名 import（含 default，`imported="default"`）：局部名 → (说明符, 目标导出名)。
    pub named_imports: Vec<NamedImport>,
    /// 命名空间 import（`import * as ns`）：局部名 → 说明符——**引用到该局部名的活代码** → 目标全保留。
    pub namespace_imports: Vec<(Atom, String)>,
    /// `export * from 'm'`（真 splat，把 m 的具名导出全量透传）的说明符——用于名级传递解析。
    pub reexport_star: Vec<String>,
    /// `export * as ns from 'm'`（命名空间再导出，仅暴露单个 `ns`）：(导出的 ns 名, 说明符)——
    /// `ns` 被消费 → 目标全保留。
    pub ns_reexports: Vec<(Atom, String)>,
    /// `export { imp as exported } from 'm'`：(本模块暴露的导出名, 说明符, 源模块导出名)——
    /// `exported` 被消费 → 向源 propagate `imp`。
    pub reexport_named: Vec<(Atom, String, Atom)>,
    /// 本地 export：导出名 → 本地绑定名（`Some`）/ `None`（无可门控本地名，如 default 表达式导出 → 保守恒保留）。
    pub exports: Vec<(Atom, Option<Atom>)>,
}

/// 一条绑定门控的具名 import。
#[derive(Debug)]
pub struct NamedImport {
    pub local: Atom,
    pub spec: String,
    pub imported: Atom,
}

/// Linker-owned lowering plan for one plain `export *` declaration, in source order.
///
/// `Exact` is available only when the complete transitive export surface is owned by Wake and can
/// be resolved without runtime inspection. `Runtime` is the conservative boundary for CommonJS,
/// external, or otherwise opaque targets. Explicit exports are listed for the runtime fallback so
/// source order can never let a star overwrite them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExportStarPlan {
    pub specifier: String,
    pub resolution: ExportStarResolution,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ExportStarResolution {
    Exact(Vec<Atom>),
    Runtime { excluded: Vec<Atom> },
}

/// 从一个模块的 AST 提取绑定级活跃性信息。
pub fn collect_module_liveness(program: &Program, interner: &Interner) -> ModuleLiveness {
    let mut ml = ModuleLiveness::default();
    let default_atom = interner.intern("default");
    for stmt in program.body.iter() {
        match stmt {
            Statement::Import(d) => {
                let Some(source) = utf8_module_source(interner, d.source) else {
                    continue;
                };
                for spec in d.specifiers.iter() {
                    match spec {
                        ImportSpecifier::Named {
                            imported, local, ..
                        } => {
                            ml.named_imports.push(NamedImport {
                                local: local.name,
                                spec: source.clone(),
                                imported: export_name_atom(imported),
                            });
                        }
                        ImportSpecifier::Default { local, .. } => {
                            ml.named_imports.push(NamedImport {
                                local: local.name,
                                spec: source.clone(),
                                imported: default_atom,
                            });
                        }
                        ImportSpecifier::Namespace { local, .. } => {
                            ml.namespace_imports.push((local.name, source.clone()))
                        }
                    }
                }
            }
            Statement::ExportNamed(s) => {
                if let Some(src) = s.source {
                    // `export { imp as exported } from 'm'`：名级再导出（exported 被消费 → 向源要 imp）。
                    let Some(source) = utf8_module_source(interner, src) else {
                        continue;
                    };
                    for sp in s.specifiers.iter() {
                        ml.reexport_named.push((
                            export_name_atom(&sp.exported),
                            source.clone(),
                            export_name_atom(&sp.local),
                        ));
                    }
                } else if let Some(decl) = &s.declaration {
                    // `export function/const/class ...`
                    let names = process_decl(decl, &mut ml);
                    for n in names {
                        ml.exports.push((n, Some(n)));
                    }
                } else {
                    // `export { a, b as c }`（本地再导出）。
                    for sp in s.specifiers.iter() {
                        ml.exports.push((
                            export_name_atom(&sp.exported),
                            Some(export_name_atom(&sp.local)),
                        ));
                    }
                }
            }
            Statement::ExportDefault(s) => match &s.declaration {
                ExportDefaultKind::Function(f) if f.id.is_some() => {
                    let id = f.id.unwrap();
                    let mut refs = FxHashSet::default();
                    collect_refs_function(f, &mut refs);
                    refs.remove(&id.name);
                    ml.decls.push((id.name, refs));
                    ml.exports.push((default_atom, Some(id.name)));
                }
                ExportDefaultKind::Function(f) => {
                    let mut refs = FxHashSet::default();
                    collect_refs_function(f, &mut refs);
                    ml.root_refs.extend(refs);
                    ml.exports.push((default_atom, None));
                }
                ExportDefaultKind::Class(c) => {
                    let mut refs = FxHashSet::default();
                    collect_refs_class(c, &mut refs);
                    ml.root_refs.extend(refs);
                    ml.exports.push((default_atom, None));
                }
                ExportDefaultKind::Expression(e) => {
                    let mut refs = FxHashSet::default();
                    collect_refs_expr(e, &mut refs);
                    ml.root_refs.extend(refs);
                    ml.exports.push((default_atom, None));
                }
            },
            Statement::ExportAll(s) => {
                let Some(spec) = utf8_module_source(interner, s.source) else {
                    continue;
                };
                match s.exported {
                    // `export * from 'm'`：把 m 的具名导出全量透传（不含 default）。
                    None => ml.reexport_star.push(spec),
                    // `export * as ns from 'm'`：仅暴露命名空间 `ns`（不透传名字）→ ns 被消费则目标全保留。
                    Some(exp) => ml.ns_reexports.push((export_name_atom(&exp), spec)),
                }
            }
            other => {
                process_decl(other, &mut ml);
            }
        }
    }
    ml
}

/// 处理一条声明/语句：纯声明 → 记入 `decls`；否则（含类、不纯 init、控制流等）→ 引用记入
/// `root_refs`（恒活）。返回其绑定的名字（供导出行门控）。
fn process_decl(stmt: &Statement, ml: &mut ModuleLiveness) -> Vec<Atom> {
    match stmt {
        Statement::FunctionDeclaration(f) => {
            if let Some(id) = f.id {
                let mut refs = FxHashSet::default();
                collect_refs_function(f, &mut refs);
                refs.remove(&id.name);
                ml.decls.push((id.name, refs));
                vec![id.name]
            } else {
                Vec::new()
            }
        }
        // `using` / `await using` 恒作副作用根（落入下面的 `_` 分支）：它们的 dispose 调用是
        // 可观测副作用，即使 init 是纯表达式（`using x = ident;`）也不能作为可 DCE 的纯声明。
        Statement::VariableDeclaration(d) if var_decl_pure(d) && !d.kind.is_using() => {
            let mut names = Vec::new();
            for decl in d.declarations.iter() {
                let mut bn = Vec::new();
                collect_pattern_names(&decl.id, &mut bn);
                let mut refs = FxHashSet::default();
                if let Some(init) = &decl.init {
                    collect_refs_expr(init, &mut refs);
                }
                for n in &bn {
                    ml.decls.push((*n, refs.clone()));
                }
                names.extend(bn);
            }
            names
        }
        _ => {
            // 不纯 / 类 / 控制流 → 副作用根：引用恒活。
            let mut refs = FxHashSet::default();
            collect_refs_stmt(stmt, &mut refs);
            ml.root_refs.extend(refs);
            decl_bound_names(stmt)
        }
    }
}

/// 一条声明语句绑定的名字（用于导出行门控；不纯声明的名字不进 `decls`）。
fn decl_bound_names(stmt: &Statement) -> Vec<Atom> {
    let mut names = Vec::new();
    match stmt {
        Statement::FunctionDeclaration(f) => {
            if let Some(id) = f.id {
                names.push(id.name);
            }
        }
        Statement::ClassDeclaration(c) => {
            if let Some(id) = c.id {
                names.push(id.name);
            }
        }
        Statement::VariableDeclaration(d) => {
            for decl in d.declarations.iter() {
                collect_pattern_names(&decl.id, &mut names);
            }
        }
        _ => {}
    }
    names
}

fn var_decl_pure(d: &wake_ecma_ast::VariableDeclaration) -> bool {
    d.declarations
        .iter()
        .all(|decl| decl.init.as_ref().is_none_or(expr_pure))
}

/// 保守纯性判断（镜像 codegen `expr_is_pure`；类一律判不纯，避免引入 class_is_pure）。存疑即不纯。
fn expr_pure(e: &Expression) -> bool {
    use Expression::*;
    match e {
        NumberLiteral(_) | StringLiteral(_) | BooleanLiteral(_) | NullLiteral(_)
        | BigIntLiteral(_) | RegExpLiteral(_) | Identifier(_) | This(_) | Super(_)
        | MetaProperty(_) | Function(_) | Arrow(_) => true,
        TemplateLiteral(t) => t.expressions.iter().all(expr_pure),
        Array(a) => a.elements.iter().flatten().all(expr_pure),
        Object(o) => o.properties.iter().all(|m| match m {
            wake_ecma_ast::ObjectMember::Property(p) => key_pure(&p.key) && expr_pure(&p.value),
            wake_ecma_ast::ObjectMember::Spread(_) => false,
        }),
        Unary(u) => u.operator != wake_ecma_ast::UnaryOperator::Delete && expr_pure(&u.argument),
        Binary(b) => expr_pure(&b.left) && expr_pure(&b.right),
        Logical(l) => expr_pure(&l.left) && expr_pure(&l.right),
        Conditional(c) => expr_pure(&c.test) && expr_pure(&c.consequent) && expr_pure(&c.alternate),
        Sequence(s) => s.expressions.iter().all(expr_pure),
        _ => false,
    }
}

fn key_pure(key: &wake_ecma_ast::PropertyKey) -> bool {
    match key {
        wake_ecma_ast::PropertyKey::Computed(e) => expr_pure(e),
        _ => true,
    }
}

fn collect_pattern_names(pat: &Pattern, out: &mut Vec<Atom>) {
    match pat {
        Pattern::Ident(id) => out.push(id.name),
        Pattern::Array(a) => {
            for el in a.elements.iter().flatten() {
                collect_pattern_names(el, out);
            }
        }
        Pattern::Object(o) => {
            for p in o.properties.iter() {
                collect_pattern_names(&p.value, out);
            }
            if let Some(r) = &o.rest {
                collect_pattern_names(&r.argument, out);
            }
        }
        Pattern::Assignment(a) => collect_pattern_names(&a.left, out),
        Pattern::Rest(r) => collect_pattern_names(&r.argument, out),
    }
}

/// 过近似引用收集：收集子树内所有**读取位置**的标识符（属性名 / 对象键 / 绑定名不计入——
/// 它们不经 `Expression::Identifier` 发射）。
#[derive(Default)]
struct RefCollector {
    refs: FxHashSet<Atom>,
}

impl<'a> Visit<'a> for RefCollector {
    fn visit_expression(&mut self, node: &Expression<'a>) {
        if let Expression::Identifier(id) = node {
            self.refs.insert(id.name);
        }
        walk_expression(self, node);
    }
}

fn collect_refs_stmt(stmt: &Statement, out: &mut FxHashSet<Atom>) {
    let mut rc = RefCollector::default();
    rc.visit_statement(stmt);
    out.extend(rc.refs);
}

fn collect_refs_expr(e: &Expression, out: &mut FxHashSet<Atom>) {
    let mut rc = RefCollector::default();
    rc.visit_expression(e);
    out.extend(rc.refs);
}

fn collect_refs_function(f: &wake_ecma_ast::Function, out: &mut FxHashSet<Atom>) {
    let mut rc = RefCollector::default();
    rc.visit_function(f);
    out.extend(rc.refs);
}

fn collect_refs_class(c: &wake_ecma_ast::Class, out: &mut FxHashSet<Atom>) {
    let mut rc = RefCollector::default();
    rc.visit_class(c);
    out.extend(rc.refs);
}

/// 绑定级活跃性 mark-sweep 的结果。`retained` keeps declaration bindings alive, while
/// `observed` is the exact set of public keys requested across the module boundary. They differ
/// when a declaration is used internally or one binding is exposed through multiple aliases.
#[derive(Debug, Clone, PartialEq)]
pub enum LiveResult {
    All,
    Names {
        retained: FxHashSet<Atom>,
        observed: FxHashSet<Atom>,
    },
}

/// Short declarations and exports already live in contiguous storage.
/// Reverse lookup agrees with collecting into a map when a name repeats.
enum BindingIndex<'a, V> {
    Slice(&'a [(Atom, V)]),
    Table(FxHashMap<Atom, &'a V>),
}

impl<'a, V> BindingIndex<'a, V> {
    fn new(rows: &'a [(Atom, V)]) -> Self {
        if rows.len() <= 8 {
            Self::Slice(rows)
        } else {
            Self::Table(rows.iter().map(|(key, value)| (*key, value)).collect())
        }
    }

    fn get(&self, name: &Atom) -> Option<&'a V> {
        match self {
            Self::Slice(rows) => rows
                .iter()
                .rev()
                .find(|(key, _)| key == name)
                .map(|(_, value)| value),
            Self::Table(table) => table.get(name).copied(),
        }
    }
}

/// 每模块的活跃性索引（mark-sweep 的工作视图，借用 [`ModuleLiveness`]）。
struct LiveIdx<'a> {
    decl_refs: BindingIndex<'a, FxHashSet<Atom>>,
    named: FxHashMap<Atom, (&'a str, Atom)>,
    namespace: FxHashMap<Atom, &'a str>,
    local_exports: BindingIndex<'a, Option<Atom>>,
    reexport_named: FxHashMap<Atom, (&'a str, Atom)>,
    ns_reexports: FxHashMap<Atom, &'a str>,
    /// Only star traversal needs a combined set of all explicit names.
    provides: FxHashSet<Atom>,
    /// `export * from` 已解析的目标模块 id。
    splat_targets: Vec<u32>,
}

enum Ev {
    Ref(u32, Atom),
    Live(u32, Atom),
    Export(u32, Atom),
    All(u32),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
enum ResolvedBinding {
    Local(u32, Atom),
    Namespace(u32),
    OpaqueExplicit(u32, Atom),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ExportResolution {
    Missing,
    Resolved(ResolvedBinding),
    Ambiguous,
}

fn resolve_export_binding(
    idx: &FxHashMap<u32, LiveIdx<'_>>,
    resolve: &dyn Fn(u32, &str) -> Option<u32>,
    module: u32,
    name: Atom,
    resolve_set: &mut FxHashSet<(u32, Atom)>,
) -> ExportResolution {
    if !resolve_set.insert((module, name)) {
        return ExportResolution::Missing;
    }
    let Some(info) = idx.get(&module) else {
        resolve_set.remove(&(module, name));
        return ExportResolution::Missing;
    };

    let direct = if let Some(local) = info.local_exports.get(&name).copied() {
        Some(ExportResolution::Resolved(ResolvedBinding::Local(
            module,
            local.unwrap_or(name),
        )))
    } else if let Some((specifier, imported)) = info.reexport_named.get(&name).copied() {
        Some(resolve(module, specifier).map_or(
            ExportResolution::Resolved(ResolvedBinding::OpaqueExplicit(module, name)),
            |target| resolve_export_binding(idx, resolve, target, imported, resolve_set),
        ))
    } else {
        info.ns_reexports.get(&name).copied().map(|specifier| {
            ExportResolution::Resolved(resolve(module, specifier).map_or(
                ResolvedBinding::OpaqueExplicit(module, name),
                ResolvedBinding::Namespace,
            ))
        })
    };
    if let Some(direct) = direct {
        resolve_set.remove(&(module, name));
        return direct;
    }

    let mut found = None;
    for &target in &info.splat_targets {
        match resolve_export_binding(idx, resolve, target, name, resolve_set) {
            ExportResolution::Missing => {}
            ExportResolution::Ambiguous => {
                resolve_set.remove(&(module, name));
                return ExportResolution::Ambiguous;
            }
            ExportResolution::Resolved(binding) => match found {
                None => found = Some(binding),
                Some(previous) if previous == binding => {}
                Some(_) => {
                    resolve_set.remove(&(module, name));
                    return ExportResolution::Ambiguous;
                }
            },
        }
    }
    resolve_set.remove(&(module, name));
    found.map_or(ExportResolution::Missing, ExportResolution::Resolved)
}

fn collect_exported_names(
    idx: &FxHashMap<u32, LiveIdx<'_>>,
    module: u32,
    default_export: Atom,
    visited: &mut FxHashSet<u32>,
    names: &mut FxHashSet<Atom>,
) {
    if !visited.insert(module) {
        return;
    }
    let Some(info) = idx.get(&module) else {
        return;
    };
    names.extend(
        info.provides
            .iter()
            .copied()
            .filter(|name| *name != default_export),
    );
    for &target in &info.splat_targets {
        collect_exported_names(idx, target, default_export, visited, names);
    }
}

fn liveness_index<'a>(
    mods: &'a FxHashMap<u32, &ModuleLiveness>,
    resolve: &dyn Fn(u32, &str) -> Option<u32>,
) -> FxHashMap<u32, LiveIdx<'a>> {
    let mut idx = FxHashMap::with_capacity_and_hasher(mods.len(), Default::default());
    let has_stars = mods.values().any(|module| !module.reexport_star.is_empty());
    for (&module, &liveness) in mods {
        let decl_refs = BindingIndex::new(&liveness.decls);
        let named = liveness
            .named_imports
            .iter()
            .map(|import| (import.local, (import.spec.as_str(), import.imported)))
            .collect();
        let namespace = liveness
            .namespace_imports
            .iter()
            .map(|(local, specifier)| (*local, specifier.as_str()))
            .collect();
        let local_exports = BindingIndex::new(&liveness.exports);
        let reexport_named = liveness
            .reexport_named
            .iter()
            .map(|(exported, specifier, imported)| (*exported, (specifier.as_str(), *imported)))
            .collect();
        let ns_reexports = liveness
            .ns_reexports
            .iter()
            .map(|(name, specifier)| (*name, specifier.as_str()))
            .collect();
        let mut provides = FxHashSet::default();
        if has_stars {
            provides.extend(liveness.exports.iter().map(|(name, _)| *name));
            provides.extend(liveness.reexport_named.iter().map(|(name, _, _)| *name));
            provides.extend(liveness.ns_reexports.iter().map(|(name, _)| *name));
        }
        let splat_targets = liveness
            .reexport_star
            .iter()
            .filter_map(|specifier| resolve(module, specifier))
            .collect();
        idx.insert(
            module,
            LiveIdx {
                decl_refs,
                named,
                namespace,
                local_exports,
                reexport_named,
                ns_reexports,
                provides,
                splat_targets,
            },
        );
    }
    idx
}

/// Resolve every plain `export *` to the exact names it owns whenever its complete transitive ESM
/// surface is available. The returned vectors follow source order, and each exact name is assigned
/// to the earliest star edge that resolves to the module's unique final binding.
pub fn compute_export_star_plans(
    mods: &FxHashMap<u32, &ModuleLiveness>,
    resolve: &dyn Fn(u32, &str) -> Option<u32>,
    statically_analyzable_esm: &FxHashSet<u32>,
    default_export: Atom,
) -> FxHashMap<u32, Vec<ExportStarPlan>> {
    let idx = liveness_index(mods, resolve);
    let mut closed: FxHashSet<u32> = statically_analyzable_esm
        .iter()
        .copied()
        .filter(|module| idx.contains_key(module))
        .collect();
    loop {
        let rejected: Vec<u32> = closed
            .iter()
            .copied()
            .filter(|module| {
                mods.get(module).is_some_and(|liveness| {
                    liveness.reexport_star.iter().any(|specifier| {
                        resolve(*module, specifier).is_none_or(|target| !closed.contains(&target))
                    })
                })
            })
            .collect();
        if rejected.is_empty() {
            break;
        }
        for module in rejected {
            closed.remove(&module);
        }
    }

    let mut output = FxHashMap::default();
    for (&module, &liveness) in mods {
        let explicit = idx
            .get(&module)
            .map(|info| info.provides.clone())
            .unwrap_or_default();
        let mut claimed = FxHashSet::default();
        let mut plans = Vec::with_capacity(liveness.reexport_star.len());
        for specifier in &liveness.reexport_star {
            let resolution = closed
                .contains(&module)
                .then(|| resolve(module, specifier))
                .flatten()
                .filter(|target| closed.contains(target))
                .map_or_else(
                    || {
                        let excluded: Vec<_> = explicit.iter().copied().collect();
                        ExportStarResolution::Runtime { excluded }
                    },
                    |target| {
                        let mut candidates = FxHashSet::default();
                        collect_exported_names(
                            &idx,
                            target,
                            default_export,
                            &mut FxHashSet::default(),
                            &mut candidates,
                        );
                        let candidates: Vec<_> = candidates.into_iter().collect();
                        let mut names = Vec::new();
                        for name in candidates {
                            if explicit.contains(&name) || claimed.contains(&name) {
                                continue;
                            }
                            let root = resolve_export_binding(
                                &idx,
                                resolve,
                                module,
                                name,
                                &mut FxHashSet::default(),
                            );
                            let edge = resolve_export_binding(
                                &idx,
                                resolve,
                                target,
                                name,
                                &mut FxHashSet::default(),
                            );
                            if matches!((root, edge), (ExportResolution::Resolved(left), ExportResolution::Resolved(right)) if left == right)
                            {
                                claimed.insert(name);
                                names.push(name);
                            }
                        }
                        ExportStarResolution::Exact(names)
                    },
                );
            plans.push(ExportStarPlan {
                specifier: specifier.clone(),
                resolution,
            });
        }
        output.insert(module, plans);
    }
    output
}

/// 绑定级全程序活跃性 mark-sweep。返回每个模块的「活导出」结论（供 codegen tree-shaking）。
///
/// - `mods`：模块 id → [`ModuleLiveness`]。**必须覆盖图中所有会被分析的模块**——不在其中的模块
///   由 `force_all` 兜底为全保留（调用方对缺分析的模块——如缓存摘要命中——须传入 `force_all`）。
/// - `resolve(m, spec)`：把模块 `m` 内的说明符解析为目标模块 id（外部/未解析 → `None`）。
/// - `entry_id`：入口模块——整体保留。
/// - `force_all`：强制全保留的模块（动态 import / require 目标、缺绑定分析的模块）。
///
/// **安全**：任何存疑（未知导出名、命名空间、动态、缺分析）都升级为 `All`（多保留）；绝不误删活代码。
pub fn compute_live_keep(
    mods: &FxHashMap<u32, &ModuleLiveness>,
    resolve: &dyn Fn(u32, &str) -> Option<u32>,
    entry_id: u32,
    force_all: &FxHashSet<u32>,
) -> FxHashMap<u32, LiveResult> {
    if let Some(keep) = direct::compute(mods, resolve, entry_id, force_all) {
        return keep;
    }
    general_live_keep(mods, resolve, entry_id, force_all)
}

mod direct;

fn general_live_keep(
    mods: &FxHashMap<u32, &ModuleLiveness>,
    resolve: &dyn Fn(u32, &str) -> Option<u32>,
    entry_id: u32,
    force_all: &FxHashSet<u32>,
) -> FxHashMap<u32, LiveResult> {
    compute_live_keep_with_exports(mods, resolve, entry_id, force_all, &[])
}

/// Include named dependencies discovered during linking, after the per-file
/// summaries were frozen. Follow their re-exports just like ordinary imports.
pub fn compute_live_keep_with_exports(
    mods: &FxHashMap<u32, &ModuleLiveness>,
    resolve: &dyn Fn(u32, &str) -> Option<u32>,
    entry_id: u32,
    force_all: &FxHashSet<u32>,
    additional_exports: &[(u32, Atom)],
) -> FxHashMap<u32, LiveResult> {
    let idx = liveness_index(mods, resolve);

    let mut all_used: FxHashSet<u32> = FxHashSet::default();
    let mut live: FxHashMap<u32, FxHashSet<Atom>> = FxHashMap::default();
    // consumed[m]：被以具名方式请求（Export）的导出名——用于 re-export 行的保留判定。
    let mut consumed: FxHashMap<u32, FxHashSet<Atom>> = FxHashMap::default();
    let mut wl: Vec<Ev> = Vec::new();
    wl.push(Ev::All(entry_id));
    wl.extend(
        additional_exports
            .iter()
            .map(|&(m, name)| Ev::Export(m, name)),
    );
    for &m in force_all {
        wl.push(Ev::All(m));
    }
    // 所有模块的顶层副作用代码在被 require 时执行 → 其引用是活跃性的根。
    for (&m, ml) in mods.iter() {
        for r in &ml.root_refs {
            wl.push(Ev::Ref(m, *r));
        }
    }

    while let Some(ev) = wl.pop() {
        match ev {
            Ev::Ref(m, r) => {
                let Some(mi) = idx.get(&m) else { continue };
                if mi.decl_refs.get(&r).is_some() {
                    wl.push(Ev::Live(m, r));
                } else if let Some((spec, imported)) = mi.named.get(&r).copied() {
                    if let Some(t) = resolve(m, spec) {
                        wl.push(Ev::Export(t, imported));
                    }
                } else if let Some(spec) = mi.namespace.get(&r).copied()
                    && let Some(t) = resolve(m, spec)
                {
                    wl.push(Ev::All(t));
                }
                // 否则：全局 / 不纯本地绑定 → 忽略（后者本就恒保留）。
            }
            Ev::Live(m, local) => {
                if live.entry(m).or_default().insert(local)
                    && let Some(mi) = idx.get(&m)
                {
                    if let Some(refs) = mi.decl_refs.get(&local) {
                        for r in refs.iter() {
                            wl.push(Ev::Ref(m, *r));
                        }
                    }
                    // A local export may directly expose an imported binding:
                    // `import { x } from "dep"; export { x };`. In that case
                    // there is no local declaration whose references can carry
                    // liveness to the dependency, so propagate the live binding
                    // through the import itself.
                    if let Some((spec, imported)) = mi.named.get(&local).copied()
                        && let Some(t) = resolve(m, spec)
                    {
                        wl.push(Ev::Export(t, imported));
                    }
                    if let Some(spec) = mi.namespace.get(&local).copied()
                        && let Some(t) = resolve(m, spec)
                    {
                        wl.push(Ev::All(t));
                    }
                }
            }
            Ev::Export(m, name) => {
                // Resolution is fixed for this graph. Every public name needs
                // one propagation, including in diamonds and re-export cycles.
                if !consumed.entry(m).or_default().insert(name) {
                    continue;
                }
                let Some(mi) = idx.get(&m) else { continue };
                if let Some(spec) = mi.ns_reexports.get(&name).copied() {
                    // `export * as name from spec` 被消费 → 目标全保留。
                    if let Some(t) = resolve(m, spec) {
                        wl.push(Ev::All(t));
                    }
                } else if let Some((spec, imp)) = mi.reexport_named.get(&name).copied() {
                    // `export { imp as name } from spec` → 向源要 imp。
                    if let Some(t) = resolve(m, spec) {
                        wl.push(Ev::Export(t, imp));
                    }
                } else if let Some(local) = mi.local_exports.get(&name).copied() {
                    if let Some(l) = local {
                        wl.push(Ev::Live(m, l));
                    }
                    // None：非门控导出（default 表达式等）——输出阶段恒保留。
                } else {
                    // 本模块未直接提供 → 只沿着解析到同一最终绑定的 star 边传播。冲突、缺失或
                    // opaque 目标无法形成唯一绑定，继续走保守 All。
                    let targets = mi.splat_targets.clone();
                    let mut any = false;
                    if let ExportResolution::Resolved(root) =
                        resolve_export_binding(&idx, resolve, m, name, &mut FxHashSet::default())
                    {
                        for t in targets {
                            if resolve_export_binding(
                                &idx,
                                resolve,
                                t,
                                name,
                                &mut FxHashSet::default(),
                            ) == ExportResolution::Resolved(root)
                            {
                                wl.push(Ev::Export(t, name));
                                any = true;
                            }
                        }
                    }
                    if !any {
                        wl.push(Ev::All(m));
                    }
                }
            }
            Ev::All(m) => {
                if all_used.insert(m)
                    && let Some(mi) = idx.get(&m)
                {
                    for (spec, imported) in mi.named.values() {
                        if let Some(t) = resolve(m, spec) {
                            wl.push(Ev::Export(t, *imported));
                        }
                    }
                    for spec in mi.namespace.values() {
                        if let Some(t) = resolve(m, spec) {
                            wl.push(Ev::All(t));
                        }
                    }
                    for (spec, imp) in mi.reexport_named.values() {
                        if let Some(t) = resolve(m, spec) {
                            wl.push(Ev::Export(t, *imp));
                        }
                    }
                    for spec in mi.ns_reexports.values() {
                        if let Some(t) = resolve(m, spec) {
                            wl.push(Ev::All(t));
                        }
                    }
                    for &t in &mi.splat_targets {
                        wl.push(Ev::All(t));
                    }
                }
            }
        }
    }

    // 汇总：每模块的活导出。
    let mut out = FxHashMap::with_capacity_and_hasher(mods.len(), Default::default());
    for (&m, &ml) in mods.iter() {
        if all_used.contains(&m) {
            out.insert(m, LiveResult::All);
            continue;
        }
        let live_m = live.get(&m);
        let mut names: FxHashSet<Atom> = FxHashSet::default();
        let observed = consumed.remove(&m).unwrap_or_default();
        // 本地导出：局部绑定活 → 保留导出行；非门控恒保留。
        for (name, local) in &ml.exports {
            let keep = match local {
                None => true,
                Some(l) => live_m.is_some_and(|s| s.contains(l)),
            };
            if keep {
                names.insert(*name);
            }
        }
        // re-export：被具名消费才保留（否则该导出行是死的）。
        for (exported, _, _) in &ml.reexport_named {
            if observed.contains(exported) {
                names.insert(*exported);
            }
        }
        for (exported, _) in &ml.ns_reexports {
            if observed.contains(exported) {
                names.insert(*exported);
            }
        }
        // A named request resolved through `export *` still needs the barrel's runtime forwarding
        // even though the public name has no module-local declaration SymbolId. Preserve that name
        // in the module-boundary proof; otherwise an empty local keep set is indistinguishable from
        // a side-effect-only barrel and codegen may erase the forwarding object.
        if let Some(mi) = idx.get(&m)
            && !mi.splat_targets.is_empty()
        {
            for &name in &observed {
                if mi.provides.contains(&name) {
                    continue;
                }
                if let ExportResolution::Resolved(root) =
                    resolve_export_binding(&idx, resolve, m, name, &mut FxHashSet::default())
                    && mi.splat_targets.iter().copied().any(|target| {
                        resolve_export_binding(
                            &idx,
                            resolve,
                            target,
                            name,
                            &mut FxHashSet::default(),
                        ) == ExportResolution::Resolved(root)
                    })
                {
                    names.insert(name);
                }
            }
        }
        out.insert(
            m,
            LiveResult::Names {
                retained: names,
                observed,
            },
        );
    }
    out
}

#[cfg(test)]
mod tests;
