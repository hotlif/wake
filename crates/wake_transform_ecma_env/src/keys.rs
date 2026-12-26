use bumpalo::Bump;
use wake_common::{Interner, Span};
use wake_ecma_ast::*;
pub(crate) fn to_string_key<'a>(
    arena: &'a Bump,
    interner: &Interner,
    span: Span,
    value: Expression<'a>,
) -> Expression<'a> {
    let mut arguments = AVec::with_capacity_in(1, arena);
    arguments.push(value);
    Expression::Call(arena.alloc(CallExpression {
        span,
        callee: Expression::Identifier(arena.alloc(Ident::new(span, interner.intern("String")))),
        arguments,
        optional: false,
    }))
}

pub(crate) fn to_property_key<'a>(
    arena: &'a Bump,
    interner: &Interner,
    span: Span,
    value: Expression<'a>,
) -> Expression<'a> {
    let kind = Expression::Unary(arena.alloc(UnaryExpression {
        span,
        operator: UnaryOperator::Typeof,
        argument: value,
    }));
    let symbol = Expression::StringLiteral(arena.alloc(StringLiteral {
        span,
        value: interner.intern_js("symbol"),
    }));
    let test = Expression::Binary(arena.alloc(BinaryExpression {
        span,
        operator: BinaryOperator::StrictEq,
        left: kind,
        right: symbol,
    }));
    Expression::Conditional(arena.alloc(ConditionalExpression {
        span,
        test,
        consequent: value,
        alternate: to_string_key(arena, interner, span, value),
    }))
}
