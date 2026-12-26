//! Context-sensitive checks run before syntax erasure or expression lowering.
use super::Parser;
use wake_common::{Atom, FxHashSet, Span};
use wake_ecma_ast::*;
use wake_ecma_lexer::Keyword;

#[derive(Default, Clone, Copy)]
pub(super) struct Environment {
    pub super_property: bool,
    pub super_call: bool,
    pub new_target: bool,
    pub initializer: bool,
    pub static_block: bool,
}
impl Environment {
    pub fn initializer(static_block: bool) -> Self {
        Self {
            super_property: true,
            super_call: false,
            new_target: true,
            initializer: true,
            static_block,
        }
    }
}

impl<'a, 's, const LOWER: bool> Parser<'a, 's, LOWER> {
    pub(super) fn check_name(&mut self, id: Ident, binding: bool) {
        let raw = self.slice(id.span);
        if raw.len() < 2 || (raw.len() > 10 && !raw.contains('\\')) {
            return;
        }
        let strict = self.ctx.strict;
        let escaped = raw.as_bytes().contains(&b'\\');

        let reserved = |name: &str| match name {
            "arguments" if self.ctx.env.initializer => true,
            "arguments" | "eval" => binding && strict && !self.ts,
            "await" => {
                self.ctx.in_async && !(self.ctx.top_level && self.allow_await_identifier)
                    || self.ctx.env.static_block
                    || (!self.ts && self.source_type.is_module())
            }
            "yield" => self.ctx.in_generator || strict,
            "implements" | "interface" | "package" | "private" | "protected" | "public" | "let"
            | "static" => strict && !self.ts,
            _ => Keyword::from_ident(name).is_some_and(|k| k.is_reserved()),
        };
        let invalid = if escaped {
            self.interner.with_resolved(id.name, reserved)
        } else {
            reserved(raw)
        };
        if invalid {
            self.error(id.span, "当前上下文不允许此标识符");
        }
    }

