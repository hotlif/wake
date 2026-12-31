//! Binding-based TypeScript checks. Module resolution is owned by the host.
mod flow;
mod modules;
mod types;
pub use modules::{Exports, ImportUses, Imports};
use std::sync::Arc;
use types::{Bindings, Definitions, Field, Ty, parts};
use wake_common::{Diagnostic, FxHashMap, Interner, Span};
use wake_ecma_ast::*;
use wake_ecma_semantic::SymbolId;

#[derive(Clone, Debug, PartialEq, Eq, Default)]
struct Signature {
    generics: Vec<(String, Ty)>,
    params: Vec<Ty>,
    result: Option<Ty>,
}
#[derive(Clone, Copy, Default)]
pub struct CheckOptions {
    pub strict_null: bool,
    pub no_implicit_any: bool,
}

impl From<&wake_common::ScriptOptions> for CheckOptions {
    fn from(script: &wake_common::ScriptOptions) -> Self {
        Self {
            strict_null: script.strict_null_checks,
            no_implicit_any: script.no_implicit_any,
        }
    }
}

struct Checker<'s> {
    options: CheckOptions,
    source: &'s str,
    interner: &'s Interner,
    definitions: Definitions<'s>,
    strict_null: bool,
    annotations: FxHashMap<Span, &'s str>,
    assertions: FxHashMap<Span, Ty>,
    satisfies: FxHashMap<Span, (Span, Ty)>,
    symbols: &'s FxHashMap<Span, SymbolId>,
    types: FxHashMap<SymbolId, Ty>,
    flow: FxHashMap<SymbolId, Ty>,
    functions: FxHashMap<SymbolId, Signature>,
    referenced: &'s [bool],
    module_id: &'s Arc<()>,
    result: Option<Ty>,
    errors: Vec<Diagnostic>,
}

pub fn check(
    program: &Program<'_>,
    interner: &Interner,
    source: &str,
    facts: &[TypeFact],
    strict_null: bool,
) -> Vec<Diagnostic> {
    check_module(
        program,
        interner,
        source,
        facts,
        strict_null,
        &Imports::default(),
    )
    .0
}

pub fn check_module(
    program: &Program<'_>,
    interner: &Interner,
    source: &str,
    facts: &[TypeFact],
    strict_null: bool,
    imports: &Imports,
) -> (Vec<Diagnostic>, Exports) {
    let model = wake_ecma_semantic::analyze(program, interner);
    let index = BindingIndex::new(&model);
    check_bound(
        program,
        interner,
        source,
        facts,
        CheckOptions {
            strict_null,
            ..Default::default()
        },
        imports,
        &index,
        false,
    )
}

struct BindingIndex {
    // A binding snapshot keeps its identity across cyclic inference rounds.
    // Downstream signatures never need to retain an AST or its source.
    module_id: Arc<()>,
    symbols: FxHashMap<Span, SymbolId>,
    referenced: Vec<bool>,
}
impl BindingIndex {
    fn new(model: &wake_ecma_semantic::SemanticModel) -> Self {
        let mut symbols = FxHashMap::default();
        symbols.reserve(model.binding_occurrences.len() + model.references.len());
        let mut referenced = vec![false; model.symbols.len()];
        for d in &model.binding_occurrences {
            if d.span.lo < d.span.hi {
                symbols.insert(d.span, d.symbol);
            }
        }
        for r in &model.references {
            if r.span.lo < r.span.hi
                && let Some(id) = r.resolved
            {
                referenced[id as usize] = true;
                symbols.insert(r.span, id);
            }
        }
        Self {
            module_id: Arc::new(()),
            symbols,
            referenced,
        }
    }
}

/// Source-local facts are immutable across changes to imported signatures.
pub struct PreparedModule {
    bound: wake_ecma_semantic::BoundModule,
    index: BindingIndex,
    aliases: std::sync::OnceLock<Vec<(wake_common::Atom, wake_common::Atom, Span)>>,
}
impl PreparedModule {
    pub fn new(ast: &Arc<ModuleAst>, interner: &Interner) -> Self {
        let bound = wake_ecma_semantic::BoundModule::bind(ast, interner);
        let index = BindingIndex::new(bound.model_for(ast, interner).expect("just bound"));
        Self {
            bound,
            index,
            aliases: Default::default(),
        }
    }
    pub fn bindings(&self) -> &wake_ecma_semantic::BoundModule {
        &self.bound
    }
    pub fn check(
        &self,
        ast: &ModuleAst,
        interner: &Interner,
        facts: &[TypeFact],
        strict_null: bool,
        imports: &Imports,
    ) -> (Vec<Diagnostic>, Exports) {
        self.check_with_options(
            ast,
            interner,
            facts,
            CheckOptions {
                strict_null,
                ..Default::default()
            },
            imports,
        )
    }

