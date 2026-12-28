//! Static AOT DOM binding plan. Identifiers are resolved by the ECMAScript
//! semantic model. Spans only identify occurrences inside this parser owner.
//! The plan never escapes lowering and contains no graph or cache identities.

pub mod cost;
mod derivation;

use cost::{Budget, Candidate, Region, Strategy, choose};
use wake_common::{Atom, FxHashMap, FxHashSet, Interner, Span};
use wake_ecma_ast::{
    ArrowBody, CallExpression, Expression, Function, Ident, ImportSpecifier, MemberProperty,
    ModuleExportName, ObjectExpression, ObjectMember, Pattern, Program, PropertyKey, PropertyKind,
    Statement, VarKind, Visit, walk_expression, walk_function, walk_statement,
};
use wake_ecma_semantic::{DeclKind, SemanticModel, SymbolId};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Api {
    State,
    AutoEffect,
    Store,
    Effect,
    Handle,
    Jsx,
    Template,
    Merge,
    Context,
    Reader,
    Hook,
    HookNamespace,
    HookRuntime,
    Cell,
    Ref,
    Namespace,
}

fn core_api(name: &str) -> Option<Api> {
    Some(match name {
        "useState" => Api::State,
        "useEffect" => Api::AutoEffect,
        "useCell" | "useList" => Api::Cell,
        "useLayoutEffect" | "useBeforeUpdate" => Api::Effect,
        "useImperativeHandle" => Api::Handle,
        "useContext" => Api::Context,
        "useSyncExternalStore" => Api::Store,
        "useExternalStoreReader" | "useContextReader" => Api::Reader,
        "useRef" | "useId" | "bind" | "createContext" | "createPortal" | "mergeProps"
        | "mergeRefs" => Api::Ref,
        _ => return None,
    })
}

impl Api {
    // Reader exports mark already-lowered ESM when a component library is rebundled.
    fn reader_export(self) -> Option<&'static str> {
        match self {
            Self::State => Some("useCell"),
            Self::Store => Some("useExternalStoreReader"),
            _ => None,
        }
    }
}

/// A read of an accessor, a destructured live field or an ordinary binding.
#[derive(Clone, Copy, Debug)]
pub enum Read {
    Call,
    Input(Span),
    Field(Span, Atom),
    Index(Span, usize),
    Rest(Span),
}

#[derive(Clone, Copy)]
pub struct HookInput<'a> {
    pub frame: Span,
    pub index: usize,
    pub default: Option<Expression<'a>>,
    pub rest: bool,
}

#[derive(Default)]
pub struct Plan<'a> {
    /// Resolved state slots, distinct from explicit useCell readers.
    pub states: FxHashSet<SymbolId>,
    pub reads: FxHashMap<Span, Read>,
    pub thunks: FxHashSet<Span>,
    /// Reserve a collision-free runtime binding during parsing, then keep it
    /// only if a live initializer actually needs a shared computation.
    pub derive_import: Option<Ident>,
    pub hook_import: Option<Ident>,
    pub hook_calls: FxHashSet<Span>,
    pub hook_arguments: FxHashSet<Span>,
    pub captures: FxHashMap<Span, Ident>,
    pub inputs: FxHashMap<Span, HookInput<'a>>,
    pub live_owners: FxHashSet<Span>,
    pub computations: FxHashSet<Span>,
    pub getters: FxHashSet<Span>,
    /// Native names for properties of compiler-selected jsxText calls only.
    pub dom_keys: FxHashMap<Span, Ident>,
    /// Getter bodies that need a shared reader allocated with the containing object.
    pub cached_fields: FxHashSet<Span>,
    bindings: Vec<(Span, String)>,
    pub defaults: FxHashMap<(Span, Atom), Expression<'a>>,
    pub quoted: FxHashMap<(Span, Atom), wake_common::JsAtom>,
    pub rests: FxHashMap<Span, &'a wake_ecma_ast::ObjectPattern<'a>>,
    /// Rest element spans whose projection is large enough to share within the module.
    pub rest_helpers: FxHashSet<Span>,
    pub tuples: FxHashMap<Span, Vec<usize>>,
    pub context_readers: FxHashSet<Span>,
    /// Synthetic host calls whose slot object has only own data properties.
    pub data_templates: FxHashSet<Span>,
    pub reader_exports: FxHashMap<Span, &'static str>,
    pub branch_tails: FxHashMap<Span, Vec<Span>>,
    pub branch_values: FxHashSet<Span>,
    /// The outer JSX factory shares its span with its callee, props and
    /// possibly a mergeProps call. Only the factory owns the key reader.
    pub keyed_factories: FxHashMap<Span, (Atom, Span)>,
    /// A nested child owns its own cache, including inside repeated callbacks.
    pub keyed_children: FxHashMap<Span, Vec<Span>>,
    pub key_parameters: FxHashSet<Span>,
    /// Small expressions substituted at use sites. Only scalar expressions
    /// without calls, captures of unknown values or shadowed names qualify.
    pub inline: FxHashMap<Span, Expression<'a>>,
    pub elided: FxHashSet<Span>,
    pub diagnostic: Option<(Span, &'static str)>,
}

/// Link facts for this module only. Reader exports belong to standalone
/// libraries, never to linked barrels or bundled CommonJS factories.
pub struct AotDom<'a> {
    pub semantic: &'a SemanticModel,
    pub linked: &'a [(String, Option<String>, String)],
    pub bundled_commonjs: bool,
}

impl wake_transform::Transform for AotDom<'_> {
    type Output<'ast> = Plan<'ast>;

    fn transform<'ast>(&self, program: &Program<'ast>, interner: &Interner) -> Plan<'ast> {
        let mut plan = analyze_with_imports(program, interner, self.semantic, self.linked);
        if self.bundled_commonjs || !self.linked.is_empty() {
            plan.reader_exports.clear();
        } else {
            plan.validate_reader_exports(program, self.semantic);
        }
        plan
    }
}

impl Plan<'_> {
    /// The host allocates IR symbols; the transform determines their declaration kinds.
    pub fn take_bindings(&mut self) -> impl Iterator<Item = (Span, String, DeclKind)> {
        std::mem::take(&mut self.bindings)
            .into_iter()
            .map(|(span, name)| {
                let kind = if self.rest_helpers.contains(&span) {
                    DeclKind::Function
                } else if self.key_parameters.contains(&span) {
                    DeclKind::Param
                } else if self.branch_values.contains(&span)
                    || self.keyed_factories.contains_key(&span)
                {
                    DeclKind::Let
                } else {
                    DeclKind::Const
                };
                (span, name, kind)
            })
    }

    /// Standalone output renames value Hook imports so another compilation
    /// sees explicit readers. A shared local export would leak that rename.
    fn validate_reader_exports(&mut self, program: &Program<'_>, model: &SemanticModel) {
        if self.reader_exports.is_empty() || self.diagnostic.is_some() {
            return;
        }
        for statement in &program.body {
            let Statement::ExportNamed(export) = statement else {
                continue;
            };
            if export.source.is_some() {
                continue;
            }
            for spec in &export.specifiers {
                if let ModuleExportName::Ident(id) = spec.local
                    && let Some(symbol) = model.resolve_in(0, id.name)
                    && self
                        .reader_exports
                        .contains_key(&model.symbols[symbol as usize].span)
                {
                    self.diagnostic = Some((
                        id.span,
                        "A locally used value Hook cannot share its reader binding with an export. Re-export it separately with export { ... } from '@crab-dev/aot-dom'",
                    ));
                    return;
                }
            }
        }
    }

    /// Parser reservations that neither the module graph nor lowering should keep.
    /// Compare local atoms, since the parser chooses aliases to avoid user bindings.
    pub fn unused_helpers(&self) -> [Option<Atom>; 2] {
        [
            self.derive_import
                .filter(|_| self.computations.is_empty())
                .map(|id| id.name),
            self.hook_import
                .filter(|_| self.captures.is_empty() && self.hook_calls.is_empty())
                .map(|id| id.name),
        ]
    }
}

