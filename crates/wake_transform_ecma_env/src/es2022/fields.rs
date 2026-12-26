use crate::undefined_expression;
use bumpalo::Bump;
use wake_common::{Interner, Span};
use wake_ecma_ast::*;

/// Synthesize the default constructor only when all instance initializers can
/// move together. An existing constructor can shadow bindings from the class
/// environment; computed keys must be captured at class evaluation time.
pub fn lower_instance_fields<'a>(
    arena: &'a Bump,
    interner: &Interner,
    body: &mut AVec<'a, ClassMember<'a>>,
    derived: bool,
    span: Span,
) {
    let mut fields = 0;
    for item in body.iter() {
        match item {
            ClassMember::Method(m)
                if m.kind == MethodKind::Constructor || !m.decorators.is_empty() =>
            {
                return;
            }
            ClassMember::Property(field) => {
                if field.accessor || !field.decorators.is_empty() {
                    return;
                }
                if field.is_static {
                    continue;
                }
                if !matches!(
                    field.key,
                    PropertyKey::Ident(_) | PropertyKey::String(_) | PropertyKey::Number(_)
                ) || matches!(
                    field.value,
                    Some(
                        Expression::Function(_)
                            | Expression::Arrow(_)
                            | Expression::Class(_)
                            | Expression::MetaProperty(_)
                    )
                ) {
                    return;
                }
                fields += 1;
            }
            _ => {}
        }
    }
    if fields == 0 {
        return;
    }
    let mut statements = AVec::with_capacity_in(fields + usize::from(derived), arena);
    if derived {
        let mut arguments = AVec::new_in(arena);
        let argument =
            Expression::Identifier(arena.alloc(Ident::new(span, interner.intern("arguments"))));
        arguments.push(Expression::Spread(
            arena.alloc(SpreadElement { span, argument }),
        ));
        statements.push(call_statement(
            arena,
            span,
            Expression::Super(span),
            arguments,
        ));
    }
    body.retain(|item| {
        let ClassMember::Property(field) = item else {
            return true;
        };
        if field.is_static {
            return true;
        }
        let span = field.span;
        let key = match field.key {
            PropertyKey::Ident(id) => Expression::StringLiteral(arena.alloc(StringLiteral {
                span: id.span,
                value: interner.intern_js_from_atom(id.name),
            })),
            PropertyKey::String(s) => Expression::StringLiteral(s),
            PropertyKey::Number(n) => Expression::NumberLiteral(n),
            _ => unreachable!(),
        };
        let value = field
            .value
            .unwrap_or_else(|| undefined_expression(arena, span));
        let expression = super::properties::define_data(
            arena,
            interner,
            span,
            Expression::This(span),
            key,
            value,
        );
        statements.push(Statement::Expression(
            arena.alloc(ExpressionStatement { span, expression }),
        ));
        false
    });
    let function = arena.alloc(Function {
        span,
        id: None,
        params: AVec::new_in(arena),
        body: Some(arena.alloc(FunctionBody {
            span,
            statements,
            strict: true,
        })),
        is_async: false,
        is_generator: false,
    });
    body.push(ClassMember::Method(arena.alloc(MethodDefinition {
        span,
        key: PropertyKey::Ident(Ident::new(span, interner.intern("constructor"))),
        value: function,
        kind: MethodKind::Constructor,
        is_static: false,
        computed: false,
        decorators: AVec::new_in(arena),
    })));
}

fn call_statement<'a>(
    arena: &'a Bump,
    span: Span,
    callee: Expression<'a>,
    arguments: AVec<'a, Expression<'a>>,
) -> Statement<'a> {
    let expression = Expression::Call(arena.alloc(CallExpression {
        span,
        callee,
        arguments,
        optional: false,
    }));
    Statement::Expression(arena.alloc(ExpressionStatement { span, expression }))
}
