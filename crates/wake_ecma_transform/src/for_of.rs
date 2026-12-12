use super::{EcmaFeature, FeatureSet, member};
use bumpalo::Bump;
use wake_common::{Atom, Interner, Span};
use wake_ecma_ast::{
    AVec, AssignmentExpression, AssignmentOperator, BlockStatement, BreakStatement, CallExpression,
    CatchClause, Expression, ExpressionStatement, ForLeft, ForOfStatement, ForStatement, Ident,
    LabeledStatement, Pattern, Statement, TryStatement, UnaryExpression, UnaryOperator, VarKind,
    VariableDeclaration, VariableDeclarator,
};

/// Whether a parsed synchronous `for...of` can be lowered by [`lower_for_of`].
///
/// `for await...of` needs an async-iterator state machine and `using` heads need resource
/// disposal. Both remain native until their dedicated passes exist. Invalid multi-declarator or
/// initialized heads are also retained so this pass never turns a parser diagnostic into
/// executable-but-different code.
pub fn for_of_needs_lowering(features: FeatureSet, statement: &ForOfStatement<'_>) -> bool {
    if !features.contains(EcmaFeature::ForOf) || statement.is_await {
        return false;
    }
    match statement.left {
        ForLeft::Variable(declaration) => {
            !declaration.kind.is_using()
                && declaration.declarations.len() == 1
                && declaration.declarations[0].init.is_none()
        }
        ForLeft::Target(_) => true,
    }
}

