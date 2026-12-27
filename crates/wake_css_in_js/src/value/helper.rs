//! Owned, bounded expressions can cross module/arena boundaries without executing JS.
use super::*;

#[derive(Debug, PartialEq)]
pub struct Helper {
    defaults: Vec<Option<Expr>>,
    body: Expr,
    fingerprint: u64,
}

impl std::hash::Hash for Helper {
    fn hash<H: std::hash::Hasher>(&self, state: &mut H) {
        self.fingerprint.hash(state);
    }
}

#[derive(Debug, PartialEq, Hash)]
enum Expr {
    Arg(usize),
    Literal(StaticValue),
    Member(Box<Self>, String),
    Template(Vec<String>, Vec<Self>),
    Binary(Op, Box<Self>, Box<Self>),
    Branch(Box<Self>, Box<Self>, Box<Self>),
    Call(Arc<Helper>, Vec<Self>),
}

#[derive(Debug, PartialEq)]
struct Op(BinaryOperator);
impl std::hash::Hash for Op {
    fn hash<H: std::hash::Hasher>(&self, state: &mut H) {
        self.0.as_str().hash(state);
    }
}

pub(super) fn returned<'a>(body: &FunctionBody<'a>) -> Option<Expression<'a>> {
    match body.statements.as_slice() {
        [Statement::Return(r)] => r.argument,
        _ => None,
    }
}

impl Helper {
    pub fn arity(&self) -> usize {
        self.defaults.len()
    }

    pub(super) fn compile(
        params: &[Pattern],
        body: Expression,
        ctx: &EvalCtx,
    ) -> Option<StaticValue> {
        use std::hash::{Hash, Hasher};
        let names = params
            .iter()
            .map(|param| {
                let pattern = match param {
                    Pattern::Assignment(a) => &a.left,
                    other => other,
                };
                let Pattern::Ident(id) = pattern else {
                    return None;
                };
                Some(ctx.interner.resolve(id.name))
            })
            .collect::<Option<Vec<_>>>()?;
        // Resolve every parameter before compiling defaults. A later parameter
        // shadows an outer constant even though its value is not available yet.
        let mut defaults = Vec::with_capacity(params.len());
        for param in params {
            defaults.push(match param {
                Pattern::Assignment(a) => Some(Expr::compile(&a.right, &names, ctx, 0)?),
                _ => None,
            });
        }
        let body = Expr::compile(&body, &names, ctx, 0)?;
        let mut hash = std::collections::hash_map::DefaultHasher::new();
        (&defaults, &body).hash(&mut hash);
        Some(StaticValue::Helper(Arc::new(Self {
            defaults,
            body,
            fingerprint: hash.finish(),
        })))
    }

    pub(super) fn call(&self, args: Vec<StaticValue>) -> Option<StaticValue> {
        self.invoke(args, 0, &mut 4096)
    }

    fn invoke(
        &self,
        mut args: Vec<StaticValue>,
        depth: usize,
        steps: &mut usize,
    ) -> Option<StaticValue> {
        args.resize(self.defaults.len(), StaticValue::Undefined);
        for (i, default) in self.defaults.iter().enumerate() {
            if matches!(args[i], StaticValue::Undefined)
                && let Some(expr) = default
            {
                args[i] = expr.eval(&args[..i], depth, steps)?;
            }
        }
        self.body.eval(&args, depth, steps)
    }
}

impl Expr {
    fn compile(e: &Expression, names: &[String], ctx: &EvalCtx, depth: usize) -> Option<Self> {
        if depth >= 64 {
            return None;
        }
        let child = |x: &Expression| Self::compile(x, names, ctx, depth + 1);
        let boxed = |x: &Expression| child(x).map(Box::new);
        Some(match e {
            Expression::Identifier(id) => {
                let name = ctx.interner.resolve(id.name);
                if let Some(i) = names.iter().position(|n| *n == name) {
                    Self::Arg(i)
                } else {
                    Self::Literal(ctx.lookup(&name)?.clone())
                }
            }
            Expression::StringLiteral(_)
            | Expression::NumberLiteral(_)
            | Expression::BooleanLiteral(_)
            | Expression::NullLiteral(_) => Self::Literal(eval(e, ctx)?),
            Expression::TemplateLiteral(t) => Self::Template(
                t.quasis
                    .iter()
                    .map(|q| cooked_text(q, ctx.interner))
                    .collect::<Option<_>>()?,
                t.expressions.iter().map(child).collect::<Option<_>>()?,
            ),
            Expression::Binary(b) => {
                Self::Binary(Op(b.operator), boxed(&b.left)?, boxed(&b.right)?)
            }
            Expression::Conditional(c) => {
                Self::Branch(boxed(&c.test)?, boxed(&c.consequent)?, boxed(&c.alternate)?)
            }
            Expression::Member(m) if !m.optional => {
                let MemberProperty::Ident(id) = m.property else {
                    return None;
                };
                Self::Member(boxed(&m.object)?, ctx.interner.resolve(id.name))
            }
            Expression::Call(c) if !c.optional => {
                let Self::Literal(StaticValue::Helper(f)) = child(&c.callee)? else {
                    return None;
                };
                Self::Call(f, c.arguments.iter().map(child).collect::<Option<_>>()?)
            }
            _ => return None,
        })
    }

    fn eval(&self, args: &[StaticValue], depth: usize, steps: &mut usize) -> Option<StaticValue> {
        if depth >= 64 {
            return None;
        }
        *steps = steps.checked_sub(1)?;
        let mut child = |x: &Self| x.eval(args, depth + 1, steps);
        let value = match self {
            Self::Arg(i) => args.get(*i)?.clone(),
            Self::Literal(v) => v.clone(),
            Self::Member(obj, key) => child(obj)?.get(key)?.clone(),
            Self::Binary(op, l, r) => binary(op.0, child(l)?, child(r)?)?,
            Self::Branch(test, yes, no) => match child(test)? {
                StaticValue::Bool(b) => child(if b { yes } else { no })?,
                _ => return None,
            },
            Self::Template(parts, exprs) => {
                let mut text = String::new();
                for (i, part) in parts.iter().enumerate() {
                    text.push_str(part);
                    if let Some(e) = exprs.get(i) {
                        text.push_str(&child(e)?.to_css_text()?);
                    }
                    if text.len() > 65536 {
                        return None;
                    }
                }
                StaticValue::Str(text)
            }
            Self::Call(f, params) => {
                let values = params.iter().map(child).collect::<Option<_>>()?;
                f.invoke(values, depth + 1, steps)?
            }
        };
        if matches!(&value,StaticValue::Str(s) if s.len()>65536) {
            return None;
        }
        Some(value)
    }
}
