//! Narrower proof for a module that already passed BasicMount. There are no
//! imports other than mount and state, no parameters on components, and no
//! user statements outside the declarations and the final mount. Check every
//! remaining expression so neither a setter nor a live read can escape.
mod template;
use super::*;
use wake_common::{FxHashMap, FxHashSet};
use wake_ecma_ast::{ArrowBody, BinaryOperator, Pattern, VarKind};

#[derive(Default)]
struct Locals {
    reads: FxHashMap<Atom, usize>,
    writes: FxHashSet<Atom>,
    bindings: Vec<Binding>,
    scalar_mount: bool,
    hosts: usize,
}

// Low two bits of a DOM instruction. Keep in sync with static.ts.
#[derive(Clone, Copy, PartialEq)]
enum Writer {
    Text = 0,
    Attribute = 1,
    Disabled = 2,
    StringAttribute = 3,
}

fn attribute_writer(name: &str) -> Writer {
    match name {
        "disabled" => Writer::Disabled,
        _ if name.starts_with("aria-") || name.starts_with("data-") => Writer::StringAttribute,
        _ => Writer::Attribute,
    }
}

enum Binding {
    Fixed(Writer, Vec<usize>),
    Switching(Writer),
    Component(Atom),
    UnknownOrder,
}

// Setup creates all local states before rendering any children. Each instance
// has its own base, including siblings that share a component declaration.
// Bound traversal and emitted edges even for recursive or very wide trees.
fn subscription_plan(
    root: &Locals,
    components: &FxHashMap<Atom, Locals>,
) -> Option<(Vec<usize>, bool, usize)> {
    let mut stack = vec![(root.bindings.iter(), 0)];
    let mut hosts = root.hosts;
    let mut plan = Vec::new();
    let mut next = 0usize;
    let mut budget = 4096usize;
    let mut switching = false;
    while let Some((steps, base)) = stack.last_mut() {
        budget = budget.checked_sub(1)?;
        match steps.next() {
            Some(Binding::Component(name)) => {
                let component = components.get(name)?;
                stack.push((component.bindings.iter(), next));
                next += component.reads.len();
                hosts += component.hosts;
            }
            Some(Binding::Fixed(writer, indices)) => {
                budget = budget.checked_sub(indices.len())?;
                // High bits encode arity + 1. Zero means dynamic tracking.
                plan.push(((indices.len() + 1) << 2) | *writer as usize);
                plan.extend(indices.iter().map(|i| *base + i));
            }
            Some(Binding::Switching(writer)) => {
                switching = true;
                plan.push(*writer as usize);
            }
            Some(Binding::UnknownOrder) => return None,
            None => {
                stack.pop();
            }
        }
    }
    Some((plan, switching, hosts))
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

// For a single DOM binding, strict binary operands are both evaluated.
// A conditional always reads its test and only the inputs common to both
// branches. Keep the union separately to detect any optional subscription.
fn binding_inputs(expr: Expression<'_>, all: &mut FxHashSet<Atom>, required: &mut FxHashSet<Atom>) {
    match expr {
        Expression::Identifier(id) => {
            all.insert(id.name);
            required.insert(id.name);
        }
        Expression::Binary(b) => {
            binding_inputs(b.left, all, required);
            binding_inputs(b.right, all, required);
        }
        Expression::Conditional(c) => {
            binding_inputs(c.test, all, required);
            let mut yes = FxHashSet::default();
            let mut no = FxHashSet::default();
            binding_inputs(c.consequent, all, &mut yes);
            binding_inputs(c.alternate, all, &mut no);
            required.extend(yes.intersection(&no).copied());
        }
        _ => debug_assert!(literal(expr)),
    }
}

impl Locals {
    fn scalar(&self, expr: Expression<'_>, parameter: Option<Atom>) -> bool {
        match expr {
            Expression::Identifier(id) => {
                parameter == Some(id.name) || self.reads.contains_key(&id.name)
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

    fn binding(&mut self, expr: Expression<'_>, writer: Writer) -> bool {
        if !self.scalar(expr, None) {
            return false;
        }
        if !self.scalar_mount {
            return true;
        }
        if let Expression::Identifier(id) = expr {
            self.bindings
                .push(Binding::Fixed(writer, vec![self.reads[&id.name]]));
            return true;
        }
        let mut all = FxHashSet::default();
        let mut required = FxHashSet::default();
        binding_inputs(expr, &mut all, &mut required);
        // mountView binds every attribute, but literal children and constant
        // expressions render directly, without a text reader.
        if writer != Writer::Text || !all.is_empty() {
            self.bindings.push(if all.len() == required.len() {
                let mut indices: Vec<_> = all.iter().map(|name| self.reads[name]).collect();
                indices.sort_unstable();
                Binding::Fixed(writer, indices)
            } else {
                Binding::Switching(writer)
            });
        }
        true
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
        &mut self,
        expr: Expression<'_>,
        interner: &wake_common::Interner,
        atoms: &crate::JsxAtoms,
    ) -> bool {
        match expr {
            Expression::Identifier(_) | Expression::Binary(_) | Expression::Conditional(_) => {
                self.binding(expr, Writer::Text)
            }
            Expression::Array(a) => a.elements.iter().all(|v| {
                v.is_some_and(|e| {
                    // A nested array may become a single reader during lowering.
                    if matches!(e, Expression::Array(_)) {
                        self.bindings.push(Binding::UnknownOrder);
                    }
                    self.child(e, interner, atoms)
                })
            }),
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
                    if self.reads.contains_key(&id.name) || self.writes.contains(&id.name))
                {
                    return false;
                }
                if self.scalar_mount
                    && let Expression::Identifier(id) = tag
                {
                    self.bindings.push(Binding::Component(id.name));
                }
                self.hosts += usize::from(matches!(tag, Expression::StringLiteral(_)));
                // mountView renders children before iterating own attribute keys.
                // Duplicate keys collapse in JS, so do not guess positions.
                let mut names = FxHashSet::default();
                for member in &props.properties {
                    let ObjectMember::Property(p) = member else {
                        return false;
                    };
                    if self.scalar_mount && props.properties.len() > 1 {
                        let name = match p.key {
                            PropertyKey::Ident(id) => interner.intern_js_from_atom(id.name),
                            PropertyKey::String(key) => key.value,
                            _ => return false,
                        };
                        if !names.insert(name) {
                            self.bindings.push(Binding::UnknownOrder);
                        }
                    }
                    if matches!(p.key, PropertyKey::Ident(id) if id.name == atoms.children)
                        && !self.child(p.value, interner, atoms)
                    {
                        return false;
                    }
                }
                props.properties.iter().all(|member| {
                    let ObjectMember::Property(p) = member else {
                        return false;
                    };
                    if scalar_attribute(interner, p, true) {
                        let writer = match p.key {
                            PropertyKey::Ident(id) => {
                                interner.with_resolved(id.name, attribute_writer)
                            }
                            PropertyKey::String(key) => {
                                attribute_writer(interner.resolve_js(key.value).as_str().unwrap())
                            }
                            _ => return false,
                        };
                        return self.binding(p.value, writer);
                    }
                    let PropertyKey::Ident(id) = p.key else {
                        return false;
                    };
                    if id.name == atoms.children {
                        return true;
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
        factory: &mut &'static str,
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
        let mut plans = FxHashMap::default();
        for component in components.iter() {
            let Statement::FunctionDeclaration(function) = component else {
                return false;
            };
            let Some(block) = function.body else {
                return false;
            };
            let [setup @ .., Statement::Return(ret)] = block.statements.as_slice() else {
                return false;
            };
            let mut locals = Locals {
                scalar_mount: scalar,
                ..Default::default()
            };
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
                    if hook != state
                        || locals.reads.insert(read, locals.reads.len()).is_some()
                        || !locals.writes.insert(write)
                    {
                        return false;
                    }
                    has_state = true;
                }
            }
            if locals
                .writes
                .iter()
                .any(|name| locals.reads.contains_key(name))
                || !matches!(ret.argument, Some(e @ Expression::Call(_)) if locals.child(e,self.interner,&atoms))
            {
                return false;
            }
            let Some(id) = function.id else { return false };
            if scalar && plans.insert(id.name, locals).is_some() {
                return false;
            }
        }
        let Expression::Call(call) = entry.expression else {
            return false;
        };
        let [_, tree] = call.arguments.as_slice() else {
            return false;
        };
        let mut root = Locals {
            scalar_mount: scalar,
            ..Default::default()
        };
        if !has_state || !root.child(*tree, self.interner, &atoms) {
            return false;
        }
        if scalar && let Some((plan, switching, hosts)) = subscription_plan(&root, &plans) {
            // Keep runtime dependency tracking out of fully static entries.
            let helper = if switching {
                "mountMixed"
            } else {
                "mountDirect"
            };
            for spec in &mut specifiers {
                if let ImportSpecifier::Named {
                    imported: ModuleExportName::Ident(id),
                    ..
                } = spec
                    && id.name == self.intern_str("mountScalar")
                {
                    id.name = self.intern_str(helper);
                }
            }
            let span = Span::DUMMY;
            let mut elements = self.new_vec();
            let mut arguments = self.new_vec();
            arguments.push(call.arguments[0]);
            // Avoid a block table for tiny hosts. Count repeated instances.
            if hosts >= 6
                && !self.options.jsx_dev
                && let Some(template) = self.closed_template(components, *tree)
            {
                *factory = "domTemplate";
                arguments.push(template);
                // Literal attributes have moved to the static program.
                let mut words = plan.into_iter();
                while let Some(word) = words.next() {
                    let count = word >> 2;
                    if count == 1 {
                        continue;
                    }
                    elements.push(Some(self.num_lit(word as f64)));
                    elements.extend(
                        words
                            .by_ref()
                            .take(count.saturating_sub(1))
                            .map(|v| Some(self.num_lit(v as f64))),
                    );
                }
            } else {
                arguments.push(*tree);
                elements.extend(plan.into_iter().map(|word| Some(self.num_lit(word as f64))));
            }
            arguments.push(Expression::Array(
                self.alloc(ArrayExpression { span, elements }),
            ));
            *entry = self.alloc(wake_ecma_ast::ExpressionStatement {
                span: entry.span,
                expression: Expression::Call(self.alloc(CallExpression {
                    span: call.span,
                    callee: call.callee,
                    arguments,
                    optional: false,
                })),
            });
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
