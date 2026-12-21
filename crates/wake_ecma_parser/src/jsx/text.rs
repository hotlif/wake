//! Narrower proof for a module that already passed BasicMount. There are no
//! imports other than mount and state, no parameters on components, and no
//! user statements outside the declarations and the final mount. Check every
//! remaining expression so neither a setter nor a live read can escape.
use super::*;
use wake_common::FxHashSet;
use wake_ecma_ast::{ArrowBody, BinaryOperator, Pattern, VarKind};

#[derive(Default)]
struct Locals {
    reads: FxHashSet<Atom>,
    writes: FxHashSet<Atom>,
}

fn literal(value: Expression<'_>) -> bool {
    matches!(
        value,
        Expression::StringLiteral(_)
            | Expression::NumberLiteral(_)
            | Expression::BooleanLiteral(_)
            | Expression::NullLiteral(_)
    )
}

/// The caller checks the hook identity. Only accept a plain pair and a
/// literal initializer, so no JSX or callback can escape through setup.
pub(super) fn state_pair(
    var: &wake_ecma_ast::VariableDeclarator<'_>,
) -> Option<(Atom, Atom, Atom)> {
    let (Pattern::Array(pair), Some(Expression::Call(init))) = (var.id, var.init) else {
        return None;
    };
    let [Some(Pattern::Ident(read)), Some(Pattern::Ident(write))] = pair.elements.as_slice() else {
        return None;
    };
    let Expression::Identifier(hook) = init.callee else {
        return None;
    };
    if init.optional
        || !matches!(init.arguments.as_slice(), [value] if literal(*value))
        || read.name == hook.name
        || write.name == hook.name
    {
        return None;
    }
    Some((hook.name, read.name, write.name))
}

impl Locals {
    fn scalar(&self, expr: Expression<'_>, parameter: Option<Atom>) -> bool {
        match expr {
            Expression::Identifier(id) => {
                parameter == Some(id.name) || self.reads.contains(&id.name)
            }
            Expression::Binary(b) => {
                !matches!(b.operator, BinaryOperator::In | BinaryOperator::Instanceof)
                    && self.scalar(b.left, parameter)
                    && self.scalar(b.right, parameter)
            }
            Expression::Conditional(c) => {
                self.scalar(c.test, parameter)
                    && self.scalar(c.consequent, parameter)
                    && self.scalar(c.alternate, parameter)
            }
            _ => literal(expr),
        }
    }

    fn write(&self, expr: Expression<'_>) -> bool {
        let Expression::Call(call) = expr else {
            return false;
        };
        let [next] = call.arguments.as_slice() else {
            return false;
        };
        if call.optional
            || !matches!(call.callee,Expression::Identifier(id) if self.writes.contains(&id.name))
        {
            return false;
        }
        if let Expression::Arrow(update) = next {
            let ([Pattern::Ident(param)], ArrowBody::Expression(value)) =
                (update.params.as_slice(), update.body)
            else {
                return false;
            };
            return !update.is_async && self.scalar(value, Some(param.name));
        }
        self.scalar(*next, None)
    }

    fn listener(&self, value: Expression<'_>) -> bool {
        let Expression::Arrow(handler) = value else {
            return false;
        };
        if handler.is_async || !handler.params.is_empty() {
            return false;
        }
        match handler.body {
            ArrowBody::Expression(expr) => self.write(expr),
            ArrowBody::Block(body) => body
                .statements
                .iter()
                .all(|s| matches!(s, Statement::Expression(stmt) if self.write(stmt.expression))),
        }
    }

