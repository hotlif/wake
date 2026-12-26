use bumpalo::Bump;
use wake_common::{Interner, Span};
use wake_ecma_ast::*;
use wake_transform_jsx::*;
#[test]
fn automatic_jsx_runtime_policy_owns_requests_and_import_bindings() {
    assert_eq!(
        AutomaticJsxRuntime::Production.specifier("@crab-dev/aot-dom"),
        "@crab-dev/aot-dom/jsx-runtime"
    );
    assert_eq!(
        AutomaticJsxRuntime::Development.specifier("@example/jsx"),
        "@example/jsx/jsx-dev-runtime"
    );
    assert_eq!(
        AutomaticJsxRuntime::Production
            .imports()
            .iter()
            .map(|binding| (*binding, binding.imported(), binding.preferred_local()))
            .collect::<Vec<_>>(),
        vec![
            (AutomaticJsxBinding::Jsx, "jsx", "_jsx"),
            (AutomaticJsxBinding::Jsxs, "jsxs", "_jsxs"),
            (
                AutomaticJsxBinding::JsxTemplate,
                "jsxTemplate",
                "_jsxTemplate"
            ),
            (AutomaticJsxBinding::JsxRecord, "jsxRecord", "_jsxRecord"),
            (AutomaticJsxBinding::Fragment, "Fragment", "_Fragment"),
            (AutomaticJsxBinding::MergeProps, "mergeProps", "_mergeProps"),
            (AutomaticJsxBinding::Derive, "derive", "_derive"),
            (AutomaticJsxBinding::HookArgs, "hookArgs", "_hookArgs"),
        ]
    );
    assert_eq!(
        AutomaticJsxRuntime::Development
            .imports()
            .iter()
            .map(|binding| (*binding, binding.imported(), binding.preferred_local()))
            .collect::<Vec<_>>(),
        vec![
            (AutomaticJsxBinding::JsxDev, "jsxDEV", "_jsxDEV"),
            (AutomaticJsxBinding::Fragment, "Fragment", "_Fragment"),
            (AutomaticJsxBinding::MergeProps, "mergeProps", "_mergeProps"),
            (AutomaticJsxBinding::Derive, "derive", "_derive"),
            (AutomaticJsxBinding::HookArgs, "hookArgs", "_hookArgs"),
        ]
    );
}

#[test]
fn automatic_jsx_usage_filters_runtime_imports_in_canonical_order() {
    let mut production = AutomaticJsxUsage::default();
    assert!(production.is_empty());
    production.insert(AutomaticJsxBinding::Fragment);
    production.insert(AutomaticJsxBinding::Jsxs);
    assert_eq!(
        AutomaticJsxRuntime::Production
            .used_imports(production)
            .collect::<Vec<_>>(),
        vec![AutomaticJsxBinding::Jsxs, AutomaticJsxBinding::Fragment]
    );
    assert!(production.contains(AutomaticJsxBinding::Jsxs));
    assert!(!production.contains(AutomaticJsxBinding::Jsx));

    let mut development = AutomaticJsxUsage::default();
    development.insert(AutomaticJsxBinding::Fragment);
    development.insert(AutomaticJsxBinding::JsxDev);
    assert_eq!(
        AutomaticJsxRuntime::Development
            .used_imports(development)
            .collect::<Vec<_>>(),
        vec![AutomaticJsxBinding::JsxDev, AutomaticJsxBinding::Fragment,]
    );
}

#[test]
fn automatic_jsx_final_call_builder_owns_production_and_development_abi() {
    let arena = Bump::new();
    let interner = Interner::new();
    let span = Span::new(4, 20);
    let element =
        Expression::Identifier(arena.alloc(Ident::new(span, interner.intern("Component"))));
    let props = Expression::Object(arena.alloc(ObjectExpression {
        span,
        properties: AVec::new_in(&arena),
    }));
    let key_atom = interner.intern("key");
    let key = Expression::Identifier(arena.alloc(Ident::new(span, key_atom)));
    let jsx = interner.intern("_jsx");
    let jsxs = interner.intern("_jsxs");
    let (production, production_binding) = lower_automatic_jsx_call(
        &arena,
        &interner,
        AutomaticJsxCallKind::Production { jsx, jsxs },
        AutomaticJsxCall {
            span,
            element,
            props,
            key: Some(key),
            static_children: true,
        },
    );
    let Expression::Call(production) = production else {
        panic!("production JSX lowering must return a call")
    };
    assert_eq!(production_binding, AutomaticJsxBinding::Jsxs);
    assert!(
        matches!(production.callee, Expression::Identifier(id) if id.name == jsxs),
        "multiple children select jsxs"
    );
    assert_eq!(production.arguments.len(), 3);
    assert!(matches!(production.arguments[2], Expression::Identifier(id) if id.name == key_atom));

    let jsx_dev = interner.intern("_jsxDEV");
    let source = Expression::StringLiteral(arena.alloc(StringLiteral {
        span,
        value: interner.intern_js("source"),
    }));
    let (development, development_binding) = lower_automatic_jsx_call(
        &arena,
        &interner,
        AutomaticJsxCallKind::Development { jsx_dev, source },
        AutomaticJsxCall {
            span,
            element,
            props,
            key: None,
            static_children: false,
        },
    );
    let Expression::Call(development) = development else {
        panic!("development JSX lowering must return a call")
    };
    assert_eq!(development_binding, AutomaticJsxBinding::JsxDev);
    assert!(matches!(
        development.callee,
        Expression::Identifier(id) if id.name == jsx_dev
    ));
    assert_eq!(development.arguments.len(), 6);
    assert!(
        matches!(development.arguments[2], Expression::Identifier(id) if id.name == interner.intern("undefined"))
    );
    assert!(matches!(
        development.arguments[3],
        Expression::BooleanLiteral(value) if !value.value
    ));
    assert!(matches!(
        development.arguments[4],
        Expression::StringLiteral(_)
    ));
    assert!(matches!(development.arguments[5], Expression::This(value) if value == span));
}
