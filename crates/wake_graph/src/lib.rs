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

mod initialization;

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
// 静态命名空间属性和可解析的转导出按名传播，动态 import 和逃逸的命名空间保守保留。
// ======================================================================

/// 一个模块的绑定级活跃性信息。名字用 `Atom`（bundler 全程共享同一 interner，跨模块可比）；
/// 说明符用 `String`（与 `dep_ids` 的说明符匹配）。
#[derive(Clone, Debug, Default)]
pub struct ModuleLiveness {
    pub pure_exports: Vec<Atom>,
    pub discarded_calls: Vec<(Atom, wake_common::Span)>,
    /// 顶层绑定 → 随绑定激活的引用集合。类定义时立即求值的依赖单独进入 root_refs。
    pub decls: Vec<(Atom, FxHashSet<Atom>)>,
    /// 顶层**副作用**代码引用到的标识符（活跃性的「根」：这些语句在模块被 require 时执行）。
    pub root_refs: FxHashSet<Atom>,
    /// 绑定门控的具名 import（含 default，`imported="default"`）：局部名 → (说明符, 目标导出名)。
    pub named_imports: Vec<NamedImport>,
    /// 命名空间 import 的局部名与说明符。仅已证明的静态属性读取可以按名传播。
    pub namespace_imports: Vec<(Atom, String)>,
    /// Proven static namespace reads. Missing local means the namespace can escape.
    pub namespace_members: Vec<(Atom, Atom)>,
    /// Literal import sources whose every use selects a known property.
    pub dynamic_members: Vec<(String, Atom)>,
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
#[derive(Clone, Debug)]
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
                // Side-effect imports are edges, but create no local bindings.
                if d.specifiers.is_empty() {
                    continue;
                }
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
                    collect_refs_function(f, &mut ml.root_refs);
                    ml.exports.push((default_atom, None));
                }
                ExportDefaultKind::Class(c) if track_class(c, &mut ml) => {
                    ml.exports.push((default_atom, c.id.map(|id| id.name)));
                }
                ExportDefaultKind::Class(c) => {
                    collect_refs_class(c, &mut ml.root_refs);
                    ml.exports.push((default_atom, None));
                }
                ExportDefaultKind::Expression(e) => {
                    collect_refs_expr(e, &mut ml.root_refs);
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
    // An eval string can refer to bindings that have no syntactic read.
    // Only revisit modules with an eval reference. A shadowed eval is conservative.
    let eval = interner.intern("eval");
    if (ml.root_refs.contains(&eval) || ml.decls.iter().any(|(_, refs)| refs.contains(&eval)))
        && has_eval_call(program, eval)
    {
        ml.root_refs
            .extend(ml.named_imports.iter().map(|import| import.local));
        ml.root_refs
            .extend(ml.namespace_imports.iter().map(|(local, _)| *local));
        ml.root_refs
            .extend(ml.decls.iter().map(|(local, _)| *local));
    } else {
        if !ml.namespace_imports.is_empty() {
            ml.namespace_members = namespace_members(program, interner, &ml);
        }
        initialization::collect(program, &mut ml);
    }
    ml
}

