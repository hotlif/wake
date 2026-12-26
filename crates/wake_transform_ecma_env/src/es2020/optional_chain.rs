use crate::{
    EcmaFeature, FeatureSet, assign, call_apply, nullish_conditional, repeatable,
    undefined_expression,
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
    temporaries: Option<[Atom; 2]>,
    force_sequence_capture: bool,
    call_atom: Atom,
    features: FeatureSet,
    mode: OptionalChainMode,
    expression: Expression<'a>,
) -> Expression<'a> {
    lower_optional_chain_impl(
        arena,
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

    let tested = apply_chain(arena, base, &operations[..index], false);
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
        let called = call_with_receiver(arena, span, call_atom, value, receiver, call);
        let alternate = apply_chain(arena, called, &operations[index + 1..], false);
        let alternate = lower_optional_chain_impl(
            arena,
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
            force_sequence_capture,
        );
        if captures_receiver {
            return capture_optional_value(
                arena,
                span,
                receiver_temp,
                inner,
                member.object,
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
    let alternate = apply_chain(arena, value, &operations[index..], true);
    let alternate = lower_optional_chain_impl(
        arena,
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
    force_sequence_capture: bool,
) -> Expression<'a> {
    if force_sequence_capture {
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
    span: Span,
    call_atom: Atom,
    function: Expression<'a>,
    receiver: Expression<'a>,
    original: &'a CallExpression<'a>,
) -> Expression<'a> {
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
    mut expression: Expression<'a>,
    operations: &[ChainOperation<'a>],
    consume_first: bool,
) -> Expression<'a> {
    // Only the tested link is known to be non-null. Later links still need their own check.
    for (index, operation) in operations.iter().enumerate() {
        let optional = (!consume_first || index != 0) && operation.optional();
        expression = match *operation {
            ChainOperation::Member(member) => Expression::Member(arena.alloc(MemberExpression {
                span: member.span,
                object: expression,
                property: member.property,
                optional,
            })),
            ChainOperation::Call(call) => {
                let mut arguments = AVec::with_capacity_in(call.arguments.len(), arena);
                arguments.extend(call.arguments.iter().copied());
                Expression::Call(arena.alloc(CallExpression {
                    span: call.span,
                    callee: expression,
                    arguments,
                    optional,
                }))
            }
        };
    }
    expression
}
