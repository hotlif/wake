//! Classify top-level value expressions independently of JSX binding placement.
use super::{Facts, Interner, SymbolId};
use wake_ecma_ast::{
    ArrowBody, CallExpression, Expression, MemberProperty, Pattern, Statement, Visit,
    walk_expression, walk_statement,
};

fn collection_method(name: &str) -> bool {
    matches!(
        name,
        "filter"
            | "map"
            | "flatMap"
            | "reduce"
            | "reduceRight"
            | "find"
            | "findIndex"
            | "findLast"
            | "findLastIndex"
            | "some"
            | "every"
            | "toSorted"
    )
}

struct Value<'f> {
    facts: &'f Facts,
    interner: &'f Interner,
    live: bool,
    safe: bool,
    in_callback: bool,
    references: Option<Vec<(SymbolId, bool)>>,
}

impl<'f> Value<'f> {
    fn new(facts: &'f Facts, interner: &'f Interner) -> Self {
        Self {
            facts,
            interner,
            live: false,
            safe: true,
            in_callback: false,
            references: None,
        }
    }

    // Only the callback itself runs synchronously. Enter its parameter
    // defaults and body once, leaving returned closures and handlers opaque.
    fn collection_callback(&mut self, callback: &Expression<'_>) {
        let previous = std::mem::replace(&mut self.in_callback, true);
        match callback {
            Expression::Identifier(id) => {
                if let Some(s) = self.facts.symbol(id) {
                    self.safe &= !self.facts.initializers.contains(&s);
                    self.live |= self.facts.capturing.contains(&s);
                }
            }
            Expression::Function(f) if !f.is_async && !f.is_generator => {
                walk_expression(self, callback)
            }
            Expression::Arrow(a) if !a.is_async => walk_expression(self, callback),
            Expression::Arrow(_) | Expression::Function(_) => self.safe = false,
            _ => {}
        }
        self.in_callback = previous;
    }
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
                    refs.push((s, false));
                }
                self.live |= self
                    .facts
                    .symbol(id)
                    .is_some_and(|s| self.facts.live.contains(&s));
            }
            Expression::Arrow(_) | Expression::Function(_) => {}
            Expression::Call(c) if self.facts.reader_call(c) => self.live = true,
            Expression::Call(c) if self.facts.jsx_call(c) => {
                // An inline or named row callback computes the key while
                // building the list. Leave the row's own bindings opaque.
                if self.in_callback
                    && let Some(key) = self.facts.jsx_key(c)
                {
                    self.visit_expression(&key);
                }
            }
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
                        if let (Some(refs), Some(symbol)) = (&mut self.references, symbol)
                            && c.arguments.is_empty()
                            && !c.optional
                        {
                            refs.push((symbol, true));
                            return;
                        }
                    }
                    Expression::Member(member) => {
                        let MemberProperty::Ident(key) = member.property else {
                            self.safe = false;
                            return;
                        };
                        self.interner.with_resolved(key.name, |name| {
                            collection = collection_method(name);
                            if matches!(name, "call" | "apply" | "bind")
                                && let Expression::Identifier(id) = member.object
                                && self
                                    .facts
                                    .symbol(id)
                                    .is_some_and(|s| self.facts.initializers.contains(&s))
                            {
                                self.safe = false;
                            }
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
                if collection && let Some(callback) = c.arguments.first() {
                    self.collection_callback(callback);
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
    pub(super) fn reader(&mut self, symbol: SymbolId) {
        if self.readers.insert(symbol) {
            self.propagate(symbol, false);
        }
    }

    pub(super) fn initializer(&mut self, symbol: SymbolId) {
        if self.initializers.insert(symbol) {
            self.propagate(symbol, true);
        }
    }

    // Aliases participate in the same reverse graph as local helpers. A
    // function declaration can call a setter whose binding appears later.
    pub(super) fn alias(&mut self, symbol: SymbolId, expr: Expression<'_>, interner: &Interner) {
        if let Expression::Identifier(id) = expr
            && self.symbol(id).is_some_and(|s| self.readers.contains(&s))
            && !self.writes.contains(&symbol)
        {
            self.reader(symbol);
        }
        self.alias_sources(symbol, expr, interner);
    }

    // A single possible writer makes the call unsafe to defer. Follow only
    // operands that can supply the value, excluding tests and earlier effects.
    fn alias_sources(&mut self, symbol: SymbolId, expr: Expression<'_>, interner: &Interner) {
        let id = match expr {
            Expression::Identifier(id) => id,
            Expression::Conditional(c) => {
                self.alias_sources(symbol, c.consequent, interner);
                return self.alias_sources(symbol, c.alternate, interner);
            }
            Expression::Logical(l) => {
                self.alias_sources(symbol, l.left, interner);
                return self.alias_sources(symbol, l.right, interner);
            }
            Expression::Sequence(s) if let Some(last) = s.expressions.last() => {
                return self.alias_sources(symbol, *last, interner);
            }
            Expression::Call(call)
                if let Expression::Member(member) = call.callee
                    && let MemberProperty::Ident(key) = member.property
                    && interner.with_resolved(key.name, |name| name == "bind") =>
            {
                return self.alias_sources(symbol, member.object, interner);
            }
            _ => return,
        };
        let Some(original) = self.symbol(id) else {
            return;
        };
        self.callers
            .entry(original)
            .or_default()
            .push((symbol, false));
        if self.initializers.contains(&original) || self.writes.contains(&original) {
            self.initializer(symbol);
        }
        if self.capturing.contains(&original) && self.capturing.insert(symbol) {
            self.propagate(symbol, false);
        }
    }

    // Value helpers are pure by contract. Keep explicit mutations, resource
    // acquisition and calls through a live callback out of a lazy computation.
    // A synchronous array callback belongs to the computation, an event does not.
    pub(super) fn derivation(&self, expr: Expression<'_>, interner: &Interner) -> bool {
        let mut value = Value::new(self, interner);
        value.visit_expression(&expr);
        value.live && value.safe
    }

    // JSX already visits the receiver and ordinary arguments. Share the
    // callback proof with derived locals and inline Hook return fields.
    pub(super) fn live_collection_callback(
        &self,
        call: &CallExpression<'_>,
        interner: &Interner,
    ) -> bool {
        let (Expression::Member(member), Some(callback)) = (call.callee, call.arguments.first())
        else {
            return false;
        };
        let MemberProperty::Ident(key) = member.property else {
            return false;
        };
        if !interner.with_resolved(key.name, collection_method) {
            return false;
        }
        let mut value = Value::new(self, interner);
        value.collection_callback(callback);
        value.live && value.safe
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
                let reader = !effect && self.readers.contains(&input);
                for &(caller, called) in users {
                    if reader && !called {
                        continue;
                    }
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
        params: &[Pattern<'_>],
        body: ArrowBody<'_>,
        interner: &Interner,
    ) -> bool {
        let mut check = Value {
            in_callback: true,
            references: Some(Vec::new()),
            ..Value::new(self, interner)
        };
        for param in params {
            check.visit_pattern(param);
        }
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
        for (s, called) in check.references.unwrap() {
            self.callers.entry(s).or_default().push((symbol, called));
        }
        if live && self.capturing.insert(symbol) {
            self.propagate(symbol, false);
        }
        false
    }
}
