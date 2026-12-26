use super::*;

fn exits(stmt: Statement<'_>) -> bool {
    match stmt {
        Statement::Return(_) | Statement::Throw(_) => true,
        Statement::Block(b) => b.body.last().is_some_and(|&s| exits(s)),
        Statement::If(i) => exits(i.consequent) && i.alternate.is_some_and(exits),
        _ => false,
    }
}
impl Checker<'_> {
    pub(super) fn guard(&self, test: Expression<'_>) -> Option<(SymbolId, Ty, Ty)> {
        use BinaryOperator::*;
        if let Expression::Unary(u) = test
            && u.operator == UnaryOperator::LogicalNot
        {
            let (id, yes, no) = self.guard(u.argument)?;
            return Some((id, no, yes));
        }
        if let Expression::Identifier(i) = test {
            let id = *self.symbols.get(&i.span)?;
            let Ty::Primitive(all) = self.infer(test)? else {
                return None;
            };
            // The negative branch can still contain zero, false or an empty string.
            return Some((id, Ty::Primitive(all & !48), Ty::Primitive(all)));
        }
        let Expression::Binary(b) = test else {
            return None;
        };
        let invert = match b.operator {
            Eq | StrictEq => false,
            NotEq | StrictNotEq => true,
            _ => return None,
        };
        for (lhs, rhs) in [(b.left, b.right), (b.right, b.left)] {
            if let Expression::StringLiteral(tag) = rhs
                && matches!(lhs, Expression::Identifier(_) | Expression::Member(_))
            {
                let (target, field) = match lhs {
                    Expression::Member(m) => {
                        let MemberProperty::Ident(key) = m.property else {
                            continue;
                        };
                        (m.object, Some(self.interner.resolve(key.name)))
                    }
                    _ => (lhs, None),
                };
                let id = *self.symbols.get(&target.span())?;
                let Ty::Union(types) = self.infer(target)? else {
                    continue;
                };
                let tag = self.interner.resolve_js(tag.value);
                let mut yes = Vec::new();
                let mut no = Vec::new();
                for ty in types.iter() {
                    let compared = match &field {
                        Some(key) => &ty.field(key)?.ty,
                        None => ty,
                    };
                    let Ty::Literal(value) = compared else {
                        return None;
                    };
                    if (value.as_ref() == tag.as_str()?) != invert {
                        yes.push(ty.clone())
                    } else {
                        no.push(ty.clone())
                    }
                }
                return Some((id, Ty::union(yes), Ty::union(no)));
            }
            let (target, mask) = match (lhs, rhs) {
                (Expression::Unary(u), Expression::StringLiteral(s))
                    if u.operator == UnaryOperator::Typeof =>
                {
                    let Ty::Primitive(mask) =
                        Ty::primitive(self.interner.resolve_js(s.value).as_str()?)?
                    else {
                        return None;
                    };
                    (u.argument, mask)
                }
                (e, Expression::Identifier(i))
                    if !self.symbols.contains_key(&i.span) && self.text(i.span) == "undefined" =>
                {
                    (
                        e,
                        if matches!(b.operator, Eq | NotEq) {
                            48
                        } else {
                            32
                        },
                    )
                }
                (e, Expression::NullLiteral(_)) => (
                    e,
                    if matches!(b.operator, Eq | NotEq) {
                        48
                    } else {
                        16
                    },
                ),
                _ => continue,
            };
            let id = *self.symbols.get(&target.span())?;
            let (yes, no) = match self.infer(target)? {
                Ty::Primitive(original) => (
                    Ty::Primitive(original & mask),
                    Ty::Primitive(original & !mask),
                ),
                Ty::ExplicitUnknown => (Ty::Primitive(mask), Ty::ExplicitUnknown),
                _ => return None,
            };
            return Some(if invert { (id, no, yes) } else { (id, yes, no) });
        }
        None
    }
    pub(super) fn branch(&mut self, i: &IfStatement<'_>) {
        self.visit_expression(&i.test);
        let guard = self.guard(i.test);
        let before = self.flow.clone();
        if let Some((id, yes, _)) = &guard {
            self.flow.insert(*id, yes.clone());
        }
        self.visit_statement(&i.consequent);
        let then = std::mem::replace(&mut self.flow, before);
        if let Some((id, _, no)) = guard {
            self.flow.insert(id, no);
        }
        if let Some(alt) = i.alternate {
            self.visit_statement(&alt)
        }
        if i.alternate.is_some_and(exits) {
            self.flow = then
        } else if !exits(i.consequent) {
            self.flow.retain(|id, t| then.get(id) == Some(t))
        }
    }
}
