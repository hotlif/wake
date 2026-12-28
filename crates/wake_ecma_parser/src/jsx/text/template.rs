//! Lower a proven closed tree to one addressable program per local component.
//! The program lives at the mount site. Calling a component only creates its
//! state and returns its live inputs, in the same order as the program.
use super::*;
use wake_ecma_ast::{ArrowFunction, Function, FunctionBody, ReturnStatement};

fn has_input(value: Expression<'_>) -> bool {
    match value {
        Expression::Identifier(_) => true,
        Expression::Binary(b) => has_input(b.left) || has_input(b.right),
        Expression::Conditional(c) => {
            has_input(c.test) || has_input(c.consequent) || has_input(c.alternate)
        }
        _ => false,
    }
}

#[derive(Default)]
struct Block<'a> {
    code: Vec<Expression<'a>>,
    inputs: Vec<Expression<'a>>,
    nodes: usize,
}

impl<'a, 'src, const LOWER: bool> Parser<'a, 'src, LOWER> {
    fn template_array(&self, values: Vec<Expression<'a>>) -> Expression<'a> {
        let mut elements = self.new_vec();
        elements.extend(values.into_iter().map(Some));
        Expression::Array(self.alloc(ArrayExpression {
            span: Span::DUMMY,
            elements,
        }))
    }

    fn template_string(&self, text: &str) -> Expression<'a> {
        Expression::StringLiteral(self.alloc(StringLiteral {
            span: Span::DUMMY,
            value: self.interner.intern_js(text),
        }))
    }

    fn template_read(&self, value: Expression<'a>) -> Expression<'a> {
        Expression::Arrow(self.alloc(ArrowFunction {
            span: value.span(),
            params: self.new_vec(),
            body: ArrowBody::Expression(value),
            is_async: false,
        }))
    }

    fn template_node(
        &self,
        block: &mut Block<'a>,
        ids: &FxHashMap<Atom, usize>,
        parent: usize,
        expr: Expression<'a>,
    ) -> Option<()> {
        // Only the previously checked Locals::child grammar reaches here.
        let address = self.num_lit(parent as f64);
        let call = match expr {
            Expression::Array(list) => {
                for entry in &list.elements {
                    self.template_node(block, ids, parent, (*entry)?)?;
                }
                return Some(());
            }
            Expression::Call(call) => call,
            Expression::BooleanLiteral(_) | Expression::NullLiteral(_) => return Some(()),
            value => {
                if !has_input(value) {
                    // A constant expression has no corresponding binding word.
                    block
                        .code
                        .extend([address, self.template_string("#"), value]);
                } else {
                    block.code.extend([address, self.num_lit(0.0)]);
                    block.inputs.push(self.template_read(value));
                }
                return Some(());
            }
        };
        let [tag, Expression::Object(props)] = unkeyed_args(&call.arguments) else {
            return None;
        };
        if let Expression::Identifier(id) = tag {
            if !props.properties.is_empty() {
                return None;
            }
            block
                .code
                .extend([address, self.num_lit(*ids.get(&id.name)? as f64)]);
            return Some(());
        }
        let Expression::StringLiteral(_) = tag else {
            return None;
        };
        block.code.extend([address, *tag]);
        block.nodes += 1;
        let node = block.nodes;
        let children = self.jsx_atoms().children;
        for member in &props.properties {
            if let ObjectMember::Property(p) = member
                && matches!(p.key, PropertyKey::Ident(id) if id.name == children)
            {
                self.template_node(block, ids, node, p.value)?;
            }
        }
        let mut events = FxHashSet::default();
        for member in &props.properties {
            let ObjectMember::Property(p) = member else {
                return None;
            };
            let name = match p.key {
                PropertyKey::Ident(id) if id.name == children => continue,
                PropertyKey::Ident(id) => self.interner.resolve(id.name),
                PropertyKey::String(key) => {
                    self.interner.resolve_js(key.value).as_str()?.to_owned()
                }
                _ => return None,
            };
            let name = match name.as_str() {
                "className" => "class",
                "htmlFor" => "for",
                other => other,
            };
            block.code.push(self.num_lit(node as f64));
            if let Some(event) = name.strip_prefix("on") {
                let event = event.to_ascii_lowercase();
                if !events.insert(event.clone()) {
                    return None;
                }
                block
                    .code
                    .extend([self.template_string("@"), self.template_string(&event)]);
                block.inputs.push(p.value);
            } else if matches!(p.value, Expression::StringLiteral(_)) && name != "disabled" {
                block.code.extend([
                    self.template_string("="),
                    self.template_string(name),
                    p.value,
                ]);
            } else {
                if !has_input(p.value) {
                    return None;
                }
                block
                    .code
                    .extend([self.template_string(":"), self.template_string(name)]);
                block.inputs.push(self.template_read(p.value));
            }
        }
        Some(())
    }

    pub(super) fn closed_template(
        &mut self,
        components: &mut [Statement<'a>],
        tree: Expression<'a>,
    ) -> Option<Expression<'a>> {
        let mut ids = FxHashMap::default();
        for (index, statement) in components.iter().enumerate() {
            let Statement::FunctionDeclaration(f) = statement else {
                return None;
            };
            ids.insert(f.id?.name, index + 1);
        }
        let mut root = Block::default();
        root.code.push(self.num_lit(0.0));
        self.template_node(&mut root, &ids, 0, tree)?;
        if !root.inputs.is_empty() {
            return None;
        }
        let mut arguments = self.new_vec();
        arguments.push(self.template_array(root.code));
        // Commit only after every block is representable.
        let mut replacements = Vec::new();
        for statement in components.iter() {
            let Statement::FunctionDeclaration(f) = statement else {
                return None;
            };
            let body = f.body?;
            let [setup @ .., Statement::Return(ret)] = body.statements.as_slice() else {
                return None;
            };
            let mut block = Block::default();
            let id = f.id?;
            block.code.push(self.ident_expr_atom(id.span, id.name));
            self.template_node(&mut block, &ids, 0, ret.argument?)?;
            arguments.push(self.template_array(block.code));
            let mut statements = self.new_vec();
            statements.extend(setup.iter().copied());
            statements.push(Statement::Return(self.alloc(ReturnStatement {
                span: ret.span,
                argument: Some(self.template_array(block.inputs)),
            })));
            let body = self.alloc(FunctionBody {
                statements,
                ..*body
            });
            replacements.push(Statement::FunctionDeclaration(self.alloc(Function {
                params: self.new_vec(),
                body: Some(body),
                ..**f
            })));
        }
        components.copy_from_slice(&replacements);
        self.jsx_runtime_usage = Default::default();
        self.jsx_runtime_usage.insert(AutomaticJsxBinding::Jsx);
        Some(Expression::Call(self.alloc(CallExpression {
            span: tree.span(),
            callee: self.ident_expr_atom(tree.span(), self.jsx_atoms().jsx),
            arguments,
            optional: false,
        })))
    }
}
