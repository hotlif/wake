use wake_ecma_ast::{Expression, Function, PropertyKey, Visit};
/// Returns whether an object method must keep method syntax because it reads lexical `super`.
///
/// Object methods carry a `[[HomeObject]]`; rewriting one to `key: function` would either change
/// the receiver used by `super.property` or emit invalid function syntax. Parameter defaults and
/// computed binding keys share the method's lexical `super`, as do nested arrows. A nested ordinary
/// function starts a new function boundary and is deliberately not attributed to the method.
pub fn object_method_uses_lexical_super(function: &Function<'_>) -> bool {
    let mut visitor = LexicalSuperVisitor { found: false };
    for parameter in function.params.iter() {
        visitor.visit_pattern(parameter);
    }
    if let Some(body) = function.body {
        for statement in body.statements.iter() {
            visitor.visit_statement(statement);
        }
    }
    visitor.found
}

struct LexicalSuperVisitor {
    found: bool,
}

impl<'a> Visit<'a> for LexicalSuperVisitor {
    fn visit_expression(&mut self, node: &Expression<'a>) {
        if self.found {
            return;
        }
        if matches!(node, Expression::Super(_)) {
            self.found = true;
        } else {
            wake_ecma_ast::walk_expression(self, node);
        }
    }

    // Ordinary functions do not inherit the surrounding method's lexical `super`. Arrows are not
    // represented as `Function`, so the default expression walker still traverses them.
    fn visit_function(&mut self, _node: &Function<'a>) {}

    // A nested class supplies its own `super` environment to member bodies, field initializers and
    // static blocks. Its heritage, decorators and computed member names are evaluated in the
    // surrounding expression environment and therefore still belong to the object method.
    fn visit_class(&mut self, node: &wake_ecma_ast::Class<'a>) {
        for decorator in node.decorators.iter() {
            self.visit_expression(decorator);
        }
        if let Some(super_class) = node.super_class {
            self.visit_expression(&super_class);
        }
        for member in node.body.iter() {
            match member {
                wake_ecma_ast::ClassMember::Method(method) => {
                    for decorator in method.decorators.iter() {
                        self.visit_expression(decorator);
                    }
                    if let PropertyKey::Computed(key) = method.key {
                        self.visit_expression(&key);
                    }
                }
                wake_ecma_ast::ClassMember::Property(property) => {
                    for decorator in property.decorators.iter() {
                        self.visit_expression(decorator);
                    }
                    if let PropertyKey::Computed(key) = property.key {
                        self.visit_expression(&key);
                    }
                }
                wake_ecma_ast::ClassMember::StaticBlock(_) => {}
            }
        }
    }
}
