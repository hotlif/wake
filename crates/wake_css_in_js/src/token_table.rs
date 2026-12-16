//! Fold the string tables emitted by Wake's token generator. The two
//! observed tables retain their runtime validation, freezing and identity.
use super::*;

pub(super) fn fold(
    program: &Program,
    interner: &Interner,
    scope: &value::Scope,
    calls: &FxHashSet<Span>,
    observed: &[String],
    paths: Option<&[Vec<String>]>,
    edits: &mut FxHashMap<Span, String>,
) -> Option<()> {
    let [
        Statement::Import(_),
        Statement::ExportNamed(named),
        Statement::VariableDeclaration(local),
        Statement::ExportDefault(default),
    ] = program.body.as_slice()
    else {
        return None;
    };
    let Statement::VariableDeclaration(public) = named.declaration.as_ref()? else {
        return None;
    };
    let (vars, first) = declaration(public, calls)?;
    let (token, second) = declaration(local, calls)?;
    let ExportDefaultKind::Expression(Expression::Identifier(id)) = &default.declaration else {
        return None;
    };
    if id.name != token || !matches!(second.arguments[0], Expression::Object(_)) {
        return None;
    }
    let name = interner.resolve(vars);
    let keep_vars = observed.contains(&name);
    let keep_token = observed.iter().any(|key| key == "default") && paths != Some(&[]);
    if keep_vars && keep_token && paths.is_none() {
        return None;
    }
    let table = scope.get(&name)?;
    if !matches!(table, StaticValue::Frozen(_)) {
        return None;
    }
    // Reject getters, spreads, duplicate keys and __proto__ even if the
    // general CSS evaluator could obtain a value for part of the object.
    literal(&first.arguments[0], interner, None)?;
    let arg = &second.arguments[0];
    let mut text = literal(arg, interner, Some((vars, table)))?;
    if keep_token && let Some(paths) = paths {
        let StaticValue::Frozen(tree) = scope.get(&interner.resolve(token))? else {
            return None;
        };
        // Keep the complete table when a subtree, missing key, or prototype
        // member escapes. Only own string leaves may be projected.
        if paths.is_sorted()
            && paths.iter().all(|path| {
                matches!(
                    path.iter().try_fold(tree.as_ref(), |v, key| v.get(key)),
                    Some(StaticValue::Str(_))
                )
            })
        {
            text = project(tree, paths, 0)?;
        } else if keep_vars {
            return None;
        }
    }
    if !keep_vars {
        edits.insert(first.span, "null".into());
    }
    if keep_token {
        edits.insert(arg.span(), format!("({text})"));
    } else {
        edits.insert(second.span, "null".into());
    }
    Some(())
}

fn declaration<'a>(
    decl: &'a VariableDeclaration<'a>,
    calls: &FxHashSet<Span>,
) -> Option<(Atom, &'a CallExpression<'a>)> {
    let [item] = decl.declarations.as_slice() else {
        return None;
    };
    let (Pattern::Ident(id), Some(Expression::Call(call))) = (&item.id, &item.init) else {
        return None;
    };
    (calls.contains(&call.span) && !call.optional && call.arguments.len() == 1)
        .then_some((id.name, call))
}

fn literal(expr: &Expression, it: &Interner, vars: Option<(Atom, &StaticValue)>) -> Option<String> {
    match expr {
        Expression::StringLiteral(s) => Some(js_string_literal(it.resolve_js(s.value).as_str()?)),
        Expression::Object(obj) => {
            let mut keys = FxHashSet::default();
            let mut out = String::from("{");
            for member in obj.properties.iter() {
                let ObjectMember::Property(p) = member else {
                    return None;
                };
                let key = property_name(p, it)?;
                if key == "__proto__" || !keys.insert(key.clone()) {
                    return None;
                }
                if out.len() > 1 {
                    out.push(',');
                }
                out.push_str(&js_string_literal(&key));
                out.push(':');
                out.push_str(&literal(&p.value, it, vars)?);
            }
            out.push('}');
            Some(out)
        }
        Expression::TemplateLiteral(t) => {
            let (name, table) = vars?;
            let mut out = String::new();
            for (i, q) in t.quasis.iter().enumerate() {
                out.push_str(&value::cooked_text(q, it)?);
                if let Some(expr) = t.expressions.get(i) {
                    let Expression::Member(m) = expr else {
                        return None;
                    };
                    if !matches!(&m.object, Expression::Identifier(id) if id.name == name) {
                        return None;
                    }
                    let MemberProperty::Computed(Expression::StringLiteral(key)) = &m.property
                    else {
                        return None;
                    };
                    let StaticValue::Str(value) = table.get(it.resolve_js(key.value).as_str()?)?
                    else {
                        return None;
                    };
                    out.push_str(value);
                }
            }
            Some(js_string_literal(&out))
        }
        _ => None,
    }
}

fn project(tree: &StaticValue, paths: &[Vec<String>], depth: usize) -> Option<String> {
    match tree {
        StaticValue::Str(value) => Some(js_string_literal(value)),
        StaticValue::Obj(entries) => {
            let mut fields = Vec::new();
            for (key, value) in entries {
                let start = paths.partition_point(|p| &p[depth] < key);
                let end = paths.partition_point(|p| &p[depth] <= key);
                if start < end {
                    fields.push(format!(
                        "{}:{}",
                        js_string_literal(key),
                        project(value, &paths[start..end], depth + 1)?
                    ));
                }
            }
            Some(format!("{{{}}}", fields.join(",")))
        }
        _ => None,
    }
}

