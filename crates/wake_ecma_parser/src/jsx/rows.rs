//! A fixed row has one JSX construction site and a private, unambiguous
//! function declaration. Every other use or binding of its name disqualifies
//! it, including assignments, aliases and inner declarations. No shape data
//! is emitted: the factory can use the first props object's own keys.

use super::*;
use wake_common::{FxHashMap, FxHashSet};
use wake_ecma_ast::{Class, Function, walk_function};

struct Rows<'s> {
    atoms: crate::JsxAtoms,
    interner: &'s wake_common::Interner,
    functions: FxHashMap<Atom, Span>,
    keyed: FxHashSet<Atom>,
    unkeyed: FxHashSet<Atom>,
    other: FxHashSet<Atom>,
    valid: bool,
}

impl<'a> Visit<'a> for Rows<'_> {
    fn visit_ident(&mut self, id: &Ident) {
        if self.functions.contains_key(&id.name) {
            self.other.insert(id.name);
        }
        if self.interner.with_resolved(id.name, |s| s == "eval") {
            self.valid = false;
        }
    }

    fn visit_class(&mut self, _: &Class<'a>) {
        self.valid = false;
    }

    fn visit_function(&mut self, function: &Function<'a>) {
        if let Some(id) = function.id
            && self.functions.get(&id.name) != Some(&id.span)
        {
            self.visit_ident(&id);
        }
        walk_function(self, function);
    }

    fn visit_expression(&mut self, node: &Expression<'a>) {
        if !self.valid {
            return;
        }
        if let Expression::Call(call) = node
            && matches!(call.callee, Expression::Identifier(id)
                if id.span == call.span && (id.name == self.atoms.jsx || id.name == self.atoms.jsxs))
        {
            match call.arguments.as_slice() {
                [
                    Expression::Identifier(tag),
                    props @ Expression::Object(_),
                    key,
                ] if self.functions.contains_key(&tag.name) && self.keyed.insert(tag.name) => {
                    self.visit_expression(props);
                    self.visit_expression(key);
                    return;
                }
                [Expression::StringLiteral(tag), Expression::Object(_)]
                    if self.interner.resolve_js(tag.value).as_str() != Some("style") => {}
                [Expression::Identifier(tag), props @ Expression::Object(_)]
                    if self.functions.contains_key(&tag.name) =>
                {
                    // An unkeyed alias could also turn into a host with
                    // special handling, such as a style with a nonce.
                    self.unkeyed.insert(tag.name);
                    self.visit_expression(props);
                    return;
                }
                _ => {
                    self.valid = false;
                    return;
                }
            }
        }
        walk_expression(self, node);
    }
}

impl<'a, 'src, const LOWER: bool> Parser<'a, 'src, LOWER> {
    pub(super) fn has_fixed_rows(&self, body: &[Statement<'a>]) -> bool {
        // jsx_full_attributes has already excluded spreads, refs, controlled
        // properties, computed keys and namespaced attributes.
        if !self.jsx_keyed_component || self.dependencies.len() != 1 {
            return false;
        }
        // Host-template hoists are synthesized before the first import.
        let body = match body {
            [Statement::VariableDeclaration(temp), rest @ ..] if temp.span.is_dummy() => rest,
            _ => body,
        };
        let [
            Statement::Import(import),
            declarations @ ..,
            Statement::Expression(_),
        ] = body
        else {
            return false;
        };
        if !import.specifiers.iter().all(|spec| matches!(spec,
            ImportSpecifier::Named { imported: ModuleExportName::Ident(name), .. }
                if self.interner.with_resolved(name.name, |s| matches!(s, "mount" | "useState" | "useCell" | "useEffect"))))
        {
            return false;
        }
        let mut rows = Rows {
            atoms: self.jsx_atoms(),
            interner: self.interner,
            functions: Default::default(),
            keyed: Default::default(),
            unkeyed: Default::default(),
            other: Default::default(),
            valid: true,
        };
        for declaration in declarations {
            match declaration {
                Statement::FunctionDeclaration(f) => {
                    let Some(id) = f.id else { return false };
                    if rows.functions.insert(id.name, id.span).is_some() {
                        return false;
                    }
                }
                Statement::VariableDeclaration(_) | Statement::Empty(_) => {}
                _ => return false,
            }
        }
        for statement in &body[1..] {
            rows.visit_statement(statement);
            if !rows.valid {
                return false;
            }
        }
        !rows.keyed.is_empty()
            && rows.keyed.is_disjoint(&rows.other)
            && rows.unkeyed.is_disjoint(&rows.other)
            && rows.unkeyed.is_disjoint(&rows.keyed)
    }
}
