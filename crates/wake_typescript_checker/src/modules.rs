use super::*;
#[derive(Default, Debug, Clone, PartialEq, Eq)]
pub struct Exports {
    values: Bindings,
    pub(super) aliases: FxHashMap<String, Arc<types::Template>>,
    functions: FxHashMap<String, Signature>,
}
pub type Imports = FxHashMap<String, Arc<Exports>>;
impl Checker<'_> {
    fn name(&self, n: ModuleExportName) -> String {
        self.interner.resolve(match n {
            ModuleExportName::Ident(i) => i.name,
            ModuleExportName::String(s) => s,
        })
    }
    pub(super) fn import(&mut self, i: &ImportDeclaration<'_>, imports: &Imports) {
        let source = self.interner.resolve_js(i.source);
        let Some(exports) = source.as_str().and_then(|s| imports.get(s)) else {
            return;
        };
        for spec in &i.specifiers {
            let (key, local) = match *spec {
                ImportSpecifier::Named {
                    imported, local, ..
                } => (self.name(imported), local),
                ImportSpecifier::Default { local, .. } => ("default".into(), local),
                _ => continue,
            };
            if let Some(t) = exports.aliases.get(&key) {
                if exports.type_only(&key) {
                    let span = match *spec {
                        ImportSpecifier::Named { span, .. } => span,
                        _ => local.span,
                    };
                    self.error(span, "TS1484", format!("'{key}' is a type and must be imported using a type-only import when 'verbatimModuleSyntax' is enabled."));
                }
                self.definitions
                    .imported
                    .insert(self.interner.resolve(local.name), t.clone());
            }
            let Some(&symbol) = self.symbols.get(&local.span) else {
                continue;
            };
            if let Some(t) = exports.values.get(&key) {
                self.types.insert(symbol, t.clone());
            }
            if let Some(sig) = exports.functions.get(&key) {
                self.functions.insert(symbol, sig.clone());
            }
        }
    }
    fn publish(&self, out: &mut Exports, name: String, span: Span) {
        let Some(symbol) = self.symbols.get(&span) else {
            return;
        };
        if let Some(t) = self.types.get(symbol) {
            out.values.insert(name.clone(), t.clone());
        } else if out.aliases.contains_key(&name) {
            // A merged interface can also export a runtime value of unknown type.
            out.values.insert(name.clone(), Ty::Unknown);
        }
        if let Some(sig) = self.functions.get(symbol) {
            out.functions.insert(name, sig.clone());
        }
    }
    fn check_type_export(&mut self, span: Span) {
        self.error(
            span,
            "TS1205",
            "Re-exporting a type when 'verbatimModuleSyntax' is enabled requires using 'export type'.".into(),
        );
    }

    pub(super) fn exports(
        &mut self,
        p: &Program<'_>,
        imports: &Imports,
        facts: &[TypeFact],
    ) -> Exports {
        let mut out = Exports::default();
        let mut stars = Vec::new();
        for &fact in facts {
            if let TypeFact::TypeExportAll { request } = fact
                && let Some(dep) = imports.get(self.text(request).trim_matches(['\'', '"']))
            {
                stars.push((request, dep));
            }
            if let TypeFact::TypeExport {
                implicit,
                request,
                local,
                exported,
            } = fact
            {
                let name = self.interner.resolve(local);
                let template = if let Some(span) = request {
                    let key = self.text(span).trim_matches(['\'', '"']);
                    imports
                        .get(key)
                        .and_then(|dep| dep.aliases.get(&name))
                        .cloned()
                } else {
                    self.definitions
                        .template(&name, self.module_id, self.interner)
                        .or_else(|| self.definitions.imported.get(&name).cloned())
                };
                if let Some(template) = template {
                    if let Some(span) = implicit {
                        self.check_type_export(span);
                    }
                    out.aliases
                        .insert(self.interner.resolve(exported), template);
                }
            }
            if let TypeFact::Export { declaration } = fact {
                let text = self.text(declaration);
                let mut defs = Definitions::default();
                if let Some(key) = defs.declare(text)
                    && let Some(template) =
                        self.definitions
                            .template(key, self.module_id, self.interner)
                {
                    out.aliases.insert(key.into(), template);
                }
            }
        }
        for stmt in &p.body {
            match stmt {
                Statement::ExportNamed(e) => {
                    match e.declaration {
                        Some(Statement::VariableDeclaration(v)) => {
                            for d in &v.declarations {
                                if let Pattern::Ident(i) = d.id {
                                    self.publish(&mut out, self.interner.resolve(i.name), i.span);
                                }
                            }
                        }
                        Some(Statement::ClassDeclaration(c)) => {
                            if let Some(i) = c.id {
                                self.publish(&mut out, self.interner.resolve(i.name), i.span);
                            }
                        }
                        Some(Statement::FunctionDeclaration(f)) => {
                            if let Some(i) = f.id {
                                self.publish(&mut out, self.interner.resolve(i.name), i.span);
                            }
                        }
                        _ => {}
                    }
                    for spec in &e.specifiers {
                        let name = self.name(spec.exported);
                        if let Some(source) = e.source {
                            if let Some(dep) = self
                                .interner
                                .resolve_js(source)
                                .as_str()
                                .and_then(|s| imports.get(s))
                            {
                                let key = self.name(spec.local);
                                if dep.type_only(&key) {
                                    self.check_type_export(spec.span);
                                }
                                if let Some(t) = dep.aliases.get(&key) {
                                    out.aliases.insert(name.clone(), t.clone());
                                }
                                if let Some(t) = dep.values.get(&key) {
                                    out.values.insert(name.clone(), t.clone());
                                }
                                if let Some(sig) = dep.functions.get(&key) {
                                    out.functions.insert(name, sig.clone());
                                }
                            }
                        } else if let ModuleExportName::Ident(i) = spec.local {
                            let key = self.interner.resolve(i.name);
                            if !self.symbols.contains_key(&i.span)
                                && (self.definitions.aliases.contains_key(key.as_str())
                                    || self.definitions.imported.contains_key(&key))
                            {
                                self.check_type_export(spec.span);
                            }
                            self.publish(&mut out, name, i.span);
                        }
                    }
                }
                Statement::ExportAll(e) if e.exported.is_none() => {
                    if let Some(dep) = self
                        .interner
                        .resolve_js(e.source)
                        .as_str()
                        .and_then(|s| imports.get(s))
                    {
                        stars.push((e.span, dep));
                        for (k, v) in &dep.values {
                            if k != "default" {
                                out.values.entry(k.clone()).or_insert_with(|| v.clone());
                            }
                        }
                        for (k, v) in &dep.functions {
                            if k != "default" {
                                out.functions.entry(k.clone()).or_insert_with(|| v.clone());
                            }
                        }
                    }
                }
                Statement::ExportDefault(e) => match e.declaration {
                    ExportDefaultKind::Expression(expr) => {
                        if let Some(t) = self.infer(expr) {
                            out.values.insert("default".into(), t);
                        }
                    }
                    ExportDefaultKind::Function(f) => {
                        if let Some(id) = f.id {
                            self.publish(&mut out, "default".into(), id.span);
                        }
                    }
                    _ => {}
                },
                _ => {}
            }
        }
        // Explicit exports always win, regardless of source order. Merge
        // only types here: an erased star cannot publish a runtime binding.
        if let [(_, dep)] = stars.as_slice() {
            for (name, template) in &dep.aliases {
                if name != "default" {
                    out.aliases
                        .entry(name.clone())
                        .or_insert_with(|| template.clone());
                }
            }
        } else if !stars.is_empty() {
            stars.sort_by_key(|(span, _)| span.lo);
            // Keep the first binding for consumer diagnostics even if a
            // subsequent star reports TS2308, as in TypeScript.
            let mut inherited: FxHashMap<&str, &Arc<types::Template>> = FxHashMap::default();
            let mut conflicts = Vec::new();
            for (span, dep) in stars {
                for (name, template) in &dep.aliases {
                    if name == "default" || out.aliases.contains_key(name) {
                        continue;
                    }
                    let first = inherited.entry(name).or_insert(template);
                    if !first.same_origin(template) {
                        conflicts.push((span, name));
                    }
                }
            }
            conflicts.sort_by_key(|(span, name)| (span.lo, *name));
            for (span, name) in conflicts {
                let message = format!(
                    "Multiple modules export a type named '{name}'. Explicitly re-export it to resolve the ambiguity."
                );
                self.error(span, "TS2308", message);
            }
            out.aliases.extend(
                inherited
                    .into_iter()
                    .map(|(name, template)| (name.to_owned(), template.clone())),
            );
        }
        out
    }
}

