//! A fixed row has one JSX construction site and a private, unambiguous
//! function declaration. Every other use or binding of its name disqualifies
//! it, including assignments, aliases and inner declarations. No shape data
//! is emitted: the factory can use the first props object's own keys.

use super::*;
use wake_common::{FxHashMap, FxHashSet};
use wake_ecma_ast::{ArrowBody, Class, Function, walk_function};

struct Rows<'s> {
    atoms: crate::JsxAtoms,
    interner: &'s wake_common::Interner,
    functions: FxHashMap<Atom, Span>,
    keyed: FxHashSet<Atom>,
    unkeyed: FxHashSet<Atom>,
    other: FxHashSet<Atom>,
    list: Option<Atom>,
    template: Atom,
    has_list: bool,
    valid: bool,
}

impl Rows<'_> {
    // Only direct, closed template views can avoid the ordinary row writer.
    // Reject aliases, overrides and expressions that may return other JSX.
    fn template_list(&self, args: &[Expression<'_>]) -> bool {
        let [_, Expression::Object(options)] = args else {
            return false;
        };
        let mut found = false;
        for member in &options.properties {
            let ObjectMember::Property(property) = member else {
                return false;
            };
            let PropertyKey::Ident(key) = property.key else {
                return false;
            };
            if property.computed || property.kind != PropertyKind::Init || property.prototype_setter
            {
                return false;
            }
            if self.interner.with_resolved(key.name, |s| s == "render") {
                let Expression::Arrow(arrow) = property.value else {
                    return false;
                };
                let ArrowBody::Expression(Expression::Call(call)) = arrow.body else {
                    return false;
                };
                if found
                    || arrow.is_async
                    || !matches!(call.callee, Expression::Identifier(id)
                    if id.span == call.span && id.name == self.template)
                {
                    return false;
                }
                found = true;
            }
        }
        found
    }
}

impl<'a> Visit<'a> for Rows<'_> {
    fn visit_ident(&mut self, id: &Ident) {
        if self.functions.contains_key(&id.name) {
            self.other.insert(id.name);
        }
        if self.list == Some(id.name) || self.interner.with_resolved(id.name, |s| s == "eval") {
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
            && matches!(call.callee, Expression::Identifier(id) if self.list == Some(id.name))
        {
            self.valid = self.template_list(&call.arguments);
            self.has_list = true;
            for arg in &call.arguments {
                self.visit_expression(arg);
            }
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
        if self.dependencies.len() != 1 {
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
        let mut list = None;
        for spec in &import.specifiers {
            let ImportSpecifier::Named {
                imported: ModuleExportName::Ident(name),
                local,
                ..
            } = spec
            else {
                return false;
            };
            match self.interner.resolve(name.name).as_ref() {
                "mount" | "useState" | "useCell" | "useList" | "useEffect" | "createTextCell" => {}
                "keyed" if list.is_none() => list = Some(local.name),
                _ => return false,
            }
        }
        if !self.jsx_keyed_component && list.is_none() {
            return false;
        }
        let mut rows = Rows {
            atoms: self.jsx_atoms(),
            interner: self.interner,
            functions: Default::default(),
            keyed: Default::default(),
            unkeyed: Default::default(),
            other: Default::default(),
            list,
            template: self.automatic_jsx_alias(AutomaticJsxBinding::JsxTemplate),
            has_list: false,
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
        (!rows.keyed.is_empty() || rows.has_list)
            && rows.keyed.is_disjoint(&rows.other)
            && rows.unkeyed.is_disjoint(&rows.other)
            && rows.unkeyed.is_disjoint(&rows.keyed)
    }
}