/// Collect only exact import("source").then(m => m.key) reads. A second
/// opaque use of the same specifier cancels the proof for that whole edge.
pub fn dynamic_members(program: &Program, interner: &Interner) -> Vec<(String, Atom)> {
    use wake_ecma_ast::{ArrowBody, MemberProperty};
    struct Collector<'i> {
        interner: &'i Interner,
        then: Atom,
        reads: Vec<(String, Atom)>,
        opaque: FxHashSet<String>,
        unknown: bool,
    }
    impl Collector<'_> {
        fn selection(&self, expr: &Expression) -> Option<(String, Atom)> {
            let Expression::Call(call) = expr else {
                return None;
            };
            let Expression::Member(method) = call.callee else {
                return None;
            };
            let MemberProperty::Ident(id) = method.property else {
                return None;
            };
            if id.name != self.then || call.optional || method.optional {
                return None;
            }
            let Expression::Import(import) = method.object else {
                return None;
            };
            if import.options.is_some() {
                return None;
            }
            let Expression::StringLiteral(source) = import.source else {
                return None;
            };
            let [Expression::Arrow(callback)] = call.arguments.as_slice() else {
                return None;
            };
            let [Pattern::Ident(param)] = callback.params.as_slice() else {
                return None;
            };
            let ArrowBody::Expression(Expression::Member(read)) = callback.body else {
                return None;
            };
            let Expression::Identifier(local) = read.object else {
                return None;
            };
            if param.name != local.name {
                return None;
            }
            let key = match read.property {
                MemberProperty::Ident(key) => key.name,
                MemberProperty::Computed(Expression::StringLiteral(key)) => self
                    .interner
                    .intern(self.interner.resolve_js(key.value).as_str()?),
                _ => return None,
            };
            Some((utf8_module_source(self.interner, source.value)?, key))
        }
    }
    impl<'a> Visit<'a> for Collector<'_> {
        fn visit_expression(&mut self, expr: &Expression<'a>) {
            if self.unknown {
                return;
            }
            if let Some(read) = self.selection(expr) {
                self.reads.push(read);
                return;
            }
            if let Expression::Import(import) = expr {
                if let Expression::StringLiteral(source) = import.source
                    && let Some(spec) = utf8_module_source(self.interner, source.value)
                {
                    self.opaque.insert(spec);
                } else {
                    self.unknown = true;
                }
            }
            walk_expression(self, expr);
        }
    }
    let mut scan = Collector {
        interner,
        then: interner.intern("then"),
        reads: Vec::new(),
        opaque: FxHashSet::default(),
        unknown: false,
    };
    scan.visit_program(program);
    scan.reads
        .retain(|(spec, _)| !scan.unknown && !scan.opaque.contains(spec));
    scan.reads
}

fn has_eval_call(program: &Program, eval: Atom) -> bool {
    struct Check {
        eval: Atom,
        found: bool,
    }
    impl<'a> Visit<'a> for Check {
        fn visit_expression(&mut self, node: &Expression<'a>) {
            if let Expression::Call(call) = node
                && matches!(call.callee,Expression::Identifier(id) if id.name==self.eval)
            {
                self.found = true;
            } else if !self.found {
                walk_expression(self, node);
            }
        }
    }
    let mut check = Check { eval, found: false };
    check.visit_program(program);
    check.found
}