    pub fn check_with_options(
        &self,
        ast: &ModuleAst,
        interner: &Interner,
        facts: &[TypeFact],
        options: CheckOptions,
        imports: &Imports,
    ) -> (Vec<Diagnostic>, Exports) {
        self.check_in_component(ast, interner, facts, options, imports, false)
    }

    /// Within an SCC recursive structural aliases can cross module boundaries.
    /// Outside it their provenance need not be retained.
    pub fn check_in_component(
        &self,
        ast: &ModuleAst,
        interner: &Interner,
        facts: &[TypeFact],
        options: CheckOptions,
        imports: &Imports,
        cyclic: bool,
    ) -> (Vec<Diagnostic>, Exports) {
        assert!(self.bound.model_for(ast, interner).is_some());
        let source = ast.source().expect("parser owned source");
        ast.with_ast(|program| {
            check_bound(
                program,
                interner,
                source,
                facts,
                options,
                imports,
                &self.index,
                cyclic,
            )
        })
    }
}

#[allow(clippy::too_many_arguments)]
fn check_bound(
    program: &Program<'_>,
    interner: &Interner,
    source: &str,
    facts: &[TypeFact],
    options: CheckOptions,
    imports: &Imports,
    index: &BindingIndex,
    cyclic: bool,
) -> (Vec<Diagnostic>, Exports) {
    let mut c = Checker {
        source,
        interner,
        strict_null: options.strict_null,
        options,
        definitions: Definitions::for_component(cyclic),
        annotations: FxHashMap::default(),
        assertions: FxHashMap::default(),
        satisfies: FxHashMap::default(),
        symbols: &index.symbols,
        types: FxHashMap::default(),
        flow: FxHashMap::default(),
        functions: FxHashMap::default(),
        referenced: &index.referenced,
        module_id: &index.module_id,
        result: None,
        errors: Vec::new(),
    };
    c.annotations.reserve(facts.len());
    c.types.reserve(facts.len().min(index.referenced.len()));
    for stmt in &program.body {
        match stmt {
            Statement::Empty(span) => {
                c.definitions.declare(c.text(*span));
            }
            Statement::Import(i) => c.import(i, imports),
            _ => {}
        }
    }
    for &fact in facts {
        if let TypeFact::Import {
            request,
            imported,
            local,
        } = fact
        {
            let key = c.text(request).trim_matches(['\'', '"']);
            if let Some(t) = imports
                .get(key)
                .and_then(|dep| dep.aliases.get(&interner.resolve(imported.name)))
            {
                c.definitions
                    .imported
                    .insert(interner.resolve(local.name), t.clone());
            }
        }
    }
    let empty = Bindings::default();
    for &fact in facts {
        match fact {
            TypeFact::Import { .. }
            | TypeFact::Export { .. }
            | TypeFact::TypeExport { .. }
            | TypeFact::TypeExportAll { .. } => {}
            TypeFact::Annotation { binding, ty } => {
                let text = c.text(ty);
                c.annotations.insert(binding, text);
                if let Some(id) = c.symbols.get(&binding) {
                    c.types.insert(*id, c.definitions.parse(text, &empty));
                }
            }
            TypeFact::Assertion { expression, ty } => {
                c.assertions
                    .insert(expression, c.definitions.parse(c.text(ty), &empty));
            }
            TypeFact::Satisfies {
                expression,
                ty,
                keyword,
            } => {
                c.satisfies.insert(
                    expression,
                    (keyword, c.definitions.parse(c.text(ty), &empty)),
                );
            }
        }
    }
    for stmt in &program.body {
        let exported = matches!(stmt, Statement::ExportNamed(_));
        let stmt = if let Statement::ExportNamed(e) = stmt {
            e.declaration.as_ref().unwrap_or(stmt)
        } else {
            stmt
        };
        if let Statement::ExportDefault(e) = stmt
            && let ExportDefaultKind::Function(f) = e.declaration
        {
            c.check_parameters(&f.params);
            c.signature(f, true);
        }
        if let Statement::FunctionDeclaration(f) = stmt {
            c.check_parameters(&f.params);
            c.signature(f, exported);
        }
    }
    c.visit_program(program);
    let exports = c.exports(program, imports, facts);
    if c.definitions.exhausted.get() || cyclic && !exports.bounded() {
        c.error(
            program.span,
            "TS2589",
            "Type instantiation is excessively deep and possibly infinite.".into(),
        );
    }
    (c.errors, exports)
}

