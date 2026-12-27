use crate::{EcmaFeature, FeatureSet, assign, nullish_value_or, to_property_key};
use bumpalo::Bump;
use wake_common::{Atom, Interner, Span};
use wake_ecma_ast::{
    AVec, AssignmentExpression, AssignmentOperator, Expression, Ident, LogicalExpression,
    LogicalOperator, MemberExpression, MemberProperty, SequenceExpression,
};

/// Lower assignment operators while preserving the single reference evaluation required by
/// compound and logical assignments.
///
/// Complex member targets require parser-owned temporaries in the current execution scope. When
/// no such scope is available (parameter defaults, class initializers, cover grammar and async
/// arrows), the original syntax is retained instead of leaking a binding into an outer scope.
pub fn lower_assignment<'a>(
    arena: &'a Bump,
    interner: &Interner,
    temps: Option<[Atom; 3]>,
    features: FeatureSet,
    span: Span,
    operator: AssignmentOperator,
    left: Expression<'a>,
    right: Expression<'a>,
) -> Expression<'a> {
    if features.contains(EcmaFeature::LogicalAssignment)
        && matches!(left, Expression::Identifier(_))
    {
        match operator {
            AssignmentOperator::And | AssignmentOperator::Or => {
                let logical = if operator == AssignmentOperator::And {
                    LogicalOperator::And
                } else {
                    LogicalOperator::Or
                };
                return Expression::Logical(arena.alloc(LogicalExpression {
                    span,
                    operator: logical,
                    left,
                    right: assign(arena, span, left, right),
                }));
            }
            AssignmentOperator::Coalesce => {
                // `x ??= y` → `x !== null && x !== void 0 ? x : x = y`.
                return nullish_value_or(arena, span, left, assign(arena, span, left, right));
            }
            _ => {}
        }
    }

    if let Expression::Member(member) = left {
        let needs_logical = matches!(
            operator,
            AssignmentOperator::And | AssignmentOperator::Or | AssignmentOperator::Coalesce
        ) && features.contains(EcmaFeature::LogicalAssignment);
        if needs_logical {
            let Some([receiver_temp, key_temp, value_temp]) = temps else {
                return Expression::Assignment(arena.alloc(AssignmentExpression {
                    span,
                    operator,
                    left,
                    right,
                }));
            };
            return lower_member_assignment(
                arena,
                interner,
                receiver_temp,
                key_temp,
                value_temp,
                span,
                operator,
                member,
                right,
            );
        }
    }

    Expression::Assignment(arena.alloc(AssignmentExpression {
        span,
        operator,
        left,
        right,
    }))
}

pub fn assignment_needs_temporaries(
    features: FeatureSet,
    operator: AssignmentOperator,
    left: Expression<'_>,
) -> bool {
    if !matches!(left, Expression::Member(_)) {
        return false;
    }
    matches!(
        operator,
        AssignmentOperator::And | AssignmentOperator::Or | AssignmentOperator::Coalesce
    ) && features.contains(EcmaFeature::LogicalAssignment)
}

fn lower_member_assignment<'a>(
    arena: &'a Bump,
    interner: &Interner,
    receiver_temp: Atom,
    key_temp: Atom,
    value_temp: Atom,
    span: Span,
    operator: AssignmentOperator,
    member: &'a MemberExpression<'a>,
    right: Expression<'a>,
) -> Expression<'a> {
    let receiver = Expression::Identifier(arena.alloc(Ident::new(span, receiver_temp)));
    let key = Expression::Identifier(arena.alloc(Ident::new(span, key_temp)));
    let value = Expression::Identifier(arena.alloc(Ident::new(span, value_temp)));
    let captures_receiver = !matches!(member.object, Expression::Super(_));
    let target_object = if captures_receiver {
        receiver
    } else {
        member.object
    };
    let property = match member.property {
        MemberProperty::Computed(_) => MemberProperty::Computed(key),
        property => property,
    };
    let target = Expression::Member(arena.alloc(MemberExpression {
        span: member.span,
        object: target_object,
        property,
        optional: false,
    }));

    let mut expressions = AVec::with_capacity_in(5, arena);
    if captures_receiver {
        expressions.push(assign(arena, span, receiver, member.object));
    }
    if let MemberProperty::Computed(raw_key) = member.property {
        // Computed property access performs ToPropertyKey while creating the reference, before
        // the getter runs. Capture the raw expression once, then overwrite the same collision-free
        // slot with its normalized string/Symbol key. Reconstructing the reference for the later
        // write can no longer invoke user conversion code a second time.
        expressions.push(assign(arena, span, key, raw_key));
        expressions.push(assign(
            arena,
            span,
            key,
            to_property_key(arena, interner, span, key),
        ));
    }
    // All four operators read the property exactly once. This capture is also important when a
    // getter rebinds the source identifier used as the receiver: the eventual write still uses the
    // receiver value captured while the original reference was evaluated.
    expressions.push(assign(arena, span, value, target));

    let core = match operator {
        AssignmentOperator::And | AssignmentOperator::Or => {
            let logical = if operator == AssignmentOperator::And {
                LogicalOperator::And
            } else {
                LogicalOperator::Or
            };
            Expression::Logical(arena.alloc(LogicalExpression {
                span,
                operator: logical,
                left: value,
                right: assign(arena, span, target, right),
            }))
        }
        AssignmentOperator::Coalesce => {
            let fallback = assign(arena, span, target, right);
            nullish_value_or(arena, span, value, fallback)
        }
        _ => unreachable!("caller filters member assignment operators"),
    };
    expressions.push(core);
    Expression::Sequence(arena.alloc(SequenceExpression { span, expressions }))
}

/// Number literals are already represented by value. BigInts retain their raw digits.
pub fn bigint_digits(interner: &Interner, features: FeatureSet, digits: &str) -> Atom {
    if features.contains(EcmaFeature::NumericSeparator) && digits.contains('_') {
        interner.intern(&digits.replace('_', ""))
    } else {
        interner.intern(digits)
    }
}
