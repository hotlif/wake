use wake_ecma_ast::ObjectExpression;

use super::*;

#[test]
fn parenthesized_optional_callee_captures_receiver_and_returns_forwarder() {
    let arena = Bump::new();
    let interner = Interner::new();
    let span = Span::new(0, 12);
    let object = Expression::Identifier(arena.alloc(Ident::new(span, interner.intern("object"))));
    let expression = Expression::Member(arena.alloc(MemberExpression {
        span,
        object,
        property: MemberProperty::Ident(Ident::new(span, interner.intern("method"))),
        optional: true,
    }));
    let mut features = FeatureSet::default();
    features.insert(EcmaFeature::OptionalChaining);
    let lowered = lower_parenthesized_optional_callee(
        &arena,
        &interner,
        None,
        [interner.intern("__function"), interner.intern("__receiver")],
        interner.intern("call"),
        features,
        expression,
    );

    let Expression::Sequence(sequence) = lowered else {
        panic!("callee lowering must capture a value before returning a forwarder")
    };
    assert!(matches!(
        sequence.expressions.first(),
        Some(Expression::Assignment(_))
    ));
    let Some(Expression::Function(forwarder)) = sequence.expressions.last() else {
        panic!("callee lowering must always return a callable forwarder")
    };
    assert!(matches!(
        forwarder.body.and_then(|body| body.statements.first()),
        Some(Statement::Return(_))
    ));
    assert!(!has_optional_chain(lowered));
}

#[test]
fn direct_super_spread_is_preserved_without_class_lowering() {
    let arena = Bump::new();
    let interner = Interner::new();
    let span = Span::new(0, 1);
    let value = Expression::Identifier(arena.alloc(Ident::new(span, interner.intern("arguments"))));
    let mut arguments = AVec::new_in(&arena);
    arguments.push(Expression::Spread(arena.alloc(
        wake_ecma_ast::SpreadElement {
            span,
            argument: value,
        },
    )));
    let call = arena.alloc(CallExpression {
        span,
        callee: Expression::Super(span),
        arguments,
        optional: false,
    });
    let mut features = FeatureSet::default();
    features.insert(EcmaFeature::Spread);

    let lowered = lower_call_spread(
        &arena,
        &interner,
        interner.intern("__spread"),
        None,
        features,
        call,
    );

    let Expression::Call(lowered_call) = lowered else {
        panic!("super spread must remain a call");
    };
    assert!(std::ptr::eq(call, lowered_call));
    assert!(matches!(lowered_call.callee, Expression::Super(_)));
}

#[test]
fn lexical_super_scan_crosses_arrows_but_stops_at_ordinary_functions() {
    let arena = Bump::new();
    let span = Span::new(0, 1);

    let mut nested_statements = AVec::new_in(&arena);
    nested_statements.push(Statement::Return(arena.alloc(ReturnStatement {
        span,
        argument: Some(Expression::Super(span)),
    })));
    let nested = arena.alloc(Function {
        span,
        id: None,
        params: AVec::new_in(&arena),
        body: Some(arena.alloc(FunctionBody {
            span,
            statements: nested_statements,
            strict: false,
        })),
        is_async: false,
        is_generator: false,
    });
    let mut outer_statements = AVec::new_in(&arena);
    outer_statements.push(Statement::FunctionDeclaration(nested));
    let outer = Function {
        span,
        id: None,
        params: AVec::new_in(&arena),
        body: Some(arena.alloc(FunctionBody {
            span,
            statements: outer_statements,
            strict: false,
        })),
        is_async: false,
        is_generator: false,
    };
    assert!(!object_method_uses_lexical_super(&outer));

    let arrow = Expression::Arrow(arena.alloc(ArrowFunction {
        span,
        params: AVec::new_in(&arena),
        body: ArrowBody::Expression(Expression::Super(span)),
        is_async: false,
    }));
    let mut arrow_statements = AVec::new_in(&arena);
    arrow_statements.push(Statement::Expression(arena.alloc(ExpressionStatement {
        span,
        expression: arrow,
    })));
    let outer_with_arrow = Function {
        span,
        id: None,
        params: AVec::new_in(&arena),
        body: Some(arena.alloc(FunctionBody {
            span,
            statements: arrow_statements,
            strict: false,
        })),
        is_async: false,
        is_generator: false,
    };
    assert!(object_method_uses_lexical_super(&outer_with_arrow));
}