    fn child(
        &self,
        expr: Expression<'_>,
        interner: &wake_common::Interner,
        atoms: &crate::JsxAtoms,
    ) -> bool {
        match expr {
            Expression::Identifier(id) => self.reads.contains(&id.name),
            Expression::Binary(_) | Expression::Conditional(_) => self.scalar(expr, None),
            Expression::Array(a) => a
                .elements
                .iter()
                .all(|v| v.is_some_and(|e| self.child(e, interner, atoms))),
            Expression::Call(call) => {
                if !matches!(call.callee,Expression::Identifier(id)
                    if id.span==call.span && (id.name==atoms.jsx || id.name==atoms.jsxs || id.name==atoms.jsx_dev))
                {
                    return false;
                }
                let [tag, Expression::Object(props)] = unkeyed_args(&call.arguments) else {
                    return false;
                };
                // A local binding can shadow a component name in a nested JSX tag.
                if matches!(tag, Expression::Identifier(id)
                    if self.reads.contains(&id.name) || self.writes.contains(&id.name))
                {
                    return false;
                }
                props.properties.iter().all(|member| {
                    let ObjectMember::Property(p) = member else {
                        return false;
                    };
                    if scalar_attribute(interner, p, true) {
                        return self.scalar(p.value, None);
                    }
                    let PropertyKey::Ident(id) = p.key else {
                        return false;
                    };
                    if id.name == atoms.children {
                        return self.child(p.value, interner, atoms);
                    }
                    // BasicMount proved these are direct event handlers. Leave
                    // capture and the double-click alias to the full listener.
                    interner.with_resolved(id.name, |s| {
                        !s.ends_with("Capture") && !s.eq_ignore_ascii_case("onDoubleClick")
                    }) && self.listener(p.value)
                })
            }
            _ => literal(expr),
        }
    }
}

impl<'a, 'src, const LOWER: bool> Parser<'a, 'src, LOWER> {
    pub(super) fn specialize_text_mount(
        &mut self,
        body: &mut [Statement<'a>],
        scalar: bool,
    ) -> bool {
        let [
            Statement::Import(import),
            components @ ..,
            Statement::Expression(entry),
        ] = body
        else {
            return false;
        };
        if import.specifiers.len() != 2 {
            return false;
        }
        let mut state = None;
        let mut specifiers = self.new_vec();
        for spec in &import.specifiers {
            let ImportSpecifier::Named {
                span,
                imported: ModuleExportName::Ident(original),
                local,
            } = spec
            else {
                return false;
            };
            let helper = match self.interner.resolve(original.name).as_str() {
                "mount" => {
                    if scalar {
                        "mountScalar"
                    } else {
                        "mountText"
                    }
                }
                "useState" => {
                    state = Some(local.name);
                    if scalar { "scalarState" } else { "textState" }
                }
                _ => return false,
            };
            specifiers.push(ImportSpecifier::Named {
                span: *span,
                local: *local,
                imported: ModuleExportName::Ident(Ident::new(
                    original.span,
                    self.intern_str(helper),
                )),
            });
        }
        let Some(state) = state else { return false };
        let atoms = self.jsx_atoms();
        let mut has_state = false;
        for component in components {
            let Statement::FunctionDeclaration(function) = component else {
                return false;
            };
            let Some(block) = function.body else {
                return false;
            };
            let [setup @ .., Statement::Return(ret)] = block.statements.as_slice() else {
                return false;
            };
            let mut locals = Locals::default();
            for stmt in setup {
                let Statement::VariableDeclaration(decl) = stmt else {
                    return false;
                };
                if decl.kind != VarKind::Const {
                    return false;
                }
                for var in &decl.declarations {
                    let Some((hook, read, write)) = state_pair(var) else {
                        return false;
                    };
                    if hook != state || !locals.reads.insert(read) || !locals.writes.insert(write) {
                        return false;
                    }
                    has_state = true;
                }
            }
            if !locals.reads.is_disjoint(&locals.writes)
                || !matches!(ret.argument, Some(e @ Expression::Call(_)) if locals.child(e,self.interner,&atoms))
            {
                return false;
            }
        }
        let Expression::Call(call) = entry.expression else {
            return false;
        };
        let [_, tree] = call.arguments.as_slice() else {
            return false;
        };
        if !has_state || !Locals::default().child(*tree, self.interner, &atoms) {
            return false;
        }
        self.dependencies[0].specifier = STATIC_DOM.into();
        body[0] = Statement::Import(self.alloc(ImportDeclaration {
            span: import.span,
            specifiers,
            source: self.interner.intern_js(STATIC_DOM),
            attributes: None,
        }));
        true
    }
}
