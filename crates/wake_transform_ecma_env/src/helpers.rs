use crate::OptionalChainMode;
use bumpalo::Bump;
use wake_common::{Interner, Span};
use wake_ecma_ast::{
    AVec, AssignmentExpression, AssignmentOperator, BinaryExpression, BinaryOperator,
    CallExpression, ConditionalExpression, Expression, Ident, LogicalExpression, LogicalOperator,
    MemberExpression, MemberProperty, UnaryExpression, UnaryOperator,
};

pub(crate) fn member<'a>(
    arena: &'a Bump,
    interner: &Interner,
    span: Span,
    object: Expression<'a>,
    property: &str,
) -> Expression<'a> {
    Expression::Member(arena.alloc(MemberExpression {
        span,
        object,
        property: MemberProperty::Ident(Ident::new(span, interner.intern(property))),
        optional: false,
    }))
}

pub(crate) fn call_apply<'a>(
    arena: &'a Bump,
    interner: &Interner,
    span: Span,
    function: Expression<'a>,
    receiver: Expression<'a>,
    arguments_array: Expression<'a>,
) -> Expression<'a> {
    let apply = member(arena, interner, span, function, "apply");
    let mut arguments = AVec::with_capacity_in(2, arena);
    arguments.push(receiver);
    arguments.push(arguments_array);
    Expression::Call(arena.alloc(CallExpression {
        span,
        callee: apply,
        arguments,
        optional: false,
    }))
}

pub(crate) fn undefined_expression<'a>(arena: &'a Bump, span: Span) -> Expression<'a> {
    let zero =
        Expression::NumberLiteral(arena.alloc(wake_ecma_ast::NumberLiteral { span, value: 0.0 }));
    Expression::Unary(arena.alloc(UnaryExpression {
        span,
        operator: UnaryOperator::Void,
        argument: zero,
    }))
}

pub(crate) fn nullish_conditional<'a>(
    arena: &'a Bump,
    span: Span,
    value: Expression<'a>,
    alternate: Expression<'a>,
    mode: OptionalChainMode,
) -> Expression<'a> {
    let is_null = Expression::Binary(arena.alloc(BinaryExpression {
        span,
        operator: BinaryOperator::StrictEq,
        left: value,
        right: Expression::NullLiteral(span),
    }));
    let undefined = undefined_expression(arena, span);
    let is_undefined = Expression::Binary(arena.alloc(BinaryExpression {
        span,
        operator: BinaryOperator::StrictEq,
        left: value,
        right: undefined,
    }));
    let test = Expression::Logical(arena.alloc(LogicalExpression {
        span,
        operator: LogicalOperator::Or,
        left: is_null,
        right: is_undefined,
    }));
    let consequent = match mode {
        OptionalChainMode::Value => undefined,
        OptionalChainMode::Delete => Expression::BooleanLiteral(
            arena.alloc(wake_ecma_ast::BooleanLiteral { span, value: true }),
        ),
    };
    Expression::Conditional(arena.alloc(ConditionalExpression {
        span,
        test,
        consequent,
        alternate,
    }))
}

pub(crate) fn repeatable(expression: Expression<'_>) -> bool {
    matches!(
        expression,
        Expression::Identifier(_)
            | Expression::NumberLiteral(_)
            | Expression::StringLiteral(_)
            | Expression::BooleanLiteral(_)
            | Expression::NullLiteral(_)
            | Expression::BigIntLiteral(_)
            | Expression::This(_)
    )
}

/// Whether reusing an expression duplicates no observable work.
pub fn is_repeatable(expression: Expression<'_>) -> bool {
    repeatable(expression)
}

pub(crate) fn assign<'a>(
    arena: &'a Bump,
    span: Span,
    left: Expression<'a>,
    right: Expression<'a>,
) -> Expression<'a> {
    Expression::Assignment(arena.alloc(AssignmentExpression {
        span,
        operator: AssignmentOperator::Assign,
        left,
        right,
    }))
}

fn strict_not<'a>(
    arena: &'a Bump,
    span: Span,
    left: Expression<'a>,
    right: Expression<'a>,
) -> Expression<'a> {
    Expression::Binary(arena.alloc(BinaryExpression {
        span,
        operator: BinaryOperator::StrictNotEq,
        left,
        right,
    }))
}

pub(crate) fn nullish_value_or<'a>(
    arena: &'a Bump,
    span: Span,
    value: Expression<'a>,
    fallback: Expression<'a>,
) -> Expression<'a> {
    let not_null = strict_not(arena, span, value, Expression::NullLiteral(span));
    let undefined = undefined_expression(arena, span);
    let not_undefined = strict_not(arena, span, value, undefined);
    let test = Expression::Logical(arena.alloc(LogicalExpression {
        span,
        operator: LogicalOperator::And,
        left: not_null,
        right: not_undefined,
    }));
    Expression::Conditional(arena.alloc(ConditionalExpression {
        span,
        test,
        consequent: value,
        alternate: fallback,
    }))
}