    pub(super) fn accept_object_pattern(&mut self, span: Span) {
        if !self.cover_errors.is_empty() {
            self.cover_errors.retain(|(s, _)| *s != span);
        }
    }
    fn check_rest(&mut self, spread: Span, container: Span) {
        if spread.hi < container.hi
            && self
                .slice(Span::new(spread.hi, container.hi))
                .trim_start()
                .starts_with(',')
        {
            self.error(spread, "剩余元素后不能有逗号");
        }
    }
    pub(super) fn check_target(&mut self, e: Expression, pattern: bool) {
        match e {
            Expression::Identifier(id) => {
                if self.ctx.strict
                    && self
                        .interner
                        .with_resolved(id.name, |s| matches!(s, "eval" | "arguments"))
                {
                    self.error(id.span, "严格模式禁止修改 eval 或 arguments");
                }
            }
            Expression::Member(m) if !m.optional && !super::expr::has_optional_chain(m.object) => {}
            Expression::Call(c)
                if !self.ctx.strict
                    && !c.optional
                    && !super::expr::has_optional_chain(c.callee)
                    && !matches!(c.callee, Expression::MetaProperty(_)) => {}
            Expression::Array(a) if pattern => {
                for (index, item) in a.elements.iter().enumerate() {
                    if let Some(Expression::Spread(v)) = item {
                        self.check_rest(v.span, a.span);
                    }
                    if let Some(item) = item {
                        self.check_element(*item, index + 1 == a.elements.len(), true);
                    }
                }
            }
            Expression::Object(o) if pattern => {
                self.accept_object_pattern(o.span);
                for (index, item) in o.properties.iter().enumerate() {
                    match item {
                        ObjectMember::Property(p) if !p.method && p.kind == PropertyKind::Init => {
                            self.check_element(p.value, false, true)
                        }
                        ObjectMember::Spread(s) if index + 1 == o.properties.len() => {
                            self.check_rest(s.span, o.span);
                            self.check_target(s.argument, false)
                        }
                        _ => self.error(o.span, "无效的对象解构赋值"),
                    }
                }
            }
            _ => self.error(e.span(), "无效的赋值目标"),
        }
    }
    fn check_element(&mut self, e: Expression, last: bool, nested: bool) {
        if matches!(
            e,
            Expression::Assignment(_) | Expression::Array(_) | Expression::Object(_)
        ) && self.grouped_targets.contains(&e.span())
        {
            self.error(e.span(), "解构模式不能带括号");
        }
        match e {
            Expression::Spread(s) if last => self.check_target(s.argument, nested),
            Expression::Assignment(a) if a.operator == AssignmentOperator::Assign => {
                self.check_target(a.left, true)
            }
            _ => self.check_target(e, nested),
        }
    }
    pub(super) fn check_params(
        &mut self,
        span: Span,
        params: &[Pattern],
        body: Option<&FunctionBody>,
        unique: bool,
        is_async: bool,
        generator: bool,
    ) {
        let directive = body.is_some_and(|b| b.strict);
        let strict = directive || self.ctx.strict;
        let simple = params.iter().all(|p| matches!(p, Pattern::Ident(_)));
        if directive && !simple && !self.ts {
            self.error(span, "非简单形参列表不能使用严格模式指令");
        }
        if params.is_empty() {
            if let Some(b) = body {
                self.check_declarations(&b.statements, &[], false);
            }
            return;
        }

        if !simple && !self.ts {
            let mut check =
                ParamExpressions(false, is_async.then(|| self.interner.intern("await")));
            for p in params {
                check.visit_pattern(p);
            }
            if check.0 {
                self.error(span, "形参初始化式不能使用 yield 或 await");
            }
        }
        let mut stack;
        let mut heap = vec![];
        let names = if simple
            && params.len() <= 4
            && let Pattern::Ident(first) = params[0]
        {
            stack = [first.name; 4];
            for (slot, p) in stack.iter_mut().zip(params) {
                if let Pattern::Ident(id) = p {
                    *slot = id.name;
                }
            }
            &stack[..params.len()]
        } else {
            for param in params {
                super::stmt::collect_pattern_bindings(param, &mut heap);
            }
            heap.as_slice()
        };
        let mut seen = FxHashSet::default();
        for (i, &name) in names.iter().enumerate() {
            if (!simple || unique || strict || is_async || generator)
                && if names.len() <= 8 {
                    names[..i].contains(&name)
                } else {
                    !seen.insert(name)
                }
            {
                self.error(span, "形参重复");
                break;
            }
            if (!self.ts || strict && unique && !self.ctx.ambient)
                && (directive || unique)
                && self.interner.with_resolved(name, |s| match s {
                    "arguments" | "eval" => strict,
                    "yield" => strict || generator,
                    "let" | "static" | "package" | "interface" | "implements" | "private"
                    | "protected" | "public" => strict && !self.ts,
                    "await" => is_async,
                    _ => false,
                })
            {
                self.error(span, "当前函数不允许此形参名称");
                break;
            }
        }
        if let Some(b) = body {
            self.check_declarations(&b.statements, names, false);
        }
    }
    pub(super) fn check_declarations(
        &mut self,
        stmts: &[Statement],
        parameters: &[Atom],
        block: bool,
    ) {
        if self.ts {
            self.check_ts_declarations(stmts);
            return;
        }
        if stmts.is_empty()
            || matches!(
                stmts,
                [Statement::Return(_) | Statement::Expression(_) | Statement::Throw(_)]
            )
        {
            return;
        }
        let strict = self.ctx.strict;
        let function_lexical = block || self.source_type.is_module() && self.ctx.top_level;
        let mut ordinary = FxHashSet::default();
        let mut lexical = Names::default();
        let mut vars = Names::default();
        let mut exports = Names::default();
        let mut locals = vec![];
        let mut nested = false;
        for stmt in stmts {
            let exported = matches!(stmt, Statement::ExportNamed(_));
            let atom = |n: ModuleExportName| match n {
                ModuleExportName::Ident(id) => id.name,
                ModuleExportName::String(a) => a,
            };
            match stmt {
                Statement::ExportDefault(e) => {
                    if !exports.insert(self.interner.intern("default")) {
                        self.error(e.span, "重复默认导出");
                    }
                }
                Statement::ExportNamed(e) => {
                    for spec in &e.specifiers {
                        if !exports.insert(atom(spec.exported)) {
                            self.error(spec.span, "重复导出名称");
                        }
                        if e.source.is_none() {
                            if matches!(spec.local, ModuleExportName::String(_)) {
                                self.error(spec.span, "本地导出必须是标识符");
                            }
                            locals.push((atom(spec.local), spec.span));
                        }
                    }
                }
                Statement::ExportAll(e) => {
                    if let Some(n) = e.exported
                        && !exports.insert(atom(n))
                    {
                        self.error(e.span, "重复导出名称");
                    }
                }
                _ => {}
            }
            let mut add = |name: Atom, span: Span, lex: bool| {
                if lex && !strict && self.interner.with_resolved(name, |s| s == "let") {
                    self.error(span, "不能绑定 let");
                }
                if exported && !exports.insert(name) {
                    self.error(span, "重复导出名称");
                }
                let bad = if lex {
                    parameters.contains(&name) || vars.contains(&name) || !lexical.insert(name)
                } else {
                    vars.insert(name);
                    lexical.contains(&name)
                };
                if bad {
                    self.error(span, "同一作用域内重复声明");
                }
            };
            let mut stmt = match stmt {
                Statement::ExportNamed(e) => {
                    if let Some(decl) = e.declaration {
                        decl
                    } else {
                        continue;
                    }
                }
                s => *s,
            };
            while let Statement::Labeled(l) = stmt {
                nested = true;
                stmt = l.body;
            }
            match stmt {
                Statement::VariableDeclaration(d) => {
                    for v in &d.declarations {
                        let lex = d.kind != VarKind::Var;
                        if let Pattern::Ident(id) = v.id {
                            add(id.name, id.span, lex)
                        } else {
                            let mut names = vec![];
                            super::stmt::collect_pattern_bindings(&v.id, &mut names);
                            for n in names {
                                add(n, v.span, lex);
                            }
                        }
                    }
                }
                Statement::ExportDefault(e) => match e.declaration {
                    ExportDefaultKind::Function(f) => {
                        if let Some(id) = f.id {
                            add(id.name, id.span, true)
                        }
                    }
                    ExportDefaultKind::Class(c) => {
                        if let Some(id) = c.id {
                            add(id.name, id.span, true)
                        }
                    }
                    _ => {}
                },
                Statement::FunctionDeclaration(f) => {
                    if let Some(id) = f.id {
                        if !block
                            || strict
                            || f.is_async
                            || f.is_generator
                            || ordinary.insert(id.name)
                        {
                            add(id.name, id.span, function_lexical)
                        }
                    }
                }
                Statement::ClassDeclaration(c) => {
                    if let Some(id) = c.id {
                        add(id.name, id.span, true)
                    }
                }
                Statement::Import(i) => {
                    for spec in &i.specifiers {
                        let id = super::stmt::import_specifier_local_binding(spec);
                        add(id, i.span, true)
                    }
                }
                Statement::Block(_)
                | Statement::For(_)
                | Statement::ForIn(_)
                | Statement::ForOf(_)
                | Statement::While(_)
                | Statement::DoWhile(_)
                | Statement::If(_)
                | Statement::Labeled(_)
                | Statement::Switch(_)
                | Statement::Try(_)
                | Statement::With(_) => nested = true,
                _ => {}
            }
        }
        // Files without var declarations cannot have hoisting conflicts.
        if self.saw_var && nested && (!lexical.is_empty() || !locals.is_empty()) {
            let mut hoisted = Hoisted::default();
            for stmt in stmts {
                hoisted.visit_statement(stmt);
            }
            for &name in &hoisted.0 {
                vars.insert(name);
            }
            if hoisted.0.iter().any(|n| lexical.contains(n)) {
                self.error(stmts[0].span(), "var 与词法声明冲突");
            }
        }
        for (name, span) in locals {
            if !lexical.contains(&name) && !vars.contains(&name) {
                self.error(span, "导出名称缺少本地绑定");
            }
        }
    }
}