impl Exports {
    pub(super) fn bounded(&self) -> bool {
        let mut work = 65_536;
        self.values.values().all(|ty| ty.bounded(0, &mut work))
            && self
                .aliases
                .values()
                .all(|ty| ty.body.bounded(0, &mut work))
            && self.functions.values().all(|sig| {
                sig.generics
                    .iter()
                    .map(|(_, constraint)| constraint)
                    .chain(&sig.params)
                    .chain(&sig.result)
                    .all(|ty| ty.bounded(0, &mut work))
            })
    }

    pub fn provides_alias(&self, key: &str) -> bool {
        self.aliases.contains_key(key)
    }

    fn type_only(&self, key: &str) -> bool {
        self.aliases.contains_key(key)
            && !self.values.contains_key(key)
            && !self.functions.contains_key(key)
    }
    fn same_name(&self, next: &Self, key: &str) -> bool {
        self.values.get(key) == next.values.get(key)
            && self.functions.get(key) == next.functions.get(key)
            && self.aliases.get(key) == next.aliases.get(key)
    }
}

#[derive(Default)]
struct Consumption {
    names: Vec<String>,
    // Type-only imports consumed as values of the type system cannot observe
    // a change of declaration identity. Re-exports must preserve origins.
    shapes: Vec<String>,
    all_aliases: bool,
    namespace: bool,
}

