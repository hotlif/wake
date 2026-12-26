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

impl PreparedModule {
    /// A changed dependency only matters when a consumed signature changes.
    /// Wildcards are conservative. Never compare module-local symbol IDs across parses.
    pub fn imports_unchanged(
        &self,
        ast: &ModuleAst,
        interner: &Interner,
        facts: &[TypeFact],
        previous: &Imports,
        next: &Imports,
    ) -> bool {
        if previous.len() != next.len() || self.bound.model_for(ast, interner).is_none() {
            return false;
        }
        let Some(source) = ast.source() else {
            return false;
        };
        previous.iter().all(|(request, old)| {
            let Some(new) = next.get(request) else {
                return false;
            };
            if Arc::ptr_eq(old, new) || old == new {
                return true;
            }
            let same = |name: ModuleExportName| {
                let atom = match name {
                    ModuleExportName::Ident(id) => id.name,
                    ModuleExportName::String(atom) => atom,
                };
                interner.with_resolved(atom, |key| old.same_name(new, key))
            };
            let matches = |atom| interner.resolve_js(atom).as_str() == Some(request.as_str());
            for fact in facts {
                if let TypeFact::TypeExportAll { request: span } = fact
                    && source[span.lo as usize..span.hi as usize].trim_matches(['\'', '"'])
                        == request
                    && old.aliases != new.aliases
                {
                    return false;
                }
                if let TypeFact::TypeExport {
                    request: Some(span),
                    local,
                    ..
                } = fact
                    && source[span.lo as usize..span.hi as usize].trim_matches(['\'', '"'])
                        == request
                    && !interner.with_resolved(*local, |key| old.same_name(new, key))
                {
                    return false;
                }
                if let TypeFact::Import {
                    request: span,
                    imported,
                    ..
                } = fact
                    && source[span.lo as usize..span.hi as usize].trim_matches(['\'', '"'])
                        == request
                    && !same(ModuleExportName::Ident(*imported))
                {
                    return false;
                }
            }
            ast.with_ast(|program| {
                program.body.iter().all(|stmt| match stmt {
                    Statement::Import(i) if matches(i.source) => {
                        i.specifiers.iter().all(|spec| match *spec {
                            ImportSpecifier::Named { imported, .. } => same(imported),
                            ImportSpecifier::Default { .. } => old.same_name(new, "default"),
                            ImportSpecifier::Namespace { .. } => false,
                        })
                    }
                    Statement::ExportNamed(e) if e.source.is_some_and(matches) => {
                        e.specifiers.iter().all(|s| same(s.local))
                    }
                    Statement::ExportAll(e) if matches(e.source) => false,
                    _ => true,
                })
            })
        })
    }
}
