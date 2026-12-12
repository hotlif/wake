//! Direct state writes take effect before the next statement. TypeScript cannot infer
//! this from the setter signature, so a guard can survive a synchronous null write.
use super::Identities;
use crate::{LintDiagnostic, RuleLevel};
use wake_common::{FxHashMap, Span};
use wake_ecma_ast::*;
use wake_ecma_semantic::SymbolId;

pub(crate) const GUARD: &str = "aot-dom/no-stale-narrowing";
pub(crate) const MUTATION: &str = "aot-dom/no-state-mutation";

pub(super) fn check(
    program: &Program<'_>,
    identities: &Identities<'_>,
    guard: RuleLevel,
    mutation: RuleLevel,
    diagnostics: &mut Vec<LintDiagnostic>,
) {
    let mut pairs = Pairs {
        identities,
        setters: FxHashMap::default(),
    };
    pairs.visit_program(program);
    if !pairs.setters.is_empty() {
        Guards {
            pairs,
            guard,
            mutation,
            diagnostics,
        }
        .visit_program(program);
    }
}

struct Pairs<'s> {
    identities: &'s Identities<'s>,
    setters: FxHashMap<SymbolId, Option<SymbolId>>,
}

impl<'a> Visit<'a> for Pairs<'_> {
    fn visit_statement(&mut self, statement: &Statement<'a>) {
        if let Statement::VariableDeclaration(declaration) = statement
            && declaration.kind == VarKind::Const
        {
            for variable in &declaration.declarations {
                if let (Pattern::Array(pattern), Some(Expression::Call(call))) =
                    (variable.id, variable.init)
                    && let Some(Some(Pattern::Ident(value))) = pattern.elements.first()
                    && let Some((name, true)) = self.identities.callee(call.callee)
                    && name == "useState"
                    && let Some(&state) = self.identities.bindings.get(&value.span)
                {
                    let write = match pattern.elements.get(1) {
                        Some(Some(Pattern::Ident(id))) => {
                            self.identities.bindings.get(&id.span).copied()
                        }
                        _ => None,
                    };
                    self.setters.insert(state, write);
                }
            }
        }
        walk_statement(self, statement);
    }
}

struct Guards<'s, 'd> {
    pairs: Pairs<'s>,
    guard: RuleLevel,
    mutation: RuleLevel,
    diagnostics: &'d mut Vec<LintDiagnostic>,
}

impl Guards<'_, '_> {
    fn guarded_block(&mut self, guard: &IfStatement<'_>) {
        let refs = &self.pairs.identities.references;
        let Statement::Block(block) = guard.consequent else {
            return;
        };
        let value = match guard.test {
            Expression::Identifier(id) => id,
            Expression::Binary(test) if matches!(test.operator.as_str(), "!=" | "!==") => {
                match (test.left, test.right) {
                    (Expression::Identifier(id), Expression::NullLiteral(_))
                    | (Expression::NullLiteral(_), Expression::Identifier(id)) => id,
                    _ => return,
                }
            }
            _ => return,
        };
        let Some(&state) = refs.get(&value.span) else {
            return;
        };
        let Some(&Some(setter)) = self.pairs.setters.get(&state) else {
            return;
        };
        // Only adjacent statements are considered. A call, another branch, or a closure
        // between the write and the read may change the value again.
        for pair in block.body.windows(2) {
            let Statement::Expression(write) = pair[0] else {
                continue;
            };
            let Expression::Call(call) = write.expression else {
                continue;
            };
            if call.optional
                || !matches!(call.arguments.as_slice(), [Expression::NullLiteral(_)])
                || !matches!(call.callee, Expression::Identifier(id) if refs.get(&id.span) == Some(&setter))
            {
                continue;
            }
            let read = match pair[1] {
                Statement::Expression(expr) => Some(expr.expression),
                Statement::Return(ret) => ret.argument,
                Statement::VariableDeclaration(decl) => {
                    decl.declarations.first().and_then(|v| v.init)
                }
                _ => None,
            };
            if let Some(span) = read.and_then(|expr| self.first_read(expr, state)) {
                let name = self.pairs.identities.interner.resolve(value.name);
                self.diagnostics.push(LintDiagnostic {
                    rule_id: GUARD.into(),
                    level: self.guard,
                    message_id: "cleared".into(),
                    message: format!("State '{name}' was set to null synchronously. Check it again or save its previous value before the write."),
                    start: span.lo,
                    end: span.hi,
                    fix: None,
                });
            }
        }
    }

    /// Descend only through the first evaluated operand. A computed key or callee
    /// with effects could restore the state before an apparent dereference.
    fn first_read(&self, expression: Expression<'_>, state: SymbolId) -> Option<Span> {
        match expression {
            Expression::Member(member) if !member.optional => {
                if let Expression::Identifier(id) = member.object
                    && self.pairs.identities.references.get(&id.span) == Some(&state)
                    && matches!(
                        member.property,
                        MemberProperty::Ident(_)
                            | MemberProperty::Computed(
                                Expression::StringLiteral(_) | Expression::NumberLiteral(_)
                            )
                    )
                {
                    Some(member.span)
                } else {
                    self.first_read(member.object, state)
                }
            }
            Expression::Call(call) if !call.optional => match call.callee {
                Expression::Identifier(_) => self.first_read(*call.arguments.first()?, state),
                expr => self.first_read(expr, state),
            },
            Expression::Binary(binary) => self.first_read(binary.left, state),
            _ => None,
        }
    }
}

impl<'a> Visit<'a> for Guards<'_, '_> {
    fn visit_statement(&mut self, statement: &Statement<'a>) {
        if self.guard != RuleLevel::Off
            && let Statement::If(guard) = statement
        {
            self.guarded_block(guard);
        }
        walk_statement(self, statement);
    }

    fn visit_expression(&mut self, expression: &Expression<'a>) {
        let target = match expression {
            Expression::Assignment(assignment) => Some(assignment.left),
            Expression::Update(update) => Some(update.argument),
            Expression::Unary(unary) if unary.operator == UnaryOperator::Delete => {
                Some(unary.argument)
            }
            _ => None,
        };
        if self.mutation != RuleLevel::Off
            && let Some(Expression::Member(member)) = target
        {
            let mut base = member.object;
            while let Expression::Member(parent) = base {
                base = parent.object;
            }
            if let Expression::Identifier(id) = base
                && let Some(symbol) = self.pairs.identities.references.get(&id.span)
                && self.pairs.setters.contains_key(symbol)
            {
                let name = self.pairs.identities.interner.resolve(id.name);
                self.diagnostics.push(LintDiagnostic {
                    rule_id: MUTATION.into(),
                    level: self.mutation,
                    message_id: "mutation".into(),
                    message: format!("Use the setter to replace '{name}'. Writing a property does not schedule a DOM update."),
                    start: member.span.lo,
                    end: member.span.hi,
                    fix: None,
                });
            }
        }
        walk_expression(self, expression);
    }
}
