use super::{EcmaFeature, FeatureSet, assign, call_apply, member, undefined_expression};
use bumpalo::Bump;
use wake_common::{Atom, Interner, Span};
use wake_ecma_ast::{
    AVec, ArrayExpression, CallExpression, Expression, Ident, MemberExpression, MemberProperty,
    NewExpression, ObjectExpression, ObjectMember, ObjectProperty, PropertyKey, SequenceExpression,
    StringLiteral,
};

pub fn lower_object_spread<'a>(
    arena: &'a Bump,
    interner: &Interner,
    helper: Atom,
    features: FeatureSet,
    object: &'a ObjectExpression<'a>,
) -> Expression<'a> {
    if !features.contains(EcmaFeature::ObjectRestSpread)
        || !object
            .properties
            .iter()
            .any(|member| matches!(member, ObjectMember::Spread(_)))
    {
        return Expression::Object(object);
    }
    let define = interner.intern("define");
    let proto = interner.intern("proto");
    let mut target = Expression::Object(arena.alloc(ObjectExpression {
        span: object.span,
        properties: AVec::new_in(arena),
    }));
    for member in object.properties.iter() {
        let (method, argument) = match member {
            ObjectMember::Spread(spread) => (None, spread.argument),
            ObjectMember::Property(property) if property.prototype_setter => {
                (Some(proto), property.value)
            }
            ObjectMember::Property(property) => {
                // Build each explicit definition as its own source object.  Besides preserving
                // computed-key/value evaluation order, this lets `.define` apply getter and setter
                // definitions one at a time, just like PropertyDefinitionEvaluation does.
                //
                // Shorthand/method lowering may already have rendered an ordinary `__proto__`
                // definition as `__proto__: value`.  Re-emit that key as computed so the temporary
                // source object cannot accidentally treat it as the prototype-setter production.
                let property: &'a ObjectProperty<'a> = if !property.prototype_setter
                    && !property.computed
                    && match property.key {
                        PropertyKey::Ident(ident) => {
                            interner.with_resolved(ident.name, |name| name == "__proto__")
                        }
                        PropertyKey::String(string) => {
                            interner.resolve_js(string.value) == "__proto__"
                        }
                        _ => false,
                    } {
                    let (span, value) = match property.key {
                        PropertyKey::Ident(ident) => {
                            (ident.span, interner.intern_js_from_atom(ident.name))
                        }
                        PropertyKey::String(string) => (string.span, string.value),
                        _ => unreachable!("ordinary __proto__ key was matched above"),
                    };
                    let key = Expression::StringLiteral(arena.alloc(StringLiteral { span, value }));
                    arena.alloc(ObjectProperty {
                        span: property.span,
                        key: PropertyKey::Computed(key),
                        value: property.value,
                        kind: property.kind,
                        method: property.method,
                        shorthand: false,
                        computed: true,
                        prototype_setter: false,
                    })
                } else {
                    property
                };
                let mut properties = AVec::with_capacity_in(1, arena);
                properties.push(ObjectMember::Property(property));
                (
                    Some(define),
                    Expression::Object(arena.alloc(ObjectExpression {
                        span: property.span,
                        properties,
                    })),
                )
            }
        };
        let helper_ident = Expression::Identifier(arena.alloc(Ident::new(object.span, helper)));
        let callee = if let Some(method) = method {
            Expression::Member(arena.alloc(MemberExpression {
                span: object.span,
                object: helper_ident,
                property: MemberProperty::Ident(Ident::new(Span::DUMMY, method)),
                optional: false,
            }))
        } else {
            helper_ident
        };
        let mut arguments = AVec::with_capacity_in(2, arena);
        arguments.push(target);
        arguments.push(argument);
        target = Expression::Call(arena.alloc(CallExpression {
            span: object.span,
            callee,
            arguments,
            optional: false,
        }));
    }
    target
}

