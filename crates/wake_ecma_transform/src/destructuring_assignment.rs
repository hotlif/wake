use super::{EcmaFeature, FeatureSet, assign, member, to_array, undefined_fallback};
use bumpalo::Bump;
use wake_common::{Atom, Interner, Span};
use wake_ecma_ast::{
    AVec, ArrayExpression, AssignmentExpression, AssignmentOperator, BinaryExpression,
    BinaryOperator, CallExpression, ConditionalExpression, Expression, Ident, LogicalExpression,
    LogicalOperator, MemberExpression, MemberProperty, ObjectExpression, ObjectMember, PropertyKey,
    SequenceExpression, StringLiteral, UnaryExpression, UnaryOperator,
};

/// Whether an assignment left-hand side is the expression-shaped cover form of an array/object
/// destructuring target.
pub fn is_destructuring_assignment_target(left: Expression<'_>) -> bool {
    matches!(left, Expression::Array(_) | Expression::Object(_))
}

/// Whether a raw assignment target contains object rest at any nesting depth.
pub fn assignment_target_has_object_rest(target: Expression<'_>) -> bool {
    match target {
        Expression::Array(array) => array
            .elements
            .iter()
            .flatten()
            .any(|element| match element {
                Expression::Spread(spread) => assignment_target_has_object_rest(spread.argument),
                element => assignment_target_has_object_rest(*element),
            }),
        Expression::Object(object) => object.properties.iter().any(|member| match member {
            ObjectMember::Property(property) => assignment_target_has_object_rest(property.value),
            ObjectMember::Spread(_) => true,
        }),
        Expression::Assignment(assignment) if assignment.operator == AssignmentOperator::Assign => {
            assignment_target_has_object_rest(assignment.left)
        }
        Expression::Spread(spread) => assignment_target_has_object_rest(spread.argument),
        _ => false,
    }
}

/// Assignment destructuring must run either when all destructuring syntax is unsupported, or when
/// only object rest is unsupported by an otherwise destructuring-capable target.
pub fn destructuring_assignment_needs_lowering(features: FeatureSet, left: Expression<'_>) -> bool {
    if !features.contains(EcmaFeature::Destructuring)
        && !features.contains(EcmaFeature::ObjectRestSpread)
    {
        return false;
    }

    is_destructuring_assignment_target(left)
        && (features.contains(EcmaFeature::Destructuring)
            || assignment_target_has_object_rest(left))
}

/// Number of collision-free scope-owned `var` names needed by assignment destructuring.
pub fn destructuring_assignment_temporary_count(target: Expression<'_>) -> usize {
    if !is_destructuring_assignment_target(target) {
        return 0;
    }
    1 + assignment_pattern_temporary_count(target)
}

fn assignment_pattern_temporary_count(target: Expression<'_>) -> usize {
    match target {
        Expression::Assignment(assignment) if assignment.operator == AssignmentOperator::Assign => {
            1 + assignment_pattern_temporary_count(assignment.left)
        }
        Expression::Array(array) => {
            1 + array
                .elements
                .iter()
                .flatten()
                .map(|element| match element {
                    Expression::Spread(spread) => {
                        assignment_pattern_temporary_count(spread.argument)
                    }
                    element => assignment_pattern_temporary_count(*element),
                })
                .sum::<usize>()
        }
        Expression::Object(object) => {
            1 + object
                .properties
                .iter()
                .map(|member| match member {
                    ObjectMember::Property(property) => {
                        assignment_pattern_temporary_count(property.value)
                            + usize::from(matches!(property.key, PropertyKey::Computed(_))) * 2
                    }
                    ObjectMember::Spread(spread) => {
                        assignment_pattern_temporary_count(spread.argument)
                    }
                })
                .sum::<usize>()
        }
        Expression::Spread(spread) => assignment_pattern_temporary_count(spread.argument),
        _ => 0,
    }
}

/// Lower array/object destructuring assignment to a scope-owned sequence while returning the
/// original RHS. The parser declares every temporary in the nearest safe Program/function scope,
/// so `this`, `arguments`, `super`, `new.target`, `await`, and `yield` remain in their source
/// context. Object key/property/default evaluation and assignment-target ordering stay single-pass.
/// Array patterns materialize only the prefix needed by patterns without rest, while fine-grained
/// iterator/target interleaving remains a separate pass.
pub fn lower_destructuring_assignment<'a>(
    arena: &'a Bump,
    interner: &Interner,
    iterator_helper: Atom,
    object_helper: Atom,
    features: FeatureSet,
    span: Span,
    left: Expression<'a>,
    right: Expression<'a>,
    temporaries: &[Atom],
) -> Expression<'a> {
    if !destructuring_assignment_needs_lowering(features, left) {
        return Expression::Assignment(arena.alloc(AssignmentExpression {
            span,
            operator: AssignmentOperator::Assign,
            left,
            right,
        }));
    }

    let mut temps = temporaries.iter().copied();
    let result_atom = temps
        .next()
        .expect("temporary count matches destructuring assignment");
    let result = Expression::Identifier(arena.alloc(Ident::new(span, result_atom)));
    let mut operations = Vec::new();
    operations.push(assign(arena, span, result, right));
    lower_assignment_pattern(
        arena,
        interner,
        iterator_helper,
        object_helper,
        left,
        result,
        &mut operations,
        &mut temps,
    );
    operations.push(result);
    debug_assert!(temps.next().is_none());

    let mut expressions = AVec::with_capacity_in(operations.len(), arena);
    expressions.extend(operations);
    Expression::Sequence(arena.alloc(SequenceExpression { span, expressions }))
}