/// Lower a synchronous `for...of` to a state-helper driven `try/catch/finally` loop.
///
/// The emitted shape deliberately mirrors the iterator protocol rather than materializing the
/// iterable as an array. Abrupt completion from `break`, `return`, a labeled `continue`, binding
/// initialization, or the body therefore reaches `IteratorClose`; failures from `next()` itself
/// do not. Direct source labels are placed on the generated inner `for`, preserving
/// `continue label`.
///
/// A lexical loop head has a separate, permanently-uninitialized environment while its RHS and
/// `GetIterator` run. `tdz_pattern` describes those original BoundNames (before destructuring
/// lowering). The generated labeled block jumps over a DUMMY-span `let` declaration, so closures
/// created by the RHS retain that uninitialized environment even after the loop finishes.
#[allow(clippy::too_many_arguments)]
pub fn lower_for_of<'a>(
    arena: &'a Bump,
    interner: &Interner,
    helper: Atom,
    state_atom: Atom,
    error_atom: Atom,
    tdz_label_atom: Atom,
    features: FeatureSet,
    labels: &[Ident],
    tdz_pattern: Option<Pattern<'a>>,
    statement: &'a ForOfStatement<'a>,
) -> Statement<'a> {
    if !for_of_needs_lowering(features, statement) {
        return wrap_for_of_labels(arena, Statement::ForOf(statement), labels, statement.span);
    }

    let span = Span::DUMMY;
    let state = || Expression::Identifier(arena.alloc(Ident::new(span, state_atom)));

    let helper_call = {
        let mut arguments = AVec::with_capacity_in(1, arena);
        arguments.push(statement.right);
        Expression::Call(arena.alloc(CallExpression {
            span,
            callee: Expression::Identifier(arena.alloc(Ident::new(span, helper))),
            arguments,
            optional: false,
        }))
    };
    let mut state_declarators = AVec::with_capacity_in(1, arena);
    state_declarators.push(VariableDeclarator {
        span,
        id: Pattern::Ident(arena.alloc(Ident::new(span, state_atom))),
        init: Some(helper_call),
    });
    let state_declaration = Statement::VariableDeclaration(arena.alloc(VariableDeclaration {
        span,
        kind: VarKind::Var,
        declarations: state_declarators,
    }));

    let start = for_of_method_call(arena, interner, state(), "s", AVec::new_in(arena));
    let start = Statement::Expression(arena.alloc(ExpressionStatement {
        span,
        expression: start,
    }));

    let next = for_of_method_call(arena, interner, state(), "n", AVec::new_in(arena));
    let test = Expression::Unary(arena.alloc(UnaryExpression {
        span,
        operator: UnaryOperator::LogicalNot,
        argument: next,
    }));

    let value = member(arena, interner, span, state(), "v");
    let (var_head_declaration, initialization) = match statement.left {
        ForLeft::Variable(declaration) => {
            let declarator = &declaration.declarations[0];
            if declaration.kind == VarKind::Var
                && let Pattern::Ident(ident) = declarator.id
            {
                // A var-head performs an assignment on every iteration; spelling it as another
                // initialized declaration can fool constant propagation when the same var had an
                // earlier literal initializer. Keep the hoisted declaration and the write as
                // distinct AST operations.
                let mut declarations = AVec::with_capacity_in(1, arena);
                declarations.push(VariableDeclarator {
                    span: declarator.span,
                    id: declarator.id,
                    init: None,
                });
                let declaration =
                    Statement::VariableDeclaration(arena.alloc(VariableDeclaration {
                        span: declaration.span,
                        kind: VarKind::Var,
                        declarations,
                    }));
                let assignment = Statement::Expression(arena.alloc(ExpressionStatement {
                    span,
                    expression: Expression::Assignment(arena.alloc(AssignmentExpression {
                        span,
                        operator: AssignmentOperator::Assign,
                        left: Expression::Identifier(
                            // This write is the transformed occurrence of the source loop-head
                            // binding. Keep that source anchor so the semantic occurrence table
                            // can attach the same SymbolId as both `var` declarations.
                            arena.alloc(Ident::new(ident.span, ident.name)),
                        ),
                        right: value,
                    })),
                }));
                (Some(declaration), assignment)
            } else {
                let mut declarations = AVec::with_capacity_in(1, arena);
                declarations.push(VariableDeclarator {
                    span: declarator.span,
                    id: declarator.id,
                    init: Some(value),
                });
                (
                    None,
                    Statement::VariableDeclaration(arena.alloc(VariableDeclaration {
                        span: declaration.span,
                        kind: declaration.kind,
                        declarations,
                    })),
                )
            }
        }
        ForLeft::Target(target) => (
            None,
            Statement::Expression(arena.alloc(ExpressionStatement {
                span: target.span(),
                expression: Expression::Assignment(arena.alloc(AssignmentExpression {
                    span: target.span(),
                    operator: AssignmentOperator::Assign,
                    left: target,
                    right: value,
                })),
            })),
        ),
    };
    let mut iteration_body = AVec::with_capacity_in(2, arena);
    iteration_body.push(initialization);
    // Keep the source body nested. Its lexical environment begins only after loop-head binding
    // initialization, which matters for defaults that share a name with a body-local binding.
    iteration_body.push(statement.body);
    let iteration_body = Statement::Block(arena.alloc(BlockStatement {
        span,
        body: iteration_body,
    }));
    let loop_statement = Statement::For(arena.alloc(ForStatement {
        span,
        init: None,
        test: Some(test),
        update: None,
        body: iteration_body,
    }));
    let loop_statement = wrap_for_of_labels(arena, loop_statement, labels, statement.span);

    let mut try_body = AVec::with_capacity_in(2, arena);
    try_body.push(start);
    try_body.push(loop_statement);
    let try_block = arena.alloc(BlockStatement {
        span,
        body: try_body,
    });

    let error_ident = arena.alloc(Ident::new(span, error_atom));
    let mut error_arguments = AVec::with_capacity_in(1, arena);
    error_arguments.push(Expression::Identifier(error_ident));
    let save_error = for_of_method_call(arena, interner, state(), "e", error_arguments);
    let mut catch_body = AVec::with_capacity_in(1, arena);
    catch_body.push(Statement::Expression(arena.alloc(ExpressionStatement {
        span,
        expression: save_error,
    })));
    let catch_body = arena.alloc(BlockStatement {
        span,
        body: catch_body,
    });
    let catch = arena.alloc(CatchClause {
        span,
        param: Some(Pattern::Ident(error_ident)),
        body: catch_body,
    });

    let close = for_of_method_call(arena, interner, state(), "f", AVec::new_in(arena));
    let mut finally_body = AVec::with_capacity_in(1, arena);
    finally_body.push(Statement::Expression(arena.alloc(ExpressionStatement {
        span,
        expression: close,
    })));
    let finally_block = arena.alloc(BlockStatement {
        span,
        body: finally_body,
    });
    let guarded_loop = Statement::Try(arena.alloc(TryStatement {
        span,
        block: try_block,
        handler: Some(catch),
        finalizer: Some(finally_block),
    }));

    let mut outer_body = AVec::with_capacity_in(5, arena);
    if let Some(declaration) = var_head_declaration {
        outer_body.push(declaration);
    }
    outer_body.push(state_declaration);
    outer_body.push(guarded_loop);

    let mut tdz_declarators = AVec::new_in(arena);
    if let Some(pattern) = tdz_pattern {
        collect_for_of_tdz_declarators(arena, pattern, &mut tdz_declarators);
    }
    if tdz_declarators.is_empty() {
        return Statement::Block(arena.alloc(BlockStatement {
            span: statement.span,
            body: outer_body,
        }));
    }

    let tdz_label = Ident::new(span, tdz_label_atom);
    outer_body.push(Statement::Break(arena.alloc(BreakStatement {
        span,
        label: Some(tdz_label),
    })));
    // This statement is deliberately unreachable. Its lexical declaration is nevertheless
    // instantiated when the labeled block is entered, so BoundNames stay in TDZ forever.
    outer_body.push(Statement::VariableDeclaration(arena.alloc(
        VariableDeclaration {
            span,
            kind: VarKind::Let,
            declarations: tdz_declarators,
        },
    )));
    let body = Statement::Block(arena.alloc(BlockStatement {
        span: statement.span,
        body: outer_body,
    }));
    Statement::Labeled(arena.alloc(LabeledStatement {
        span: statement.span,
        label: tdz_label,
        body,
    }))
}

