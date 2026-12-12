use super::{
    EcmaFeature, FeatureSet, assign, call_apply, member, nullish_conditional, repeatable,
    spread_arguments_array, undefined_expression,
};
use bumpalo::Bump;
use wake_common::{Atom, Interner, Span};
use wake_ecma_ast::{
    AVec, ArrowBody, ArrowFunction, CallExpression, Expression, Function, FunctionBody, Ident,
    MemberExpression, MemberProperty, Pattern, ReturnStatement, SequenceExpression, Statement,
    UnaryExpression, UnaryOperator,
};

/// Lower a complete optional member/call chain after the parser has consumed its full tail.
///
/// Handling the whole chain is essential: `a?.b.c` must short-circuit the `.c` access as well.
/// `force_sequence_capture` means `temporaries` are declared by the owning execution scope, so
/// captures must stay as sequences there instead of moving expressions into a lexical IIFE.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OptionalChainMode {
    Value,
    Delete,
}

pub fn lower_optional_chain<'a>(
    arena: &'a Bump,
    interner: &Interner,
    spread_helper: Option<Atom>,
    temporaries: Option<[Atom; 2]>,
    force_sequence_capture: bool,
    call_atom: Atom,
    features: FeatureSet,
    mode: OptionalChainMode,
    expression: Expression<'a>,
) -> Expression<'a> {
    lower_optional_chain_impl(
        arena,
        interner,
        spread_helper,
        temporaries,
        force_sequence_capture,
        call_atom,
        features,
        mode,
        expression,
        None,
    )
}

/// Lower the optional chain inside a parenthesized call callee while retaining its Reference
/// receiver. The result is an always-callable forwarding function: this deliberately postpones
/// a null/non-callable TypeError until after the outer call arguments (including spread
/// iterators) have been evaluated, matching `(obj?.method)(arguments)` evaluation order.
pub fn lower_parenthesized_optional_callee<'a>(
    arena: &'a Bump,
    interner: &Interner,
    spread_helper: Option<Atom>,
    [function_temp, receiver_temp]: [Atom; 2],
    call_atom: Atom,
    features: FeatureSet,
    expression: Expression<'a>,
) -> Expression<'a> {
    if !features.contains(EcmaFeature::OptionalChaining) {
        return expression;
    }

    let lowered = lower_optional_chain_impl(
        arena,
        interner,
        spread_helper,
        Some([function_temp, receiver_temp]),
        true,
        call_atom,
        features,
        OptionalChainMode::Value,
        expression,
        Some(receiver_temp),
    );
    let span = expression.span();
    let function = Expression::Identifier(arena.alloc(Ident::new(span, function_temp)));
    let receiver = Expression::Identifier(arena.alloc(Ident::new(span, receiver_temp)));
    let forwarding = forwarding_callee(arena, interner, span, function, receiver);
    let mut expressions = AVec::with_capacity_in(2, arena);
    expressions.push(assign(arena, span, function, lowered));
    expressions.push(forwarding);
    Expression::Sequence(arena.alloc(SequenceExpression { span, expressions }))
}

