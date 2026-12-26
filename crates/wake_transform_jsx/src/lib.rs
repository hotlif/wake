use bumpalo::Bump;
use wake_common::{Atom, Interner, Span};
use wake_ecma_ast::{AVec, CallExpression, Expression, Ident};

/// AOT DOM automatic JSX runtime selected by the frontend.
///
/// The parser owns JSX grammar and import placement. This type owns the runtime request and
/// binding policy so call construction and injected imports cannot drift apart.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum AutomaticJsxRuntime {
    Production,
    Development,
}

/// One automatic-runtime binding. The parser may replace [`Self::preferred_local`] with a
/// collision-free alias, but the imported name and call role stay transform-owned.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum AutomaticJsxBinding {
    Jsx,
    Jsxs,
    /// Static host tree and instance-local slots, without a JSX key.
    JsxTemplate,
    /// Fixed host structure with named attribute slots and native text fields.
    JsxRecord,
    Fragment,
    JsxDev,
    /// Ordered JSX property groups and spread sources in the AOT DOM runtime.
    MergeProps,
    /// Shared collection computations selected after symbol resolution.
    Derive,
    /// Compiler-owned transport for live custom Hook arguments.
    HookArgs,
}

impl AutomaticJsxBinding {
    pub const fn imported(self) -> &'static str {
        match self {
            Self::Jsx => "jsx",
            Self::Jsxs => "jsxs",
            Self::JsxTemplate => "jsxTemplate",
            Self::JsxRecord => "jsxRecord",
            Self::Fragment => "Fragment",
            Self::JsxDev => "jsxDEV",
            Self::MergeProps => "mergeProps",
            Self::Derive => "derive",
            Self::HookArgs => "hookArgs",
        }
    }

    pub const fn preferred_local(self) -> &'static str {
        match self {
            Self::Jsx => "_jsx",
            Self::Jsxs => "_jsxs",
            Self::JsxTemplate => "_jsxTemplate",
            Self::JsxRecord => "_jsxRecord",
            Self::Fragment => "_Fragment",
            Self::JsxDev => "_jsxDEV",
            Self::MergeProps => "_mergeProps",
            Self::Derive => "_derive",
            Self::HookArgs => "_hookArgs",
        }
    }

    const fn bit(self) -> u16 {
        match self {
            Self::Jsx => 1 << 0,
            Self::Jsxs => 1 << 1,
            Self::Fragment => 1 << 2,
            Self::JsxDev => 1 << 3,
            Self::MergeProps => 1 << 4,
            Self::Derive => 1 << 5,
            Self::JsxTemplate => 1 << 6,
            Self::HookArgs => 1 << 7,
            Self::JsxRecord => 1 << 8,
        }
    }
}

/// Module-local automatic-runtime bindings referenced by parser-produced JSX calls.
///
/// The bit representation stays private so the transform remains the sole owner of binding roles.
/// The parser carries this value only as a derived usage fact and uses it to filter the canonical
/// runtime import order.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct AutomaticJsxUsage(u16);

impl AutomaticJsxUsage {
    pub fn insert(&mut self, binding: AutomaticJsxBinding) {
        self.0 |= binding.bit();
    }

    pub const fn contains(self, binding: AutomaticJsxBinding) -> bool {
        self.0 & binding.bit() != 0
    }

    pub const fn is_empty(self) -> bool {
        self.0 == 0
    }
}

const PRODUCTION_JSX_IMPORTS: [AutomaticJsxBinding; 8] = [
    AutomaticJsxBinding::Jsx,
    AutomaticJsxBinding::Jsxs,
    AutomaticJsxBinding::JsxTemplate,
    AutomaticJsxBinding::JsxRecord,
    AutomaticJsxBinding::Fragment,
    AutomaticJsxBinding::MergeProps,
    AutomaticJsxBinding::Derive,
    AutomaticJsxBinding::HookArgs,
];

const DEVELOPMENT_JSX_IMPORTS: [AutomaticJsxBinding; 5] = [
    AutomaticJsxBinding::JsxDev,
    AutomaticJsxBinding::Fragment,
    AutomaticJsxBinding::MergeProps,
    AutomaticJsxBinding::Derive,
    AutomaticJsxBinding::HookArgs,
];

