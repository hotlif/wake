//! Structural traversal of the runtime Program tree. Distinct from `Visit`:
//! property names, labels and import attributes are data, not variable reads.
//! Field lists below are checked exhaustively by Rust. No wildcard fields can
//! silently escape copying, comparison or fingerprinting.

use crate::*;
use wake_common::JsAtom;

/// Conservative dependencies of a field. Location metadata is still copied and
/// visited, but only a consumer of source positions needs to compare its spans.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FieldRole {
    /// Contributes to syntax, emitted code and potentially diagnostics.
    Structure,
    /// Contributes to locations, mappings and diagnostic ranges.
    Position,
}

/// Preorder traversal. List lengths, variant tags and scalar values are
/// distinct words in schema order. Atom words require the owning interner.
pub trait FieldVisitor {
    fn field(&mut self, _node: &'static str, _field: &'static str, _role: FieldRole) {}
    fn position(&mut self, _span: Span) {}
    fn word(&mut self, _value: u64) {}
}

pub fn visit_fields(program: &Program<'_>, visitor: &mut impl FieldVisitor) {
    program.walk(visitor);
}

/// Span-independent equality within the same interner. No hashes are compared.
pub fn structurally_equal(left: &Program<'_>, right: &Program<'_>) -> bool {
    left.same(right)
}

pub(crate) trait Shape {
    type Copied<'a>: 'a;
    const ROLE: FieldRole = FieldRole::Structure;
    fn copy_to<'a>(&self, arena: &'a Bump) -> Self::Copied<'a>;
    fn same(&self, other: &Self) -> bool;
    fn walk(&self, visitor: &mut impl FieldVisitor);

    #[inline]
    fn visit_field(&self, visitor: &mut impl FieldVisitor, ty: &'static str, name: &'static str) {
        visitor.field(ty, name, Self::ROLE);
        self.walk(visitor);
    }
}

impl Shape for Span {
    type Copied<'a> = Self;
    const ROLE: FieldRole = FieldRole::Position;
    fn copy_to(&self, _: &Bump) -> Self {
        *self
    }
    fn same(&self, _: &Self) -> bool {
        true
    }
    fn walk(&self, visitor: &mut impl FieldVisitor) {
        visitor.position(*self);
    }
}

macro_rules! scalar {
    ($ty:ty, $word:expr) => {
        impl Shape for $ty {
            type Copied<'a> = Self;
            fn copy_to(&self, _: &Bump) -> Self { *self }
            fn same(&self, other: &Self) -> bool { $word(*self) == $word(*other) }
            fn walk(&self, visitor: &mut impl FieldVisitor) { visitor.word($word(*self)); }
        }
    };
    ($($ty:ty),+ $(,)?) => { $(scalar!($ty, |v: $ty| v as u64);)+ };
}

scalar!(Atom, |v: Atom| v.as_u32() as u64);
scalar!(JsAtom, |v: JsAtom| v.as_u32() as u64);
scalar!(f64, f64::to_bits);
scalar!(
    u8,
    bool,
    SourceType,
    UnaryOperator,
    UpdateOperator,
    BinaryOperator,
    LogicalOperator,
    AssignmentOperator,
    PropertyKind,
    MethodKind,
    VarKind,
    AttributesKeyword
);

impl<T: Shape> Shape for &T {
    type Copied<'a> = &'a T::Copied<'a>;
    fn copy_to<'a>(&self, arena: &'a Bump) -> Self::Copied<'a> {
        arena.alloc(T::copy_to(self, arena))
    }
    fn same(&self, other: &Self) -> bool {
        T::same(self, other)
    }
    fn walk(&self, visitor: &mut impl FieldVisitor) {
        T::walk(self, visitor);
    }
}

impl<T: Shape> Shape for Option<T> {
    type Copied<'a> = Option<T::Copied<'a>>;
    fn copy_to<'a>(&self, arena: &'a Bump) -> Self::Copied<'a> {
        self.as_ref().map(|v| v.copy_to(arena))
    }
    fn same(&self, other: &Self) -> bool {
        match (self, other) {
            (Some(a), Some(b)) => a.same(b),
            (None, None) => true,
            _ => false,
        }
    }
    fn walk(&self, visitor: &mut impl FieldVisitor) {
        visitor.word(self.is_some() as u64);
        if let Some(v) = self {
            v.walk(visitor);
        }
    }
}