#[derive(Default)]
struct Facts {
    decls: FxHashMap<(Atom, Span), SymbolId>,
    refs: FxHashMap<(Atom, Span), SymbolId>,
    uses: FxHashMap<SymbolId, Vec<Span>>,
    api: FxHashMap<SymbolId, Api>,
    live: FxHashSet<SymbolId>,
    states: FxHashSet<SymbolId>,
    readers: FxHashSet<SymbolId>,
    hook_results: FxHashSet<SymbolId>,
    returned: FxHashSet<SymbolId>,
    helpers: FxHashSet<SymbolId>,
    initializers: FxHashSet<SymbolId>,
    capturing: FxHashSet<SymbolId>,
    // Helpers are inspected before the component's reader declarations.
    // Keep direct zero-argument calls distinct from forwarding a binding.
    callers: FxHashMap<SymbolId, Vec<(SymbolId, bool)>>,
    hook_members: FxHashSet<Atom>,
    writes: FxHashSet<SymbolId>,
    mutable_rest: FxHashSet<SymbolId>,
    redeclared: FxHashSet<SymbolId>,
    namespace_members: FxHashMap<Atom, Api>,
    linked_members: FxHashMap<(SymbolId, Atom), Api>,
    bound: FxHashSet<String>,
    duplicate_names: FxHashSet<Atom>,
}

fn hook_name(name: &str) -> bool {
    name.strip_prefix("use")
        .and_then(|suffix| suffix.as_bytes().first())
        .is_some_and(u8::is_ascii_uppercase)
}

fn single_return<'a>(body: &[Statement<'a>]) -> Option<Expression<'a>> {
    match body {
        [Statement::Return(ret)] => ret.argument,
        _ => None,
    }
}

fn arrow_value(body: ArrowBody<'_>) -> Option<Expression<'_>> {
    match body {
        ArrowBody::Expression(value) => Some(value),
        ArrowBody::Block(block) => single_return(&block.statements),
    }
}

impl Facts {
    fn jsx_call(&self, call: &CallExpression<'_>) -> bool {
        matches!(self.api(call.callee), Some(Api::Jsx | Api::Template))
    }
    fn jsx_key<'a>(&self, call: &CallExpression<'a>) -> Option<Expression<'a>> {
        let key = *call.arguments.get(2)?;
        // jsxDEV reserves the key position with a synthetic undefined.
        (!key.span().is_dummy() && self.api(call.callee) == Some(Api::Jsx)).then_some(key)
    }
    fn reader_call(&self, c: &CallExpression<'_>) -> bool {
        matches!(c.callee,Expression::Identifier(id) if self.symbol(id).is_some_and(|s|self.readers.contains(&s)))
            && c.arguments.is_empty()
            && !c.optional
    }
    fn binding(&self, id: &Ident) -> Option<SymbolId> {
        self.decls.get(&(id.name, id.span)).copied()
    }
    fn symbol(&self, id: &Ident) -> Option<SymbolId> {
        self.refs.get(&(id.name, id.span)).copied()
    }
    fn api(&self, callee: Expression<'_>) -> Option<Api> {
        if let Expression::Member(member) = callee
            && !member.optional
            && let MemberProperty::Ident(prop) = member.property
            && let Expression::Identifier(owner) = member.object
        {
            let symbol = self.symbol(owner)?;
            if let Some(api) = self.linked_members.get(&(symbol, prop.name)) {
                return Some(*api);
            }
            return match self.api.get(&symbol) {
                Some(Api::Namespace) => self.namespace_members.get(&prop.name).copied(),
                Some(Api::HookNamespace) if self.hook_members.contains(&prop.name) => {
                    Some(Api::Hook)
                }
                _ => None,
            };
        }
        let Expression::Identifier(id) = callee else {
            return None;
        };
        self.api.get(&self.symbol(id)?).copied()
    }
    fn repeatable(&self, expr: Expression<'_>, interner: &Interner) -> bool {
        self.check_expression(expr, interner, false)
    }

    fn check_expression(
        &self,
        expr: Expression<'_>,
        interner: &Interner,
        collection: bool,
    ) -> bool {
        fn string_read(callee: Expression<'_>, interner: &Interner) -> bool {
            let Expression::Member(member) = callee else {
                return false;
            };
            let MemberProperty::Ident(key) = member.property else {
                return false;
            };
            !member.optional
                && interner.with_resolved(key.name, |name| {
                    matches!(
                        name,
                        "includes"
                            | "startsWith"
                            | "endsWith"
                            | "trim"
                            | "toLowerCase"
                            | "toUpperCase"
                    )
                })
        }
        struct Check<'f>(bool, &'f Facts, &'f Interner, bool);
        impl<'a> Visit<'a> for Check<'_> {
            fn visit_expression(&mut self, e: &Expression<'a>) {
                if !self.0 {
                    return;
                }
                match e {
                    Expression::Identifier(_)
                    | Expression::NumberLiteral(_)
                    | Expression::BooleanLiteral(_)
                    | Expression::StringLiteral(_)
                    | Expression::NullLiteral(_)
                    | Expression::BigIntLiteral(_) => {}
                    Expression::Call(call) if self.1.reader_call(call) => {}
                    Expression::Call(call)
                        if !call.optional
                            && matches!(call.callee, Expression::Identifier(id) if self.1.symbol(id).is_some_and(|s|self.1.helpers.contains(&s))) =>
                    {
                        for arg in &call.arguments {
                            self.visit_expression(arg);
                        }
                    }
                    Expression::Call(call)
                        if self.3 && !call.optional && string_read(call.callee, self.2) =>
                    {
                        walk_expression(self, e)
                    }
                    Expression::Call(call)
                        if !call.optional
                            && call.arguments.len() == 1
                            && matches!(call.callee,Expression::Identifier(id)
                                if self.1.symbol(id).is_none() && self.2.resolve(id.name) == "Boolean") =>
                    {
                        self.visit_expression(&call.arguments[0])
                    }
                    Expression::Unary(u) if u.operator == wake_ecma_ast::UnaryOperator::Delete => {
                        self.0 = false
                    }
                    Expression::Binary(_)
                    | Expression::Unary(_)
                    | Expression::Member(_)
                    | Expression::Logical(_)
                    | Expression::Conditional(_)
                    | Expression::TemplateLiteral(_) => walk_expression(self, e),
                    _ => self.0 = false,
                }
            }
        }
        let mut check = Check(true, self, interner, collection);
        check.visit_expression(&expr);
        check.0
    }

    // Stricter proof for helper calls used in branch guards and explicit layout dependencies.
    fn collection(&self, mut expr: Expression<'_>, interner: &Interner) -> bool {
        while let Expression::Call(call) = expr {
            let Expression::Member(method) = call.callee else {
                return false;
            };
            let MemberProperty::Ident(key) = method.property else {
                return false;
            };
            let [Expression::Arrow(callback), rest @ ..] = call.arguments.as_slice() else {
                return false;
            };
            let Some(body) = arrow_value(callback.body) else {
                return false;
            };
            if call.optional
                || method.optional
                || callback.is_async
                || !interner.with_resolved(key.name, |name| {
                    matches!(
                        name,
                        "filter" | "map" | "reduce" | "find" | "some" | "every" | "findIndex"
                    )
                })
                || !callback
                    .params
                    .iter()
                    .all(|arg| matches!(arg, Pattern::Ident(_)))
                || !self.check_expression(body, interner, true)
                || !rest.iter().all(|arg| self.repeatable(*arg, interner))
            {
                return false;
            }
            expr = method.object;
            if self.repeatable(expr, interner) {
                return true;
            }
        }
        false
    }
    fn live_expr(&self, expr: Expression<'_>, interner: &Interner) -> bool {
        struct Find<'f>(&'f Facts, bool, &'f Interner);
        impl<'a> Visit<'a> for Find<'_> {
            fn visit_expression(&mut self, e: &Expression<'a>) {
                if self.1 {
                    return;
                }
                match e {
                    Expression::Identifier(id) => {
                        self.1 = self.0.symbol(id).is_some_and(|s| self.0.live.contains(&s))
                    }
                    Expression::Arrow(_) | Expression::Function(_) | Expression::Class(_) => {}
                    Expression::Call(c)
                        if self.0.reader_call(c)
                            || matches!(c.callee,Expression::Identifier(id) if self.0.symbol(id).is_some_and(|s|self.0.capturing.contains(&s))) =>
                    {
                        self.1 = true
                    }
                    Expression::Call(c) if self.0.jsx_call(c) => {
                        // Props and children have their own subscriptions. Only
                        // the key can change this factory's identity.
                        if let Some(key) = self.0.jsx_key(c) {
                            self.visit_expression(&key);
                        }
                    }
                    Expression::Call(c) if self.0.live_collection_callback(c, self.2) => {
                        self.1 = true
                    }
                    _ => walk_expression(self, e),
                }
            }
        }
        let mut find = Find(self, false, interner);
        find.visit_expression(&expr);
        find.1
    }
}

pub fn analyze<'a>(program: &Program<'a>, interner: &Interner, model: &SemanticModel) -> Plan<'a> {
    analyze_with_imports(program, interner, model, &[])
}

