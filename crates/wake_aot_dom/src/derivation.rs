//! Classify top-level value expressions independently of JSX binding placement.
use super::{Facts, Interner, SymbolId};
use wake_ecma_ast::{
    ArrowBody, Expression, MemberProperty, Statement, Visit, walk_expression, walk_statement,
};

struct Value<'f> {
    facts: &'f Facts,
    interner: &'f Interner,
    live: bool,
    safe: bool,
    references: Option<Vec<SymbolId>>,
}
impl<'a> Visit<'a> for Value<'_> {
    fn visit_statement(&mut self, stmt: &Statement<'a>) {
        match stmt {
            Statement::Return(_)
            | Statement::VariableDeclaration(_)
            | Statement::If(_)
            | Statement::Block(_) => walk_statement(self, stmt),
            _ => self.safe = false,
        }
    }
    fn visit_expression(&mut self, e: &Expression<'a>) {
        if !self.safe {
            return;
        }
        match e {
            Expression::Identifier(id) => {
                if let Some(refs) = &mut self.references
                    && let Some(s) = self.facts.symbol(id)
                {
                    refs.push(s);
                }
                self.live |= self
                    .facts
                    .symbol(id)
                    .is_some_and(|s| self.facts.live.contains(&s));
            }
            Expression::Arrow(_) | Expression::Function(_) => {}
            Expression::Call(c) if self.facts.reader_call(c) => self.live = true,
            Expression::Call(c) if self.facts.jsx_call(c) => {}
            Expression::Call(c) => {
                if self.facts.api(c.callee).is_some() {
                    self.safe = false;
                    return;
                }
                let mut collection = false;
                match c.callee {
                    Expression::Identifier(id) => {
                        let symbol = self.facts.symbol(id);
                        self.live |= symbol.is_some_and(|s| self.facts.capturing.contains(&s));
                        if symbol.is_some_and(|s| {
                            self.facts.live.contains(&s)
                                || self.facts.initializers.contains(&s)
                                || self.facts.writes.contains(&s)
                        }) || (symbol.is_none()
                            && !self.interner.with_resolved(id.name, |name| {
                                matches!(
                                    name,
                                    "Boolean"
                                        | "String"
                                        | "Number"
                                        | "BigInt"
                                        | "parseInt"
                                        | "parseFloat"
                                        | "isFinite"
                                        | "isNaN"
                                        | "encodeURIComponent"
                                        | "decodeURIComponent"
                                )
                            }))
                        {
                            self.safe = false;
                            return;
                        }
                    }
                    Expression::Member(member) => {
                        let MemberProperty::Ident(key) = member.property else {
                            self.safe = false;
                            return;
                        };
                        self.interner.with_resolved(key.name, |name| {
                            collection = matches!(
                                name,
                                "filter"
                                    | "map"
                                    | "flatMap"
                                    | "reduce"
                                    | "reduceRight"
                                    | "find"
                                    | "findIndex"
                                    | "some"
                                    | "every"
                                    | "toSorted"
                            );
                            if effectful_method(name)
                                && !(name == "sort"
                                    && matches!(member.object, Expression::Array(_)))
                            {
                                self.safe = false;
                            }
                        });
                        if let Expression::Identifier(id) = member.object
                            && self.facts.symbol(id).is_none()
                            && self.interner.with_resolved(id.name, |name| {
                                matches!(
                                    name,
                                    "console"
                                        | "document"
                                        | "window"
                                        | "globalThis"
                                        | "localStorage"
                                        | "sessionStorage"
                                )
                            })
                        {
                            self.safe = false;
                        }
                    }
                    _ => {
                        self.safe = false;
                        return;
                    }
                }
                if collection
                    && let Some(Expression::Identifier(callback)) = c.arguments.first()
                    && let Some(s) = self.facts.symbol(callback)
                {
                    self.safe &= !self.facts.initializers.contains(&s);
                    self.live |= self.facts.capturing.contains(&s);
                }
                if collection && let Some(Expression::Function(callback)) = c.arguments.first() {
                    if callback.is_async || callback.is_generator {
                        self.safe = false;
                        return;
                    }
                    if let Some(body) = callback.body {
                        for s in &body.statements {
                            self.visit_statement(s);
                        }
                    }
                }
                if collection && let Some(Expression::Arrow(callback)) = c.arguments.first() {
                    if callback.is_async {
                        self.safe = false;
                        return;
                    }
                    match callback.body {
                        ArrowBody::Expression(body) => self.visit_expression(&body),
                        ArrowBody::Block(body) => {
                            for s in &body.statements {
                                self.visit_statement(s);
                            }
                        }
                    }
                }
                walk_expression(self, e);
            }
            Expression::Unary(u) if u.operator == wake_ecma_ast::UnaryOperator::Delete => {
                self.safe = false
            }
            Expression::New(n)
                if matches!(n.callee,Expression::Member(m)
                if matches!(m.object,Expression::Identifier(id) if self.facts.symbol(id).is_none()
                    && self.interner.with_resolved(id.name, |name| name=="Intl"))
                && matches!(m.property,MemberProperty::Ident(k) if self.interner.with_resolved(k.name,|name| name=="NumberFormat"))) =>
            {
                walk_expression(self, e)
            }
            Expression::Assignment(_)
            | Expression::Update(_)
            | Expression::New(_)
            | Expression::Class(_)
            | Expression::Import(_)
            | Expression::Await(_)
            | Expression::Yield(_)
            | Expression::TaggedTemplate(_)
            | Expression::Sequence(_) => self.safe = false,
            _ => walk_expression(self, e),
        }
    }
}