macro_rules! sequence {
    () => {
        fn same(&self, other: &Self) -> bool {
            self.len() == other.len() && self.iter().zip(other.iter()).all(|(a, b)| a.same(b))
        }
        fn walk(&self, visitor: &mut impl FieldVisitor) {
            visitor.word(self.len() as u64);
            for v in self.iter() {
                v.walk(visitor);
            }
        }
    };
}
impl<T: Shape> Shape for AVec<'_, T> {
    type Copied<'a> = AVec<'a, T::Copied<'a>>;
    fn copy_to<'a>(&self, arena: &'a Bump) -> Self::Copied<'a> {
        let mut out = AVec::with_capacity_in(self.len(), arena);
        out.extend(self.iter().map(|v| v.copy_to(arena)));
        out
    }
    sequence!();
}
impl<T: Shape> Shape for &[T] {
    type Copied<'a> = &'a [T::Copied<'a>];
    fn copy_to<'a>(&self, arena: &'a Bump) -> Self::Copied<'a> {
        arena.alloc_slice_fill_iter(self.iter().map(|v| v.copy_to(arena)))
    }
    sequence!();
}

macro_rules! rebound {
    ($name:ident, $_from:lifetime, $to:lifetime) => { $name<$to> };
    ($name:ident, , $to:lifetime) => { $name };
}

macro_rules! record {
    ($name:ident $(<$lt:lifetime>)? { $($field:ident),+ $(,)? }) => {
        impl Shape for $name $(<$lt>)? {
            type Copied<'a> = rebound!($name, $($lt)?, 'a);
            fn copy_to<'a>(&self, arena: &'a Bump) -> Self::Copied<'a> {
                $name { $($field: Shape::copy_to(&self.$field, arena)),+ }
            }
            fn same(&self, other: &Self) -> bool {
                $(Shape::same(&self.$field, &other.$field))&&+
            }
            fn walk(&self, visitor: &mut impl FieldVisitor) {
                let Self { $($field),+ } = self;
                $($field.visit_field(visitor, stringify!($name), stringify!($field));)+
            }
        }
    };
}

macro_rules! variants {
    ($name:ident $(<$lt:lifetime>)? { $($variant:ident),+ $(,)? }) => {
        impl Shape for $name $(<$lt>)? {
            type Copied<'a> = rebound!($name, $($lt)?, 'a);
            fn copy_to<'a>(&self, arena: &'a Bump) -> Self::Copied<'a> {
                match self { $(Self::$variant(value) => $name::$variant(value.copy_to(arena))),+ }
            }
            fn same(&self, other: &Self) -> bool {
                match (self, other) {
                    $((Self::$variant(a), Self::$variant(b)) => a.same(b),)+
                    _ => false,
                }
            }
            fn walk(&self, visitor: &mut impl FieldVisitor) {
                enum Tag { $($variant),+ }
                match self {
                    $(Self::$variant(value) => {
                        visitor.word(Tag::$variant as u64);
                        value.visit_field(visitor, stringify!($name), stringify!($variant));
                    }),+
                }
            }
        }
    };
}

// The only sum type with named variant fields. Project both operands through
// the same exhaustive view, retaining the different default/namespace tags.
struct SpecifierFields {
    tag: u8,
    span: Span,
    imported: Option<ModuleExportName>,
    local: Ident,
}

record!(SpecifierFields {
    tag,
    span,
    imported,
    local
});

fn fields(spec: ImportSpecifier) -> SpecifierFields {
    let (tag, span, imported, local) = match spec {
        ImportSpecifier::Named {
            span,
            imported,
            local,
        } => (0, span, Some(imported), local),
        ImportSpecifier::Default { span, local } => (1, span, None, local),
        ImportSpecifier::Namespace { span, local } => (2, span, None, local),
    };
    SpecifierFields {
        tag,
        span,
        imported,
        local,
    }
}

impl Shape for ImportSpecifier {
    type Copied<'a> = Self;
    fn copy_to(&self, _: &Bump) -> Self {
        *self
    }
    fn same(&self, other: &Self) -> bool {
        fields(*self).same(&fields(*other))
    }
    fn walk(&self, visitor: &mut impl FieldVisitor) {
        fields(*self).walk(visitor);
    }
}

