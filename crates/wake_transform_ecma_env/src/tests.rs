use bumpalo::Bump;
use wake_browserslist::BrowserVersion;
use wake_common::{Interner, Span};
use wake_ecma_ast::*;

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
    assert!(old.required_features().contains(EcmaFeature::ClassFields));

    let modern = TargetEnv::new(vec![BrowserTarget::new("chrome", "120")]);
    assert!(!modern.required_features().needs_scope_lowering());
    assert!(
        modern
            .required_features()
            .contains(EcmaFeature::ExplicitResourceManagement)
    );
}

#[test]
fn default_baseline_preserves_the_scope_fast_path() {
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
    assert!(!baseline.required_features().needs_scope_lowering());
    assert!(
        baseline
            .required_features()
            .contains(EcmaFeature::ExplicitResourceManagement)
    );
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
    assert!(!ios.required_features().needs_scope_lowering());
    assert!(
        ios.required_features()
            .contains(EcmaFeature::ExplicitResourceManagement)
    );
    let old_ios = TargetEnv::new(vec![BrowserTarget::new("iOS", "13.3")]);
    assert!(
        old_ios
            .required_features()
            .contains(EcmaFeature::OptionalChaining)
    );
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
fn include_and_exclude_override_target_detection() {
    let mut env = TargetEnv::new(vec![BrowserTarget::new("chrome", "120")]);
    env.apply_overrides(
        ["transform-optional-chaining"],
        ["transform-explicit-resource-management"],
    )
    .unwrap();
    assert!(
        env.required_features()
            .contains(EcmaFeature::OptionalChaining)
    );
    assert!(
        !env.required_features()
            .contains(EcmaFeature::ExplicitResourceManagement)
    );
    assert!(
        env.apply_overrides(["does-not-exist"], std::iter::empty::<&str>())
            .is_err()
    );
}

#[test]
fn invalid_override_keeps_original_plan() {
    let mut env = TargetEnv::esnext();
    let original = env.clone();
    assert!(
        env.apply_overrides(["transform-optional-chaining"], ["invalid"])
            .is_err()
    );
    assert_eq!(env, original);
}

#[test]
fn node_static_blocks_start_at_16_11() {
    for (version, expected) in [("16.10", true), ("16.11", false)] {
        let env = TargetEnv::new(vec![BrowserTarget::new("node", version)]);
        assert_eq!(
            env.required_features()
                .contains(EcmaFeature::ClassStaticBlock),
            expected
        );
    }
}

#[test]
fn webkit_minor_releases_enable_syntax_independently() {
    for (family, chain) in [("safari", "13.1"), ("ios_saf", "13.4")] {
        let features = |version: &str| {
            TargetEnv::new(vec![BrowserTarget::new(family, version)]).required_features()
        };
        for feature in [
            EcmaFeature::OptionalChaining,
            EcmaFeature::NullishCoalescing,
        ] {
            assert!(features("13.0").contains(feature));
            assert!(!features(chain).contains(feature));
        }
    }
}

#[test]
fn static_blocks_require_native_private_fields() {
    let features = |version: &str| {
        TargetEnv::new(vec![BrowserTarget::new("chrome", version)]).required_features()
    };
    assert!(!can_lower_static_block(features("70")));
    assert!(can_lower_static_block(features("90")));
    assert!(!can_lower_static_block(features("94")));
}

#[test]
fn preset_plugin_names_roundtrip_independently() {
    let mut seen = 0u64;
    for feature in EcmaFeature::ALL {
        let name = feature.babel_plugin();
        assert_eq!(EcmaFeature::from_babel_plugin(name), Some(feature));
        let mut env = TargetEnv::esnext();
        env.apply_overrides([format!("@babel/plugin-{name}")], [] as [&str; 0])
            .unwrap();
        let bit = 1u64 << feature as u8;
        assert_eq!(env.required_features().bits(), bit);
        assert_eq!(seen & bit, 0);
        seen |= bit;
        env.apply_overrides([] as [&str; 0], [name]).unwrap();
        assert!(env.required_features().is_empty());
    }
}

#[test]
fn syntax_specific_transforms_observe_runtime_boundaries() {
    use EcmaFeature::*;
    for (family, before, after, feature) in [
        ("node", "12.4", "12.5", NumericSeparator),
        ("node", "13.1", "13.2", ExportNamespaceFrom),
        ("chrome", "111", "112", UnicodeSetsRegex),
        ("chrome", "124", "125", RegexpModifiers),
        ("chrome", "125", "126", DuplicateNamedGroupsRegex),
        ("chrome", "140", "141", ExplicitResourceManagement),
        ("ios_saf", "17.3", "17.4", DuplicateNamedGroupsRegex),
    ] {
        let needs = |version: &str| {
            TargetEnv::new(vec![BrowserTarget::new(family, version)])
                .required_features()
                .contains(feature)
        };
        assert!(needs(before), "{family} {before} {feature:?}");
        assert!(!needs(after), "{family} {after} {feature:?}");
    }
}