/// Owned by one parsed module. Keys include missing exports, so adding a
/// previously absent name invalidates the same consumers as removing it.
#[derive(Default)]
pub struct ImportUses(FxHashMap<String, Consumption>);

impl ImportUses {
    pub fn new(ast: &ModuleAst, interner: &Interner, facts: &[TypeFact]) -> Self {
        let mut uses = Self::default();
        let Some(source) = ast.source() else {
            return uses;
        };
        let request = |span: Span| {
            source[span.lo as usize..span.hi as usize]
                .trim_matches(['\'', '"'])
                .to_owned()
        };
        let forwards_types = facts.iter().any(|f| {
            matches!(
                f,
                TypeFact::TypeExport { request: None, .. } | TypeFact::Export { .. }
            )
        });
        for &fact in facts {
            match fact {
                TypeFact::Import {
                    request: span,
                    imported,
                    ..
                } if !forwards_types => {
                    uses.0
                        .entry(request(span))
                        .or_default()
                        .shapes
                        .push(interner.resolve(imported.name));
                }
                TypeFact::TypeExportAll { request: span } => {
                    uses.0.entry(request(span)).or_default().all_aliases = true;
                }
                TypeFact::TypeExport {
                    request: Some(span),
                    local,
                    ..
                }
                | TypeFact::Import {
                    request: span,
                    imported: Ident { name: local, .. },
                    ..
                } => {
                    uses.0
                        .entry(request(span))
                        .or_default()
                        .names
                        .push(interner.resolve(local));
                }
                _ => {}
            }
        }
        let name = |export| {
            interner.resolve(match export {
                ModuleExportName::Ident(id) => id.name,
                ModuleExportName::String(atom) => atom,
            })
        };
        ast.with_ast(|program| {
            for stmt in &program.body {
                let atom = match stmt {
                    Statement::Import(i) => i.source,
                    Statement::ExportNamed(e) => match e.source {
                        Some(atom) => atom,
                        None => continue,
                    },
                    Statement::ExportAll(e) => e.source,
                    _ => continue,
                };
                let specifier = interner.resolve_js(atom);
                let Some(key) = specifier.as_str() else {
                    continue;
                };
                let usage = uses.0.entry(key.to_owned()).or_default();
                match stmt {
                    Statement::Import(i) => {
                        for &spec in &i.specifiers {
                            match spec {
                                ImportSpecifier::Named { imported, .. } => {
                                    usage.names.push(name(imported))
                                }
                                ImportSpecifier::Default { .. } => {
                                    usage.names.push("default".into())
                                }
                                ImportSpecifier::Namespace { .. } => usage.namespace = true,
                            }
                        }
                    }
                    Statement::ExportNamed(e) => usage
                        .names
                        .extend(e.specifiers.iter().map(|s| name(s.local))),
                    Statement::ExportAll(_) => usage.namespace = true,
                    _ => unreachable!(),
                }
            }
        });
        uses
    }