/// Linker facts use stable names. Resolve them only at import declarations
/// in this parser generation, so inner bindings can safely shadow the alias.
pub fn analyze_with_imports<'a>(
    program: &Program<'a>,
    interner: &Interner,
    model: &SemanticModel,
    linked: &[(String, Option<String>, String)],
) -> Plan<'a> {
    let mut imports = Vec::new();
    let mut linked_members = Vec::new();
    let mut linked_names = FxHashMap::default();
    for (local, member, export) in linked {
        if let Some(api) = core_api(export) {
            let local = interner.intern(local);
            if let Some(member) = member {
                linked_members.push((local, interner.intern(member), api));
            } else {
                linked_names.insert(local, api);
            }
        }
    }
    let mut derive = None;
    let mut hook_import = None;
    let mut text_mount = false;
    let mut targeted = false;
    for statement in &program.body {
        let Statement::Import(import) = statement else {
            continue;
        };
        let source = interner.resolve_js(import.source);
        let path = source.as_str().unwrap_or("");
        let runtime = matches!(
            path,
            "@crab-dev/aot-dom/jsx-runtime" | "@crab-dev/aot-dom/jsx-dev-runtime"
        );
        let core = path == "@crab-dev/aot-dom";
        // An import reserved solely for a Hook must not opt unrelated functions into JSX.
        let hook_helper = runtime
            && import.span.is_dummy()
            && import.specifiers.iter().all(|spec| matches!(spec, ImportSpecifier::Named { imported: ModuleExportName::Ident(id), .. } if interner.with_resolved(id.name, |name| matches!(name, "derive" | "hookArgs"))));
        targeted |= (runtime && !hook_helper) || core;
        for spec in &import.specifiers {
            if !linked_names.is_empty() || !linked_members.is_empty() {
                let local = match spec {
                    ImportSpecifier::Named { local, .. }
                    | ImportSpecifier::Default { local, .. }
                    | ImportSpecifier::Namespace { local, .. } => local,
                };
                if let Some(&api) = linked_names.get(&local.name) {
                    targeted = true;
                    imports.push((*local, api));
                    continue;
                }
                if linked_members
                    .iter()
                    .any(|(name, _, _)| *name == local.name)
                {
                    targeted = true;
                    imports.push((*local, Api::HookNamespace));
                    continue;
                }
            }
            if !core
                && !runtime
                && !matches!(path, "react" | "preact/hooks")
                && let ImportSpecifier::Namespace { local, .. } = spec
            {
                imports.push((*local, Api::HookNamespace));
                continue;
            }
            if core && let ImportSpecifier::Namespace { local, .. } = spec {
                imports.push((*local, Api::Namespace));
                continue;
            }
            let ImportSpecifier::Named {
                imported: ModuleExportName::Ident(id),
                local,
                ..
            } = spec
            else {
                continue;
            };
            let name = interner.resolve(id.name);
            let api = match name.as_str() {
                "jsxText" | "domTemplate"
                    if path == "@crab-dev/aot-dom/static" && import.span.is_dummy() =>
                {
                    text_mount = true;
                    targeted = true;
                    Api::Jsx
                }
                // The synthetic JSX import precedes the redirected state import.
                // Rebundled ESM has ordinary identifiers and is already lowered.
                "textState" | "scalarState" if text_mount && path == "@crab-dev/aot-dom/static" => {
                    Api::State
                }
                "hookArgs" if runtime && import.span.is_dummy() => {
                    hook_import = Some(*local);
                    continue;
                }
                "hookArgs" if runtime => Api::HookRuntime,
                "derive" if runtime && import.span.is_dummy() => {
                    derive = Some(*local);
                    continue;
                }
                "jsx" | "jsxs" | "jsxDEV" if runtime && import.span.is_dummy() => Api::Jsx,
                "jsxBasic" | "jsxBasicAttrs" | "jsxFields" | "jsxHtml" | "jsxRows"
                | "jsxTemplate" | "jsxRecord"
                    if path == "@crab-dev/aot-dom/jsx-runtime" && import.span.is_dummy() =>
                {
                    if matches!(name.as_str(), "jsxTemplate" | "jsxRecord") {
                        Api::Template
                    } else {
                        Api::Jsx
                    }
                }
                "mergeProps" if runtime && import.span.is_dummy() => Api::Merge,
                name if core => match core_api(name) {
                    Some(api) => api,
                    None => continue,
                },
                name if !core && !matches!(path, "react" | "preact/hooks") && hook_name(name) => {
                    Api::Hook
                }
                _ => continue,
            };
            imports.push((*local, api));
        }
    }
    // A .ts module can forward a named Hook through several layers without
    // emitting JSX or importing any runtime helpers itself. Such modules only
    // opt their own Hook bodies in; unrelated functions retain JS semantics.
    if !targeted && hook_import.is_none() && !imports.iter().any(|(_, api)| *api == Api::Hook) {
        return Plan::default();
    }
    let mut facts = Facts::default();
    for b in &model.binding_occurrences {
        facts.decls.insert((b.name, b.span), b.symbol);
        if model.symbols[b.symbol as usize].span != b.span {
            facts.redeclared.insert(b.symbol);
        }
        if !facts.bound.insert(interner.resolve(b.name)) {
            facts.duplicate_names.insert(b.name);
        }
    }
    // A body var can receive its initial value from a parameter without an
    // explicit source reference. Replacing the parameter loses that copy.
    facts
        .redeclared
        .extend(model.parameter_copies.iter().map(|copy| copy.parameter));
    for r in &model.references {
        if let Some(s) = r.resolved {
            facts.refs.insert((r.name, r.span), s);
            if r.access.is_write() {
                facts.writes.insert(s);
            }
            facts.uses.entry(s).or_default().push(r.span);
            facts.bound.insert(interner.resolve(r.name));
        }
    }
    if imports.iter().any(|(_, kind)| *kind == Api::Namespace) {
        for name in [
            "useState",
            "useCell",
            "useList",
            "useEffect",
            "useLayoutEffect",
            "useBeforeUpdate",
            "useImperativeHandle",
            "useRef",
            "bind",
            "createContext",
            "createPortal",
            "mergeProps",
            "mergeRefs",
            "useId",
            "useContext",
            "useContextReader",
            "useSyncExternalStore",
            "useExternalStoreReader",
        ] {
            if let Some(api) = core_api(name) {
                facts.namespace_members.insert(interner.intern(name), api);
            }
        }
    }
    for (local, kind) in imports {
        if let Some(s) = facts.binding(&local) {
            facts.api.insert(s, kind);
            if kind == Api::HookNamespace {
                for &(name, member, api) in &linked_members {
                    if name == local.name {
                        facts.linked_members.insert((s, member), api);
                    }
                }
            }
        }
    }
    // A declaration can be called above its definition. Its resolved symbol
    // keeps a shadowing parameter with the same name out of this set.
    for (i, s) in model.symbols.iter().enumerate() {
        if !facts.api.contains_key(&(i as u32))
            && hook_name(&interner.resolve(s.name))
            && matches!(s.decl_kind, wake_ecma_semantic::DeclKind::Function)
        {
            facts.api.insert(i as u32, Api::Hook);
        }
    }
    let mut builder = Builder {
        text_mount,
        model,
        facts,
        interner,
        plan: Plan {
            derive_import: derive,
            hook_import,
            ..Plan::default()
        },
        declaration: false,
        in_function: false,
        hooks_only: !targeted,
        hook: false,
        top: FxHashSet::default(),
        allowed: FxHashSet::default(),
        arrays: FxHashMap::default(),
        dependencies: FxHashSet::default(),
        arrows: FxHashMap::default(),
        pending: Vec::new(),
        in_loop: false,
        hot: FxHashSet::default(),
    };
    for (&(_, span), symbol) in &builder.facts.decls {
        if !text_mount
            // Local ESM exports are not evaluated references. A pure
            // forwarder must retain the package's public value API.
            && builder.facts.uses.contains_key(symbol)
            && let Some(name) = builder
                .facts
                .api
                .get(symbol)
                .and_then(|api| api.reader_export())
        {
            builder.plan.reader_exports.insert(span, name);
        }
    }
    builder.helpers(&program.body);
    builder.visit_program(program);
    builder.resolve_dependencies();
    builder.select();
    let mut captures: Vec<_> = builder.plan.captures.keys().copied().collect();
    captures.sort_unstable_by_key(|s| s.lo);
    for span in captures {
        builder.owner(span);
    }
    builder.plan.states = builder.facts.states;
    builder.plan
}