#[allow(clippy::too_many_arguments)]
fn lower_optional_chain_impl<'a>(
    arena: &'a Bump,
    interner: &Interner,
    spread_helper: Option<Atom>,
    temporaries: Option<[Atom; 2]>,
    force_sequence_capture: bool,
    call_atom: Atom,
    features: FeatureSet,
    mode: OptionalChainMode,
    expression: Expression<'a>,
    final_receiver: Option<Atom>,
) -> Expression<'a> {
    if !features.contains(EcmaFeature::OptionalChaining) {
        return expression;
    }

    // The parser supplies scope-owned `var` bindings only in Program/function/synchronous-arrow
    // execution scopes. A missing pair means this is a cover/parameter/class/async-arrow region
    // without either a safe scope capture or a valid lexical-IIFE fallback; retaining the original
    // chain is safer than leaking a binding into an outer scope.
    let Some([temp, receiver_temp]) = temporaries else {
        return expression;
    };

    let mut operations = Vec::new();
    let base = flatten_chain(expression, &mut operations);
    let Some(index) = operations.iter().position(|operation| operation.optional()) else {
        return finish_optional_chain(
            arena,
            mode,
            expression,
            final_receiver.map(|receiver| (temp, receiver)),
        );
    };

    let tested = apply_chain(
        arena,
        interner,
        spread_helper,
        [temp, receiver_temp],
        force_sequence_capture,
        features,
        base,
        &operations[..index],
    );
    // `obj.method?.()` needs both the function value and the exact receiver value that was used
    // to read it. Capturing even an identifier receiver matters: its getter may rebind that name
    // before the call happens. `super` itself is never materialized as a value; its receiver is
    // the current lexical `this`.
    if let (ChainOperation::Call(call), Expression::Member(member)) = (operations[index], tested) {
        let span = call.span;
        let captures_receiver = !matches!(member.object, Expression::Super(_));
        let receiver = if captures_receiver {
            Expression::Identifier(arena.alloc(Ident::new(span, receiver_temp)))
        } else {
            Expression::This(span)
        };
        let function = if captures_receiver {
            Expression::Member(arena.alloc(MemberExpression {
                span: member.span,
                object: receiver,
                property: member.property,
                optional: false,
            }))
        } else {
            tested
        };
        let value = Expression::Identifier(arena.alloc(Ident::new(span, temp)));
        let called = call_with_receiver(
            arena,
            interner,
            spread_helper,
            features,
            span,
            call_atom,
            value,
            receiver,
            call,
        );
        let alternate = apply_chain(
            arena,
            interner,
            spread_helper,
            [temp, receiver_temp],
            force_sequence_capture,
            features,
            called,
            &operations[index + 1..],
        );
        let alternate = lower_optional_chain_impl(
            arena,
            interner,
            spread_helper,
            Some([temp, receiver_temp]),
            force_sequence_capture,
            call_atom,
            features,
            mode,
            alternate,
            final_receiver,
        );
        let conditional = nullish_conditional(arena, span, value, alternate, mode);
        let inner = capture_optional_value(
            arena,
            span,
            temp,
            conditional,
            function,
            features,
            force_sequence_capture,
        );
        if captures_receiver {
            return capture_optional_value(
                arena,
                span,
                receiver_temp,
                inner,
                member.object,
                features,
                force_sequence_capture,
            );
        }
        return inner;
    }

    let span = operations[index].span();
    let value = if repeatable(tested) {
        tested
    } else {
        Expression::Identifier(arena.alloc(Ident::new(span, temp)))
    };
    let first = operations[index].without_optional();
    let alternate = apply_chain(
        arena,
        interner,
        spread_helper,
        [temp, receiver_temp],
        force_sequence_capture,
        features,
        value,
        std::slice::from_ref(&first),
    );
    let alternate = apply_chain(
        arena,
        interner,
        spread_helper,
        [temp, receiver_temp],
        force_sequence_capture,
        features,
        alternate,
        &operations[index + 1..],
    );
    let alternate = lower_optional_chain_impl(
        arena,
        interner,
        spread_helper,
        Some([temp, receiver_temp]),
        force_sequence_capture,
        call_atom,
        features,
        mode,
        alternate,
        final_receiver,
    );
    let conditional = nullish_conditional(arena, span, value, alternate, mode);

    if repeatable(tested) {
        return conditional;
    }

    capture_optional_value(
        arena,
        span,
        temp,
        conditional,
        tested,
        features,
        force_sequence_capture,
    )
}

fn finish_optional_chain<'a>(
    arena: &'a Bump,
    mode: OptionalChainMode,
    mut expression: Expression<'a>,
    callee_temporaries: Option<(Atom, Atom)>,
) -> Expression<'a> {
    if let Some((value_temp, receiver_temp)) = callee_temporaries {
        let span = expression.span();
        let receiver = Expression::Identifier(arena.alloc(Ident::new(span, receiver_temp)));
        expression = if let Expression::Member(member) = expression {
            let captured_object = if matches!(member.object, Expression::Super(_)) {
                Expression::This(span)
            } else {
                member.object
            };
            let value = if matches!(member.object, Expression::Super(_)) {
                expression
            } else {
                Expression::Member(arena.alloc(MemberExpression {
                    span: member.span,
                    object: receiver,
                    property: member.property,
                    optional: false,
                }))
            };
            let mut expressions = AVec::with_capacity_in(2, arena);
            expressions.push(assign(arena, span, receiver, captured_object));
            expressions.push(value);
            Expression::Sequence(arena.alloc(SequenceExpression { span, expressions }))
        } else {
            // A chain ending in a call/value has no Reference receiver. Evaluate it before
            // clearing the receiver because its own lowering may still use the same scratch temp.
            let value = Expression::Identifier(arena.alloc(Ident::new(span, value_temp)));
            let mut expressions = AVec::with_capacity_in(3, arena);
            expressions.push(assign(arena, span, value, expression));
            expressions.push(assign(
                arena,
                span,
                receiver,
                undefined_expression(arena, span),
            ));
            expressions.push(value);
            Expression::Sequence(arena.alloc(SequenceExpression { span, expressions }))
        };
    }
    match mode {
        OptionalChainMode::Value => expression,
        OptionalChainMode::Delete => Expression::Unary(arena.alloc(UnaryExpression {
            span: expression.span(),
            operator: UnaryOperator::Delete,
            argument: expression,
        })),
    }
}

