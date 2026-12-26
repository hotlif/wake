use crate::{EcmaFeature, FeatureSet, nullish_value_or, repeatable};
use bumpalo::Bump;
use wake_common::{Atom, Span};
use wake_ecma_ast::{
    AVec, ArrowBody, ArrowFunction, AssignmentExpression, AssignmentOperator, CallExpression,
    Expression, Ident, LogicalExpression, LogicalOperator, Pattern, SequenceExpression,
};
pub(crate) mod optional_chain;

/// Lower nullish coalescing. Non-repeatable operands use the supplied collision-free temporary;
/// when the parser cannot safely assign one to the current execution scope, syntax is preserved.
pub fn lower_logical<'a>(
    arena: &'a Bump,
    temp: Option<Atom>,
    features: FeatureSet,
    scoped: bool,
    span: Span,
    operator: LogicalOperator,
    left: Expression<'a>,
    right: Expression<'a>,
) -> Expression<'a> {
    if operator != LogicalOperator::Coalesce || !features.contains(EcmaFeature::NullishCoalescing) {
        return Expression::Logical(arena.alloc(LogicalExpression {
            span,
            operator,
            left,
            right,
        }));
    }

    if !repeatable(left) {
        let Some(temp) = temp else {
            return Expression::Logical(arena.alloc(LogicalExpression {
                span,
                operator,
                left,
                right,
            }));
        };
        let temp_ident = Ident::new(span, temp);
        let temp_expr = Expression::Identifier(arena.alloc(temp_ident));
        if scoped {
            let capture = Expression::Assignment(arena.alloc(AssignmentExpression {
                span,
                operator: AssignmentOperator::Assign,
                left: temp_expr,
                right: left,
            }));
            let conditional = nullish_value_or(arena, span, temp_expr, right);
            let mut expressions = AVec::with_capacity_in(2, arena);
            expressions.push(capture);
            expressions.push(conditional);
            return Expression::Sequence(arena.alloc(SequenceExpression { span, expressions }));
        }
        // A lexical IIFE provides a scope-local temporary without changing `this`/`arguments`
        // when arrow syntax itself remains available in the output target.
        let body = nullish_value_or(arena, span, temp_expr, right);
        let mut params = AVec::with_capacity_in(1, arena);
        params.push(Pattern::Ident(arena.alloc(temp_ident)));
        let arrow = Expression::Arrow(arena.alloc(ArrowFunction {
            span,
            params,
            body: ArrowBody::Expression(body),
            is_async: false,
        }));
        let mut arguments = AVec::with_capacity_in(1, arena);
        arguments.push(left);
        return Expression::Call(arena.alloc(CallExpression {
            span,
            callee: arrow,
            arguments,
            optional: false,
        }));
    }

    nullish_value_or(arena, span, left, right)
}

pub fn lower_namespace_export<'a>(
    arena: &'a Bump,
    export: &wake_ecma_ast::ExportAllDeclaration<'a>,
    exported: wake_ecma_ast::ModuleExportName,
    name: Atom,
) -> [wake_ecma_ast::Statement<'a>; 2] {
    use wake_ecma_ast::*;
    let span = export.span;
    let local = Ident::new(span, name);
    let mut imports = AVec::new_in(arena);
    imports.push(ImportSpecifier::Namespace { span, local });
    let mut exports = AVec::new_in(arena);
    exports.push(ExportSpecifier {
        span,
        local: ModuleExportName::Ident(local),
        exported,
    });
    [
        Statement::Import(arena.alloc(ImportDeclaration {
            span,
            source: export.source,
            attributes: export.attributes,
            specifiers: imports,
        })),
        Statement::ExportNamed(arena.alloc(ExportNamedDeclaration {
            span,
            declaration: None,
            specifiers: exports,
            source: None,
            attributes: None,
        })),
    ]
}