impl<'a, 's, const LOWER: bool> Parser<'a, 's, LOWER> {
    pub(super) fn check_class_members(&mut self, members: &[ClassMember]) {
        let mut private = wake_common::FxHashMap::default();
        let mut ctor = false;
        for member in members {
            let (key, is_static, kind, span) = match member {
                ClassMember::Method(m) => (&m.key, m.is_static, Some(m.kind), m.span),
                ClassMember::Property(p) => (&p.key, p.is_static, None, p.span),
                _ => continue,
            };
            let name = match key {
                PropertyKey::Private(id) => {
                    let flags = match kind {
                        Some(MethodKind::Get) => 1,
                        Some(MethodKind::Set) => 2,
                        _ => 3,
                    };
                    let (prior, staticness) = private.entry(id.name).or_insert((0, is_static));
                    if *prior & flags != 0
                        || *staticness != is_static
                        || self
                            .interner
                            .with_resolved(id.name, |s| matches!(s, "constructor" | "#constructor"))
                    {
                        self.error(span, "类私有名称冲突");
                    }
                    *prior |= flags;
                    continue;
                }
                PropertyKey::Ident(id) => id.name,
                PropertyKey::String(l) => self
                    .interner
                    .intern(self.interner.resolve_js(l.value).as_str().unwrap_or("")),
                _ => continue,
            };
            let invalid = self.interner.with_resolved(name, |s| match s {
                "prototype" => is_static,
                "constructor" if !is_static => match member {
                    ClassMember::Method(m) => {
                        std::mem::replace(&mut ctor, true)
                            || m.value.is_async
                            || m.value.is_generator
                            || matches!(m.kind, MethodKind::Get | MethodKind::Set)
                    }
                    _ => true,
                },
                "constructor" => kind.is_none(),
                _ => false,
            });
            if invalid {
                self.error(span, "非法的类成员名称或构造函数");
            }
        }
    }
}