// A call like ns.f() exposes the namespace as `this`. A bare namespace,
// computed runtime key, tag, or direct eval also defeats a finite read set.
// Same-spelling shadowed locals can only widen the set.
fn namespace_members(
    program: &Program,
    interner: &Interner,
    ml: &ModuleLiveness,
) -> Vec<(Atom, Atom)> {
    struct Reads<'i> {
        interner: &'i Interner,
        keys: FxHashMap<Atom, FxHashSet<Atom>>,
    }
    impl Reads<'_> {
        fn expose_receiver(&mut self, callee: &Expression) {
            if let Expression::Member(member) = callee
                && let Expression::Identifier(id) = member.object
            {
                self.keys.remove(&id.name);
            }
        }
    }
    impl<'a> Visit<'a> for Reads<'_> {
        fn visit_statement(&mut self, node: &Statement<'a>) {
            let Statement::VariableDeclaration(declaration) = node else {
                return wake_ecma_ast::walk_statement(self, node);
            };
            for decl in &declaration.declarations {
                self.visit_pattern(&decl.id);
                let Some(init) = &decl.init else { continue };
                if let (Pattern::Object(pattern), Expression::Identifier(id)) = (&decl.id, init)
                    && pattern.rest.is_none()
                    && let Some(keys) = self.keys.get_mut(&id.name)
                    && pattern
                        .properties
                        .iter()
                        .all(|p| matches!(p.key, wake_ecma_ast::PropertyKey::Ident(_)))
                {
                    for property in &pattern.properties {
                        if let wake_ecma_ast::PropertyKey::Ident(key) = property.key {
                            keys.insert(key.name);
                        }
                    }
                } else {
                    self.visit_expression(init);
                }
            }
        }

        fn visit_expression(&mut self, node: &Expression<'a>) {
            if self.keys.is_empty() {
                return;
            }
            match node {
                Expression::Identifier(id) => {
                    self.keys.remove(&id.name);
                }
                Expression::Call(call) => {
                    self.expose_receiver(&call.callee);
                }
                Expression::TaggedTemplate(tag) => self.expose_receiver(&tag.tag),
                Expression::Member(member) => {
                    if let Expression::Identifier(id) = member.object
                        && let Some(names) = self.keys.get_mut(&id.name)
                    {
                        let key = match &member.property {
                            wake_ecma_ast::MemberProperty::Ident(key) => Some(key.name),
                            wake_ecma_ast::MemberProperty::Computed(Expression::StringLiteral(
                                key,
                            )) => self
                                .interner
                                .resolve_js(key.value)
                                .as_str()
                                .map(|s| self.interner.intern(s)),
                            _ => None,
                        };
                        if let Some(key) = key {
                            names.insert(key);
                            return;
                        }
                    }
                }
                _ => {}
            }
            walk_expression(self, node);
        }
    }
    let mut reads = Reads {
        interner,
        keys: ml
            .namespace_imports
            .iter()
            .map(|(id, _)| (*id, FxHashSet::default()))
            .collect(),
    };
    for (_, local) in &ml.exports {
        if let Some(id) = local {
            reads.keys.remove(id);
        }
    }
    reads.visit_program(program);
    let mut result = Vec::new();
    for (local, _) in &ml.namespace_imports {
        if let Some(keys) = reads.keys.remove(local) {
            result.extend(keys.into_iter().map(|key| (*local, key)));
        }
    }
    result
}

/// Methods and instance initializers run later. A simple base is still read
/// when defining the class, even if no consumer asks for the class itself.
/// Keep all references eager when initialization might publish the class.
fn track_class(class: &wake_ecma_ast::Class, ml: &mut ModuleLiveness) -> bool {
    use wake_ecma_ast::ClassMember;
    let Some(id) = class.id else { return false };
    if !class.decorators.is_empty()
        || !matches!(
            class.super_class,
            None | Some(Expression::NullLiteral(_) | Expression::Identifier(_))
        )
        || !class.body.iter().all(|member| match member {
            ClassMember::Method(m) => m.decorators.is_empty() && key_pure(&m.key),
            ClassMember::Property(p) => {
                p.decorators.is_empty()
                    && key_pure(&p.key)
                    && (!p.is_static || p.value.as_ref().is_none_or(literal_primitive))
            }
            ClassMember::StaticBlock(block) => block.body.is_empty(),
        })
    {
        return false;
    }
    let mut refs = FxHashSet::default();
    collect_refs_class(class, &mut refs);
    refs.remove(&id.name);
    if let Some(Expression::Identifier(base)) = class.super_class {
        ml.root_refs.insert(base.name);
    }
    ml.decls.push((id.name, refs));
    true
}

