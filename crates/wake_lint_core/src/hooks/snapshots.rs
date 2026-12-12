//! Calls to unbound globals retain initialization semantics. Imported value helpers are live.
use super::Identities;
use crate::{LintDiagnostic, RuleLevel};
use wake_common::FxHashSet;
use wake_ecma_ast::*;
use wake_ecma_semantic::SymbolId;

pub(super) const RULE: &str = "aot-dom/no-implicit-snapshot";

pub(super) fn check(
    program: &Program<'_>,
    ids: &Identities<'_>,
    level: RuleLevel,
    diagnostics: &mut Vec<LintDiagnostic>,
) {
    Components {
        ids,
        level,
        diagnostics,
    }
    .visit_program(program);
}

struct Components<'s, 'd> {
    ids: &'s Identities<'s>,
    level: RuleLevel,
    diagnostics: &'d mut Vec<LintDiagnostic>,
}

impl<'a> Visit<'a> for Components<'_, '_> {
    fn visit_function(&mut self, f: &Function<'a>) {
        if f.id.is_some_and(|id| self.ids.owner(id))
            && let Some(body) = f.body
        {
            self.check_body(&f.params, &body.statements);
        }
        walk_function(self, f);
    }

    fn visit_statement(&mut self, s: &Statement<'a>) {
        if let Statement::VariableDeclaration(d) = s {
            for decl in &d.declarations {
                if let (Pattern::Ident(id), Some(Expression::Arrow(a))) = (decl.id, decl.init)
                    && self.ids.owner(*id)
                    && let ArrowBody::Block(body) = a.body
                {
                    self.check_body(&a.params, &body.statements);
                }
            }
        }
        walk_statement(self, s);
    }
}

struct Reads<'s, 'v> {
    ids: &'s Identities<'s>,
    values: &'v FxHashSet<SymbolId>,
    found: bool,
}

impl<'a> Visit<'a> for Reads<'_, '_> {
    fn visit_expression(&mut self, e: &Expression<'a>) {
        match e {
            Expression::Identifier(id) => {
                self.found |= self
                    .ids
                    .references
                    .get(&id.span)
                    .is_some_and(|s| self.values.contains(s))
            }
            Expression::Arrow(_) | Expression::Function(_) | Expression::Class(_) => {}
            _ if !self.found => walk_expression(self, e),
            _ => {}
        }
    }
}

impl Components<'_, '_> {
    fn check_body(&mut self, params: &[Pattern<'_>], body: &[Statement<'_>]) {
        let mut values = FxHashSet::default();
        let binding = |pattern: Pattern<'_>| self.ids.bindings.get(&pattern.span()).copied();
        match params {
            [Pattern::Object(props)] => {
                values.extend(props.properties.iter().filter_map(|p| binding(p.value)))
            }
            [param] => values.extend(binding(*param)),
            _ => {}
        }
        for &stmt in body {
            let Statement::VariableDeclaration(d) = stmt else {
                continue;
            };
            if d.kind != VarKind::Const {
                continue;
            }
            for v in &d.declarations {
                let Some(init) = v.init else { continue };
                if let Expression::Call(c) = init
                    && let Some(name) = self.ids.hook(c.callee)
                {
                    match (name.as_str(), v.id) {
                        ("useState", Pattern::Array(a)) => {
                            values.extend(a.elements.first().copied().flatten().and_then(binding))
                        }
                        ("useContext" | "useSyncExternalStore", _) => values.extend(binding(v.id)),
                        _ => {}
                    }
                    continue;
                }
                let Some(target) = binding(v.id) else {
                    continue;
                };
                let mut reads = Reads {
                    ids: self.ids,
                    values: &values,
                    found: false,
                };
                reads.visit_expression(&init);
                if !reads.found {
                    continue;
                }
                let Expression::Call(call) = init else {
                    values.insert(target);
                    continue;
                };
                let snapshot = match call.callee {
                    Expression::Member(m) => matches!(m.property, MemberProperty::Ident(id)
                        if self.ids.interner.with_resolved(id.name, |name| matches!(name,
                        "register" | "unregister" | "subscribe" | "unsubscribe" | "addEventListener" | "removeEventListener"))),
                    Expression::Identifier(callee) => {
                        !(self.ids.references.contains_key(&callee.span)
                            || self.ids.interner.with_resolved(callee.name, |name| {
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
                    }
                    _ => false,
                };
                if !snapshot {
                    values.insert(target);
                    continue;
                }
                self.diagnostics.push(LintDiagnostic{
                    rule_id:RULE.into(), level:self.level, message_id:"snapshot".into(),
                    message:"This call runs only during initialization. Import a pure helper for a derived value, or move side effects into useEffect.".into(),
                    start:call.span.lo,end:call.span.hi,fix:None,
                })
            }
        }
    }
}