#[test]
fn old_and_modern_targets_select_different_passes() {
    let old = TargetEnv::new(vec![BrowserTarget::new("chrome", "49")]);
    assert!(
        old.required_features()
            .contains(EcmaFeature::OptionalChaining)
    );
    assert!(
        old.required_features()
            .contains(EcmaFeature::ExponentiationOperator)
    );

    let modern = TargetEnv::new(vec![BrowserTarget::new("chrome", "120")]);
    assert_eq!(modern.required_features().bits(), 0);
}

#[test]
fn default_baseline_is_explicit_normalized_and_feature_free() {
    let baseline = TargetEnv::baseline();
    assert_eq!(TargetEnv::default(), baseline);
    assert_eq!(
        baseline.targets(),
        [
            BrowserTarget::new("chrome", "120"),
            BrowserTarget::new("edge", "120"),
            BrowserTarget::new("firefox", "121"),
            BrowserTarget::new("ios", "17.2"),
            BrowserTarget::new("safari", "17.2"),
        ]
    );
    assert_eq!(baseline.required_features().bits(), 0);
    assert!(TargetEnv::esnext().targets().is_empty());
    assert_eq!(TargetEnv::esnext(), TargetEnv::modern());

    let expanded = TargetEnv::new(vec![
        BrowserTarget::new("chrome", "121"),
        BrowserTarget::new("chrome", "120"),
        BrowserTarget::new("edge", "121"),
        BrowserTarget::new("edge", "120"),
        BrowserTarget::new("firefox", "122"),
        BrowserTarget::new("firefox", "121"),
        BrowserTarget::new("safari", "17.3"),
        BrowserTarget::new("safari", "17.2"),
        BrowserTarget::new("ios_saf", "17.3"),
        BrowserTarget::new("ios", "17.2"),
    ]);
    assert_eq!(expanded, baseline);
    assert_eq!(expanded.fingerprint(), baseline.fingerprint());
}

#[test]
fn version_ranges_minor_boundaries_and_ios_aliases_are_normalized() {
    assert!(
        BrowserVersion::parse("17.1") < BrowserVersion::parse("17.2"),
        "minor versions must participate in ordering"
    );
    assert_eq!(
        BrowserVersion::parse("17.2-17.3"),
        BrowserVersion::parse("17.2")
    );
    assert_eq!(
        BrowserVersion::parse("17.2.0"),
        BrowserVersion::parse("17.2")
    );
    assert!(BrowserVersion::parse("TP").is_none());
    assert!(BrowserVersion::parse("all").is_none());
    assert!(BrowserVersion::parse("17.x").is_none());

    let ios = TargetEnv::new(vec![BrowserTarget {
        name: " IOS_SAF ".to_string(),
        version: " 17.2 ".to_string(),
    }]);
    assert_eq!(ios.targets(), [BrowserTarget::new("ios", "17.2")]);
    assert_eq!(ios.required_features().bits(), 0);
    let old_ios = TargetEnv::new(vec![BrowserTarget::new("iOS", "13.7")]);
    assert!(
        old_ios
            .required_features()
            .contains(EcmaFeature::OptionalChaining)
    );
}

#[test]
fn for_of_compatibility_uses_precise_version_boundaries() {
    let chrome_50 = TargetEnv::new(vec![BrowserTarget::new("chrome", "50")]);
    let chrome_51 = TargetEnv::new(vec![BrowserTarget::new("chrome", "51")]);
    assert!(chrome_50.required_features().contains(EcmaFeature::ForOf));
    assert!(!chrome_51.required_features().contains(EcmaFeature::ForOf));

    let node_6_4 = TargetEnv::new(vec![BrowserTarget::new("node", "6.4")]);
    let node_6_5 = TargetEnv::new(vec![BrowserTarget::new("node", "6.5")]);
    assert!(node_6_4.required_features().contains(EcmaFeature::ForOf));
    assert!(!node_6_5.required_features().contains(EcmaFeature::ForOf));
}

