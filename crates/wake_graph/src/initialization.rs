//! Facts about module initialization. Linkers must prove both sides before
//! discarding a call. In particular, a removable call never skips the import.
use super::*;
use wake_common::Span;
use wake_ecma_ast::{ArrowBody, FunctionBody, ObjectMember, PropertyKind, VarKind};

fn value(expr: &Expression, params: &[Pattern]) -> bool {
    match expr {
        Expression::Identifier(id) => params
            .iter()
            .any(|p| matches!(p, Pattern::Ident(arg) if arg.name == id.name)),
        Expression::Object(obj) => obj.properties.iter().all(|member| {
            matches!(member,
            ObjectMember::Property(p) if p.kind == PropertyKind::Init && !p.computed && !p.method
                && value(&p.value, params))
        }),
        Expression::Array(array) => array.elements.iter().flatten().all(|e| value(e, params)),
        _ => literal_primitive(expr) || matches!(expr, Expression::BigIntLiteral(_)),
    }
}

fn simple_body(body: &FunctionBody, params: &[Pattern]) -> bool {
    match body.statements.as_slice() {
        [] => true,
        [Statement::Return(ret)] => ret.argument.as_ref().is_none_or(|e| value(e, params)),
        _ => false,
    }
}

fn simple_params(params: &[Pattern]) -> bool {
    params
        .iter()
        .all(|param| matches!(param, Pattern::Ident(_)))
}

fn factory(stmt: &Statement) -> Option<Atom> {
    match stmt {
        Statement::FunctionDeclaration(f)
            if !f.is_async
                && !f.is_generator
                && simple_params(&f.params)
                && simple_body(f.body?, &f.params) =>
        {
            Some(f.id?.name)
        }
        Statement::VariableDeclaration(d) if d.kind == VarKind::Const => {
            let [binding] = d.declarations.as_slice() else {
                return None;
            };
            let (Pattern::Ident(id), Some(Expression::Arrow(f))) = (&binding.id, &binding.init)
            else {
                return None;
            };
            (!f.is_async
                && simple_params(&f.params)
                && match &f.body {
                    ArrowBody::Block(body) => simple_body(body, &f.params),
                    ArrowBody::Expression(e) => value(e, &f.params),
                })
            .then_some(id.name)
        }
        _ => None,
    }
}

fn candidate(stmt: &Statement) -> Option<(Atom, Option<Atom>, Span)> {
    let (expr, binding) = match stmt {
        Statement::Expression(s) => (&s.expression, None),
        Statement::VariableDeclaration(d) if d.kind == VarKind::Const => {
            let [binding] = d.declarations.as_slice() else {
                return None;
            };
            let Pattern::Ident(id) = &binding.id else {
                return None;
            };
            (binding.init.as_ref()?, Some(id.name))
        }
        _ => return None,
    };
    let Expression::Call(call) = expr else {
        return None;
    };
    let Expression::Identifier(id) = call.callee else {
        return None;
    };
    (!call.optional && call.arguments.iter().all(|arg| value(arg, &[]))).then_some((
        id.name,
        binding,
        stmt.span(),
    ))
}

#[derive(Default)]
struct Reads(FxHashMap<Atom, usize>);
impl<'a> Visit<'a> for Reads {
    fn visit_expression(&mut self, expr: &Expression<'a>) {
        if let Expression::Identifier(id) = expr {
            *self.0.entry(id.name).or_default() += 1;
        }
        walk_expression(self, expr);
    }
}

pub(super) fn collect(program: &Program, facts: &mut ModuleLiveness) {
    if facts.exports.is_empty() && facts.named_imports.is_empty() {
        return;
    }
    let mut calls = Vec::new();
    for stmt in &program.body {
        if let Statement::ExportNamed(export) = stmt {
            if let Some(decl) = &export.declaration
                && let Some(name) = factory(decl)
                && !facts.root_refs.contains(&name)
            {
                facts.pure_exports.push(name);
            }
        } else if !facts.named_imports.is_empty()
            && let Some(call) = candidate(stmt)
            && facts.named_imports.iter().any(|i| i.local == call.0)
        {
            calls.push(call);
        }
    }
    // Reads from other declarations include possible writes to mutable
    // function bindings. Index them once for modules with many factories.
    if facts.pure_exports.len() > 1 {
        let referenced: FxHashSet<_> = facts
            .decls
            .iter()
            .flat_map(|(_, refs)| refs.iter().copied())
            .collect();
        facts.pure_exports.retain(|name| !referenced.contains(name));
    } else if let [name] = facts.pure_exports.as_slice()
        && facts.decls.iter().any(|(_, refs)| refs.contains(name))
    {
        facts.pure_exports.clear();
    }
    if calls.is_empty() {
        return;
    }
    // A second read, shadowing, a local export or an escaping namespace
    // makes this proof inconclusive. Leave normal DCE in charge.
    let mut reads = Reads::default();
    reads.visit_program(program);
    for (callee, binding, span) in calls {
        if reads.0.get(&callee) == Some(&1)
            && !facts
                .exports
                .iter()
                .any(|(_, local)| *local == Some(callee) || binding.is_some() && *local == binding)
            && binding.is_none_or(|id| !reads.0.contains_key(&id))
        {
            facts.discarded_calls.push((callee, span));
        }
    }
}
