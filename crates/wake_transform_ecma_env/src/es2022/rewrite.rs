//! Local expression rewriting for home objects, private slots and constructors.
//! Unsupported subtrees are checked before their parent is committed. This
//! prevents a failed transformation from leaving dangling private names.
use super::ClassTransform;
use crate::RuntimeHelper;
use wake_common::{Atom, Span};
use wake_ecma_ast::*;

#[derive(Default)]
pub(super) struct Refs {
    pub home: bool,
    pub private: bool,
    pub brand: bool,
    pub lexical: bool,
}
impl<'a> Visit<'a> for Refs {
    fn visit_expression(&mut self, e: &Expression<'a>) {
        match e {
            Expression::Super(_) => self.home = true,
            Expression::PrivateIn(_) => {
                self.private = true;
                self.brand = true
            }
            Expression::Member(m) if matches!(m.property, MemberProperty::Private(_)) => {
                self.private = true
            }
            Expression::Await(_) | Expression::Yield(_) => self.lexical = true,
            _ => {}
        }
        walk_expression(self, e);
    }
}

#[derive(Default)]
pub(super) struct Context<'a, 's> {
    pub slots: &'s [(Atom, Ident)],
    pub home: Option<Expression<'a>>,
    pub receiver: Option<Expression<'a>>,
}