#[derive(Default)]
struct Branches {
    live: bool,
    values: Vec<Span>,
    keyed: Vec<(Span, Atom, Span)>,
}

impl Branches {
    fn test(&mut self, b: &Builder<'_, '_>, test: Expression<'_>) -> bool {
        self.live |= b.facts.live_expr(test, b.interner);
        b.facts.repeatable(test, b.interner)
    }

    fn key(&mut self, b: &Builder<'_, '_>, c: &CallExpression<'_>) -> bool {
        if let Expression::Identifier(id) = c.callee
            && let Some(key) = b.facts.jsx_key(c)
            && b.facts.live_expr(key, b.interner)
        {
            self.keyed.push((c.span, id.name, key.span()));
            self.live = true;
            return true;
        }
        false
    }

    // A child expression already has a reader. Only cache factories at
    // branch leaves, never ones in arbitrary calls, lists or explicit readers.
    fn child_keys(&mut self, b: &Builder<'_, '_>, value: Expression<'_>) {
        match value {
            Expression::Call(c) => {
                self.key(b, c);
            }
            Expression::Conditional(c) => {
                self.child_keys(b, c.consequent);
                self.child_keys(b, c.alternate);
            }
            Expression::Logical(l) => self.child_keys(b, l.right),
            _ => {}
        }
    }

    fn value(&mut self, b: &Builder<'_, '_>, value: Expression<'_>) -> bool {
        match value {
            Expression::Call(c) if b.facts.jsx_call(c) => {
                if !self.key(b, c) {
                    self.values.push(c.span);
                }
                true
            }
            Expression::NullLiteral(_) | Expression::BooleanLiteral(_) => true,
            Expression::Logical(l) => self.test(b, l.left) && self.value(b, l.right),
            Expression::Conditional(c) => {
                self.test(b, c.test) && self.value(b, c.consequent) && self.value(b, c.alternate)
            }
            _ => false,
        }
    }

    fn statement(&mut self, b: &Builder<'_, '_>, stmt: Statement<'_>) -> bool {
        match stmt {
            Statement::Return(r) => r.argument.is_some_and(|v| self.value(b, v)),
            Statement::Block(block) if block.body.len() == 1 => self.statement(b, block.body[0]),
            Statement::If(branch) => branch.alternate.is_some_and(|other| {
                self.test(b, branch.test)
                    && self.statement(b, branch.consequent)
                    && self.statement(b, other)
            }),
            Statement::Switch(s) => self.test(b, s.discriminant)
                && s.cases.iter().any(|case| case.test.is_none())
                && s.cases.iter().all(|case| {
                    case.test.is_none_or(|test| self.test(b, test))
                        && matches!(case.consequent.as_slice(),[stmt] if self.statement(b,*stmt))
                }),
            _ => false,
        }
    }
}

struct Scalar<'a> {
    symbol: SymbolId,
    decl: Span,
    expr: Expression<'a>,
    shared: Candidate,
    inline: Candidate,
}

struct Builder<'i, 'a> {
    text_mount: bool,
    model: &'i SemanticModel,
    facts: Facts,
    interner: &'i Interner,
    plan: Plan<'a>,
    arrows: FxHashMap<Span, Ident>,
    pending: Vec<Scalar<'a>>,
    in_loop: bool,
    hot: FxHashSet<Span>,
    declaration: bool,
    in_function: bool,
    hooks_only: bool,
    hook: bool,
    top: FxHashSet<Span>,
    allowed: FxHashSet<Span>,
    arrays: FxHashMap<SymbolId, (Span, bool)>,
    dependencies: FxHashSet<Span>,
}

