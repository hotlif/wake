pub(crate) mod classes;
mod context;
mod properties;
mod rewrite;
mod super_refs;
use crate::{EcmaFeature, FeatureSet};
use bumpalo::Bump;
pub use context::ClassTransform;
pub(crate) use super_refs::object_method_uses_lexical_super;
use wake_common::{Atom, Span};
use wake_ecma_ast::{
    AVec, ArrowBody, ArrowFunction, CallExpression, ClassMember, Expression, FunctionBody, Ident,
    PropertyDefinition, PropertyKey, Statement,
};

/// A private static initializer runs at exactly the position of the source block.
/// Only select this strategy if its output syntax is available.
pub const fn can_lower_static_block(features: FeatureSet) -> bool {
    features.contains(EcmaFeature::ClassStaticBlock)
        && !features.contains(EcmaFeature::PrivateFields)
        && !features.contains(EcmaFeature::ClassFields)
}

pub fn lower_static_block<'a>(
    arena: &'a Bump,
    span: Span,
    body: AVec<'a, Statement<'a>>,
    private_name: Atom,
) -> ClassMember<'a> {
    // The arrow keeps lexical this/super and isolates var declarations in each block.
    let function = arena.alloc(FunctionBody {
        span,
        statements: body,
        strict: true,
    });
    let arrow = arena.alloc(ArrowFunction {
        span,
        params: AVec::new_in(arena),
        body: ArrowBody::Block(function),
        is_async: false,
    });
    let call = arena.alloc(CallExpression {
        span,
        callee: Expression::Arrow(arrow),
        arguments: AVec::new_in(arena),
        optional: false,
    });
    ClassMember::Property(arena.alloc(PropertyDefinition {
        span,
        key: PropertyKey::Private(Ident::new(span, private_name)),
        value: Some(Expression::Call(call)),
        is_static: true,
        computed: false,
        decorators: AVec::new_in(arena),
        accessor: false,
    }))
}
mod fields;
pub use fields::lower_instance_fields;