impl AutomaticJsxRuntime {
    pub fn specifier(self, import_source: &str) -> String {
        let suffix = match self {
            Self::Production => "/jsx-runtime",
            Self::Development => "/jsx-dev-runtime",
        };
        format!("{import_source}{suffix}")
    }

    pub const fn imports(self) -> &'static [AutomaticJsxBinding] {
        match self {
            Self::Production => &PRODUCTION_JSX_IMPORTS,
            Self::Development => &DEVELOPMENT_JSX_IMPORTS,
        }
    }

    /// Iterate used imports in the runtime's canonical order, omitting every unused helper.
    pub fn used_imports(
        self,
        usage: AutomaticJsxUsage,
    ) -> impl Iterator<Item = AutomaticJsxBinding> {
        self.imports()
            .iter()
            .copied()
            .filter(move |binding| usage.contains(*binding))
    }
}

/// Syntax-derived values already prepared by the parser for one automatic-runtime call.
#[derive(Clone, Copy, Debug)]
pub struct AutomaticJsxCall<'a> {
    pub span: Span,
    pub element: Expression<'a>,
    pub props: Expression<'a>,
    pub key: Option<Expression<'a>>,
    pub static_children: bool,
}

/// Runtime-specific values for one call. Development-only source coordinates remain parser-owned,
/// while this enum makes the two runtime ABIs impossible to mix.
#[derive(Clone, Copy, Debug)]
pub enum AutomaticJsxCallKind<'a> {
    Production {
        jsx: Atom,
        jsxs: Atom,
    },
    Template {
        helper: Atom,
    },
    Record {
        helper: Atom,
    },
    Development {
        jsx_dev: Atom,
        source: Expression<'a>,
    },
}

/// Build the final automatic-runtime call in the parser's arena.
///
/// JSX grammar, props construction, source coordinates, runtime aliases, import placement and
/// dependency recording stay with the parser. This function is the sole owner of production/dev
/// argument order and `_jsx` versus `_jsxs` selection. The returned binding role lets the parser
/// record that decision without duplicating it.
pub fn lower_automatic_jsx_call<'a>(
    arena: &'a Bump,
    interner: &Interner,
    kind: AutomaticJsxCallKind<'a>,
    call: AutomaticJsxCall<'a>,
) -> (Expression<'a>, AutomaticJsxBinding) {
    let mut arguments = AVec::with_capacity_in(6, arena);
    arguments.push(call.element);
    arguments.push(call.props);

    let (callee, binding) = match kind {
        AutomaticJsxCallKind::Record { helper } => {
            debug_assert!(call.key.is_none());
            let callee = Expression::Identifier(arena.alloc(Ident::new(call.span, helper)));
            (callee, AutomaticJsxBinding::JsxRecord)
        }
        AutomaticJsxCallKind::Template { helper } => {
            debug_assert!(call.key.is_none());
            let callee = Expression::Identifier(arena.alloc(Ident::new(call.span, helper)));
            (callee, AutomaticJsxBinding::JsxTemplate)
        }
        AutomaticJsxCallKind::Production { jsx, jsxs } => {
            let (callee, binding) = if call.static_children {
                (jsxs, AutomaticJsxBinding::Jsxs)
            } else {
                (jsx, AutomaticJsxBinding::Jsx)
            };
            let callee = Expression::Identifier(arena.alloc(Ident::new(call.span, callee)));
            if let Some(key) = call.key {
                arguments.push(key);
            }
            (callee, binding)
        }
        AutomaticJsxCallKind::Development { jsx_dev, source } => {
            let callee = Expression::Identifier(arena.alloc(Ident::new(call.span, jsx_dev)));
            arguments.push(call.key.unwrap_or_else(|| {
                Expression::Identifier(
                    arena.alloc(Ident::new(Span::DUMMY, interner.intern("undefined"))),
                )
            }));
            arguments.push(Expression::BooleanLiteral(arena.alloc(
                wake_ecma_ast::BooleanLiteral {
                    span: call.span,
                    value: call.static_children,
                },
            )));
            arguments.push(source);
            arguments.push(Expression::This(call.span));
            (callee, AutomaticJsxBinding::JsxDev)
        }
    };

    (
        Expression::Call(arena.alloc(CallExpression {
            span: call.span,
            callee,
            arguments,
            optional: false,
        })),
        binding,
    )
}