fn capture_optional_value<'a>(
    arena: &'a Bump,
    span: Span,
    temp: Atom,
    body: Expression<'a>,
    argument: Expression<'a>,
    features: FeatureSet,
    force_sequence_capture: bool,
) -> Expression<'a> {
    if force_sequence_capture || features.contains(EcmaFeature::ArrowFunction) {
        let target = Expression::Identifier(arena.alloc(Ident::new(span, temp)));
        let mut expressions = AVec::with_capacity_in(2, arena);
        expressions.push(assign(arena, span, target, argument));
        expressions.push(body);
        Expression::Sequence(arena.alloc(SequenceExpression { span, expressions }))
    } else {
        lexical_iife(arena, span, temp, body, argument)
    }
}

fn lexical_iife<'a>(
    arena: &'a Bump,
    span: Span,
    temp: Atom,
    body: Expression<'a>,
    argument: Expression<'a>,
) -> Expression<'a> {
    let ident = Ident::new(span, temp);
    let mut params = AVec::with_capacity_in(1, arena);
    params.push(Pattern::Ident(arena.alloc(ident)));
    let arrow = Expression::Arrow(arena.alloc(ArrowFunction {
        span,
        params,
        body: ArrowBody::Expression(body),
        is_async: false,
    }));
    let mut arguments = AVec::with_capacity_in(1, arena);
    arguments.push(argument);
    Expression::Call(arena.alloc(CallExpression {
        span,
        callee: arrow,
        arguments,
        optional: false,
    }))
}

fn forwarding_callee<'a>(
    arena: &'a Bump,
    interner: &Interner,
    span: Span,
    function: Expression<'a>,
    receiver: Expression<'a>,
) -> Expression<'a> {
    let arguments =
        Expression::Identifier(arena.alloc(Ident::new(span, interner.intern("arguments"))));
    let call = call_apply(arena, interner, span, function, receiver, arguments);
    let mut statements = AVec::with_capacity_in(1, arena);
    statements.push(Statement::Return(arena.alloc(ReturnStatement {
        span,
        argument: Some(call),
    })));
    Expression::Function(arena.alloc(Function {
        span,
        id: None,
        params: AVec::new_in(arena),
        body: Some(arena.alloc(FunctionBody {
            span,
            statements,
            strict: false,
        })),
        is_async: false,
        is_generator: false,
    }))
}

fn call_with_receiver<'a>(
    arena: &'a Bump,
    interner: &Interner,
    spread_helper: Option<Atom>,
    features: FeatureSet,
    span: Span,
    call_atom: Atom,
    function: Expression<'a>,
    receiver: Expression<'a>,
    original: &'a CallExpression<'a>,
) -> Expression<'a> {
    if features.contains(EcmaFeature::Spread)
        && original
            .arguments
            .iter()
            .any(|argument| matches!(argument, Expression::Spread(_)))
    {
        let helper = spread_helper.expect("spread helper allocated before optional lowering");
        let apply_member = member(arena, interner, span, function, "apply");
        let spread_arguments =
            spread_arguments_array(arena, interner, helper, span, &original.arguments);
        let mut arguments = AVec::with_capacity_in(2, arena);
        arguments.push(receiver);
        arguments.push(spread_arguments);
        return Expression::Call(arena.alloc(CallExpression {
            span,
            callee: apply_member,
            arguments,
            optional: false,
        }));
    }
    let call_member = Expression::Member(arena.alloc(MemberExpression {
        span,
        object: function,
        property: MemberProperty::Ident(Ident::new(span, call_atom)),
        optional: false,
    }));
    let mut arguments = AVec::with_capacity_in(original.arguments.len() + 1, arena);
    arguments.push(receiver);
    arguments.extend(original.arguments.iter().copied());
    Expression::Call(arena.alloc(CallExpression {
        span,
        callee: call_member,
        arguments,
        optional: false,
    }))
}

pub fn has_optional_chain(expression: Expression<'_>) -> bool {
    match expression {
        Expression::Member(member) => member.optional || has_optional_chain(member.object),
        Expression::Call(call) => call.optional || has_optional_chain(call.callee),
        _ => false,
    }
}

pub fn has_call_spread(expression: Expression<'_>) -> bool {
    match expression {
        Expression::Member(member) => has_call_spread(member.object),
        Expression::Call(call) => {
            call.arguments
                .iter()
                .any(|argument| matches!(argument, Expression::Spread(_)))
                || has_call_spread(call.callee)
        }
        _ => false,
    }
}