/// Return bound names for export tracking and separate eager and deferred reads.
fn process_decl(stmt: &Statement, ml: &mut ModuleLiveness) -> Vec<Atom> {
    match stmt {
        Statement::ClassDeclaration(c) if track_class(c, ml) => decl_bound_names(stmt),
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
            collect_refs_stmt(stmt, &mut ml.root_refs);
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
        // Destructuring can run defaults, computed keys, getters and iterators.
        // Keep the entire evaluation, including references inside the pattern.
        .all(|decl| {
            matches!(decl.id, Pattern::Ident(_)) && decl.init.as_ref().is_none_or(expr_pure)
        })
}

/// 保守纯性判断（镜像 codegen `expr_is_pure`；类表达式保守判不纯）。存疑即不纯。
fn expr_pure(e: &Expression) -> bool {
    use Expression::*;
    match e {
        NumberLiteral(_) | StringLiteral(_) | BooleanLiteral(_) | NullLiteral(_)
        | BigIntLiteral(_) | RegExpLiteral(_) | Identifier(_) | This(_) | Super(_)
        | MetaProperty(_) | Function(_) | Arrow(_) => true,
        TemplateLiteral(t) => t.expressions.iter().all(literal_primitive),
        Array(a) => a.elements.iter().flatten().all(expr_pure),
        Object(o) => o.properties.iter().all(|m| match m {
            wake_ecma_ast::ObjectMember::Property(p) => key_pure(&p.key) && expr_pure(&p.value),
            wake_ecma_ast::ObjectMember::Spread(_) => false,
        }),
        Unary(u) => {
            use wake_ecma_ast::UnaryOperator::*;
            match u.operator {
                Delete => false,
                Void | Typeof | LogicalNot => expr_pure(&u.argument),
                Plus | Minus | BitwiseNot => literal_primitive(&u.argument),
            }
        }
        Binary(b) => {
            use wake_ecma_ast::BinaryOperator::*;
            match b.operator {
                In | Instanceof => false,
                StrictEq | StrictNotEq => expr_pure(&b.left) && expr_pure(&b.right),
                _ => literal_primitive(&b.left) && literal_primitive(&b.right),
            }
        }
        Logical(l) => expr_pure(&l.left) && expr_pure(&l.right),
        Conditional(c) => expr_pure(&c.test) && expr_pure(&c.consequent) && expr_pure(&c.alternate),
        Sequence(s) => s.expressions.iter().all(expr_pure),
        _ => false,
    }
}

// Coercing an unknown value can run user code or throw. BigInt also has
// operator-specific restrictions, so defer it to the typed optimizer.
fn literal_primitive(e: &Expression) -> bool {
    matches!(
        e,
        Expression::NumberLiteral(_)
            | Expression::StringLiteral(_)
            | Expression::BooleanLiteral(_)
            | Expression::NullLiteral(_)
    )
}

fn key_pure(key: &wake_ecma_ast::PropertyKey) -> bool {
    match key {
        wake_ecma_ast::PropertyKey::Computed(e) => literal_primitive(e),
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
struct RefCollector<'r> {
    refs: &'r mut FxHashSet<Atom>,
}

impl<'a> Visit<'a> for RefCollector<'_> {
    fn visit_expression(&mut self, node: &Expression<'a>) {
        if let Expression::Identifier(id) = node {
            self.refs.insert(id.name);
        }
        walk_expression(self, node);
    }
}

fn collect_refs_stmt(stmt: &Statement, out: &mut FxHashSet<Atom>) {
    RefCollector { refs: out }.visit_statement(stmt);
}

fn collect_refs_expr(e: &Expression, out: &mut FxHashSet<Atom>) {
    RefCollector { refs: out }.visit_expression(e);
}

fn collect_refs_function(f: &wake_ecma_ast::Function, out: &mut FxHashSet<Atom>) {
    RefCollector { refs: out }.visit_function(f);
}

fn collect_refs_class(c: &wake_ecma_ast::Class, out: &mut FxHashSet<Atom>) {
    RefCollector { refs: out }.visit_class(c);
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
    namespace: FxHashMap<Atom, (&'a str, Vec<Atom>)>,
    local_exports: BindingIndex<'a, Option<Atom>>,
    reexport_named: FxHashMap<Atom, (&'a str, Atom)>,
    ns_reexports: FxHashMap<Atom, &'a str>,
    /// Only star traversal needs a combined set of all explicit names.
    provides: FxHashSet<Atom>,
    /// `export * from` 已解析的目标模块 id。
    splat_targets: Vec<u32>,
}

fn mark_namespace(queue: &mut Vec<Ev>, target: u32, keys: &[Atom]) {
    if keys.is_empty() {
        queue.push(Ev::All(target));
    } else {
        queue.extend(keys.iter().map(|&key| Ev::Export(target, key)));
    }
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

type ExportKey = (u32, Atom);

enum Origin {
    Binding(ResolvedBinding),
    Alias(ExportKey),
}

/// A named import exposed via a local export is an indirect export. Namespace
/// imports, in contrast, retain their own local binding identity.
fn explicit_origin(
    info: &LiveIdx<'_>,
    resolve: &dyn Fn(u32, &str) -> Option<u32>,
    (module, name): ExportKey,
) -> Option<Origin> {
    let forward = |(specifier, imported): (&str, Atom)| {
        resolve(module, specifier).map_or(
            Origin::Binding(ResolvedBinding::OpaqueExplicit(module, name)),
            |target| Origin::Alias((target, imported)),
        )
    };
    if let Some(local) = info.local_exports.get(&name).copied() {
        return Some(
            if let Some(import) = local.and_then(|local| info.named.get(&local)) {
                forward(*import)
            } else {
                Origin::Binding(ResolvedBinding::Local(module, local.unwrap_or(name)))
            },
        );
    }
    if let Some(import) = info.reexport_named.get(&name).copied() {
        return Some(forward(import));
    }
    info.ns_reexports.get(&name).map(|specifier| {
        Origin::Binding(resolve(module, specifier).map_or(
            ResolvedBinding::OpaqueExplicit(module, name),
            ResolvedBinding::Namespace,
        ))
    })
}

fn resolve_export_binding(
    idx: &FxHashMap<u32, LiveIdx<'_>>,
    resolve: &dyn Fn(u32, &str) -> Option<u32>,
    module: u32,
    name: Atom,
) -> ExportResolution {
    // One visited set per query, not per path through the same diamond.
    let mut visited = FxHashSet::default();
    let mut pending = vec![(module, name)];
    let mut found = None;
    while let Some(key @ (module, name)) = pending.pop() {
        if !visited.insert(key) {
            continue;
        }
        let Some(info) = idx.get(&module) else {
            continue;
        };
        match explicit_origin(info, resolve, key) {
            Some(Origin::Binding(binding)) => match found {
                None => found = Some(binding),
                Some(previous) if previous == binding => {}
                Some(_) => return ExportResolution::Ambiguous,
            },
            Some(Origin::Alias(target)) => pending.push(target),
            None => pending.extend(info.splat_targets.iter().map(|&id| (id, name))),
        }
    }
    found.map_or(ExportResolution::Missing, ExportResolution::Resolved)
}

/// Multi-source BFS from declarations to consumers. A binding can only become
/// known once and ambiguous once. Equal origins use the shortest route, with
/// source order as a tie breaker. Every emitted getter therefore decreases
/// distance to a declaration, even if two barrels share a cycle and an exit.
struct Route {
    result: ExportResolution,
    distance: usize,
    edge: Option<usize>,
}

fn star_routes(
    idx: &FxHashMap<u32, LiveIdx<'_>>,
    resolve: &dyn Fn(u32, &str) -> Option<u32>,
    parents: &FxHashMap<u32, Vec<(u32, usize)>>,
    closed: &FxHashSet<u32>,
    default_export: Atom,
) -> FxHashMap<ExportKey, Route> {
    let mut routes = FxHashMap::default();
    let mut aliases: FxHashMap<ExportKey, Vec<ExportKey>> = FxHashMap::default();
    let mut queue = std::collections::VecDeque::new();

    // Only follow explicit aliases needed by a star, avoiding unrelated
    // modules and repeated lookups of the same imported name.
    let mut needed = Vec::new();
    for &module in parents.keys() {
        if let Some(info) = idx.get(&module) {
            needed.extend(info.provides.iter().map(|&name| (module, name)));
        }
    }
    while let Some(key @ (module, _)) = needed.pop() {
        let Some(info) = idx.get(&module) else {
            continue;
        };
        let binding = match explicit_origin(info, resolve, key) {
            Some(Origin::Binding(origin)) => origin,
            // A CommonJS module has no static declaration to seed the queue.
            // The explicit export still exists, even if its value is opaque.
            Some(Origin::Alias((target, imported)))
                if !closed.contains(&target)
                    && !idx
                        .get(&target)
                        .is_some_and(|i| i.provides.contains(&imported)) =>
            {
                ResolvedBinding::OpaqueExplicit(target, imported)
            }
            Some(Origin::Alias(target)) => {
                let uses = aliases.entry(target).or_default();
                if uses.is_empty() && !parents.contains_key(&target.0) {
                    needed.push(target);
                }
                uses.push(key);
                continue;
            }
            None => continue,
        };
        routes.insert(
            key,
            Route {
                result: ExportResolution::Resolved(binding),
                distance: 0,
                edge: None,
            },
        );
        queue.push_back(key);
    }

    while let Some(key @ (module, name)) = queue.pop_front() {
        let result = routes[&key].result;
        let distance = routes[&key].distance + 1;
        let mut send = |target, edge| {
            use std::collections::hash_map::Entry;
            match routes.entry(target) {
                Entry::Vacant(slot) => {
                    slot.insert(Route {
                        result,
                        distance,
                        edge,
                    });
                    queue.push_back(target);
                }
                Entry::Occupied(mut slot) => {
                    let old = slot.get_mut();
                    if old.result != result && old.result != ExportResolution::Ambiguous {
                        old.result = ExportResolution::Ambiguous;
                        queue.push_back(target);
                    } else if old.distance == distance && edge < old.edge {
                        old.edge = edge;
                    }
                }
            }
        };
        if let Some(uses) = aliases.get(&key) {
            for &target in uses {
                send(target, None);
            }
        }
        if name != default_export
            && let Some(edges) = parents.get(&module)
        {
            for &(parent, edge) in edges {
                if !idx[&parent].provides.contains(&name) {
                    send((parent, name), Some(edge));
                }
            }
        }
    }
    routes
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
        let mut namespace: FxHashMap<_, _> = liveness
            .namespace_imports
            .iter()
            .map(|(local, specifier)| (*local, (specifier.as_str(), Vec::new())))
            .collect();
        for &(local, key) in &liveness.namespace_members {
            if let Some((_, keys)) = namespace.get_mut(&local) {
                keys.push(key);
            }
        }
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
/// to the earliest shortest forwarding path to the unique binding.
pub fn compute_export_star_plans(
    mods: &FxHashMap<u32, &ModuleLiveness>,
    resolve: &dyn Fn(u32, &str) -> Option<u32>,
    statically_analyzable_esm: &FxHashSet<u32>,
    default_export: Atom,
) -> FxHashMap<u32, Vec<ExportStarPlan>> {
    plan_export_stars(
        mods,
        resolve,
        statically_analyzable_esm,
        default_export,
        None,
    )
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StarImportError {
    Missing,
    Ambiguous,
}

/// Ambiguity is observable through a named import/re-export, not a namespace read.
/// A closed barrel depends on *all* its star sources, including absent names.
pub fn checked_export_star_plans(
    mods: &FxHashMap<u32, &ModuleLiveness>,
    resolve: &dyn Fn(u32, &str) -> Option<u32>,
    statically_analyzable_esm: &FxHashSet<u32>,
    default_export: Atom,
    mut conflict: impl FnMut(u32, &str, Atom, StarImportError),
) -> FxHashMap<u32, Vec<ExportStarPlan>> {
    plan_export_stars(
        mods,
        resolve,
        statically_analyzable_esm,
        default_export,
        Some(&mut conflict),
    )
}

type ReportStarError<'a> = &'a mut dyn FnMut(u32, &str, Atom, StarImportError);

fn plan_export_stars(
    mods: &FxHashMap<u32, &ModuleLiveness>,
    resolve: &dyn Fn(u32, &str) -> Option<u32>,
    statically_analyzable_esm: &FxHashSet<u32>,
    default_export: Atom,
    report: Option<ReportStarError<'_>>,
) -> FxHashMap<u32, Vec<ExportStarPlan>> {
    let idx = liveness_index(mods, resolve);
    let mut closed: FxHashSet<u32> = statically_analyzable_esm
        .iter()
        .copied()
        .filter(|module| idx.contains_key(module))
        .collect();
    // Propagate opacity backwards once per edge, including across cycles.
    let mut parents: FxHashMap<u32, Vec<(u32, usize)>> = FxHashMap::default();
    let mut pending = Vec::new();
    for (&module, info) in &idx {
        if info.splat_targets.len() != mods[&module].reexport_star.len() {
            pending.push(module);
        }
        for (edge, &target) in info.splat_targets.iter().enumerate() {
            parents.entry(target).or_default().push((module, edge));
            if !closed.contains(&target) {
                pending.push(module);
            }
        }
    }
    while let Some(id) = pending.pop() {
        if closed.remove(&id)
            && let Some(dependents) = parents.get(&id)
        {
            pending.extend(dependents.iter().map(|&(parent, _)| parent));
        }
    }
    let mut output = FxHashMap::default();
    for (&module, &liveness) in mods {
        let mut plans = Vec::with_capacity(liveness.reexport_star.len());
        for specifier in &liveness.reexport_star {
            let resolution = if closed.contains(&module) {
                ExportStarResolution::Exact(Vec::new())
            } else {
                ExportStarResolution::Runtime {
                    excluded: idx[&module].provides.iter().copied().collect(),
                }
            };
            plans.push(ExportStarPlan {
                specifier: specifier.clone(),
                resolution,
            });
        }
        output.insert(module, plans);
    }
    // Runtime stars own no static forwarding edges.
    parents.retain(|_, edges| {
        edges.retain(|&(parent, _)| closed.contains(&parent));
        !edges.is_empty()
    });
    let routes = star_routes(&idx, resolve, &parents, &closed, default_export);
    if let Some(conflict) = report {
        // Only diagnose a named request whose entire star surface is known.
        // Sort the (usually few) errors rather than all modules on successful links.
        let mut errors = Vec::new();
        for (&id, facts) in mods {
            let requests = facts
                .named_imports
                .iter()
                .map(|i| (&i.spec, i.imported))
                .chain(
                    facts
                        .reexport_named
                        .iter()
                        .map(|(_, spec, name)| (spec, *name)),
                );
            for (ordinal, (spec, name)) in requests.enumerate() {
                let Some(target) = resolve(id, spec) else {
                    continue;
                };
                if !closed.contains(&target)
                    || idx[&target].splat_targets.is_empty()
                    || idx[&target].provides.contains(&name)
                {
                    continue;
                }
                let issue = match routes.get(&(target, name)).map(|r| r.result) {
                    Some(ExportResolution::Resolved(_)) => continue,
                    Some(ExportResolution::Ambiguous) => StarImportError::Ambiguous,
                    _ => StarImportError::Missing,
                };
                errors.push((id, ordinal, spec, name, issue));
            }
        }
        errors.sort_unstable_by_key(|&(id, ordinal, ..)| (id, ordinal));
        for (id, _, spec, name, issue) in errors {
            conflict(id, spec, name, issue);
        }
    }
    for ((module, name), route) in routes {
        let Some(edge) = route.edge else { continue };
        if route.result != ExportResolution::Ambiguous
            && let ExportStarResolution::Exact(names) =
                &mut output.get_mut(&module).unwrap()[edge].resolution
        {
            names.push(name);
        }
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
pub use direct::{LiveBatch, LiveQueue};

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
                } else if let Some((spec, keys)) = mi.namespace.get(&r)
                    && let Some(t) = resolve(m, spec)
                {
                    mark_namespace(&mut wl, t, keys);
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
                    if let Some((spec, _)) = mi.namespace.get(&local)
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
                        resolve_export_binding(&idx, resolve, m, name)
                    {
                        for t in targets {
                            if resolve_export_binding(&idx, resolve, t, name)
                                == ExportResolution::Resolved(root)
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
                    for (spec, keys) in mi.namespace.values() {
                        if let Some(t) = resolve(m, spec) {
                            mark_namespace(&mut wl, t, keys);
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
                    resolve_export_binding(&idx, resolve, m, name)
                    && mi.splat_targets.iter().copied().any(|target| {
                        resolve_export_binding(&idx, resolve, target, name)
                            == ExportResolution::Resolved(root)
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
