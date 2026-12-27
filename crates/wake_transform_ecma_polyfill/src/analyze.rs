use super::{Plan, catalog};
use wake_common::{Atom, FxHashMap, Interner};
use wake_ecma_ast::*;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Receiver {
    Global(&'static str),
    Instance(&'static str),
    Local,
    Unknown,
}

pub(super) fn collect(program: &Program<'_>, names: &Interner, plan: &mut Plan<'_>) {
    let mut visitor = Usage {
        names,
        plan,
        bindings: FxHashMap::default(),
        saved: Vec::new(),
    };
    visitor.function_body(&program.body);
}

struct Usage<'s, 'p> {
    names: &'s Interner,
    plan: &'s mut Plan<'p>,
    bindings: FxHashMap<Atom, Receiver>,
    saved: Vec<(Atom, Option<Receiver>)>,
}

fn loop_binding<'a>(s: &Statement<'a>) -> Option<&'a VariableDeclaration<'a>> {
    match s {
        Statement::For(f) => {
            if let Some(ForInit::Variable(d)) = f.init {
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
        Statement::ForIn(f) => {
            if let ForLeft::Variable(d) = f.left {
                Some(d)
            } else {
                None
            }
        }
        _ => None,
    }
}

// Only var crosses a block boundary. Never descend into a nested function.
struct Hoist<'u, 's, 'p>(&'u mut Usage<'s, 'p>);
impl<'a> Visit<'a> for Hoist<'_, '_, '_> {
    fn visit_expression(&mut self, _: &Expression<'a>) {}
    fn visit_function(&mut self, _: &Function<'a>) {}
    fn visit_class(&mut self, _: &Class<'a>) {}
    fn visit_statement(&mut self, s: &Statement<'a>) {
        let decl = match s {
            Statement::VariableDeclaration(d) => Some(*d),
            _ => loop_binding(s),
        };
        if let Some(d) = decl
            && d.kind == VarKind::Var
        {
            self.0.declare(Statement::VariableDeclaration(d))
        }
        if !matches!(s, Statement::VariableDeclaration(_)) {
            walk_statement(self, s)
        }
    }
}

impl Usage<'_, '_> {
    fn function_body(&mut self, stmts: &[Statement<'_>]) {
        let mark = self.saved.len();
        for stmt in stmts {
            if !matches!(stmt, Statement::VariableDeclaration(_)) {
                Hoist(self).visit_statement(stmt)
            }
        }
        self.body(stmts);
        self.restore(mark)
    }

    fn bind(&mut self, name: Atom, kind: Receiver) {
        self.saved.push((name, self.bindings.insert(name, kind)));
    }
    fn restore(&mut self, mark: usize) {
        while self.saved.len() > mark {
            let (name, old) = self.saved.pop().unwrap();
            if let Some(old) = old {
                self.bindings.insert(name, old);
            } else {
                self.bindings.remove(&name);
            }
        }
    }
    fn pattern(&mut self, p: Pattern<'_>) {
        match p {
            Pattern::Ident(id) => self.bind(id.name, Receiver::Unknown),
            Pattern::Array(a) => {
                for p in a.elements.iter().flatten() {
                    self.pattern(*p)
                }
            }
            Pattern::Object(o) => {
                for p in &o.properties {
                    self.pattern(p.value)
                }
                if let Some(r) = o.rest {
                    self.pattern(r.argument)
                }
            }
            Pattern::Assignment(a) => self.pattern(a.left),
            Pattern::Rest(r) => self.pattern(r.argument),
        }
    }
    fn declare(&mut self, stmt: Statement<'_>) {
        match stmt {
            Statement::VariableDeclaration(d) => {
                for v in &d.declarations {
                    self.pattern(v.id)
                }
            }
            Statement::FunctionDeclaration(f) => {
                if let Some(id) = f.id {
                    self.bind(id.name, Receiver::Local)
                }
            }
            Statement::ClassDeclaration(c) => {
                if let Some(id) = c.id {
                    self.bind(id.name, Receiver::Local)
                }
            }
            Statement::ExportNamed(e) => {
                if let Some(decl) = e.declaration {
                    self.declare(decl)
                }
            }
            Statement::ExportDefault(e) => match e.declaration {
                ExportDefaultKind::Class(c) => self.declare(Statement::ClassDeclaration(c)),
                ExportDefaultKind::Function(f) => self.declare(Statement::FunctionDeclaration(f)),
                _ => {}
            },
            Statement::Import(i) => {
                for s in &i.specifiers {
                    let (ImportSpecifier::Named { local, .. }
                    | ImportSpecifier::Default { local, .. }
                    | ImportSpecifier::Namespace { local, .. }) = s;
                    self.bind(local.name, Receiver::Local)
                }
            }
            _ => {}
        }
    }
    fn body(&mut self, stmts: &[Statement<'_>]) {
        let mark = self.saved.len();
        for stmt in stmts {
            self.declare(*stmt)
        }
        for stmt in stmts {
            self.visit_statement(stmt)
        }
        self.restore(mark)
    }

    fn receiver(&self, e: Expression<'_>) -> Receiver {
        self.infer(e, 12)
    }

    // Bound the work per use even for very long chains of calls.
    fn infer(&self, e: Expression<'_>, depth: u8) -> Receiver {
        if depth == 0 {
            return Receiver::Unknown;
        }
        let infer = |child| self.infer(child, depth - 1);
        use Receiver::*;
        match e {
            Expression::Identifier(id) => {
                self.bindings.get(&id.name).copied().unwrap_or_else(|| {
                    self.names
                        .with_resolved(id.name, |n| catalog::owner(n).map_or(Unknown, Global))
                })
            }
            Expression::Array(_) => Instance("Array"),
            Expression::Object(_) | Expression::This(_) => Local,
            Expression::StringLiteral(_) | Expression::TemplateLiteral(_) => Instance("String"),
            Expression::NumberLiteral(_) => Instance("Number"),
            Expression::RegExpLiteral(_) => Instance("RegExp"),
            Expression::Function(_) | Expression::Arrow(_) => Instance("Function"),
            Expression::New(n) => match infer(n.callee) {
                Global(name) => Instance(name),
                _ => Local,
            },
            Expression::Member(m) => {
                let base = infer(m.object);
                if let MemberProperty::Ident(id) = m.property {
                    return self.names.with_resolved(id.name, |key| match (base, key) {
                        (Global(owner), "prototype") => Instance(owner),
                        (Global("globalThis"), _) => catalog::owner(key).map_or(Unknown, Global),
                        _ => Unknown,
                    });
                }
                Unknown
            }
            Expression::Call(c) => match c.callee {
                Expression::Member(m) => {
                    let base = infer(m.object);
                    if let MemberProperty::Ident(id) = m.property {
                        return self.names.with_resolved(id.name, |key| match (base, key) {
                            (Instance("Array" | "Set" | "Map"), "values" | "keys" | "entries") => {
                                Instance("Iterator")
                            }
                            (Instance(name), "values" | "keys" | "entries")
                                if name.ends_with("Array") =>
                            {
                                Instance("Iterator")
                            }
                            (Global(name), "from" | "of" | "fromHex" | "fromBase64")
                                if name.ends_with("Array") =>
                            {
                                Instance(name)
                            }
                            (Global("Array"), "fromAsync") => Instance("Promise"),
                            (Global("Array"), "isArray") => Local,
                            (Global(name @ ("Array" | "Promise" | "Iterator" | "Map")), _) => {
                                Instance(name)
                            }
                            (
                                Instance("Iterator"),
                                "map" | "filter" | "drop" | "take" | "flatMap" | "chunks"
                                | "windows",
                            ) => Instance("Iterator"),
                            (Instance("Iterator"), "toArray") => Instance("Array"),
                            _ => Unknown,
                        });
                    }
                    Unknown
                }
                _ => match infer(c.callee) {
                    Global(name) => Instance(name),
                    _ => Unknown,
                },
            },
            _ => Unknown,
        }
    }

    fn property(&mut self, receiver: Receiver, key: &str) {
        use Receiver::*;
        match receiver {
            Global(name) => {
                if name == "globalThis"
                    && let Some(module) = catalog::global(key)
                {
                    self.plan.add(module)
                }
                if let Some(module) = catalog::static_method(name, key) {
                    self.plan.add(module)
                }
            }
            Instance(_) | Unknown => {
                if matches!(receiver, Instance("Array") | Unknown) {
                    match key {
                        "flat" => self.plan.add("es.array.unscopables.flat"),
                        "flatMap" => self.plan.add("es.array.unscopables.flat-map"),
                        _ => {}
                    }
                }
                for &(owner, module) in catalog::instances(key) {
                    let matches = match receiver {
                        Instance(name) => {
                            name == owner
                                || owner == "TypedArray"
                                    && name != "Array"
                                    && name.ends_with("Array")
                        }
                        // Ambiguous calls on unknown receivers prefer ordinary collections.
                        Unknown => {
                            !matches!(owner, "TypedArray" | "Iterator" | "AsyncIterator")
                                || (catalog::instances(key).len() == 1
                                    && !matches!(
                                        key,
                                        "map"
                                            | "filter"
                                            | "every"
                                            | "some"
                                            | "forEach"
                                            | "find"
                                            | "includes"
                                            | "flatMap"
                                            | "join"
                                            | "set"
                                    ))
                        }
                        _ => false,
                    };
                    if matches {
                        self.plan.add(module)
                    }
                }
            }
            Local => {}
        }
    }

    fn error_options(&mut self, callee: Expression<'_>, argc: usize) {
        if argc < 2 {
            return;
        }
        match self.receiver(callee) {
            Receiver::Global("Error") => self.plan.add("es.error.cause"),
            Receiver::Global("AggregateError") if argc >= 3 => {
                self.plan.add("es.aggregate-error.cause")
            }
            _ => {}
        }
    }

    fn member(&mut self, m: &MemberExpression<'_>) {
        let receiver = self.receiver(m.object);
        match m.property {
            MemberProperty::Ident(id) => self
                .names
                .with_resolved(id.name, |key| self.property(receiver, key)),
            MemberProperty::Computed(Expression::Member(symbol))
                if self.receiver(symbol.object) == Receiver::Global("Symbol") =>
            {
                if let MemberProperty::Ident(key) = symbol.property {
                    self.names.with_resolved(key.name, |key| {
                        if matches!(key, "toStringTag" | "dispose" | "asyncDispose") {
                            self.property(receiver, key)
                        }
                    })
                }
            }
            MemberProperty::Computed(Expression::StringLiteral(lit)) => {
                if let Some(key) = self.names.resolve_js(lit.value).as_str() {
                    self.property(receiver, key)
                }
            }
            _ => {}
        }
    }
}
impl<'a> Visit<'a> for Usage<'_, '_> {
    fn visit_statement(&mut self, s: &Statement<'a>) {
        self.plan.anchor = s.span();
        if let Some(d) = loop_binding(s) {
            let mark = self.saved.len();
            self.declare(Statement::VariableDeclaration(d));
            walk_statement(self, s);
            self.restore(mark);
            return;
        }
        match s {
            Statement::Block(b) => return self.body(&b.body),
            Statement::VariableDeclaration(d) => {
                for v in &d.declarations {
                    if let Some(value) = v.init {
                        let kind = self.receiver(value);
                        match v.id {
                            Pattern::Ident(id) if d.kind == VarKind::Const => {
                                self.bindings.insert(id.name, kind);
                            }
                            Pattern::Object(o) => {
                                for prop in &o.properties {
                                    if let PropertyKey::Ident(key) = prop.key {
                                        self.names
                                            .with_resolved(key.name, |k| self.property(kind, k))
                                    }
                                }
                            }
                            _ => {}
                        }
                    }
                }
            }
            Statement::Try(t) => {
                self.body(&t.block.body);
                if let Some(handler) = t.handler {
                    let mark = self.saved.len();
                    if let Some(p) = handler.param {
                        self.pattern(p);
                        self.visit_pattern(&p)
                    }
                    self.body(&handler.body.body);
                    self.restore(mark)
                }
                if let Some(end) = t.finalizer {
                    self.body(&end.body)
                }
                return;
            }
            Statement::If(i) => {
                if let Expression::BooleanLiteral(b) = i.test {
                    if b.value {
                        self.visit_statement(&i.consequent)
                    } else if let Some(other) = i.alternate {
                        self.visit_statement(&other)
                    }
                    return;
                }
            }
            _ => {}
        }
        walk_statement(self, s)
    }
    fn visit_function(&mut self, f: &Function<'a>) {
        let mark = self.saved.len();
        if let Some(id) = f.id {
            self.bind(id.name, Receiver::Local)
        }
        for p in &f.params {
            self.pattern(*p)
        }
        for p in &f.params {
            self.visit_pattern(p)
        }
        if let Some(body) = f.body {
            self.function_body(&body.statements)
        }
        self.restore(mark)
    }
    fn visit_class(&mut self, c: &Class<'a>) {
        let mark = self.saved.len();
        if let Some(id) = c.id {
            self.bind(id.name, Receiver::Local)
        }
        walk_class(self, c);
        self.restore(mark)
    }
    fn visit_expression(&mut self, e: &Expression<'a>) {
        self.plan.anchor = e.span();
        match e {
            Expression::Conditional(c) => {
                if let Expression::BooleanLiteral(b) = c.test {
                    return self.visit_expression(if b.value {
                        &c.consequent
                    } else {
                        &c.alternate
                    });
                }
            }
            Expression::Logical(l) => {
                if let Expression::BooleanLiteral(b) = l.left {
                    if matches!(
                        (b.value, l.operator),
                        (true, LogicalOperator::And) | (false, LogicalOperator::Or)
                    ) {
                        self.visit_expression(&l.right)
                    }
                    return;
                }
            }
            Expression::Arrow(a) => {
                let mark = self.saved.len();
                for p in &a.params {
                    self.pattern(*p)
                }
                for p in &a.params {
                    self.visit_pattern(p)
                }
                match &a.body {
                    ArrowBody::Block(b) => self.function_body(&b.statements),
                    ArrowBody::Expression(e) => self.visit_expression(e),
                }
                self.restore(mark);
                return;
            }
            Expression::Identifier(_) => {
                if let Receiver::Global(name) = self.receiver(*e)
                    && let Some(module) = catalog::global(name)
                {
                    self.plan.add(module)
                }
            }
            Expression::New(n) => self.error_options(n.callee, n.arguments.len()),
            Expression::Call(c) => self.error_options(c.callee, c.arguments.len()),
            Expression::Member(m) => self.member(m),
            _ => {}
        }
        walk_expression(self, e)
    }
}