impl<'a> ClassTransform<'a, '_> {
    pub(super) fn rewrite_function(
        &self,
        f: &'a Function<'a>,
        ctx: &Context<'a, '_>,
    ) -> Option<&'a Function<'a>> {
        let body = f.body?;
        let mut params = AVec::new_in(self.arena);
        params.extend_from_slice(&f.params);
        let statements = self.rewrite_statements(&body.statements, ctx)?;
        let function = self.arena.alloc(Function {
            span: f.span,
            id: f.id,
            params,
            is_async: f.is_async,
            is_generator: f.is_generator,
            body: Some(self.arena.alloc(FunctionBody {
                span: body.span,
                strict: body.strict,
                statements,
            })),
        });
        let mut refs = Refs::default();
        refs.visit_function(function);
        if ctx.home.is_some() && refs.home || !ctx.slots.is_empty() && refs.private {
            return None;
        }
        Some(function)
    }

    pub(super) fn rewrite_statements(
        &self,
        body: &[Statement<'a>],
        ctx: &Context<'a, '_>,
    ) -> Option<AVec<'a, Statement<'a>>> {
        let mut statements = AVec::with_capacity_in(body.len(), self.arena);
        for &stmt in body {
            statements.push(self.rewrite_stmt(stmt, ctx)?)
        }
        Some(statements)
    }
    fn rewrite_stmt(&self, stmt: Statement<'a>, ctx: &Context<'a, '_>) -> Option<Statement<'a>> {
        let a = self.arena;
        let span = stmt.span();
        Some(match stmt {
            Statement::Expression(e) => self.stmt(self.rewrite(e.expression, ctx)?),
            Statement::Return(r) => Statement::Return(a.alloc(ReturnStatement {
                span,
                argument: match r.argument {
                    Some(v) => Some(self.rewrite(v, ctx)?),
                    None => None,
                },
            })),
            Statement::Throw(t) => Statement::Throw(a.alloc(ThrowStatement {
                span,
                argument: self.rewrite(t.argument, ctx)?,
            })),
            Statement::VariableDeclaration(d) => {
                let mut declarations = AVec::new_in(a);
                for item in d.declarations.iter() {
                    let init = if let Some(e) = item.init {
                        Some(self.rewrite(e, ctx)?)
                    } else {
                        None
                    };
                    declarations.push(VariableDeclarator {
                        span: item.span,
                        id: item.id,
                        init,
                    });
                }
                Statement::VariableDeclaration(a.alloc(VariableDeclaration {
                    span,
                    kind: d.kind,
                    declarations,
                }))
            }
            Statement::Block(b) => Statement::Block(a.alloc(BlockStatement {
                span,
                body: self.rewrite_statements(&b.body, ctx)?,
            })),
            Statement::If(i) => Statement::If(a.alloc(IfStatement {
                span,
                test: self.rewrite(i.test, ctx)?,
                consequent: self.rewrite_stmt(i.consequent, ctx)?,
                alternate: if let Some(s) = i.alternate {
                    Some(self.rewrite_stmt(s, ctx)?)
                } else {
                    None
                },
            })),
            other => other,
        })
    }
    fn access(
        &self,
        m: &MemberExpression<'a>,
        ctx: &Context<'a, '_>,
        invoked: bool,
    ) -> Option<Expression<'a>> {
        let span = m.span;
        if let MemberProperty::Private(key) = m.property
            && !ctx.slots.is_empty()
        {
            if m.optional {
                return None;
            }
            let slot = ctx.slot(key.name)?;
            let receiver = self.rewrite(m.object, ctx)?;
            let method = self.field(self.id(slot), if invoked { "bind" } else { "box" });
            let value = self.call(span, method, &[receiver]);
            return Some(if invoked {
                value
            } else {
                self.field(value, "value")
            });
        }
        if matches!(m.object, Expression::Super(_))
            && let Some(home) = ctx.home
        {
            let key = match m.property {
                MemberProperty::Ident(k) => self.string(k.name),
                MemberProperty::Computed(k) => self.rewrite(k, ctx)?,
                _ => return None,
            };
            let receiver = ctx.receiver.unwrap_or(Expression::This(span));
            let get = self.call(span, home, &[key, receiver]);
            return Some(if invoked {
                self.call(span, self.field(get, "bind"), &[receiver])
            } else {
                get
            });
        }
        let property = match m.property {
            MemberProperty::Computed(k) => MemberProperty::Computed(self.rewrite(k, ctx)?),
            other => other,
        };
        Some(Expression::Member(self.arena.alloc(MemberExpression {
            span,
            property,
            object: self.rewrite(m.object, ctx)?,
            optional: m.optional,
        })))
    }

    pub(super) fn rewrite(
        &self,
        e: Expression<'a>,
        ctx: &Context<'a, '_>,
    ) -> Option<Expression<'a>> {
        let a = self.arena;
        let span = e.span();
        let sub = |e| self.rewrite(e, ctx);
        Some(match e {
            Expression::This(_) => ctx.receiver.unwrap_or(e),
            Expression::PrivateIn(p) if !ctx.slots.is_empty() => {
                let slot = self.id(ctx.slot(p.name.name)?);
                self.call(span, self.field(slot, "has"), &[sub(p.right)?])
            }
            Expression::Member(m) => self.access(m, ctx, false)?,
            Expression::Call(c) => {
                let callee = if let Expression::Member(m) = c.callee {
                    self.access(m, ctx, true)?
                } else {
                    sub(c.callee)?
                };
                let mut arguments = AVec::new_in(a);
                for &arg in c.arguments.iter() {
                    arguments.push(sub(arg)?)
                }
                Expression::Call(a.alloc(CallExpression {
                    span,
                    callee,
                    arguments,
                    optional: c.optional,
                }))
            }
            Expression::Assignment(v) => {
                if matches!(v.left,Expression::Member(m) if matches!(m.object,Expression::Super(_)))
                {
                    return None;
                }
                Expression::Assignment(a.alloc(AssignmentExpression {
                    span,
                    operator: v.operator,
                    left: sub(v.left)?,
                    right: sub(v.right)?,
                }))
            }
            Expression::Update(v) => {
                if matches!(v.argument,Expression::Member(m) if matches!(m.object,Expression::Super(_)))
                {
                    return None;
                }
                Expression::Update(a.alloc(UpdateExpression {
                    span,
                    operator: v.operator,
                    argument: sub(v.argument)?,
                    prefix: v.prefix,
                }))
            }
            Expression::Binary(v) => Expression::Binary(a.alloc(BinaryExpression {
                span,
                operator: v.operator,
                left: sub(v.left)?,
                right: sub(v.right)?,
            })),
            Expression::Logical(v) => Expression::Logical(a.alloc(LogicalExpression {
                span,
                operator: v.operator,
                left: sub(v.left)?,
                right: sub(v.right)?,
            })),
            Expression::Conditional(v) => Expression::Conditional(a.alloc(ConditionalExpression {
                span,
                test: sub(v.test)?,
                consequent: sub(v.consequent)?,
                alternate: sub(v.alternate)?,
            })),
            Expression::Unary(v) => Expression::Unary(a.alloc(UnaryExpression {
                span,
                operator: v.operator,
                argument: sub(v.argument)?,
            })),
            Expression::Await(v) => Expression::Await(a.alloc(AwaitExpression {
                span,
                argument: sub(v.argument)?,
            })),
            Expression::Array(v) => {
                let mut elements = AVec::new_in(a);
                for item in v.elements.iter() {
                    elements.push(if let Some(item) = item {
                        Some(sub(*item)?)
                    } else {
                        None
                    })
                }
                Expression::Array(a.alloc(ArrayExpression { span, elements }))
            }
            Expression::Sequence(v) => {
                let mut expressions = AVec::new_in(a);
                for &value in v.expressions.iter() {
                    expressions.push(sub(value)?)
                }
                Expression::Sequence(a.alloc(SequenceExpression { span, expressions }))
            }
            _ => e,
        })
    }
    pub(super) fn home_reader(&mut self, home: Expression<'a>) -> Expression<'a> {
        let helper = self.helper(RuntimeHelper::SuperGet);
        self.call(
            Span::DUMMY,
            self.field(helper, "bind"),
            &[Expression::NullLiteral(Span::DUMMY), home],
        )
    }
}
impl Context<'_, '_> {
    fn slot(&self, name: Atom) -> Option<Ident> {
        self.slots.iter().find(|s| s.0 == name).map(|s| s.1)
    }
}