#[derive(Default, Clone, Copy)]
pub(super) struct Jumps {
    pub base: usize,
    pub loops: u32,
    pub switches: u32,
}
impl<'a, 's, const LOWER: bool> Parser<'a, 's, LOWER> {
    pub(super) fn enter_function_jumps(&mut self) -> Jumps {
        std::mem::replace(
            &mut self.ctx.jumps,
            Jumps {
                base: self.labels.len(),
                ..Default::default()
            },
        )
    }
}

pub(super) fn legacy_escape(s: &str) -> bool {
    if !s.contains('\\') {
        return false;
    }
    let mut bytes = s.bytes().peekable();
    while let Some(b) = bytes.next() {
        if b == b'\\' {
            match bytes.next() {
                Some(b'0') if bytes.peek().is_some_and(u8::is_ascii_digit) => return true,
                Some(b'1'..=b'9') => return true,
                _ => {}
            }
        }
    }
    false
}

struct ParamExpressions(bool, Option<Atom>);
impl<'a> Visit<'a> for ParamExpressions {
    fn visit_expression(&mut self, e: &Expression<'a>) {
        match e {
            Expression::Yield(_) | Expression::Await(_) => self.0 = true,
            Expression::Identifier(id) if self.1 == Some(id.name) => self.0 = true,
            Expression::Class(c) if c.id.is_some_and(|id| self.1 == Some(id.name)) => self.0 = true,
            Expression::Arrow(a) => {
                for p in &a.params {
                    self.visit_pattern(p);
                }
            }
            Expression::Function(_) => {}
            _ => walk_expression(self, e),
        }
    }
    fn visit_class(&mut self, c: &Class<'a>) {
        if let Some(base) = c.super_class {
            self.visit_expression(&base);
        }
        for member in &c.body {
            let key = match member {
                ClassMember::Method(m) => &m.key,
                ClassMember::Property(p) => &p.key,
                _ => continue,
            };
            if let PropertyKey::Computed(expr) = key {
                self.visit_expression(expr);
            }
        }
    }
    fn visit_pattern(&mut self, p: &Pattern<'a>) {
        if matches!(p,Pattern::Ident(i) if self.1==Some(i.name)) {
            self.0 = true;
        }
        walk_pattern(self, p)
    }
    fn visit_function(&mut self, _: &Function<'a>) {}
}

#[derive(Default)]
struct Hoisted(Vec<Atom>);
impl<'a> Visit<'a> for Hoisted {
    fn visit_expression(&mut self, _: &Expression<'a>) {}
    fn visit_function(&mut self, _: &Function<'a>) {}
    fn visit_class(&mut self, _: &Class<'a>) {}
    fn visit_statement(&mut self, s: &Statement<'a>) {
        let d = match s {
            Statement::VariableDeclaration(d) => Some(*d),
            Statement::For(f) => {
                if let Some(ForInit::Variable(d)) = f.init {
                    Some(d)
                } else {
                    None
                }
            }
            Statement::ForIn(f) => {
                if let ForLeft::Variable(d) = f.left {
                    Some(d)
                } else {
                    None
                }
            }
            Statement::ForOf(f) => {
                if let ForLeft::Variable(d) = f.left {
                    Some(d)
                } else {
                    None
                }
            }
            _ => None,
        };
        if let Some(d) = d
            && d.kind == VarKind::Var
        {
            for v in &d.declarations {
                super::stmt::collect_pattern_bindings(&v.id, &mut self.0);
            }
        }
        if !matches!(s, Statement::VariableDeclaration(_)) {
            walk_statement(self, s);
        }
    }
}

impl<'a, 's, const LOWER: bool> Parser<'a, 's, LOWER> {
    pub(super) fn check_number(&mut self, span: Span, bigint: bool) {
        let s = self.slice(span).as_bytes();
        if s.starts_with(b"0")
            && s.iter().take_while(|b| b.is_ascii_digit()).count() > 1
            && s.iter()
                .take_while(|b| b.is_ascii_digit())
                .all(|c| *c <= b'7')
            && s.contains(&b'.')
        {
            self.error(span, "旧式八进制不能包含小数点");
        }
        if s.first() == Some(&b'0')
            && s.get(1).is_some_and(|c| *c == b'_' || c.is_ascii_digit())
            && (bigint
                || self.ctx.strict
                || s.iter()
                    .take_while(|c| c.is_ascii_digit() || **c == b'_')
                    .any(|c| *c == b'_'))
        {
            self.error(span, "数字字面量包含非法前导零");
        }
    }
    pub(super) fn check_hoisted(&mut self, body: &[Statement], names: &[Atom]) {
        let mut h = Hoisted::default();
        for s in body {
            h.visit_statement(s);
        }
        if h.0.iter().any(|n| names.contains(n)) {
            self.error(body[0].span(), "var 与绑定冲突");
        }
    }
    pub(super) fn check_loop_names(&mut self, d: &VariableDeclaration, body: Statement) {
        if d.kind == VarKind::Var || self.ts {
            return;
        }
        let mut names = vec![];
        for v in &d.declarations {
            super::stmt::collect_pattern_bindings(&v.id, &mut names);
        }
        if names
            .iter()
            .enumerate()
            .any(|(i, n)| names[..i].contains(n))
        {
            self.error(d.span, "循环绑定重复");
        }
        self.check_hoisted(&[body], &names);
    }
}

// Most scopes contain only a handful of declarations.
#[derive(Default)]
pub(super) struct Names {
    inline: [Option<Atom>; 4],
    overflow: FxHashSet<Atom>,
}
impl Names {
    pub(super) fn contains(&self, name: &Atom) -> bool {
        self.inline.contains(&Some(*name)) || self.overflow.contains(name)
    }
    pub(super) fn insert(&mut self, name: Atom) -> bool {
        for slot in &mut self.inline {
            if *slot == Some(name) {
                return false;
            }
            if slot.is_none() {
                *slot = Some(name);
                return true;
            }
        }
        self.overflow.insert(name)
    }
    fn is_empty(&self) -> bool {
        self.inline[0].is_none()
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum TsBinding {
    Class,
    Interface,
    Alias,
    Enum(bool),
    Value,
}
impl TsBinding {
    fn conflicts(self, other: Self) -> bool {
        use TsBinding::*;
        match (self, other) {
            (Enum(a), Enum(b)) => a != b,
            (Enum(_), _) | (_, Enum(_)) | (Class, Class) => true,
            (Value, _) | (_, Value) => false,
            (Alias, _) | (_, Alias) => true,
            _ => false,
        }
    }
}
impl<'a, 's, const LOWER: bool> Parser<'a, 's, LOWER> {
    fn check_ts_declarations(&mut self, stmts: &[Statement]) {
        use TsBinding::*;
        if stmts.len() < 2
            || self.ts_bindings.is_empty()
                && !stmts
                    .iter()
                    .any(|s| matches!(s, Statement::ClassDeclaration(_)))
        {
            return;
        }
        let mut seen = wake_common::FxHashMap::default();
        for &stmt in stmts {
            let s = if let Statement::ExportNamed(e) = stmt {
                e.declaration.unwrap_or(stmt)
            } else {
                stmt
            };
            let binding = self
                .ts_bindings
                .get(&s.span().lo)
                .copied()
                .or_else(|| match s {
                    Statement::ClassDeclaration(c) => c.id.map(|id| (id.name, Class)),
                    Statement::FunctionDeclaration(f) => f.id.map(|id| (id.name, Value)),
                    Statement::VariableDeclaration(d) if d.kind != VarKind::Var => {
                        d.declarations.first().and_then(|v| {
                            if let Pattern::Ident(id) = v.id {
                                Some((id.name, Value))
                            } else {
                                None
                            }
                        })
                    }
                    _ => None,
                });
            if let Some((name, kind)) = binding {
                if let Some(&old) = seen.get(&name)
                    && kind.conflicts(old)
                {
                    self.error(s.span(), "TypeScript 声明冲突");
                }
                if kind != Value || !seen.contains_key(&name) {
                    seen.insert(name, kind);
                }
            }
        }
    }
}
