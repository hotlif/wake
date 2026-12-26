use crate::member;
use bumpalo::Bump;
use wake_common::{Interner, Span};
use wake_ecma_ast::*;

/// Reuse define semantics for public fields and object literal data keys.
/// Assignment would incorrectly invoke setters on the prototype.
pub(crate) fn define_data<'a>(
    arena: &'a Bump,
    interner: &Interner,
    span: Span,
    target: Expression<'a>,
    key: Expression<'a>,
    value: Expression<'a>,
) -> Expression<'a> {
    let yes = Expression::BooleanLiteral(arena.alloc(BooleanLiteral { span, value: true }));
    let mut properties = AVec::with_capacity_in(4, arena);
    for (name, value) in [
        ("value", value),
        ("enumerable", yes),
        ("configurable", yes),
        ("writable", yes),
    ] {
        properties.push(ObjectMember::Property(arena.alloc(ObjectProperty {
            span,
            key: PropertyKey::Ident(Ident::new(span, interner.intern(name))),
            value,
            kind: PropertyKind::Init,
            computed: false,
            method: false,
            shorthand: false,
            prototype_setter: false,
        })));
    }
    let descriptor = Expression::Object(arena.alloc(ObjectExpression { span, properties }));
    let mut arguments = AVec::with_capacity_in(3, arena);
    arguments.extend_from_slice(&[target, key, descriptor]);
    let object = Expression::Identifier(arena.alloc(Ident::new(span, interner.intern("Object"))));
    let define = member(arena, interner, span, object, "defineProperty");
    Expression::Call(arena.alloc(CallExpression {
        span,
        callee: define,
        arguments,
        optional: false,
    }))
}
