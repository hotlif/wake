//! Only the parser can allocate collision-free locals and module helper names.
use crate::{FeatureSet, RuntimeHelper};
use bumpalo::Bump;
use wake_common::{Atom, Interner, Span};
use wake_ecma_ast::*;

pub struct ClassTransform<'a, 's> {
    pub(crate) arena: &'a Bump,
    pub(crate) names: &'s Interner,
    pub(crate) features: FeatureSet,
    allocate: &'s mut dyn FnMut(Option<RuntimeHelper>) -> Atom,
}

impl<'a, 's> ClassTransform<'a, 's> {
    pub fn new(
        arena: &'a Bump,
        names: &'s Interner,
        features: FeatureSet,
        allocate: &'s mut dyn FnMut(Option<RuntimeHelper>) -> Atom,
    ) -> Self {
        Self {
            arena,
            names,
            features,
            allocate,
        }
    }
    pub(crate) fn fresh(&mut self) -> Ident {
        Ident::new(Span::DUMMY, (self.allocate)(None))
    }
    pub(crate) fn helper(&mut self, h: RuntimeHelper) -> Expression<'a> {
        let atom = (self.allocate)(Some(h));
        self.id(Ident::new(Span::DUMMY, atom))
    }
    pub(crate) fn id(&self, id: Ident) -> Expression<'a> {
        Expression::Identifier(self.arena.alloc(id))
    }
    pub(crate) fn string(&self, key: Atom) -> Expression<'a> {
        Expression::StringLiteral(self.arena.alloc(StringLiteral {
            span: Span::DUMMY,
            value: self.names.intern_js_from_atom(key),
        }))
    }
    pub(crate) fn text(&self, s: &str) -> Expression<'a> {
        self.string(self.names.intern(s))
    }
    pub(crate) fn field(&self, obj: Expression<'a>, key: &str) -> Expression<'a> {
        crate::member(self.arena, self.names, Span::DUMMY, obj, key)
    }
    pub(crate) fn call(
        &self,
        span: Span,
        callee: Expression<'a>,
        args: &[Expression<'a>],
    ) -> Expression<'a> {
        let mut arguments = AVec::new_in(self.arena);
        arguments.extend_from_slice(args);
        Expression::Call(self.arena.alloc(CallExpression {
            span,
            callee,
            arguments,
            optional: false,
        }))
    }
    pub(crate) fn array(&self, values: &[Expression<'a>]) -> Expression<'a> {
        let mut elements = AVec::new_in(self.arena);
        elements.extend(values.iter().copied().map(Some));
        Expression::Array(self.arena.alloc(ArrayExpression {
            span: Span::DUMMY,
            elements,
        }))
    }
    pub(crate) fn stmt(&self, expression: Expression<'a>) -> Statement<'a> {
        Statement::Expression(self.arena.alloc(ExpressionStatement {
            span: expression.span(),
            expression,
        }))
    }
    pub(crate) fn ret(&self, value: Expression<'a>) -> Statement<'a> {
        Statement::Return(self.arena.alloc(ReturnStatement {
            span: value.span(),
            argument: Some(value),
        }))
    }
    pub(crate) fn var(&self, id: Ident, init: Option<Expression<'a>>) -> Statement<'a> {
        self.binding(id, init, VarKind::Var)
    }
    pub(super) fn binding(
        &self,
        id: Ident,
        init: Option<Expression<'a>>,
        kind: VarKind,
    ) -> Statement<'a> {
        let span = id.span;
        let mut declarations = AVec::new_in(self.arena);
        declarations.push(VariableDeclarator {
            span,
            id: Pattern::Ident(self.arena.alloc(id)),
            init,
        });
        Statement::VariableDeclaration(self.arena.alloc(VariableDeclaration {
            span,
            kind,
            declarations,
        }))
    }
    pub(crate) fn function(
        &self,
        span: Span,
        params: &[Pattern<'a>],
        statements: AVec<'a, Statement<'a>>,
    ) -> &'a Function<'a> {
        let mut bindings = AVec::new_in(self.arena);
        bindings.extend_from_slice(params);
        self.arena.alloc(Function {
            span,
            params: bindings,
            id: None,
            is_generator: false,
            is_async: false,
            body: Some(self.arena.alloc(FunctionBody {
                span,
                statements,
                strict: true,
            })),
        })
    }
    pub(crate) fn iife(&self, span: Span, statements: AVec<'a, Statement<'a>>) -> Expression<'a> {
        let fun = Expression::Function(self.function(span, &[], statements));
        self.call(span, self.field(fun, "call"), &[Expression::This(span)])
    }
}