fn effectful_method(name: &str) -> bool {
    matches!(
        name,
        "push"
            | "pop"
            | "shift"
            | "unshift"
            | "splice"
            | "sort"
            | "reverse"
            | "fill"
            | "copyWithin"
            | "set"
            | "add"
            | "delete"
            | "clear"
            | "next"
            | "register"
            | "unregister"
            | "unsubscribe"
            | "subscribe"
            | "addEventListener"
            | "removeEventListener"
            | "then"
            | "catch"
            | "finally"
            | "forEach"
            | "assign"
            | "defineProperty"
            | "defineProperties"
    )
}

impl Facts {
    // Value helpers are pure by contract. Keep explicit mutations, resource
    // acquisition and calls through a live callback out of a lazy computation.
    // A synchronous array callback belongs to the computation, an event does not.
    pub(super) fn derivation(&self, expr: Expression<'_>, interner: &Interner) -> bool {
        let value = self.inspect_value(expr, interner);
        value.live && value.safe
    }

    fn inspect_value<'f>(&'f self, expr: Expression<'_>, interner: &'f Interner) -> Value<'f> {
        let mut value = Value {
            facts: self,
            interner,
            live: false,
            safe: true,
            references: None,
        };
        value.visit_expression(&expr);
        value
    }
    // Propagate once along reverse helper edges. This also handles forward
    // function declarations and recursive helpers without expanding their bodies.
    pub(super) fn propagate(&mut self, source: SymbolId, effect: bool) {
        if !self.callers.contains_key(&source) {
            return;
        }
        let marked = if effect {
            &mut self.initializers
        } else {
            &mut self.capturing
        };
        let mut pending = vec![source];
        while let Some(input) = pending.pop() {
            if let Some(users) = self.callers.get(&input) {
                for &caller in users {
                    if marked.insert(caller) {
                        pending.push(caller);
                    }
                }
            }
        }
    }

    pub(super) fn helper_body(
        &mut self,
        symbol: SymbolId,
        body: ArrowBody<'_>,
        interner: &Interner,
    ) -> bool {
        let mut check = Value {
            facts: self,
            interner,
            live: false,
            safe: true,
            references: Some(Vec::new()),
        };
        match body {
            ArrowBody::Expression(expr) => check.visit_expression(&expr),
            ArrowBody::Block(block) => {
                for statement in &block.statements {
                    check.visit_statement(statement);
                }
            }
        }
        if !check.safe {
            return true;
        }
        let live = check.live;
        for s in check.references.unwrap() {
            self.callers.entry(s).or_default().push(symbol);
        }
        if live && self.capturing.insert(symbol) {
            self.propagate(symbol, false);
        }
        false
    }
}