#[allow(clippy::too_many_arguments)]
fn lower_assignment_pattern<'a>(
    arena: &'a Bump,
    interner: &Interner,
    iterator_helper: Atom,
    object_helper: Atom,
    target: Expression<'a>,
    value: Expression<'a>,
    operations: &mut Vec<Expression<'a>>,
    temps: &mut impl Iterator<Item = Atom>,
) {
    match target {
        Expression::Assignment(assignment) if assignment.operator == AssignmentOperator::Assign => {
            let atom = temps
                .next()
                .expect("temporary count matches assignment default");
            let captured = Expression::Identifier(arena.alloc(Ident::new(assignment.span, atom)));
            let capture = assign(arena, assignment.span, captured, value);
            let selected = undefined_fallback(arena, assignment.span, captured, assignment.right);
            let mut expressions = AVec::with_capacity_in(2, arena);
            expressions.push(capture);
            expressions.push(selected);
            let selected = Expression::Sequence(arena.alloc(SequenceExpression {
                span: assignment.span,
                expressions,
            }));
            lower_assignment_pattern(
                arena,
                interner,
                iterator_helper,
                object_helper,
                assignment.left,
                selected,
                operations,
                temps,
            );
        }
        Expression::Array(array) => {
            let limit = if array
                .elements
                .iter()
                .flatten()
                .any(|element| matches!(element, Expression::Spread(_)))
            {
                None
            } else {
                Some(array.elements.len())
            };
            let atom = temps
                .next()
                .expect("temporary count matches array assignment pattern");
            let captured = capture_assignment_value(
                arena,
                array.span,
                atom,
                to_array(arena, iterator_helper, array.span, value, limit),
                operations,
            );
            for (index, element) in array.elements.iter().copied().enumerate() {
                let Some(element) = element else { continue };
                let (target, extracted) = match element {
                    Expression::Spread(spread) => {
                        let slice = member(arena, interner, spread.span, captured, "slice");
                        let mut arguments = AVec::with_capacity_in(1, arena);
                        arguments.push(Expression::NumberLiteral(arena.alloc(
                            wake_ecma_ast::NumberLiteral {
                                span: spread.span,
                                value: index as f64,
                            },
                        )));
                        (
                            spread.argument,
                            Expression::Call(arena.alloc(CallExpression {
                                span: spread.span,
                                callee: slice,
                                arguments,
                                optional: false,
                            })),
                        )
                    }
                    target => (
                        target,
                        Expression::Member(arena.alloc(MemberExpression {
                            span: target.span(),
                            object: captured,
                            property: MemberProperty::Computed(Expression::NumberLiteral(
                                arena.alloc(wake_ecma_ast::NumberLiteral {
                                    span: target.span(),
                                    value: index as f64,
                                }),
                            )),
                            optional: false,
                        })),
                    ),
                };
                lower_assignment_pattern(
                    arena,
                    interner,
                    iterator_helper,
                    object_helper,
                    target,
                    extracted,
                    operations,
                    temps,
                );
            }
        }
        Expression::Object(object) => lower_object_assignment_pattern(
            arena,
            interner,
            iterator_helper,
            object_helper,
            object,
            value,
            operations,
            temps,
        ),
        Expression::Spread(spread) => lower_assignment_pattern(
            arena,
            interner,
            iterator_helper,
            object_helper,
            spread.argument,
            value,
            operations,
            temps,
        ),
        _ => {
            // Native assignment evaluation establishes a member Reference before evaluating the
            // RHS. Keeping extraction/default work on the RHS preserves that ordering.
            operations.push(assign(arena, target.span(), target, value));
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn lower_object_assignment_pattern<'a>(
    arena: &'a Bump,
    interner: &Interner,
    iterator_helper: Atom,
    object_helper: Atom,
    object: &'a ObjectExpression<'a>,
    value: Expression<'a>,
    operations: &mut Vec<Expression<'a>>,
    temps: &mut impl Iterator<Item = Atom>,
) {
    let object_atom = temps
        .next()
        .expect("temporary count matches object assignment pattern");
    let captured = capture_assignment_value(arena, object.span, object_atom, value, operations);
    let has_rest = object
        .properties
        .iter()
        .any(|member| matches!(member, ObjectMember::Spread(_)));
    operations.push(require_object_coercible_check(arena, object.span, captured));
    let mut excluded = Vec::with_capacity(object.properties.len());
    for member_node in object.properties.iter() {
        match member_node {
            ObjectMember::Property(property) => {
                let member_property = match property.key {
                    PropertyKey::Ident(ident) => {
                        if has_rest {
                            excluded.push(Expression::StringLiteral(arena.alloc(StringLiteral {
                                span: ident.span,
                                value: interner.intern_js_from_atom(ident.name),
                            })));
                        }
                        MemberProperty::Ident(ident)
                    }
                    PropertyKey::String(string) => {
                        if has_rest {
                            excluded.push(Expression::StringLiteral(string));
                        }
                        MemberProperty::Computed(Expression::StringLiteral(string))
                    }
                    PropertyKey::Number(number) => {
                        if has_rest {
                            excluded.push(to_string_key(
                                arena,
                                interner,
                                property.span,
                                Expression::NumberLiteral(number),
                            ));
                        }
                        MemberProperty::Computed(Expression::NumberLiteral(number))
                    }
                    PropertyKey::Computed(expression) => {
                        let raw_atom = temps
                            .next()
                            .expect("temporary count matches raw computed key");
                        let raw = capture_assignment_value(
                            arena,
                            property.span,
                            raw_atom,
                            expression,
                            operations,
                        );
                        let key_atom = temps
                            .next()
                            .expect("temporary count matches normalized computed key");
                        let key = capture_assignment_value(
                            arena,
                            property.span,
                            key_atom,
                            to_property_key(arena, interner, property.span, raw),
                            operations,
                        );
                        if has_rest {
                            excluded.push(key);
                        }
                        MemberProperty::Computed(key)
                    }
                    PropertyKey::Private(ident) => {
                        if has_rest {
                            excluded.push(Expression::StringLiteral(arena.alloc(StringLiteral {
                                span: ident.span,
                                value: interner.intern_js_from_atom(ident.name),
                            })));
                        }
                        MemberProperty::Private(ident)
                    }
                };
                let extracted = Expression::Member(arena.alloc(MemberExpression {
                    span: property.span,
                    object: captured,
                    property: member_property,
                    optional: false,
                }));
                lower_assignment_pattern(
                    arena,
                    interner,
                    iterator_helper,
                    object_helper,
                    property.value,
                    extracted,
                    operations,
                    temps,
                );
            }
            ObjectMember::Spread(rest) => {
                let helper =
                    Expression::Identifier(arena.alloc(Ident::new(rest.span, object_helper)));
                let callee = member(arena, interner, rest.span, helper, "rest");
                let mut elements = AVec::with_capacity_in(excluded.len(), arena);
                elements.extend(excluded.iter().copied().map(Some));
                let excluded = Expression::Array(arena.alloc(ArrayExpression {
                    span: rest.span,
                    elements,
                }));
                let mut arguments = AVec::with_capacity_in(2, arena);
                arguments.push(captured);
                arguments.push(excluded);
                let rest_value = Expression::Call(arena.alloc(CallExpression {
                    span: rest.span,
                    callee,
                    arguments,
                    optional: false,
                }));
                lower_assignment_pattern(
                    arena,
                    interner,
                    iterator_helper,
                    object_helper,
                    rest.argument,
                    rest_value,
                    operations,
                    temps,
                );
            }
        }
    }
}

fn capture_assignment_value<'a>(
    arena: &'a Bump,
    span: Span,
    atom: Atom,
    value: Expression<'a>,
    operations: &mut Vec<Expression<'a>>,
) -> Expression<'a> {
    let captured = Expression::Identifier(arena.alloc(Ident::new(span, atom)));
    operations.push(assign(arena, span, captured, value));
    captured
}

pub(super) fn require_object_coercible_check<'a>(
    arena: &'a Bump,
    span: Span,
    value: Expression<'a>,
) -> Expression<'a> {
    let zero =
        Expression::NumberLiteral(arena.alloc(wake_ecma_ast::NumberLiteral { span, value: 0.0 }));
    let undefined = Expression::Unary(arena.alloc(UnaryExpression {
        span,
        operator: UnaryOperator::Void,
        argument: zero,
    }));
    let is_null = Expression::Binary(arena.alloc(BinaryExpression {
        span,
        operator: BinaryOperator::StrictEq,
        left: value,
        right: Expression::NullLiteral(span),
    }));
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
    // This branch is selected only for null/undefined, producing the required TypeError without
    // an observable property access for valid objects.
    let failure = Expression::Member(arena.alloc(MemberExpression {
        span,
        object: value,
        property: MemberProperty::Computed(zero),
        optional: false,
    }));
    Expression::Conditional(arena.alloc(ConditionalExpression {
        span,
        test,
        consequent: failure,
        alternate: zero,
    }))
}

pub(super) fn to_string_key<'a>(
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

pub(super) fn to_property_key<'a>(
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