#[derive(Clone, Copy)]
enum ChainOperation<'a> {
    Member(&'a MemberExpression<'a>),
    Call(&'a CallExpression<'a>),
}

impl ChainOperation<'_> {
    fn optional(self) -> bool {
        match self {
            Self::Member(member) => member.optional,
            Self::Call(call) => call.optional,
        }
    }

    fn span(self) -> Span {
        match self {
            Self::Member(member) => member.span,
            Self::Call(call) => call.span,
        }
    }

    fn without_optional(self) -> Self {
        self
    }
}

fn flatten_chain<'a>(
    expression: Expression<'a>,
    operations: &mut Vec<ChainOperation<'a>>,
) -> Expression<'a> {
    match expression {
        Expression::Member(member) => {
            let base = flatten_chain(member.object, operations);
            operations.push(ChainOperation::Member(member));
            base
        }
        Expression::Call(call) => {
            let base = flatten_chain(call.callee, operations);
            operations.push(ChainOperation::Call(call));
            base
        }
        _ => expression,
    }
}

fn apply_chain<'a>(
    arena: &'a Bump,
    interner: &Interner,
    spread_helper: Option<Atom>,
    temporaries: [Atom; 2],
    force_sequence_capture: bool,
    features: FeatureSet,
    mut expression: Expression<'a>,
    operations: &[ChainOperation<'a>],
) -> Expression<'a> {
    for operation in operations {
        expression = match *operation {
            ChainOperation::Member(member) => Expression::Member(arena.alloc(MemberExpression {
                span: member.span,
                object: expression,
                property: member.property,
                optional: false,
            })),
            ChainOperation::Call(call) => {
                if features.contains(EcmaFeature::Spread)
                    && call
                        .arguments
                        .iter()
                        .any(|argument| matches!(argument, Expression::Spread(_)))
                {
                    let helper =
                        spread_helper.expect("spread helper allocated before optional lowering");
                    lower_optional_chain_spread_call(
                        arena,
                        interner,
                        helper,
                        temporaries,
                        force_sequence_capture,
                        features,
                        expression,
                        call,
                    )
                } else {
                    let mut arguments = AVec::with_capacity_in(call.arguments.len(), arena);
                    arguments.extend(call.arguments.iter().copied());
                    Expression::Call(arena.alloc(CallExpression {
                        span: call.span,
                        callee: expression,
                        arguments,
                        optional: false,
                    }))
                }
            }
        };
    }
    expression
}

fn lower_optional_chain_spread_call<'a>(
    arena: &'a Bump,
    interner: &Interner,
    helper: Atom,
    [function_temp, receiver_temp]: [Atom; 2],
    force_sequence_capture: bool,
    features: FeatureSet,
    callee: Expression<'a>,
    call: &'a CallExpression<'a>,
) -> Expression<'a> {
    let spread_arguments =
        spread_arguments_array(arena, interner, helper, call.span, &call.arguments);

    if let Expression::Member(member_expression) = callee {
        if matches!(member_expression.object, Expression::Super(_)) {
            let function =
                Expression::Identifier(arena.alloc(Ident::new(call.span, function_temp)));
            let applied = call_apply(
                arena,
                interner,
                call.span,
                function,
                Expression::This(call.span),
                spread_arguments,
            );
            return capture_optional_value(
                arena,
                call.span,
                function_temp,
                applied,
                callee,
                features,
                force_sequence_capture,
            );
        }

        let receiver = Expression::Identifier(arena.alloc(Ident::new(call.span, receiver_temp)));
        let function = Expression::Identifier(arena.alloc(Ident::new(call.span, function_temp)));
        let member = Expression::Member(arena.alloc(MemberExpression {
            span: member_expression.span,
            object: receiver,
            property: member_expression.property,
            optional: false,
        }));
        let applied = call_apply(
            arena,
            interner,
            call.span,
            function,
            receiver,
            spread_arguments,
        );
        let with_function = capture_optional_value(
            arena,
            call.span,
            function_temp,
            applied,
            member,
            features,
            force_sequence_capture,
        );
        return capture_optional_value(
            arena,
            call.span,
            receiver_temp,
            with_function,
            member_expression.object,
            features,
            force_sequence_capture,
        );
    }

    // A direct call has an undefined receiver. `null` would be observably different for strict
    // functions, even though sloppy functions coerce both values to the global object.
    call_apply(
        arena,
        interner,
        call.span,
        callee,
        undefined_expression(arena, call.span),
        spread_arguments,
    )
}