// lib.rs
record!(Program<'_> { span, source_type, body, strict, spread_helper, object_spread_helper, for_of_helper });
record!(Ident { span, name });

// literal.rs
record!(NumberLiteral { span, value });
record!(StringLiteral { span, value });
record!(BooleanLiteral { span, value });
record!(BigIntLiteral { span, raw });
record!(RegExpLiteral {
    span,
    pattern,
    flags
});
record!(TemplateLiteral<'_> { span, quasis, expressions });
record!(TemplateElement {
    span,
    cooked,
    raw,
    tail
});

// expr.rs
variants!(Expression<'_> {
    NumberLiteral, StringLiteral, BooleanLiteral, NullLiteral, BigIntLiteral, RegExpLiteral,
    TemplateLiteral, Identifier, This, Super, MetaProperty, Array, Object, Function, Arrow,
    Class, Unary, Update, Binary, PrivateIn, Logical, Assignment, Conditional, Jsx, Call,
    New, Member, Sequence, TaggedTemplate, Spread, Await, Yield, Import,
});
record!(UnaryExpression<'_> { span, operator, argument });
record!(UpdateExpression<'_> { span, operator, prefix, argument });
record!(BinaryExpression<'_> { span, operator, left, right });
record!(PrivateInExpression<'_> { span, name, right });
record!(LogicalExpression<'_> { span, operator, left, right });
record!(AssignmentExpression<'_> { span, operator, left, right });
record!(ConditionalExpression<'_> { span, test, consequent, alternate });
record!(CallExpression<'_> { span, callee, arguments, optional });
record!(NewExpression<'_> { span, callee, arguments });
record!(MemberExpression<'_> { span, object, property, optional });
variants!(MemberProperty<'_> { Ident, Computed, Private });
record!(SequenceExpression<'_> { span, expressions });
record!(TaggedTemplateExpression<'_> { span, tag, quasi });
record!(SpreadElement<'_> { span, argument });
record!(AwaitExpression<'_> { span, argument });
record!(YieldExpression<'_> { span, argument, delegate });
record!(ImportExpression<'_> { span, source, options });
record!(MetaProperty {
    span,
    meta,
    property
});
record!(ArrayExpression<'_> { span, elements });
record!(ObjectExpression<'_> { span, properties });
variants!(ObjectMember<'_> { Property, Spread });
record!(ObjectProperty<'_> { span, key, value, kind, method, shorthand, computed, prototype_setter });
variants!(PropertyKey<'_> { Ident, String, Number, Computed, Private });
record!(Function<'_> { span, id, params, body, is_async, is_generator });
record!(FunctionBody<'_> { span, statements, strict });
record!(ArrowFunction<'_> { span, params, body, is_async });
variants!(ArrowBody<'_> { Block, Expression });
record!(Class<'_> { span, id, super_class, body, decorators });
variants!(ClassMember<'_> { Method, Property, StaticBlock });
record!(MethodDefinition<'_> { span, key, value, kind, is_static, computed, decorators });
record!(PropertyDefinition<'_> { span, key, value, is_static, computed, decorators, accessor });
record!(StaticBlock<'_> { span, body });
record!(JsxElement<'_> { span, tag, props, children });

// stmt.rs
variants!(Statement<'_> {
    VariableDeclaration, FunctionDeclaration, ClassDeclaration, Block, Empty, Expression,
    If, For, ForIn, ForOf, While, DoWhile, Switch, Return, Break, Continue, Throw, Try,
    Labeled, With, Debugger, Import, ExportNamed, ExportDefault, ExportAll,
});
record!(VariableDeclaration<'_> { span, kind, declarations });
record!(VariableDeclarator<'_> { span, id, init });
record!(ExpressionStatement<'_> { span, expression });
record!(BlockStatement<'_> { span, body });
record!(IfStatement<'_> { span, test, consequent, alternate });
variants!(ForInit<'_> { Variable, Expression });
variants!(ForLeft<'_> { Variable, Target });
record!(ForStatement<'_> { span, init, test, update, body });
record!(ForInStatement<'_> { span, left, right, body });
record!(ForOfStatement<'_> { span, left, right, body, is_await });
record!(WhileStatement<'_> { span, test, body });
record!(DoWhileStatement<'_> { span, body, test });
record!(SwitchStatement<'_> { span, discriminant, cases });
record!(SwitchCase<'_> { span, test, consequent });
record!(ReturnStatement<'_> { span, argument });
record!(BreakStatement { span, label });
record!(ContinueStatement { span, label });
record!(ThrowStatement<'_> { span, argument });
record!(TryStatement<'_> { span, block, handler, finalizer });
record!(CatchClause<'_> { span, param, body });
record!(LabeledStatement<'_> { span, label, body });
record!(WithStatement<'_> { span, object, body });

// pattern.rs
variants!(Pattern<'_> { Ident, Array, Object, Assignment, Rest });
record!(ArrayPattern<'_> { span, elements });
record!(ObjectPattern<'_> { span, properties, rest });
record!(ObjectPatternProperty<'_> { span, key, value, shorthand, computed });
record!(AssignmentPattern<'_> { span, left, right });
record!(RestElement<'_> { span, argument });

// module.rs
variants!(ModuleExportName { Ident, String });
variants!(ImportAttributeKey { Ident, String });
record!(ImportAttribute { span, key, value });
record!(ImportAttributes<'_> { span, keyword, items });
record!(ImportDeclaration<'_> { span, specifiers, source, attributes });
record!(ExportNamedDeclaration<'_> { span, declaration, specifiers, source, attributes });
record!(ExportSpecifier {
    span,
    local,
    exported
});
record!(ExportDefaultDeclaration<'_> { span, declaration });
variants!(ExportDefaultKind<'_> { Function, Class, Expression });
record!(ExportAllDeclaration<'_> { span, exported, source, attributes });

#[cfg(test)]
mod tests {
    use super::*;
    use wake_common::Interner;

    #[derive(Default)]
    struct Inventory {
        fields: Vec<(&'static str, &'static str, FieldRole)>,
        spans: Vec<Span>,
    }

    impl FieldVisitor for Inventory {
        fn field(&mut self, node: &'static str, name: &'static str, role: FieldRole) {
            self.fields.push((node, name, role));
        }
        fn position(&mut self, span: Span) {
            self.spans.push(span);
        }
    }

    #[test]
    fn traversal_copy_and_equality_agree_on_location_only_edits() {
        let interner = Interner::new();
        let tree = ModuleAst::build_sample(&interner, 3);
        let moved = ModuleAst::from_builder(|arena| {
            let mut tree = build_sample(arena, &interner, 3);
            tree.span = Span::new(13, 16);
            tree
        });
        let changed = ModuleAst::build_sample(&interner, 4);
        let copy = tree.with_ast(clone_program_owned);
        let fields = |tree: &ModuleAst| {
            let mut inventory = Inventory::default();
            tree.with_ast(|program| visit_fields(program, &mut inventory));
            inventory
        };
        let inventory = fields(&tree);
        assert!(
            inventory
                .fields
                .contains(&("BinaryExpression", "operator", FieldRole::Structure))
        );
        assert!(
            inventory
                .fields
                .contains(&("BinaryExpression", "span", FieldRole::Position))
        );
        assert_eq!(fields(&copy).spans, inventory.spans);
        assert_ne!(fields(&moved).spans, inventory.spans);
        assert_eq!(tree.structure_hash(), moved.structure_hash());
        tree.with_ast(|a| {
            moved.with_ast(|b| assert!(structurally_equal(a, b)));
            copy.with_ast(|b| assert!(structurally_equal(a, b)));
            changed.with_ast(|b| assert!(!structurally_equal(a, b)));
        });
    }

    #[test]
    fn equal_length_lists_retain_hole_positions_and_numeric_bits() {
        let arena = Bump::new();
        let number = |value| {
            Expression::NumberLiteral(&*arena.alloc(NumberLiteral {
                span: Span::DUMMY,
                value,
            }))
        };
        let mut elements = AVec::new_in(&arena);
        elements.extend([Some(number(0.0)), None]);
        let mut other = elements.copy_to(&arena);
        assert!(elements.same(&other));
        other.swap(0, 1);
        assert!(!elements.same(&other));
        other.swap(0, 1);
        other[0] = Some(number(-0.0));
        assert!(!elements.same(&other));
    }
}