fn for_of_method_call<'a>(
    arena: &'a Bump,
    interner: &Interner,
    object: Expression<'a>,
    method_name: &str,
    arguments: AVec<'a, Expression<'a>>,
) -> Expression<'a> {
    let span = Span::DUMMY;
    Expression::Call(arena.alloc(CallExpression {
        span,
        callee: member(arena, interner, span, object, method_name),
        arguments,
        optional: false,
    }))
}

fn wrap_for_of_labels<'a>(
    arena: &'a Bump,
    mut body: Statement<'a>,
    labels: &[Ident],
    fallback_span: Span,
) -> Statement<'a> {
    for label in labels.iter().rev() {
        let body_span = body.span();
        let hi = if body_span.is_dummy() {
            fallback_span.hi
        } else {
            body_span.hi
        };
        body = Statement::Labeled(arena.alloc(LabeledStatement {
            span: Span::new(label.span.lo, hi),
            label: *label,
            body,
        }));
    }
    body
}

fn collect_for_of_tdz_declarators<'a>(
    arena: &'a Bump,
    pattern: Pattern<'a>,
    declarations: &mut AVec<'a, VariableDeclarator<'a>>,
) {
    match pattern {
        Pattern::Ident(ident) => declarations.push(VariableDeclarator {
            span: Span::DUMMY,
            // The dormant TDZ binding is distinct from the per-iteration binding but originates
            // at the same loop-head identifier. A zero-width anchor at the end of that token
            // gives the owned IR a deterministic semantic occurrence without pretending this is
            // another source token.
            id: Pattern::Ident(arena.alloc(Ident::new(
                if ident.span.is_dummy() {
                    Span::DUMMY
                } else {
                    Span::at(ident.span.hi)
                },
                ident.name,
            ))),
            init: None,
        }),
        Pattern::Array(array) => {
            for element in array.elements.iter().flatten() {
                collect_for_of_tdz_declarators(arena, *element, declarations);
            }
        }
        Pattern::Object(object) => {
            for property in object.properties.iter() {
                collect_for_of_tdz_declarators(arena, property.value, declarations);
            }
            if let Some(rest) = object.rest {
                collect_for_of_tdz_declarators(arena, rest.argument, declarations);
            }
        }
        Pattern::Assignment(assignment) => {
            collect_for_of_tdz_declarators(arena, assignment.left, declarations);
        }
        Pattern::Rest(rest) => {
            collect_for_of_tdz_declarators(arena, rest.argument, declarations);
        }
    }
}