use wake_ecma_ast::{JsxElement, MemberExpression, MemberProperty};
use wake_transform::SyntaxTransform;

pub struct Jsx<'a, 's> {
    pub arena: &'a Bump,
    pub interner: &'s Interner,
    pub options: &'s wake_common::ScriptOptions,
}

impl<'a> Jsx<'a, '_> {
    fn reference(&self, span: Span, path: &str) -> Expression<'a> {
        let mut parts = path.split('.');
        let ident = |part: &str| Ident::new(span, self.interner.intern(part));
        let base = Expression::Identifier(self.arena.alloc(ident(parts.next().unwrap())));
        parts.fold(base, |object, part| {
            Expression::Member(self.arena.alloc(MemberExpression {
                span,
                object,
                property: MemberProperty::Ident(ident(part)),
                optional: false,
            }))
        })
    }
}

impl<'a> SyntaxTransform<JsxElement<'a>> for Jsx<'a, '_> {
    type Output = Expression<'a>;
    fn lower(self, element: JsxElement<'a>) -> Self::Output {
        if self.options.jsx == wake_common::JsxMode::Preserve {
            return Expression::Jsx(self.arena.alloc(element));
        }
        let JsxElement {
            span,
            tag,
            props,
            children,
        } = element;
        let tag = if matches!(tag, Expression::NullLiteral(_)) {
            self.reference(
                span,
                self.options.fragment.as_deref().unwrap_or("React.Fragment"),
            )
        } else {
            tag
        };
        let mut arguments = AVec::with_capacity_in(2 + children.len(), self.arena);
        arguments.push(tag);
        arguments.push(props);
        arguments.extend(children);
        let callee = self.reference(
            span,
            self.options
                .factory
                .as_deref()
                .unwrap_or("React.createElement"),
        );
        Expression::Call(self.arena.alloc(CallExpression {
            span,
            callee,
            arguments,
            optional: false,
        }))
    }
}

pub struct Automatic<'a, 's> {
    pub arena: &'a Bump,
    pub interner: &'s Interner,
    pub kind: AutomaticJsxCallKind<'a>,
}
impl<'a> SyntaxTransform<AutomaticJsxCall<'a>> for Automatic<'a, '_> {
    type Output = (Expression<'a>, AutomaticJsxBinding);
    fn lower(self, call: AutomaticJsxCall<'a>) -> Self::Output {
        lower_automatic_jsx_call(self.arena, self.interner, self.kind, call)
    }
}

/// Add the children prop in source order and report whether to call jsxs.
pub fn append_children<'a>(
    arena: &'a Bump,
    span: Span,
    children_name: Atom,
    members: &mut AVec<'a, wake_ecma_ast::ObjectMember<'a>>,
    children: AVec<'a, Expression<'a>>,
) -> bool {
    use wake_ecma_ast::{ArrayExpression, ObjectMember, ObjectProperty, PropertyKey, PropertyKind};
    let use_jsxs = children.len() >= 2;

    if !children.is_empty() {
        let children_value = if children.len() == 1 {
            children[0]
        } else {
            let mut elems = AVec::with_capacity_in(children.len(), arena);
            for c in children.iter() {
                elems.push(Some(*c));
            }
            Expression::Array(arena.alloc(ArrayExpression {
                span,
                elements: elems,
            }))
        };
        let prop = arena.alloc(ObjectProperty {
            span,
            key: PropertyKey::Ident(Ident::new(span, children_name)),
            value: children_value,
            kind: PropertyKind::Init,
            method: false,
            shorthand: false,
            computed: false,
            prototype_setter: false,
        });
        members.push(ObjectMember::Property(prop));
    }

    use_jsxs
}