#[test]
fn for_of_metadata_overrides_and_fingerprint_are_stable() {
    assert_eq!(COMPAT_DATA_VERSION, 3);
    assert_eq!(EcmaFeature::ForOf as u8, 16);
    assert_eq!(EcmaFeature::ALL.len(), 17);
    assert_eq!(EcmaFeature::ForOf.babel_plugin(), "transform-for-of");
    assert_eq!(
        EcmaFeature::from_babel_plugin("@babel/plugin-transform-for-of"),
        Some(EcmaFeature::ForOf)
    );
    assert_eq!(
        EcmaFeature::from_babel_plugin("plugin-transform-for-of"),
        Some(EcmaFeature::ForOf)
    );

    let mut env = TargetEnv::modern();
    let baseline_fingerprint = env.fingerprint();
    env.apply_overrides(
        ["@babel/plugin-transform-for-of"],
        std::iter::empty::<&str>(),
    )
    .unwrap();
    assert_eq!(env.required_features().bits(), 1_u64 << 16);
    assert_ne!(env.fingerprint(), baseline_fingerprint);

    env.apply_overrides(std::iter::empty::<&str>(), ["plugin-transform-for-of"])
        .unwrap();
    assert_eq!(env.required_features().bits(), 0);
    assert_eq!(env.fingerprint(), baseline_fingerprint);
}

#[test]
fn normalization_makes_fingerprint_order_independent() {
    let a = TargetEnv::new(vec![
        BrowserTarget::new("firefox", "120"),
        BrowserTarget::new("chrome", "120"),
    ]);
    let b = TargetEnv::new(vec![
        BrowserTarget::new("chrome", "120"),
        BrowserTarget::new("firefox", "120"),
        BrowserTarget::new("chrome", "120"),
    ]);
    assert_eq!(a, b);
    assert_eq!(a.fingerprint(), b.fingerprint());

    let range_first = TargetEnv::new(vec![
        BrowserTarget::new("safari", "17.2-17.3"),
        BrowserTarget::new("safari", "17.2"),
    ]);
    let exact_first = TargetEnv::new(vec![
        BrowserTarget::new("safari", "17.2"),
        BrowserTarget::new("safari", "17.2-17.3"),
    ]);
    assert_eq!(range_first, exact_first);
    assert_eq!(
        range_first.targets(),
        [BrowserTarget::new("safari", "17.2")]
    );
}

#[test]
fn unknown_targets_are_conservative() {
    let env = TargetEnv::new(vec![BrowserTarget::new("unknown", "999")]);
    assert_eq!(
        env.required_features().iter().count(),
        EcmaFeature::ALL.len()
    );

    let unknown_version = TargetEnv::new(vec![
        BrowserTarget::new("safari", "17.2"),
        BrowserTarget::new("safari", "TP"),
    ]);
    assert_eq!(
        unknown_version.required_features().iter().count(),
        EcmaFeature::ALL.len(),
        "an unparseable same-family target must not be hidden by a known numeric floor"
    );
}

#[test]
fn typescript_and_aot_dom_options_participate_in_fingerprint() {
    let base = TransformOptions::default();
    let mut ts = base.clone();
    ts.typescript.enabled = true;
    let mut aot_dom = base.clone();
    aot_dom.aot_dom.enabled = true;
    aot_dom.aot_dom.import_source = "@example/jsx".to_string();
    assert_ne!(base.fingerprint(), ts.fingerprint());
    assert_ne!(base.fingerprint(), aot_dom.fingerprint());
}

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

#[test]
fn include_and_exclude_override_target_detection() {
    let mut env = TargetEnv::new(vec![BrowserTarget::new("chrome", "120")]);
    env.apply_overrides(
        ["transform-arrow-functions"],
        ["transform-template-literals"],
    )
    .unwrap();
    assert!(env.required_features().contains(EcmaFeature::ArrowFunction));
    assert!(
        !env.required_features()
            .contains(EcmaFeature::TemplateLiteral)
    );
    assert!(
        env.apply_overrides(["does-not-exist"], std::iter::empty::<&str>())
            .is_err()
    );
}