/// Lower array spread through `concat`, first materializing every spread operand with the
/// per-module iterator helper. Passing the original value directly to concat would not consume
/// generic iterables and would incorrectly observe Symbol.isConcatSpreadable.
pub fn lower_array_spread<'a>(
    arena: &'a Bump,
    interner: &Interner,
    helper: Atom,
    features: FeatureSet,
    array: &'a ArrayExpression<'a>,
) -> Expression<'a> {
    if !features.contains(EcmaFeature::Spread)
        || !array
            .elements
            .iter()
            .any(|element| matches!(element, Some(Expression::Spread(_))))
    {
        return Expression::Array(array);
    }

    let empty = Expression::Array(arena.alloc(ArrayExpression {
        span: array.span,
        elements: AVec::new_in(arena),
    }));
    let concat = member(arena, interner, array.span, empty, "concat");
    let mut arguments = AVec::new_in(arena);
    let mut pending = AVec::new_in(arena);
    for element in array.elements.iter().copied() {
        match element {
            Some(Expression::Spread(spread)) => {
                if !pending.is_empty() {
                    arguments.push(Expression::Array(arena.alloc(ArrayExpression {
                        span: array.span,
                        elements: std::mem::replace(&mut pending, AVec::new_in(arena)),
                    })));
                }
                arguments.push(to_array(arena, helper, spread.span, spread.argument, None));
            }
            other => pending.push(other),
        }
    }
    if !pending.is_empty() {
        arguments.push(Expression::Array(arena.alloc(ArrayExpression {
            span: array.span,
            elements: pending,
        })));
    }
    Expression::Call(arena.alloc(CallExpression {
        span: array.span,
        callee: concat,
        arguments,
        optional: false,
    }))
}

/// Lower call spread to Function#apply. Ordinary member calls require two scope-owned
/// temporaries: one captures the receiver before a getter can rebind its source identifier, and
/// one captures the function value before spread arguments are evaluated. `super.property(...)`
/// uses the lexical `this` receiver and never treats `super` as a value.
pub fn lower_call_spread<'a>(
    arena: &'a Bump,
    interner: &Interner,
    helper: Atom,
    temps: Option<[Atom; 2]>,
    features: FeatureSet,
    call: &'a CallExpression<'a>,
) -> Expression<'a> {
    if !features.contains(EcmaFeature::Spread)
        // A native derived constructor can only initialize `this` through the syntactic
        // `super(...)` form. `super.apply(...)` is not an equivalent lowering; removing this
        // spread therefore requires lowering the surrounding class as well.
        || matches!(call.callee, Expression::Super(_))
        || !call
            .arguments
            .iter()
            .any(|argument| matches!(argument, Expression::Spread(_)))
    {
        return Expression::Call(call);
    }
    if let Expression::Member(member) = call.callee
        && matches!(member.object, Expression::Super(_))
    {
        return lower_super_member_spread_call(arena, interner, helper, call);
    }
    if let Expression::Member(member_expression) = call.callee {
        let Some([function_temp, receiver_temp]) = temps else {
            // The parser only supplies these bindings in an execution scope that can own their
            // `var` declaration. Parameter initializers, class fields/static blocks and async
            // arrows conservatively retain native spread syntax instead of leaking a binding.
            return Expression::Call(call);
        };
        return lower_member_spread_call(
            arena,
            interner,
            helper,
            call,
            member_expression,
            function_temp,
            receiver_temp,
        );
    }
    let args = spread_arguments_array(arena, interner, helper, call.span, &call.arguments);
    call_apply(
        arena,
        interner,
        call.span,
        call.callee,
        undefined_expression(arena, call.span),
        args,
    )
}

fn lower_super_member_spread_call<'a>(
    arena: &'a Bump,
    interner: &Interner,
    helper: Atom,
    call: &'a CallExpression<'a>,
) -> Expression<'a> {
    let apply = member(arena, interner, call.span, call.callee, "apply");
    let spread_arguments =
        spread_arguments_array(arena, interner, helper, call.span, &call.arguments);
    let mut arguments = AVec::with_capacity_in(2, arena);
    arguments.push(Expression::This(call.span));
    arguments.push(spread_arguments);
    Expression::Call(arena.alloc(CallExpression {
        span: call.span,
        callee: apply,
        arguments,
        optional: call.optional,
    }))
}

fn lower_member_spread_call<'a>(
    arena: &'a Bump,
    interner: &Interner,
    helper: Atom,
    call: &'a CallExpression<'a>,
    member_expression: &'a MemberExpression<'a>,
    function_temp: Atom,
    receiver_temp: Atom,
) -> Expression<'a> {
    let receiver = Expression::Identifier(arena.alloc(Ident::new(call.span, receiver_temp)));
    let function = Expression::Identifier(arena.alloc(Ident::new(call.span, function_temp)));
    let captured_member = Expression::Member(arena.alloc(MemberExpression {
        span: member_expression.span,
        object: receiver,
        property: member_expression.property,
        optional: false,
    }));
    let spread_arguments =
        spread_arguments_array(arena, interner, helper, call.span, &call.arguments);
    let applied = call_apply(
        arena,
        interner,
        call.span,
        function,
        receiver,
        spread_arguments,
    );

    // Native evaluation order is receiver -> property key/getter -> arguments -> call. Keeping
    // all three operations in one sequence preserves lexical `this`/`arguments`/`new.target`, as
    // well as `await` and `yield` in the spread arguments.
    let mut expressions = AVec::with_capacity_in(3, arena);
    expressions.push(assign(arena, call.span, receiver, member_expression.object));
    expressions.push(assign(arena, call.span, function, captured_member));
    expressions.push(applied);
    Expression::Sequence(arena.alloc(SequenceExpression {
        span: call.span,
        expressions,
    }))
}