impl<'s> Checker<'s> {
    fn text(&self, span: Span) -> &'s str {
        self.source
            .get(span.lo as usize..span.hi as usize)
            .unwrap_or("")
            .trim()
    }
    // Check declarations and uncontextualized arrows only. A callback may
    // obtain its parameter types from the call site.
    fn check_parameters(&mut self, params: &[Pattern<'_>]) {
        if !self.options.no_implicit_any {
            return;
        }
        for param in params {
            if let Pattern::Ident(id) = param
                && id.span != Span::DUMMY
                && !self.annotations.contains_key(&id.span)
            {
                let name = self.interner.resolve(id.name);
                self.error(
                    id.span,
                    "TS7006",
                    format!("Parameter '{name}' implicitly has an 'any' type."),
                );
            }
        }
    }

    fn signature(&mut self, f: &Function<'_>, exported: bool) {
        let Some(name) = f.id else { return };
        let Some(&id) = self.symbols.get(&name.span) else {
            return;
        };
        // Unreferenced local functions still need body checks but no callable signature.
        if (!exported && !self.referenced[id as usize]) || self.functions.contains_key(&id) {
            return;
        }
        let suffix = self
            .source
            .get(name.span.hi as usize..)
            .unwrap_or("")
            .trim_start();
        let mut sig = self.make_signature(suffix, &f.params, f.span);
        if sig.result.is_none()
            && !f.is_async
            && !f.is_generator
            && let Some(body) = f.body
            && let [Statement::Return(r)] = body.statements.as_slice()
            && let Some(expr) = r.argument
        {
            sig.result = self.infer(expr);
        }
        self.functions.insert(id, sig);
    }

    fn make_signature(
        &mut self,
        suffix: &str,
        parameters: &[Pattern<'_>],
        span: Span,
    ) -> Signature {
        let mut sig = Signature::default();
        let mut params = Bindings::default();

        if let Some(header) = suffix
            .strip_prefix('<')
            .and_then(|s| s.split_once('(')?.0.trim().strip_suffix('>'))
        {
            for p in parts(header, ",") {
                let (key, bound) = p.split_once(" extends ").unwrap_or((p, ""));
                sig.generics
                    .push((key.into(), self.definitions.parse(bound, &params)));
                params.insert(key.into(), Ty::Param(Arc::from(key)));
            }
        }
        for p in parameters {
            let ty = self
                .symbols
                .get(&p.span())
                .and_then(|id| self.types.get(id))
                .cloned()
                .unwrap_or(Ty::Unknown);
            let ty = if params.is_empty() {
                ty
            } else {
                self.annotations
                    .get(&p.span())
                    .map(|s| self.definitions.parse(s, &params))
                    .unwrap_or(ty)
            };
            if !params.is_empty()
                && let Some(id) = self.symbols.get(&p.span())
            {
                self.types.insert(*id, ty.clone());
            }
            sig.params.push(ty);
        }
        sig.result = self
            .annotations
            .get(&span)
            .map(|s| self.definitions.parse(s, &params));
        sig
    }

    fn constraint_error(&self, c: &CallExpression<'_>) -> Option<(Span, String)> {
        let sig = self.functions.get(self.symbols.get(&c.callee.span())?)?;
        if sig.generics.is_empty() {
            return None;
        }
        let tail = self
            .source
            .get(c.callee.span().hi as usize..c.span.hi as usize)?
            .trim_start();
        let args = tail
            .strip_prefix('<')?
            .split_once('(')?
            .0
            .trim()
            .strip_suffix('>')?;
        for ((_, bound), arg) in sig.generics.iter().zip(parts(args, ",")) {
            let ty = self.definitions.parse(arg, &Bindings::default());
            if !bound.accepts(&ty, self.strict_null) {
                let pos = (arg.as_ptr() as usize - self.source.as_ptr() as usize) as u32;
                return Some((
                    Span::new(pos, pos + arg.len() as u32),
                    format!(
                        "Type '{}' does not satisfy the constraint '{}'.",
                        ty.name(),
                        bound.name()
                    ),
                ));
            }
        }
        None
    }

    fn instantiate(&self, c: &CallExpression<'_>) -> Option<Signature> {
        let sig = self.functions.get(self.symbols.get(&c.callee.span())?)?;
        if sig.generics.is_empty() {
            return Some(sig.clone());
        }
        let mut bindings = Bindings::default();
        let tail = self
            .source
            .get(c.callee.span().hi as usize..c.span.hi as usize)?
            .trim_start();
        if let Some(args) = tail
            .strip_prefix('<')
            .and_then(|s| s.split_once('(')?.0.trim().strip_suffix('>'))
        {
            for ((name, _), arg) in sig.generics.iter().zip(parts(args, ",")) {
                bindings.insert(
                    name.clone(),
                    self.definitions.parse(arg, &Bindings::default()),
                );
            }
        }
        for (param, &arg) in sig.params.iter().zip(&c.arguments) {
            if let Some(ty) = self.infer(arg) {
                param.bind(&ty, &mut bindings)
            }
        }
        for (key, bound) in &sig.generics {
            if let Some(t) = bindings.get(key)
                && !bound.accepts(t, self.strict_null)
            {
                bindings.insert(key.clone(), bound.clone());
            }
        }
        Some(Signature {
            params: sig.params.iter().map(|p| p.substitute(&bindings)).collect(),
            result: sig.result.as_ref().map(|r| r.substitute(&bindings)),
            ..Default::default()
        })
    }
    fn infer(&self, e: Expression<'_>) -> Option<Ty> {
        if let Some(t) = self.assertions.get(&e.span()) {
            return Some(t.clone());
        }
        use Expression::*;
        Some(match e {
            Identifier(id) => {
                let symbol = self.symbols.get(&id.span)?;
                self.flow
                    .get(symbol)
                    .or_else(|| self.types.get(symbol))?
                    .clone()
            }
            Call(c) => self.instantiate(c)?.result?,
            Object(obj) => {
                // Runtime helper metadata and generated namespace initializers can
                // share synthetic spans. Only infer source object literals.
                if !self.text(obj.span).starts_with('{') {
                    return None;
                }
                let mut fields = Vec::new();
                for member in &obj.properties {
                    let ObjectMember::Property(p) = member else {
                        return None;
                    };
                    let name = match p.key {
                        PropertyKey::Ident(i) => self.interner.resolve(i.name),
                        PropertyKey::String(s) => {
                            self.interner.resolve_js(s.value).as_str()?.to_owned()
                        }
                        _ => return None,
                    };
                    fields.push(Field {
                        name,
                        ty: self.infer(p.value).unwrap_or(Ty::Unknown),
                        optional: false,
                    });
                }
                Ty::Object(fields.into())
            }
            Array(a) => {
                let mut items = a.elements.iter().map(|item| self.infer((*item)?));
                let first = items.next()??;
                if !items.all(|item| item.as_ref() == Some(&first)) {
                    return None;
                }
                Ty::Array(Arc::new(first))
            }
            Member(m) => {
                let obj = self.infer(m.object)?;
                match m.property {
                    MemberProperty::Ident(i) => {
                        let key = self.interner.resolve(i.name);
                        if key == "length" && matches!(obj, Ty::STRING | Ty::Array(_)) {
                            Ty::NUMBER
                        } else {
                            let field = obj.field(&key)?;
                            match field.ty {
                                Ty::Primitive(n) if self.strict_null && field.optional => {
                                    Ty::Primitive(n | 32)
                                }
                                _ => field.ty.clone(),
                            }
                        }
                    }
                    MemberProperty::Computed(Expression::NumberLiteral(_)) => {
                        if let Ty::Array(t) = obj {
                            (*t).clone()
                        } else {
                            return None;
                        }
                    }
                    _ => return None,
                }
            }
            NumberLiteral(_) => Ty::NUMBER,
            StringLiteral(_) | TemplateLiteral(_) => Ty::STRING,
            BooleanLiteral(_) => Ty::BOOLEAN,
            BigIntLiteral(_) => Ty::BIGINT,
            NullLiteral(_) => Ty::NULL,
            Unary(u) => match u.operator {
                UnaryOperator::LogicalNot | UnaryOperator::Delete => Ty::BOOLEAN,
                UnaryOperator::Typeof => Ty::STRING,
                UnaryOperator::Void => Ty::UNDEFINED,
                UnaryOperator::Plus => Ty::NUMBER,
                _ => {
                    if self.infer(u.argument) == Some(Ty::BIGINT) {
                        Ty::BIGINT
                    } else {
                        Ty::NUMBER
                    }
                }
            },
            Binary(b) => {
                use BinaryOperator::*;
                match b.operator {
                    Eq | NotEq | StrictEq | StrictNotEq | Lt | Gt | LtEq | GtEq | In
                    | Instanceof => Ty::BOOLEAN,
                    op => {
                        let l = self.infer(b.left)?;
                        let r = self.infer(b.right)?;
                        if matches!(op, Add) && (l == Ty::STRING || r == Ty::STRING) {
                            Ty::STRING
                        } else if l == r && matches!(l, Ty::NUMBER | Ty::BIGINT) {
                            l
                        } else {
                            return None;
                        }
                    }
                }
            }
            _ => return None,
        })
    }

    fn compare(
        &mut self,
        expected: Option<Ty>,
        value: Expression<'_>,
        span: Span,
        code: &'static str,
    ) {
        let Some(expected) = expected else { return };
        if expected == Ty::Unknown {
            return;
        }
        if let Expression::Conditional(c) = value {
            let flow = self.flow.clone();
            let guard = self.guard(c.test);
            if let Some((id, yes, _)) = &guard {
                self.flow.insert(*id, yes.clone());
            }
            let count = self.errors.len();
            self.compare(Some(expected.clone()), c.consequent, span, code);
            if self.errors.len() == count {
                if let Some((id, _, no)) = guard {
                    self.flow.insert(id, no);
                }
                self.compare(Some(expected), c.alternate, span, code);
            }
            self.flow = flow;
            return;
        }
        let Some(actual) = self.infer(value) else {
            return;
        };
        if let (Ty::Object(fields), Ty::Object(_)) = (&expected, &actual) {
            if let Expression::Object(o) = value {
                for member in &o.properties {
                    if let ObjectMember::Property(p) = member
                        && let PropertyKey::Ident(i) = p.key
                    {
                        let name = self.interner.resolve(i.name);
                        if let Some(field) = expected.field(&name) {
                            if let Some(a) = actual.field(&name)
                                && !field.ty.accepts(&a.ty, self.strict_null)
                                && !(field.optional && a.ty == Ty::UNDEFINED)
                            {
                                self.compare(Some(field.ty.clone()), p.value, i.span, "TS2322");
                                return;
                            }
                        } else if !fields.is_empty() {
                            self.error(i.span,"TS2353",format!("Object literal may only specify known properties, and '{name}' does not exist in type '{}'.",expected.name()));
                            return;
                        }
                    }
                }
            }
            if code == "TS2322" {
                let mut missing = fields
                    .iter()
                    .filter(|f| !f.optional && actual.field(&f.name).is_none());
                if let Some(field) = missing.next() {
                    let code = if missing.next().is_some() {
                        "TS2739"
                    } else {
                        "TS2741"
                    };
                    self.error(
                        span,
                        code,
                        format!(
                            "Property '{}' is missing in type '{}' but required in type '{}'.",
                            field.name,
                            actual.name(),
                            expected.name()
                        ),
                    );
                    return;
                }
            }
        }
        if expected.accepts(&actual, self.strict_null) {
            return;
        }
        let actual = actual.name();
        let expected = expected.name();
        let msg = match code {
            "TS2345" => format!(
                "Argument of type '{actual}' is not assignable to parameter of type '{expected}'."
            ),
            "TS1360" => format!("Type '{actual}' does not satisfy the expected type '{expected}'."),
            _ => format!("Type '{actual}' is not assignable to type '{expected}'."),
        };
        self.error(span, code, msg)
    }
    fn error(&mut self, span: Span, code: &'static str, msg: String) {
        self.errors.push(
            Diagnostic::error(&msg)
                .with_code(code)
                .with_primary(span, msg),
        );
    }
}
impl<'a> Visit<'a> for Checker<'_> {
    fn visit_statement(&mut self, node: &Statement<'a>) {
        match node {
            Statement::VariableDeclaration(d) => {
                for var in &d.declarations {
                    if let Pattern::Ident(id) = var.id
                        && let Some(init) = var.init
                        && let Some(&symbol) = self.symbols.get(&id.span)
                    {
                        if let Expression::Arrow(a) = init {
                            if !self.annotations.contains_key(&id.span) {
                                self.check_parameters(&a.params);
                            }
                            let suffix = self
                                .source
                                .get(id.span.hi as usize..a.span.hi as usize)
                                .unwrap_or("")
                                .split_once('=')
                                .map_or("", |(_, rest)| rest.trim_start());
                            let mut sig = self.make_signature(suffix, &a.params, a.span);
                            if !a.is_async
                                && sig.result.is_none()
                                && let ArrowBody::Expression(expr) = a.body
                            {
                                sig.result = self.infer(expr);
                            }
                            self.functions.insert(symbol, sig);
                        }
                        if self.annotations.contains_key(&id.span) {
                            self.compare(self.types.get(&symbol).cloned(), init, id.span, "TS2322");
                        } else if let Some(ty) = self.infer(init)
                            && !matches!(ty, Ty::NULL | Ty::UNDEFINED)
                        {
                            self.types.entry(symbol).or_insert(ty);
                        }
                    }
                }
            }
            Statement::Return(r) => {
                if let Some(value) = r.argument {
                    self.compare(self.result.clone(), value, r.span, "TS2322")
                }
            }
            Statement::If(i) => {
                self.branch(i);
                return;
            }
            _ => {}
        }
        walk_statement(self, node);
    }
    fn visit_function(&mut self, f: &Function<'a>) {
        self.signature(f, false);
        let previous = self.result.take();
        let flow = std::mem::take(&mut self.flow);
        self.result = self
            .annotations
            .get(&f.span)
            .map(|s| self.definitions.parse(s, &Bindings::default()));
        walk_function(self, f);
        self.flow = flow;
        self.result = previous;
    }
    fn visit_expression(&mut self, node: &Expression<'a>) {
        if let Some((keyword, ty)) = self.satisfies.get(&node.span()).cloned() {
            self.compare(Some(ty), *node, keyword, "TS1360")
        }
        match node {
            Expression::Arrow(a) => {
                let previous = self.result.take();
                let flow = std::mem::take(&mut self.flow);
                self.result = self
                    .annotations
                    .get(&a.span)
                    .map(|s| self.definitions.parse(s, &Bindings::default()));
                if let ArrowBody::Expression(value) = a.body {
                    self.compare(self.result.clone(), value, value.span(), "TS2322")
                }
                walk_expression(self, node);
                self.result = previous;
                self.flow = flow;
                return;
            }
            Expression::Member(m) => {
                if let MemberProperty::Ident(i) = m.property
                    && let Some(ty @ Ty::Object(_)) = self.infer(m.object)
                {
                    let key = self.interner.resolve(i.name);
                    if ty.field(&key).is_none()
                        && !matches!(
                            key.as_str(),
                            "toString"
                                | "valueOf"
                                | "hasOwnProperty"
                                | "constructor"
                                | "toLocaleString"
                                | "isPrototypeOf"
                                | "propertyIsEnumerable"
                        )
                    {
                        self.error(
                            i.span,
                            "TS2339",
                            format!("Property '{key}' does not exist on type '{}'.", ty.name()),
                        );
                    }
                }
            }
            Expression::Assignment(a)
                if a.operator == AssignmentOperator::Assign
                    && matches!(a.left, Expression::Member(_)) =>
            {
                self.compare(self.infer(a.left), a.right, a.left.span(), "TS2322");
            }
            Expression::Assignment(a) if matches!(a.left, Expression::Identifier(_)) => {
                if let Some(&id) = self.symbols.get(&a.left.span()) {
                    let declared = self.types.get(&id).cloned();
                    if a.operator == AssignmentOperator::Assign {
                        self.compare(declared.clone(), a.right, a.left.span(), "TS2322")
                    }
                    walk_expression(self, node);
                    self.flow.remove(&id);
                    if a.operator == AssignmentOperator::Assign
                        && let Some(Ty::Primitive(mask)) = declared
                        && mask.count_ones() > 1
                        && let Some(t) = self.infer(a.right)
                    {
                        self.flow.insert(id, t);
                    }
                    return;
                }
            }
            Expression::Call(c) => {
                if let Some((span, msg)) = self.constraint_error(c) {
                    self.error(span, "TS2344", msg)
                } else if let Some(sig) = self.instantiate(c) {
                    for (param, &arg) in sig.params.into_iter().zip(&c.arguments) {
                        if matches!(arg, Expression::Spread(_)) {
                            break;
                        }
                        self.compare(Some(param), arg, arg.span(), "TS2345")
                    }
                }
            }
            _ => {}
        }
        walk_expression(self, node);
    }
}