/// Match every use of an imported binding to a static member chain.
/// Any leftover reference (including passing the object to a function)
/// makes the module ineligible. The caller must follow a live default forward.
pub fn token_read_paths(
    program: &Program,
    it: &Interner,
    local: Atom,
) -> Option<(Vec<Vec<String>>, bool)> {
    struct Reads<'a> {
        it: &'a Interner,
        pending: FxHashSet<Span>,
        paths: Vec<Vec<String>>,
    }
    impl<'a> Visit<'a> for Reads<'_> {
        fn visit_expression(&mut self, expr: &Expression<'a>) {
            let mut base = expr;
            let mut path = Vec::new();
            while let Expression::Member(member) = base {
                let Some(key) = static_key(&member.property, self.it) else {
                    break;
                };
                path.push(key);
                base = &member.object;
            }
            if let Expression::Identifier(id) = base
                && !path.is_empty()
                && self.pending.remove(&id.span)
            {
                path.reverse();
                self.paths.push(path);
                return;
            }
            walk_expression(self, expr);
        }
    }
    let semantic = analyze(program, it);
    let mut reads = Reads {
        it,
        pending: FxHashSet::default(),
        paths: Vec::new(),
    };
    let eval = it.intern("eval");
    for reference in &semantic.references {
        if reference.name == eval {
            return None;
        }
        if reference.name == local {
            reads.pending.insert(reference.span);
        }
    }
    let mut forwards = false;
    for stmt in program.body.iter() {
        if let Statement::ExportDefault(export) = stmt
            && let ExportDefaultKind::Expression(Expression::Identifier(id)) = &export.declaration
            && id.name == local
        {
            forwards = true;
            reads.pending.remove(&id.span);
        }
    }
    reads.visit_program(program);
    reads.pending.is_empty().then_some((reads.paths, forwards))
}

fn property_name(p: &ObjectProperty, it: &Interner) -> Option<String> {
    if p.kind != PropertyKind::Init || p.computed || p.method {
        return None;
    }
    let key = match &p.key {
        PropertyKey::Ident(id) => it.resolve(id.name),
        PropertyKey::String(s) => it.resolve_js(s.value).as_str()?.to_owned(),
        _ => return None,
    };
    Some(key)
}

// A contract-only module has no local consumers. Validate the whole body
// before dropping any call, keeping every import for its initialization.
pub(super) fn unused_contracts(
    program: &Program,
    it: &Interner,
    scope: &value::Scope,
    imported: &value::Scope,
    calls: &FxHashSet<Span>,
) -> Option<()> {
    if calls.is_empty() {
        return None;
    }
    for stmt in program.body.iter() {
        let export = match stmt {
            Statement::Import(_) | Statement::Empty(_) => continue,
            Statement::ExportNamed(export) => export,
            _ => return None,
        };
        let Statement::VariableDeclaration(decl) = export.declaration.as_ref()? else {
            return None;
        };
        let (name, call) = declaration(decl, calls)?;
        if !matches!(scope.get(&it.resolve(name)), Some(StaticValue::Frozen(_)))
            || !matches!(call.arguments[0], Expression::Object(_))
            || !pure_contract(&call.arguments[0], it, imported)
        {
            return None;
        }
    }
    Some(())
}

fn pure_contract(expr: &Expression, it: &Interner, imported: &value::Scope) -> bool {
    match expr {
        Expression::Object(obj) => {
            let mut keys = FxHashSet::default();
            obj.properties.iter().all(|member| {
                let ObjectMember::Property(p) = member else {
                    return false;
                };
                property_name(p, it).is_some_and(|key| key != "__proto__" && keys.insert(key))
                    && pure_contract(&p.value, it, imported)
            })
        }
        Expression::StringLiteral(_) => true,
        Expression::TemplateLiteral(t) => t
            .expressions
            .iter()
            .all(|e| pure_contract(e, it, imported) && !matches!(e, Expression::Object(_))),
        Expression::Member(_) => {
            matches!(frozen_read(expr, it, imported), Some(StaticValue::Str(_)))
        }
        _ => false,
    }
}

fn frozen_read<'a>(
    expr: &Expression,
    it: &Interner,
    imported: &'a value::Scope,
) -> Option<&'a StaticValue> {
    match expr {
        Expression::Identifier(id) => imported
            .get(&it.resolve(id.name))
            .filter(|v| matches!(v, StaticValue::Frozen(_))),
        Expression::Member(m) => {
            frozen_read(&m.object, it, imported)?.get(&static_key(&m.property, it)?)
        }
        _ => None,
    }
}

fn static_key(property: &MemberProperty, it: &Interner) -> Option<String> {
    match property {
        MemberProperty::Ident(id) => Some(it.resolve(id.name)),
        MemberProperty::Computed(Expression::StringLiteral(s)) => {
            Some(it.resolve_js(s.value).as_str()?.to_owned())
        }
        MemberProperty::Computed(Expression::NumberLiteral(n))
            if n.value >= 0.0 && n.value <= u32::MAX as f64 && n.value.fract() == 0.0 =>
        {
            Some((n.value as u32).to_string())
        }
        _ => None,
    }
}