/// Lower constructor spread using the standard bind/apply construction pattern.
pub fn lower_new_spread<'a>(
    arena: &'a Bump,
    interner: &Interner,
    helper: Atom,
    features: FeatureSet,
    new: &'a NewExpression<'a>,
) -> Expression<'a> {
    if !features.contains(EcmaFeature::Spread)
        || !new
            .arguments
            .iter()
            .any(|argument| matches!(argument, Expression::Spread(_)))
    {
        return Expression::New(new);
    }
    let function =
        Expression::Identifier(arena.alloc(Ident::new(new.span, interner.intern("Function"))));
    let prototype = member(arena, interner, new.span, function, "prototype");
    let bind = member(arena, interner, new.span, prototype, "bind");
    let apply = member(arena, interner, new.span, bind, "apply");
    let mut seed = AVec::with_capacity_in(1, arena);
    seed.push(Some(Expression::NullLiteral(new.span)));
    let seed = Expression::Array(arena.alloc(ArrayExpression {
        span: new.span,
        elements: seed,
    }));
    let tail = spread_arguments_array(arena, interner, helper, new.span, &new.arguments);
    let concat = member(arena, interner, new.span, seed, "concat");
    let mut concat_arguments = AVec::with_capacity_in(1, arena);
    concat_arguments.push(tail);
    let bound_arguments = Expression::Call(arena.alloc(CallExpression {
        span: new.span,
        callee: concat,
        arguments: concat_arguments,
        optional: false,
    }));
    let mut apply_arguments = AVec::with_capacity_in(2, arena);
    apply_arguments.push(new.callee);
    apply_arguments.push(bound_arguments);
    let bound = Expression::Call(arena.alloc(CallExpression {
        span: new.span,
        callee: apply,
        arguments: apply_arguments,
        optional: false,
    }));
    // A sequence expression gives codegen an explicit precedence boundary around the call used as
    // a constructor: `new (0, bind.apply(...))()`.
    let mut constructor = AVec::with_capacity_in(2, arena);
    constructor.push(Expression::NumberLiteral(arena.alloc(
        wake_ecma_ast::NumberLiteral {
            span: new.span,
            value: 0.0,
        },
    )));
    constructor.push(bound);
    let constructor = Expression::Sequence(arena.alloc(SequenceExpression {
        span: new.span,
        expressions: constructor,
    }));
    Expression::New(arena.alloc(NewExpression {
        span: new.span,
        callee: constructor,
        arguments: AVec::new_in(arena),
    }))
}

pub(super) fn spread_arguments_array<'a>(
    arena: &'a Bump,
    interner: &Interner,
    helper: Atom,
    span: Span,
    values: &[Expression<'a>],
) -> Expression<'a> {
    let mut elements = AVec::with_capacity_in(values.len(), arena);
    for value in values.iter().copied() {
        elements.push(Some(value));
    }
    let array = arena.alloc(ArrayExpression { span, elements });
    lower_array_spread(
        arena,
        interner,
        helper,
        FeatureSet(1 << EcmaFeature::Spread as u8),
        array,
    )
}

pub(super) fn to_array<'a>(
    arena: &'a Bump,
    helper: Atom,
    span: Span,
    value: Expression<'a>,
    limit: Option<usize>,
) -> Expression<'a> {
    let callee = Expression::Identifier(arena.alloc(Ident::new(span, helper)));
    let mut arguments = AVec::with_capacity_in(usize::from(limit.is_some()) + 1, arena);
    arguments.push(value);
    if let Some(limit) = limit {
        arguments.push(Expression::NumberLiteral(arena.alloc(
            wake_ecma_ast::NumberLiteral {
                span,
                value: limit as f64,
            },
        )));
    }
    Expression::Call(arena.alloc(CallExpression {
        span,
        callee,
        arguments,
        optional: false,
    }))
}