impl<'a> Builder<'_, 'a> {
    // Ordinary derived values accept pure helpers. Branch guards and explicit
    // dependency arrays additionally require a proof that the helper is closed.
    fn helpers(&mut self, stmts: &[Statement<'a>]) {
        struct Closed<'f> {
            facts: &'f Facts,
            model: &'f SemanticModel,
            span: Span,
            ok: bool,
        }
        impl<'a> Visit<'a> for Closed<'_> {
            fn visit_expression(&mut self, e: &Expression<'a>) {
                if let Expression::Identifier(id) = e {
                    self.ok &= self.facts.symbol(id).is_some_and(|s| {
                        let span = self.model.symbols[s as usize].span;
                        span.lo >= self.span.lo && span.hi <= self.span.hi
                    });
                } else if self.ok {
                    walk_expression(self, e)
                }
            }
        }
        for &stmt in stmts {
            let stmt = match stmt {
                Statement::ExportNamed(e) => e.declaration.unwrap_or(stmt),
                _ => stmt,
            };
            let (id, span, params, body, asynchronous) = match stmt {
                Statement::FunctionDeclaration(f) => {
                    let (Some(id), Some(body)) = (f.id, f.body) else {
                        continue;
                    };
                    (
                        id,
                        f.span,
                        &f.params,
                        ArrowBody::Block(body),
                        f.is_async || f.is_generator,
                    )
                }
                Statement::VariableDeclaration(d)
                    if d.kind == VarKind::Const && d.declarations.len() == 1 =>
                {
                    let v = &d.declarations[0];
                    let Pattern::Ident(id) = v.id else { continue };
                    match v.init {
                        Some(Expression::Arrow(a)) => (*id, a.span, &a.params, a.body, a.is_async),
                        Some(Expression::Function(f)) if let Some(body) = f.body => (
                            *id,
                            f.span,
                            &f.params,
                            ArrowBody::Block(body),
                            f.is_async || f.is_generator,
                        ),
                        _ => continue,
                    }
                }
                _ => continue,
            };
            let Some(symbol) = self.facts.binding(&id) else {
                continue;
            };
            if asynchronous || self.facts.helper_body(symbol, params, body, self.interner) {
                self.facts.initializer(symbol);
                continue;
            }
            let Some(value) = arrow_value(body) else {
                continue;
            };
            if self.facts.api.contains_key(&symbol)
                || self.facts.writes.contains(&symbol)
                || self.facts.redeclared.contains(&symbol)
                || !params.iter().all(|p| matches!(p, Pattern::Ident(_)))
                || !(self.facts.repeatable(value, self.interner)
                    || self.facts.collection(value, self.interner))
            {
                continue;
            }
            let mut closed = Closed {
                facts: &self.facts,
                model: self.model,
                span,
                ok: true,
            };
            closed.visit_expression(&value);
            if closed.ok {
                self.facts.helpers.insert(symbol);
            }
        }
    }

    fn mark(&mut self, id: &Ident, read: Option<Read>) {
        let Some(s) = self.facts.binding(id) else {
            return;
        };
        self.facts.live.insert(s);
        self.facts.propagate(s, false);
        if let (Some(read), Some(uses)) = (read, self.facts.uses.get(&s)) {
            for &at in uses {
                self.plan.reads.insert(at, read);
            }
        }
    }

    fn fresh_name(&self) -> String {
        let mut name = format!("__aot{}", self.plan.bindings.len());
        while self.facts.bound.contains(&name) {
            name.push('_');
        }
        name
    }

    fn owner(&mut self, span: Span) {
        let name = self.fresh_name();
        self.facts.bound.insert(name.clone());
        self.plan.bindings.push((span, name));
    }

    fn share_rest(&self, object: &wake_ecma_ast::ObjectPattern<'_>, id: &Ident) -> Option<bool> {
        let sites = u32::try_from(self.facts.uses.get(&self.facts.binding(id)?)?.len()).ok()?;
        if sites < 2 {
            return Some(false);
        }
        // Both forms pass the owner and return a fresh object at every read.
        // Count the repeated arrow and a lower bound for the retained keys.
        // Defaults are dropped and aliases/escaping can only increase savings.
        let rest = u32::try_from(self.interner.resolve(id.name).len()).ok()?;
        let mut bytes = 11u32.checked_add(rest.checked_mul(2)?)?;
        for p in &object.properties {
            let len = match p.key {
                PropertyKey::Ident(key) => self.interner.resolve(key.name).len(),
                PropertyKey::String(key) => self.interner.resolve_js(key.value).as_str()?.len(),
                _ => return None,
            };
            bytes = bytes
                .checked_add(u32::try_from(len).ok()?)?
                .checked_add(1)?;
        }
        let name = u32::try_from(self.fresh_name().len()).ok()?;
        let definition = bytes.checked_add(20)?.checked_add(name)?;
        let shared = Candidate::shared(definition, name, sites)?;
        let inline = Candidate {
            work: 1,
            allocations: 2,
            ..Candidate::inline(bytes, sites)?
        };
        Some(
            shared.bytes < inline.bytes
                && choose(Region::Cold, inline, &[shared], &mut Budget::new(0)).strategy
                    == Strategy::Shared,
        )
    }

    // A fresh projection per read would lose writes such as
    // `rest.expanded = bind(...)`. Inspect only bodies with rest bindings.
    fn find_mutable_rest(
        &mut self,
        params: &[Pattern<'a>],
        body: &[Statement<'a>],
        expression: Option<Expression<'a>>,
    ) {
        let mut candidates = FxHashSet::default();
        let mut candidate = |pattern| {
            if let Pattern::Object(obj) = pattern
                && let Some(rest) = obj.rest
                && let Pattern::Ident(id) = rest.argument
                && let Some(symbol) = self.facts.binding(id)
            {
                candidates.insert(symbol);
            }
        };
        for &param in params {
            candidate(param);
        }
        for stmt in body {
            if let Statement::VariableDeclaration(d) = stmt
                && d.kind == VarKind::Const
            {
                for decl in &d.declarations {
                    candidate(decl.id);
                }
            }
        }
        if candidates.is_empty() {
            return;
        }
        struct Writes<'s> {
            facts: &'s mut Facts,
            candidates: FxHashSet<SymbolId>,
        }
        impl Writes<'_> {
            // Follow only assignment targets, never computed keys or defaults.
            fn target(&mut self, target: Expression<'_>) {
                match target {
                    Expression::Member(m) => {
                        if let Expression::Identifier(id) = m.object
                            && let Some(symbol) = self.facts.symbol(id)
                            && self.candidates.remove(&symbol)
                        {
                            self.facts.mutable_rest.insert(symbol);
                        }
                    }
                    Expression::Array(a) => {
                        for &item in a.elements.iter().flatten() {
                            self.target(item);
                        }
                    }
                    Expression::Object(o) => {
                        for member in &o.properties {
                            self.target(match member {
                                ObjectMember::Property(p) => p.value,
                                ObjectMember::Spread(s) => s.argument,
                            });
                        }
                    }
                    Expression::Assignment(a) => self.target(a.left),
                    Expression::Spread(s) => self.target(s.argument),
                    _ => {}
                }
            }
        }
        impl<'a> Visit<'a> for Writes<'_> {
            fn visit_statement(&mut self, statement: &Statement<'a>) {
                if self.candidates.is_empty() {
                    return;
                }
                let left = match statement {
                    Statement::ForIn(s) => Some(s.left),
                    Statement::ForOf(s) => Some(s.left),
                    _ => None,
                };
                if let Some(wake_ecma_ast::ForLeft::Target(target)) = left {
                    self.target(target);
                }
                walk_statement(self, statement);
            }

            fn visit_expression(&mut self, e: &Expression<'a>) {
                if self.candidates.is_empty() {
                    return;
                }
                match e {
                    Expression::Assignment(a) => self.target(a.left),
                    Expression::Update(u) => self.target(u.argument),
                    Expression::Unary(u) if u.operator == wake_ecma_ast::UnaryOperator::Delete => {
                        self.target(u.argument)
                    }
                    _ => {}
                }
                walk_expression(self, e);
            }
        }
        let mut writes = Writes {
            facts: &mut self.facts,
            candidates,
        };
        if let Some(value) = expression {
            writes.visit_expression(&value);
        }
        for stmt in body {
            writes.visit_statement(stmt);
        }
    }

    fn fields(&mut self, pattern: Pattern<'a>) {
        // Replacing a pattern removes its lexical bindings. A write or an
        // implicit parameter copy needs the entire native pattern to survive.
        let projectable = |id: &Ident| {
            self.facts.binding(id).is_some_and(|symbol| {
                !self.facts.writes.contains(&symbol)
                    && !self.facts.redeclared.contains(&symbol)
                    && !self.facts.mutable_rest.contains(&symbol)
            })
        };
        if let Pattern::Array(array) = pattern {
            if !array
                .elements
                .iter()
                .flatten()
                .all(|p| matches!(p, Pattern::Ident(id) if projectable(id)))
            {
                return;
            }
            self.owner(array.span);
            for (index, item) in array.elements.iter().enumerate() {
                if let Some(Pattern::Ident(id)) = item {
                    self.mark(id, Some(Read::Index(array.span, index)));
                }
            }
            return;
        }
        let Pattern::Object(object) = pattern else {
            return;
        };
        if object.rest.is_some_and(|r| !matches!(r.argument, Pattern::Ident(id) if projectable(id)))
            || !object.properties.iter().all(|p| {
                !p.computed && (matches!(p.key, PropertyKey::Ident(_)) ||
                    matches!(p.key, PropertyKey::String(s) if self.interner.resolve_js(s.value).as_str().is_some()))
                    && match p.value {
                    Pattern::Ident(id) => projectable(id),
                    Pattern::Assignment(a) => matches!(a.left, Pattern::Ident(id) if projectable(id))
                        && self.facts.repeatable(a.right, self.interner),
                    _ => false,
                }
            })
        {
            return;
        }
        // A default expression may refer to an earlier field, or hit the TDZ
        // of this very binding. Expanding its reads inline would change JS
        // ordering and could recursively lower the same default forever.
        let referenced_here = |id: &Ident| {
            self.facts
                .binding(id)
                .and_then(|symbol| self.facts.uses.get(&symbol))
                .is_some_and(|uses| {
                    uses.iter()
                        .any(|at| at.lo >= object.span.lo && at.hi <= object.span.hi)
                })
        };
        let mut keys = FxHashSet::default();
        for prop in &object.properties {
            let name = match prop.key {
                PropertyKey::Ident(id) => id.name,
                PropertyKey::String(s) => self
                    .interner
                    .intern(self.interner.resolve_js(s.value).as_str().unwrap()),
                _ => unreachable!(),
            };
            let binding = match prop.value {
                Pattern::Assignment(a) => a.left,
                value => value,
            };
            if !keys.insert(name) || matches!(binding, Pattern::Ident(id) if referenced_here(id)) {
                return;
            }
        }
        if matches!(object.rest.map(|r| r.argument), Some(Pattern::Ident(id)) if referenced_here(id))
        {
            return;
        }
        self.owner(object.span);
        for prop in &object.properties {
            let key = match prop.key {
                PropertyKey::Ident(key) => key.name,
                PropertyKey::String(s) => {
                    let name = self
                        .interner
                        .intern(self.interner.resolve_js(s.value).as_str().unwrap());
                    self.plan.quoted.insert((object.span, name), s.value);
                    name
                }
                _ => unreachable!(),
            };
            let mut binding = prop.value;
            if let Pattern::Assignment(a) = binding {
                binding = a.left;
                self.owner(a.right.span());
                self.plan.defaults.insert((object.span, key), a.right);
            }
            if let Pattern::Ident(id) = binding {
                self.mark(id, Some(Read::Field(object.span, key)));
            }
        }
        if let Some(rest) = object.rest
            && let Pattern::Ident(id) = rest.argument
        {
            self.plan.rests.insert(object.span, object);
            if self.share_rest(object, id) == Some(true) {
                self.owner(rest.span);
                self.plan.rest_helpers.insert(rest.span);
            }
            self.mark(id, Some(Read::Rest(object.span)));
        }
    }

    // An inline Hook field follows the same purity check as a named const.
    // Simple field forwarding only needs a getter. Keep the expensive or
    // allocating computation outside the getter so reads share one result.
    fn cache_hook_field(&mut self, value: Expression<'a>) {
        if self.plan.derive_import.is_some()
            && (matches!(value, Expression::Call(_))
                || !self.facts.repeatable(value, self.interner))
        {
            self.thunk(value);
            self.plan.cached_fields.insert(value.span());
        }
    }

    fn hook_result(&mut self, expr: Expression<'a>) {
        match expr {
            Expression::Object(o) => self.props(o, false),
            Expression::Array(a)
                if !a
                    .elements
                    .iter()
                    .flatten()
                    .any(|e| matches!(e, Expression::Spread(_))) =>
            {
                let live: Vec<_> = a
                    .elements
                    .iter()
                    .enumerate()
                    .filter_map(|(i, e)| {
                        let value = (*e)?;
                        if !self.facts.derivation(value, self.interner) {
                            return None;
                        }
                        self.cache_hook_field(value);
                        Some(i)
                    })
                    .collect();
                if !live.is_empty() {
                    if self
                        .facts
                        .duplicate_names
                        .contains(&self.interner.intern("Object"))
                        || self
                            .facts
                            .decls
                            .keys()
                            .any(|(name, _)| *name == self.interner.intern("Object"))
                    {
                        self.plan.diagnostic = Some((
                            a.span,
                            "dynamic Hook tuple requires the unshadowed Object builtin",
                        ));
                    }
                    self.plan.tuples.insert(a.span, live);
                }
            }
            _ => {}
        }
    }

    fn has_hook_capture(&self, stmts: &[Statement<'a>]) -> bool {
        stmts.iter().any(|stmt| {
            let Statement::VariableDeclaration(d) = stmt else {return false};
            d.declarations.iter().any(|decl| {
                let Some(Expression::Call(c))=decl.init else {return false};
                let Expression::Member(m)=c.callee else {return false};
                self.facts.api(m.object)==Some(Api::HookRuntime)
                    && matches!(m.property,MemberProperty::Ident(k) if self.interner.with_resolved(k.name,|n| n=="capture"))
            })
        })
    }

    fn hook_parameters(&mut self, span: Span, name: Ident, params: &[Pattern<'a>]) {
        let Some(last) = params.last() else { return };
        let in_signature = |id: &Ident| {
            self.facts.binding(id).is_some_and(|s| {
                self.facts.writes.contains(&s)
                    || self
                        .facts
                        .uses
                        .get(&s)
                        .is_some_and(|uses| uses.iter().any(|at| at.lo <= last.span().hi))
            })
        };
        // Preserve native parameter ordering, including defaults referencing earlier bindings.
        if params.iter().any(|param| match param {
            Pattern::Ident(id) => in_signature(id),
            Pattern::Assignment(a) => {
                !matches!(a.left, Pattern::Ident(id) if !in_signature(id))
                    || !matches!(
                        a.right,
                        Expression::NumberLiteral(_)
                            | Expression::BooleanLiteral(_)
                            | Expression::StringLiteral(_)
                            | Expression::NullLiteral(_)
                    )
            }
            _ => false,
        }) {
            return;
        }
        for (index, &param) in params.iter().enumerate() {
            let (target, default, rest) = match param {
                Pattern::Assignment(a) => (a.left, Some(a.right), false),
                Pattern::Rest(r) => (r.argument, None, true),
                _ => (param, None, false),
            };
            let key = target.span();
            match target {
                Pattern::Ident(id) => {
                    if !self
                        .facts
                        .binding(id)
                        .is_some_and(|s| self.facts.uses.contains_key(&s))
                    {
                        continue;
                    }
                    self.mark(id, Some(Read::Input(key)));
                }
                Pattern::Object(_) | Pattern::Array(_) => {
                    let prior = self.plan.bindings.len();
                    self.fields(target);
                    if self.plan.bindings.len() == prior {
                        continue;
                    }
                }
                _ => continue,
            }
            self.plan.captures.insert(span, name);
            self.plan.inputs.insert(
                key,
                HookInput {
                    frame: span,
                    index,
                    default,
                    rest,
                },
            );
        }
    }

    fn body(
        &mut self,
        span: Span,
        params: &[Pattern<'a>],
        stmts: &[Statement<'a>],
        name: Option<Ident>,
        expression: Option<Expression<'a>>,
    ) {
        self.hook = name.is_some_and(|id| hook_name(&self.interner.resolve(id.name)));
        let component = match name {
            Some(id) => self.interner.with_resolved(id.name, |value| {
                value.as_bytes().first().is_some_and(u8::is_ascii_uppercase)
            }),
            None if self.in_function => false,
            None => {
                let jsx =
                    |value| matches!(value, Some(Expression::Call(c)) if self.facts.jsx_call(c));
                jsx(expression)
                    || stmts.iter().any(|statement| {
                        matches!(statement, Statement::Return(ret) if jsx(ret.argument))
                    })
            }
        };
        self.declaration = self.hook || (!self.hooks_only && component);
        self.helpers(stmts);
        if !self.declaration {
            return;
        }
        self.find_mutable_rest(params, stmts, expression);
        if self.hook
            && self.plan.hook_import.is_some()
            && let Some(id) = name
        {
            // Compiled ESM already captures its own call frame.
            if self.has_hook_capture(stmts) {
                self.hook = false;
                self.declaration = false;
                return;
            }
            self.hook_parameters(span, id, params);
        } else if let [param] = params {
            match param {
                Pattern::Object(_) => self.fields(*param),
                Pattern::Ident(id) => self.mark(id, None),
                _ => {}
            }
        }
        for stmt in stmts {
            // Alias only when the entire container is private to this return.
            // Other uses can observe the local value's own identity and timing.
            if self.hook
                && let Statement::Return(ret) = stmt
                && let Some(Expression::Identifier(id)) = ret.argument
                && let Some(symbol) = self.facts.symbol(id)
                && self
                    .facts
                    .uses
                    .get(&symbol)
                    .is_some_and(|uses| uses.len() == 1)
            {
                self.facts.returned.insert(symbol);
            }
            self.top.insert(stmt.span());
        }
    }

    fn conditional_tail(&mut self, stmts: &[Statement<'a>]) {
        let Some((&last, before)) = stmts.split_last() else {
            return;
        };
        let mut branches = Branches::default();
        if !branches.statement(self, last) {
            return;
        }
        let mut start = last.span();
        for &stmt in before.iter().rev() {
            let Statement::If(branch) = stmt else { break };
            if branch.alternate.is_some() {
                break;
            }
            // A failed prefix must not leave any holders in the accepted tail.
            let mut prefix = Branches::default();
            if !prefix.test(self, branch.test) || !prefix.statement(self, branch.consequent) {
                break;
            }
            branches.live |= prefix.live;
            branches.values.extend(prefix.values);
            branches.keyed.extend(prefix.keyed);
            start = branch.span;
        }
        self.branches(start, branches);
    }

    fn keyed_holders(&mut self, branches: &mut Branches, child: bool) {
        for (site, helper, key) in branches.keyed.drain(..) {
            self.plan.keyed_factories.insert(site, (helper, key));
            self.plan.key_parameters.insert(key);
            if child {
                self.plan.key_parameters.insert(site);
            }
            self.owner(site);
            self.owner(key);
            branches.values.push(site);
        }
    }

    fn branches(&mut self, start: Span, mut branches: Branches) {
        if !branches.live {
            return;
        }
        for &span in &branches.values {
            self.plan.branch_values.insert(span);
            self.owner(span);
        }
        self.keyed_holders(&mut branches, false);
        self.plan.branch_tails.insert(start, branches.values);
    }

    // First reserve only savings guaranteed by non-growing scalar rewrites.
    // The second pass spends each byte at most once, in source order.
    fn select(&mut self) {
        let mut savings = 0u32;
        for c in &mut self.pending {
            let uses = &self.facts.uses[&c.symbol];
            // Direct JSX children can forward an existing accessor without
            // calling it. Inlining instead needs its own arrow at each site.
            for at in uses {
                if self.plan.thunks.contains(at) {
                    c.shared.bytes = c.shared.bytes.saturating_sub(2);
                    c.inline.bytes = c.inline.bytes.saturating_add(4);
                    c.inline.allocations += 1;
                }
            }
            savings = savings.saturating_add(c.shared.bytes.saturating_sub(c.inline.bytes));
        }
        let mut budget = Budget::new(savings.min(128));
        for c in self.pending.drain(..) {
            let uses = &self.facts.uses[&c.symbol];
            let region = if uses.iter().any(|at| self.hot.contains(at)) {
                Region::Hot
            } else {
                Region::Cold
            };
            if choose(region, c.shared, &[c.inline], &mut budget).strategy == Strategy::Inline {
                self.plan.thunks.remove(&c.expr.span());
                self.plan.computations.remove(&c.expr.span());
                for &at in uses {
                    self.plan.reads.remove(&at);
                    self.plan.inline.insert(at, c.expr);
                }
                self.plan.elided.insert(c.decl);
            }
        }
    }

    fn derive(&mut self, id: &Ident, expr: Expression<'a>, decl: Span) {
        let Some(symbol) = self.facts.binding(id) else {
            return;
        };
        self.facts.live.insert(symbol);
        // Specialized case: a direct state read times a numeric literal.
        // The captured spelling must resolve identically in every use scope.
        // A single evaluation cannot be duplicated into an unbounded tree.
        if let Expression::Binary(b) = expr
            && let (Expression::Identifier(left), Expression::NumberLiteral(right)) =
                (b.left, b.right)
            && !self.facts.duplicate_names.contains(&left.name)
            && matches!(self.plan.reads.get(&left.span), Some(Read::Call))
            && self
                .facts
                .symbol(left)
                .is_some_and(|s| self.facts.states.contains(&s))
            && let Some(uses) = self.facts.uses.get(&symbol)
            && let Ok(n) = u32::try_from(uses.len())
            && n > 0
            && n <= 4
        {
            // Compact scalar form: a one-byte minified identifier, read
            // call, operator, decimal literal and conservative parentheses.
            let bytes = 5 + (b.operator.as_str().len() + right.value.to_string().len()) as u32;
            if let (Some(shared), Some(inline)) = (
                Candidate::shared(bytes + 9, 3, n),
                Candidate::inline(bytes, n),
            ) {
                self.pending.push(Scalar {
                    symbol,
                    decl,
                    expr,
                    shared,
                    inline,
                });
            }
        }
        self.mark(id, Some(Read::Call));
        self.thunk(expr);
    }

    fn thunk(&mut self, expr: Expression<'a>) {
        self.plan.thunks.insert(expr.span());
        if !matches!(expr, Expression::Identifier(_)) {
            self.plan.computations.insert(expr.span());
        }
    }

    fn child(&mut self, value: Expression<'a>) {
        if !self.facts.live_expr(value, self.interner) {
            return;
        }
        let mut branches = Branches::default();
        branches.child_keys(self, value);
        if branches.keyed.is_empty() {
            self.plan.thunks.insert(value.span());
        } else {
            self.keyed_holders(&mut branches, true);
            self.plan
                .keyed_children
                .insert(value.span(), branches.values);
        }
    }

    fn props(&mut self, object: &ObjectExpression<'a>, jsx: bool) {
        for member in &object.properties {
            let ObjectMember::Property(p) = member else {
                continue;
            };
            if p.kind != PropertyKind::Init || p.method || p.computed || p.prototype_setter {
                continue;
            }
            let name = match p.key {
                PropertyKey::Ident(id) => self.interner.resolve(id.name),
                PropertyKey::String(_) => String::new(),
                _ => continue,
            };
            if self.text_mount && jsx {
                // Canonical keys let the object literal itself select the last
                // handler when several spellings refer to the same event.
                let canonical = |key: &str| match key {
                    "className" => Some(self.interner.intern("class")),
                    "htmlFor" => Some(self.interner.intern("for")),
                    event if event.starts_with("on") => {
                        Some(self.interner.intern(&event.to_ascii_lowercase()))
                    }
                    _ => None,
                };
                let (span, native) = match p.key {
                    PropertyKey::Ident(id) => (id.span, canonical(&name)),
                    PropertyKey::String(key) => (
                        key.span,
                        self.interner
                            .resolve_js(key.value)
                            .as_str()
                            .and_then(canonical),
                    ),
                    _ => continue,
                };
                if let Some(atom) = native {
                    self.plan.dom_keys.insert(p.span, Ident::new(span, atom));
                }
            }
            // Evaluate callback factories where the JSX value is built.
            // An explicit reader call retrieves a replaceable handler instead.
            if jsx
                && let Expression::Call(call) = p.value
                && !self.facts.reader_call(call)
                && (name == "ref"
                    || name
                        .strip_prefix("on")
                        .and_then(|suffix| suffix.as_bytes().first())
                        .is_some_and(u8::is_ascii_uppercase))
            {
                continue;
            }
            if jsx && name == "children" {
                if let Expression::Array(a) = p.value {
                    for child in a.elements.iter().flatten() {
                        self.child(*child);
                    }
                } else {
                    self.child(p.value);
                }
                continue;
            }
            let live = if jsx {
                self.facts.live_expr(p.value, self.interner)
            } else {
                self.facts.derivation(p.value, self.interner)
            };
            if live {
                self.plan.getters.insert(p.value.span());
                if !jsx {
                    self.cache_hook_field(p.value);
                    if self.plan.cached_fields.contains(&p.value.span()) {
                        self.owner(p.value.span());
                    }
                }
            }
        }
    }

    // A private dependency array can become a single shared reader. An array
    // used as a normal value must keep its identity and evaluation time.
    fn resolve_dependencies(&mut self) {
        for (&symbol, &(span, safe)) in &self.arrays {
            let Some(uses) = self.facts.uses.get(&symbol) else {
                continue;
            };
            if !uses.iter().any(|at| self.dependencies.contains(at)) {
                continue;
            }
            if safe && uses.iter().all(|at| self.dependencies.contains(at)) {
                self.plan.thunks.insert(span);
                self.plan.computations.remove(&span);
                for at in uses {
                    self.plan.reads.remove(at);
                }
            } else {
                self.plan.diagnostic = Some((
                    span,
                    "Use a dedicated const dependency array or an explicit () => [...] reader. A mutable or shared array would capture stale values",
                ));
            }
        }
    }

    fn register_hook_member(&mut self, callee: Expression<'a>) {
        if let Expression::Member(m) = callee
            && let MemberProperty::Ident(id) = m.property
            && self.facts.api(m.object) == Some(Api::HookNamespace)
            && self.interner.with_resolved(id.name, hook_name)
        {
            self.facts.hook_members.insert(id.name);
        }
    }

    fn call(&mut self, call: &CallExpression<'a>) {
        match self.facts.api(call.callee) {
            Some(Api::Merge) => {
                for arg in &call.arguments {
                    if let Expression::Object(o) = arg {
                        self.props(o, true);
                    } else if self.facts.live_expr(*arg, self.interner) {
                        self.plan.thunks.insert(arg.span());
                    }
                }
            }
            Some(Api::Hook) if self.declaration => {
                let can_forward = self.plan.hook_import.is_some()
                    && !call.optional
                    && !call
                        .arguments
                        .iter()
                        .any(|arg| matches!(arg, Expression::Spread(_)));
                for &arg in &call.arguments {
                    if let Expression::Object(o) = arg {
                        self.props(o, false);
                    } else if can_forward && self.facts.derivation(arg, self.interner) {
                        self.plan.hook_calls.insert(call.span);
                        self.plan.hook_arguments.insert(arg.span());
                        self.thunk(arg);
                    }
                }
            }
            Some(api @ (Api::Jsx | Api::Template)) => {
                if let Some(Expression::Object(o)) = call.arguments.get(1) {
                    if api == Api::Template {
                        self.host_template_props(o);
                        if call.arguments.len() == 2
                            && matches!(call.callee, Expression::Identifier(id) if id.span == call.span)
                            && o.properties.iter().all(|member| {
                                matches!(member, ObjectMember::Property(p)
                                    if p.kind == PropertyKind::Init && !p.computed
                                    && !p.prototype_setter && !self.plan.getters.contains(&p.value.span()))
                            })
                        {
                            self.plan.data_templates.insert(call.span);
                        }
                    } else {
                        self.props(o, true);
                    }
                }
            }
            Some(Api::Store) if !self.allowed.contains(&call.span) => {
                self.plan.diagnostic = Some((
                    call.span,
                    "Bind useSyncExternalStore to a top-level const in a component or Hook",
                ));
            }
            Some(Api::AutoEffect)
                if !matches!(call.arguments.as_slice(), [_])
                    && !matches!(call.arguments.as_slice(), [_, Expression::Array(a)] if a.elements.is_empty()) =>
            {
                self.plan.diagnostic = Some((
                    call.span,
                    "Use useEffect(fn) to track synchronous reads or useEffect(fn, []) to run once",
                ));
            }
            Some(api @ (Api::Effect | Api::Handle)) => {
                let index = if api == Api::Handle { 2 } else { 1 };
                if let Some(Expression::Array(deps)) = call.arguments.get(index)
                    && !deps.elements.is_empty()
                {
                    self.plan.thunks.insert(deps.span);
                } else if let Some(Expression::Identifier(id)) = call.arguments.get(index) {
                    self.dependencies.insert(id.span);
                }
            }
            Some(Api::State) if !self.allowed.contains(&call.span) => {
                self.plan.diagnostic = Some((
                    call.span,
                    "useState requires top-level const array destructuring in a component or Hook",
                ));
            }
            _ => {}
        }
    }

    fn host_template_props(&mut self, object: &ObjectExpression<'a>) {
        for member in &object.properties {
            let ObjectMember::Property(property) = member else {
                continue;
            };
            let PropertyKey::Ident(key) = property.key else {
                continue;
            };
            let name = self.interner.resolve(key.name);
            let Some(index) = name
                .strip_prefix('s')
                .and_then(|text| text.parse::<usize>().ok())
            else {
                continue;
            };
            if self.facts.live_expr(property.value, self.interner) {
                let plan = if index % 2 == 0 {
                    &mut self.plan.getters
                } else {
                    &mut self.plan.thunks
                };
                plan.insert(property.value.span());
            }
        }
    }
}

impl<'a> Visit<'a> for Builder<'_, 'a> {
    fn visit_function(&mut self, f: &Function<'a>) {
        let saved = (self.declaration, self.hook, self.in_loop);
        self.in_loop = false;
        self.body(
            f.span,
            &f.params,
            f.body.map_or(&[], |b| b.statements.as_slice()),
            f.id,
            None,
        );
        let nested = std::mem::replace(&mut self.in_function, true);
        walk_function(self, f);
        self.in_function = nested;
        if self.declaration
            && !self.hook
            && let Some(body) = f.body
        {
            self.conditional_tail(&body.statements);
        }
        (self.declaration, self.hook, self.in_loop) = saved;
    }
    fn visit_statement(&mut self, statement: &Statement<'a>) {
        let in_loop = self.in_loop;
        self.in_loop |= matches!(
            statement,
            Statement::For(_)
                | Statement::ForIn(_)
                | Statement::ForOf(_)
                | Statement::While(_)
                | Statement::DoWhile(_)
        );
        match statement {
            Statement::VariableDeclaration(d) => {
                for v in &d.declarations {
                    let Some(expr) = v.init else { continue };
                    if let (Pattern::Ident(id), Expression::Arrow(a)) = (v.id, expr) {
                        self.arrows.insert(a.span, *id);
                        if d.kind == VarKind::Const
                            && hook_name(&self.interner.resolve(id.name))
                            && let Some(sym) = self.facts.binding(id)
                        {
                            self.facts.api.insert(sym, Api::Hook);
                        }
                    }
                    self.register_hook_member(expr);
                    if let Pattern::Ident(id) = v.id
                        && let Some(sym) = self.facts.binding(id)
                    {
                        if d.kind == VarKind::Const
                            && let Some(original) = self.facts.api(expr)
                        {
                            self.facts.api.insert(sym, original);
                        }
                        self.facts.alias(sym, expr, self.interner);
                    }
                    if !self.declaration || !self.top.contains(&d.span) {
                        continue;
                    }
                    let api = if let Expression::Call(c) = expr {
                        self.register_hook_member(c.callee);
                        self.facts.api(c.callee)
                    } else {
                        None
                    };
                    if matches!(api, Some(Api::State | Api::Cell))
                        && let Pattern::Array(a) = v.id
                    {
                        // useState/useCell expose a setter. useList also
                        // exposes an exchange operation in the third slot.
                        for slot in a.elements.iter().skip(1).flatten() {
                            if let Pattern::Ident(id) = slot
                                && let Some(symbol) = self.facts.binding(id)
                            {
                                self.facts.initializer(symbol);
                            }
                        }
                    }
                    match (api, v.id) {
                        (Some(Api::Store), Pattern::Ident(id)) if d.kind == VarKind::Const => {
                            self.allowed.insert(expr.span());
                            self.mark(id, Some(Read::Call));
                        }
                        (Some(Api::Reader), Pattern::Ident(id)) if d.kind == VarKind::Const => {
                            if let Some(s) = self.facts.binding(id) {
                                self.facts.reader(s);
                            }
                        }
                        (Some(Api::Cell), Pattern::Array(a)) if d.kind == VarKind::Const => {
                            if let Some(Some(Pattern::Ident(id))) = a.elements.first()
                                && let Some(s) = self.facts.binding(id)
                            {
                                self.facts.reader(s);
                            }
                        }
                        (Some(Api::State), Pattern::Array(a))
                            if d.kind == VarKind::Const
                                && (1..=2).contains(&a.elements.len())
                                && a.elements
                                    .iter()
                                    .flatten()
                                    .all(|p| matches!(p, Pattern::Ident(_))) =>
                        {
                            self.allowed.insert(expr.span());
                            if let Some(Some(Pattern::Ident(id))) = a.elements.first() {
                                if let Some(sym) = self.facts.binding(id) {
                                    self.facts.states.insert(sym);
                                }
                                self.mark(id, Some(Read::Call));
                            }
                        }
                        (Some(Api::Context), Pattern::Ident(id))
                            if d.kind == VarKind::Const
                                && matches!(expr,Expression::Call(c) if c.arguments.len()==1) =>
                        {
                            self.plan.context_readers.insert(expr.span());
                            self.mark(id, Some(Read::Call));
                        }
                        (Some(Api::Hook), Pattern::Object(_) | Pattern::Array(_))
                            if d.kind == VarKind::Const =>
                        {
                            self.fields(v.id)
                        }
                        (Some(Api::Hook), Pattern::Ident(id)) => {
                            if d.kind == VarKind::Const
                                && let Some(symbol) = self.facts.binding(id)
                            {
                                self.facts.hook_results.insert(symbol);
                            }
                            self.mark(id, None);
                        }
                        (None, Pattern::Object(_) | Pattern::Array(_))
                            if d.kind == VarKind::Const
                                && matches!(expr, Expression::Identifier(id)
                                if self.facts.symbol(id).is_some_and(|s| self.facts.hook_results.contains(&s))) =>
                        {
                            self.fields(v.id)
                        }
                        (None, Pattern::Object(_) | Pattern::Array(_))
                            if d.kind == VarKind::Const
                                && self.facts.derivation(expr, self.interner) =>
                        {
                            let old = self.plan.bindings.len();
                            self.fields(v.id);
                            if self.plan.bindings.len() != old {
                                self.plan.live_owners.insert(v.id.span());
                                self.thunk(expr);
                            }
                        }
                        (None, Pattern::Ident(id))
                            if self.hook
                                && d.kind == VarKind::Const
                                && matches!(expr, Expression::Object(_) | Expression::Array(_))
                                && self
                                    .facts
                                    .binding(id)
                                    .is_some_and(|s| self.facts.returned.contains(&s)) =>
                        {
                            self.hook_result(expr);
                        }
                        (None, Pattern::Ident(id)) => {
                            if let Expression::Array(array) = expr
                                && !array.elements.is_empty()
                                && let Some(symbol) = self.facts.binding(id)
                            {
                                self.arrays.insert(
                                    symbol,
                                    (
                                        array.span,
                                        d.kind == VarKind::Const
                                            && array.elements.iter().all(|e| {
                                                e.is_some_and(|v| {
                                                    self.facts.repeatable(v, self.interner)
                                                })
                                            }),
                                    ),
                                );
                            }
                            if d.kind == VarKind::Const
                                && self.facts.derivation(expr, self.interner)
                            {
                                self.derive(id, expr, v.span);
                            }
                        }
                        _ => {}
                    }
                }
            }
            Statement::Return(r) if self.hook => {
                if let Some(expr) = r.argument {
                    self.hook_result(expr);
                }
            }
            _ => {}
        }
        walk_statement(self, statement);
        self.in_loop = in_loop;
    }
    fn visit_expression(&mut self, expr: &Expression<'a>) {
        if let Expression::Call(c) = expr {
            self.register_hook_member(c.callee);
        }
        if let Expression::Member(m) = expr
            && let Some(name) = self.facts.api(*expr).and_then(Api::reader_export)
            && let MemberProperty::Ident(key) = m.property
        {
            self.plan.reader_exports.insert(key.span, name);
        }
        if self.in_loop
            && let Expression::Identifier(id) = expr
        {
            self.hot.insert(id.span);
        }
        if let Expression::Arrow(a) = expr {
            let name = self.arrows.get(&a.span).copied();
            let saved = (self.declaration, self.hook, self.in_loop);
            self.in_loop = false;
            match a.body {
                ArrowBody::Block(body) => {
                    self.body(a.span, &a.params, &body.statements, name, None)
                }
                ArrowBody::Expression(e) => {
                    self.body(a.span, &a.params, &[], name, Some(e));
                    if self.hook {
                        self.hook_result(e);
                    } else if self.declaration {
                        let mut branches = Branches::default();
                        if branches.value(self, e) {
                            self.branches(e.span(), branches)
                        }
                    }
                }
            }
            let nested = std::mem::replace(&mut self.in_function, true);
            walk_expression(self, expr);
            self.in_function = nested;
            if self.declaration
                && !self.hook
                && let ArrowBody::Block(body) = a.body
            {
                self.conditional_tail(&body.statements);
            }
            (self.declaration, self.hook, self.in_loop) = saved;
        } else {
            if let Expression::Call(c) = expr {
                self.call(c);
            }
            walk_expression(self, expr);
        }
    }
}