    /// Compare one edge of an acyclic graph without materializing the
    /// consumer's other imports. Unknown consumption stays conservative.
    pub fn unchanged_request(&self, request: &str, old: &Exports, new: &Exports) -> bool {
        let Some(usage) = self.0.get(request) else {
            return old == new;
        };
        if usage.namespace {
            return old == new;
        }
        (!usage.all_aliases || old.aliases == new.aliases)
            && usage.names.iter().all(|key| old.same_name(new, key))
            && usage
                .shapes
                .iter()
                .all(|key| match (old.aliases.get(key), new.aliases.get(key)) {
                    (Some(a), Some(b)) => a.same_shape(b),
                    (None, None) => true,
                    _ => false,
                })
    }

    pub fn unchanged(&self, previous: &Imports, next: &Imports) -> bool {
        previous.len() == next.len()
            && previous.iter().all(|(request, old)| {
                next.get(request).is_some_and(|new| {
                    Arc::ptr_eq(old, new) || self.unchanged_request(request, old, new)
                })
            })
    }
}

impl PreparedModule {
    /// Bare type aliases are the only unguarded declaration edges in the
    /// simple-alias fragment. Keep construction and spelling local to the checker.
    pub fn direct_aliases(
        &self,
        ast: &ModuleAst,
        interner: &Interner,
    ) -> &[(wake_common::Atom, wake_common::Atom, Span)] {
        assert!(self.bound.model_for(ast, interner).is_some());
        self.aliases.get_or_init(|| {
            let source = ast.source().expect("parser owned source");
            ast.with_ast(|program| {
                let mut edges = Vec::new();
                for stmt in &program.body {
                    let Statement::Empty(span) = *stmt else {
                        continue;
                    };
                    let text = source[span.lo as usize..span.hi as usize].trim();
                    let Some((name, target)) =
                        text.strip_prefix("type").and_then(|s| s.split_once('='))
                    else {
                        continue;
                    };
                    let name = name.trim();
                    let target = target.trim_end_matches(';').trim();
                    if Ty::primitive(target).is_none()
                        && [name, target].iter().all(|s| {
                            !s.is_empty()
                                && s.chars()
                                    .all(|c| c.is_alphanumeric() || c == '_' || c == '$')
                        })
                    {
                        edges.push((interner.intern(name), interner.intern(target), span));
                    }
                }
                edges
            })
        })
    }

    pub fn imports_unchanged(
        &self,
        ast: &ModuleAst,
        interner: &Interner,
        facts: &[TypeFact],
        previous: &Imports,
        next: &Imports,
    ) -> bool {
        self.bound.model_for(ast, interner).is_some()
            && ast.source().is_some()
            && ImportUses::new(ast, interner, facts).unchanged(previous, next)
    }
}
