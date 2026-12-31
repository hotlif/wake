//! 解析器单测。用公开 [`crate::parse`] API + AST 断言。

use wake_common::{Atom, Interner, Span};
use wake_ecma_ast::*;

use crate::{ParseOptions, parse, parse_with};

#[test]
fn expression_statement_facts_keep_original_assertions_and_parentheses() {
    let source = "value as string; (value satisfies string); value!; (<string>value); ((value));";
    let interner = Interner::new();
    let result = crate::parse_source(
        source,
        &interner,
        SourceType::TypeScript,
        ParseOptions::default(),
    );
    assert!(
        result.parsed.diagnostics.is_empty(),
        "{:?}",
        result.parsed.diagnostics
    );
    let spans: Vec<_> = result
        .expression_statements
        .iter()
        .map(|site| site.expression.slice(source))
        .collect();
    assert_eq!(
        spans,
        [
            "value as string",
            "(value satisfies string)",
            "value!",
            "(<string>value)",
            "((value))"
        ]
    );
}

/// 无诊断地解析并对根 AST 运行断言。
fn with_program(src: &str, f: impl FnOnce(&Program<'_>)) {
    let interner = Interner::new();
    let out = parse(src, &interner, SourceType::Module);
    assert!(
        !out.has_errors(),
        "parse errors for {src:?}: {:?}",
        out.diagnostics
    );
    out.module.with_ast(f);
}

#[test]
fn small_module_fits_in_one_arena_chunk() {
    for source in [
        "import './a'; report('loaded');",
        "import './a'; import './b'; import './c'; console.log('loaded');",
    ] {
        with_program(source, |program| {
            let bytes = program.body.bump().allocated_bytes_including_metadata();
            assert!(bytes <= 512, "small module reserved {bytes} bytes");
        });
    }
}

#[test]
fn empty_and_literals() {
    with_program("1; 'x'; true; null; 3.14;", |p| {
        assert_eq!(p.body.len(), 5);
    });
}

#[test]
fn standalone_type_arguments_and_bare_generic_constructors() {
    for source_type in [SourceType::TypeScript, SourceType::Tsx] {
        for source in [
            "const specialized = fn<number>;",
            "const values = [fn<number>, fn<string>];",
            "const name = (fn<number>).name;",
            "const result = fn<number> && other;",
            "const result = fn<number> * other;",
            "const result = fn<number> in other;",
            "const result = fn<number> instanceof Function;",
            "const result = fn<number> as unknown;",
            "const result = fn<number> satisfies Function;",
            "const result = fn<number>\nnext();",
            "const instance = new C<number>;",
            "const instance = new C<Map<string, number>>;",
            "const result = new C<number> + other;",
            "const result = new C<number> > other;",
        ] {
            let interner = Interner::new();
            let parsed = parse(source, &interner, source_type);
            assert!(
                !parsed.has_errors(),
                "{source_type:?}: {source}: {:?}",
                parsed.diagnostics
            );
            let facts = crate::parse_declaration_facts(source, source_type);
            assert!(facts.is_ok(), "{source_type:?}: {source}: {facts:?}");
        }
    }
}

#[test]
fn bare_generic_constructor_owns_types_before_binary_operators() {
    for operator in ["+", "-", ">", "<", "instanceof"] {
        let source = format!("new C<number> {operator} other;");
        let interner = Interner::new();
        let parsed = parse(&source, &interner, SourceType::TypeScript);
        assert!(!parsed.has_errors(), "{source}: {:?}", parsed.diagnostics);
        parsed.module.with_ast(|program| {
            let Statement::Expression(statement) = program.body[0] else {
                panic!()
            };
            let Expression::Binary(binary) = statement.expression else {
                panic!("{source}")
            };
            assert!(
                matches!(binary.left, Expression::New(_)),
                "{source}: {:?}",
                binary.left
            );
        });
    }
}

#[test]
fn instantiation_requires_grouping_before_property_access() {
    for source in [
        "fn<T>.name;",
        "fn<T>?.name;",
        "fn<T>?.[key];",
        "new C<T>.name;",
    ] {
        let interner = Interner::new();
        assert!(
            parse(source, &interner, SourceType::TypeScript).has_errors(),
            "{source}"
        );
    }
    for source in [
        "(fn<T>).name;",
        "(fn<T>)?.name;",
        "fn<T>?.();",
        "fn<T>?.<U>();",
    ] {
        let interner = Interner::new();
        let parsed = parse(source, &interner, SourceType::TypeScript);
        assert!(!parsed.has_errors(), "{source}: {:?}", parsed.diagnostics);
    }
}

#[test]
fn type_argument_speculation_preserves_comparisons_and_shift_tokens() {
    for source_type in [SourceType::TypeScript, SourceType::Tsx] {
        for expression in [
            "a < b > c",
            "a < b >= c",
            "a < b >> c",
            "a < b >>> c",
            "a < b > +c",
            "a < b > -c",
            "a < b >\n+c",
            "a < b >\n-c",
            "a < (values.get(key) ?? Infinity)",
            "a < ((read() ?? Infinity))",
        ] {
            let source = format!("const result = {expression};");
            let interner = Interner::new();
            let parsed = parse(&source, &interner, source_type);
            assert!(
                !parsed.has_errors(),
                "{source_type:?}: {source}: {:?}",
                parsed.diagnostics
            );
            parsed.module.with_ast(|program| {
                let Statement::VariableDeclaration(declaration) = program.body[0] else {
                    panic!()
                };
                assert!(
                    matches!(
                        declaration.declarations[0].init,
                        Some(Expression::Binary(_))
                    ),
                    "{source}"
                );
            });
            let facts = crate::parse_declaration_facts(&source, source_type);
            assert!(facts.is_ok(), "{source_type:?}: {source}: {facts:?}");
        }
    }
}

#[test]
fn object_generic_methods() {
    for source_type in [SourceType::TypeScript, SourceType::Tsx] {
        for (method, is_async, is_generator, computed) in [
            (
                "method<T>(value: T): T { return value; }",
                false,
                false,
                false,
            ),
            (
                "async method<T>(value: T) { return await value; }",
                true,
                false,
                false,
            ),
            ("*method<T>(value: T) { yield value; }", false, true, false),
            (
                "async *method<T>(value: T) { yield await value; }",
                true,
                true,
                false,
            ),
            (
                "[key]<T>(value: T): T { return value; }",
                false,
                false,
                true,
            ),
            (
                "async [key]<T>(value: T) { return await value; }",
                true,
                false,
                true,
            ),
            ("*[key]<T>(value: T) { yield value; }", false, true, true),
            (
                "async<T>(value: T): T { return value; }",
                false,
                false,
                false,
            ),
            ("get<T>(value: T): T { return value; }", false, false, false),
            ("set<T>(value: T): T { return value; }", false, false, false),
        ] {
            let source = format!("const object = {{ {method} }};");
            let output = parse(&source, &Interner::new(), source_type);
            assert!(!output.has_errors(), "{source}: {:?}", output.diagnostics);
            output.module.with_ast(|program| {
                let Statement::VariableDeclaration(declaration) = program.body[0] else {
                    panic!("object variable");
                };
                let Some(Expression::Object(object)) = declaration.declarations[0].init else {
                    panic!("object initializer");
                };
                let ObjectMember::Property(property) = object.properties[0] else {
                    panic!("object method");
                };
                let Expression::Function(function) = property.value else {
                    panic!("method function");
                };
                assert_eq!(function.is_async, is_async, "{source}");
                assert_eq!(function.is_generator, is_generator, "{source}");
                assert_eq!(property.computed, computed, "{source}");
                assert_eq!(property.kind, PropertyKind::Init, "{source}");
                assert!(property.method, "{source}");
                assert_eq!(function.params.len(), 1, "{source}");
                assert!(function.body.is_some(), "{source}");
            });
        }

        for expression in ["a < b > c", "a < b >= c", "a < b >> c"] {
            let source = format!("const object = {{ value: {expression} }};");
            let output = parse(&source, &Interner::new(), source_type);
            assert!(!output.has_errors(), "{source}: {:?}", output.diagnostics);
            output.module.with_ast(|program| {
                let Statement::VariableDeclaration(declaration) = program.body[0] else {
                    panic!("object variable");
                };
                let Some(Expression::Object(object)) = declaration.declarations[0].init else {
                    panic!("object initializer");
                };
                let ObjectMember::Property(property) = object.properties[0] else {
                    panic!("value property");
                };
                assert!(!property.method, "{source}");
                assert!(matches!(property.value, Expression::Binary(_)), "{source}");
            });
        }

        let invalid = parse(
            "const object = { method<T>: value };",
            &Interner::new(),
            source_type,
        );
        assert!(invalid.has_errors());
    }
    let javascript = parse(
        "const object = { method<T>(value) {} };",
        &Interner::new(),
        SourceType::Module,
    );
    assert!(javascript.has_errors());
}

#[test]
fn async_expression_tails() {
    for source in [
        "const f = e => (async function(e) { await e; }(e), true);",
        "const f = async function() {}.name;",
        "const f = async function*() {}().next();",
        "const f = true && async function() {}();",
        "const f = async function() {} || fallback;",
        "const f = async(1).value + 2;",
        "const f = async(1)(2);",
        "const f = async(1) ? yes : no;",
        "const f = async instanceof Function;",
        "const f = async in object;",
        "const f = async (x) => await x;",
    ] {
        with_program(source, |program| assert_eq!(program.body.len(), 1));
    }
    with_program("const f = async(1).value + 2;", |program| {
        let Statement::VariableDeclaration(declaration) = program.body[0] else {
            panic!()
        };
        assert!(matches!(
            declaration.declarations[0].init,
            Some(Expression::Binary(_))
        ));
    });
}

#[test]
fn variable_declarations() {
    with_program("const a = 1, b = 2; let [x, y] = z; var {m, n} = o;", |p| {
        assert_eq!(p.body.len(), 3);
        assert!(matches!(p.body[0], Statement::VariableDeclaration(_)));
    });
}

#[test]
fn binary_precedence() {
    with_program("1 + 2 * 3;", |p| {
        if let Statement::Expression(e) = &p.body[0] {
            // 顶层是 +，右子是 *。
            if let Expression::Binary(add) = e.expression {
                assert_eq!(add.operator, BinaryOperator::Add);
                assert!(
                    matches!(add.right, Expression::Binary(m) if m.operator == BinaryOperator::Mul)
                );
            } else {
                panic!("expected binary");
            }
        } else {
            panic!("expected expr stmt");
        }
    });
}

#[test]
fn arrow_functions() {
    with_program(
        "const f = (a, b) => a + b; const g = x => x; const h = async () => await y;",
        |p| {
            assert_eq!(p.body.len(), 3);
        },
    );
}

#[test]
fn native_arrows_keep_nullish_captures_local() {
    let interner = Interner::new();
    let mut transform_features = wake_transform_ecma_env::FeatureSet::default();
    transform_features.insert(wake_transform_ecma_env::EcmaFeature::NullishCoalescing);
    let out = parse_with(
        "const nested = ((value) => read(value) ?? 'fallback');\
         const parameter = ((value = read(null) ?? 'parameter') => value);",
        &interner,
        SourceType::Module,
        ParseOptions {
            transform_features,
            ..ParseOptions::default()
        },
    );
    assert!(!out.has_errors(), "{:?}", out.diagnostics);
    out.module.with_ast(|program| {
        let Statement::VariableDeclaration(nested_declaration) = program.body[0] else {
            panic!("expected nested arrow declaration")
        };
        let Expression::Arrow(nested) = nested_declaration.declarations[0].init.unwrap() else {panic!("native arrow")};
        assert!(matches!(nested.body,ArrowBody::Expression(Expression::Call(_))));
        let Statement::VariableDeclaration(parameter) = program.body[1] else { panic!("parameter") };
        let Expression::Arrow(arrow)=parameter.declarations[0].init.unwrap() else {panic!("native arrow")};
        assert!(matches!(arrow.params[0],Pattern::Assignment(default) if matches!(default.right,Expression::Call(_))));
        assert!(matches!(arrow.body,ArrowBody::Expression(Expression::Identifier(_))));
    });
}

#[test]
fn jsx_runtime_import_follows_directive_prologue() {
    let interner = Interner::new();
    let out = parse(
        "\"use client\"; \"wake marker\"; const view = <div />;",
        &interner,
        SourceType::Tsx,
    );
    assert!(!out.has_errors(), "{:?}", out.diagnostics);
    out.module.with_ast(|program| {
        assert!(
            matches!(
                program.body[0],
                Statement::Expression(expression)
                    if matches!(expression.expression, Expression::StringLiteral(_))
            ),
            "first directive must remain first"
        );
        assert!(
            matches!(
                program.body[1],
                Statement::Expression(expression)
                    if matches!(expression.expression, Expression::StringLiteral(_))
            ),
            "the complete directive prologue must stay contiguous"
        );
        assert!(
            matches!(program.body[2], Statement::Import(_)),
            "automatic-runtime import must follow directives: {:?}",
            program.body
        );
    });
}

#[test]
fn control_flow() {
    let src = "if (a) b(); else { c(); }
        for (let i = 0; i < 10; i++) log(i);
        for (const k of items) use(k);
        while (x) y();
        do z(); while (w);
        switch (v) { case 1: break; default: done(); }
        try { risky(); } catch (e) { handle(e); } finally { cleanup(); }";
    with_program(src, |p| {
        assert_eq!(p.body.len(), 7);
    });
}

#[test]
fn classes() {
    let src = "class A extends B {
        #x = 1;
        static y = 2;
        constructor() { super(); }
        get z() { return this.#x; }
        set z(v) { this.#x = v; }
        static { init(); }
        method() {}
    }";
    with_program(src, |p| {
        assert!(matches!(p.body[0], Statement::ClassDeclaration(_)));
        if let Statement::ClassDeclaration(c) = &p.body[0] {
            assert!(c.super_class.is_some());
            assert!(c.body.len() >= 6);
        }
    });
}

#[test]
fn functions_and_generators() {
    with_program(
        "function* gen() { yield 1; yield* other(); } async function af() { await p; }",
        |p| {
            assert_eq!(p.body.len(), 2);
        },
    );
}

#[test]
fn optional_chaining_and_calls() {
    with_program("a?.b?.[c]?.(d).e.f();", |p| {
        assert!(matches!(p.body[0], Statement::Expression(_)));
    });
}

#[test]
fn parenthesized_optional_call_keeps_a_distinct_callee_boundary() {
    with_program("const value=(obj?.method)();", |program| {
        let Statement::VariableDeclaration(declaration) = program.body[0] else {
            panic!("expected declaration")
        };
        let Expression::Call(call) = declaration.declarations[0].init.expect("initializer") else {
            panic!("expected outer call")
        };
        let Expression::Sequence(group) = call.callee else {
            panic!("modern parenthesized optional callee must retain a grouping marker")
        };
        assert_eq!(group.expressions.len(), 1);
        assert!(matches!(
            group.expressions[0],
            Expression::Member(member) if member.optional
        ));
    });

    let interner = Interner::new();
    let mut transform_features = wake_transform_ecma_env::FeatureSet::default();
    transform_features.insert(wake_transform_ecma_env::EcmaFeature::OptionalChaining);
    let out = parse_with(
        "const value=(obj?.method)();",
        &interner,
        SourceType::Module,
        ParseOptions {
            transform_features,
            ..ParseOptions::default()
        },
    );
    assert!(!out.has_errors(), "{:?}", out.diagnostics);
    out.module.with_ast(|program| {
        assert!(
            matches!(
                program.body[0],
                Statement::VariableDeclaration(declaration) if declaration.kind == VarKind::Var
            ),
            "{:?}",
            program.body
        );
        let Statement::VariableDeclaration(declaration) = program.body[1] else {
            panic!("expected transformed declaration")
        };
        let Expression::Call(call) = declaration.declarations[0].init.expect("initializer") else {
            panic!("expected outer call")
        };
        let Expression::Sequence(callee) = call.callee else {
            panic!("lowered callee must capture then return a forwarding function")
        };
        assert!(matches!(
            callee.expressions.last(),
            Some(Expression::Function(_))
        ));
        assert!(!wake_transform_ecma_env::has_optional_chain(call.callee));
    });
}

#[test]
fn templates() {
    with_program("const s = `a${b}c${d}e`; tag`x${y}z`;", |p| {
        assert_eq!(p.body.len(), 2);
    });
}

#[test]
fn template_elements_keep_raw_source_and_decode_cooked_escapes() {
    let interner = Interner::new();
    let source = r#"const value = `line\n${expression}\tend`;"#;
    let output = parse(source, &interner, SourceType::Module);
    assert!(!output.has_errors(), "{:?}", output.diagnostics);
    output.module.with_ast(|program| {
        let Statement::VariableDeclaration(declaration) = program.body[0] else {
            panic!("expected template declaration")
        };
        let Expression::TemplateLiteral(template) = declaration.declarations[0]
            .init
            .expect("template initializer")
        else {
            panic!("expected template expression")
        };
        assert_eq!(template.quasis.len(), 2);
        let first = template.quasis[0];
        let second = template.quasis[1];
        assert_eq!(interner.resolve(first.raw), r#"line\n"#);
        assert_eq!(
            interner.resolve_js(first.cooked.expect("cooked first")),
            "line\n"
        );
        assert_eq!(interner.resolve(second.raw), r#"\tend"#);
        assert_eq!(
            interner.resolve_js(second.cooked.expect("cooked second")),
            "\tend"
        );
    });
}

#[test]
fn template_cooked_values_normalize_source_line_terminators() {
    for (raw, cooked) in [
        ("a\r\nb\rc\nd", "a\nb\nc\nd"),
        ("a\\\r\nb\\\rc\\\nd", "abcd"),
        ("a\\\u{2028}b\\\u{2029}c", "abc"),
        ("a\u{2028}b\u{2029}c", "a\u{2028}b\u{2029}c"),
        ("a\\r\\nb\r\nc\\r", "a\r\nb\nc\r"),
    ] {
        let interner = Interner::new();
        for source in [
            format!("`{raw}`;"),
            format!("`{raw}${{value}}{raw}${{value}}{raw}`;"),
        ] {
            let output = parse(&source, &interner, SourceType::Module);
            assert!(!output.has_errors(), "{:?}", output.diagnostics);
            output.module.with_ast(|program| {
                let Statement::Expression(statement) = program.body[0] else {
                    panic!("expected expression statement")
                };
                let Expression::TemplateLiteral(template) = statement.expression else {
                    panic!("expected template literal")
                };
                for quasi in &template.quasis {
                    assert_eq!(interner.resolve(quasi.raw), raw);
                    assert_eq!(
                        interner.resolve_js(quasi.cooked.expect("valid cooked text")),
                        cooked
                    );
                }
            });
        }
    }
}

#[test]
fn dependency_extraction() {
    let interner = Interner::new();
    let src = "import a from 'mod-a';
        import { b, c as d } from 'mod-b';
        import * as ns from 'mod-c';
        import 'side-effect';
        export { e } from 'mod-d';
        export * from 'mod-e';
        const p = import('dynamic');
        const q = require('cjs-mod');";
    let out = parse(src, &interner, SourceType::Module);
    assert!(!out.has_errors(), "{:?}", out.diagnostics);

    let specifiers: Vec<String> = out
        .dependencies
        .iter()
        .map(|d| d.specifier.as_str().unwrap().to_owned())
        .collect();
    assert!(specifiers.contains(&"mod-a".to_string()));
    assert!(specifiers.contains(&"mod-b".to_string()));
    assert!(specifiers.contains(&"mod-c".to_string()));
    assert!(specifiers.contains(&"side-effect".to_string()));
    assert!(specifiers.contains(&"mod-d".to_string()));
    assert!(specifiers.contains(&"mod-e".to_string()));
    assert!(specifiers.contains(&"dynamic".to_string()));
    assert!(specifiers.contains(&"cjs-mod".to_string()));

    let has_dynamic = out
        .dependencies
        .iter()
        .any(|d| d.kind == DependencyKind::DynamicImport);
    let has_require = out
        .dependencies
        .iter()
        .any(|d| d.kind == DependencyKind::Require);
    assert!(has_dynamic && has_require);
}

#[test]
fn asi_works() {
    let recovered = parse(
        "const a = 1\nconst b = 2\nreturn\nx",
        &Interner::new(),
        SourceType::Module,
    );
    assert!(recovered.has_errors());
    recovered.module.with_ast(|p| {
        assert!(matches!(p.body[2],Statement::Return(r) if r.argument.is_none()));
        assert!(matches!(p.body[3], Statement::Expression(_)));
    });
    with_program("let a = 1\nlet b = 2\na++\nb--", |p| {
        assert_eq!(p.body.len(), 4);
    });
}

#[test]
fn objects_and_destructuring() {
    let src = "const o = { a: 1, b, [c]: 2, m() {}, get g() { return 1; }, ...rest };
        const { x, y: z, w = 3, ...others } = o;";
    with_program(src, |p| {
        assert_eq!(p.body.len(), 2);
    });
}

#[test]
fn ts_as_const_assertion() {
    // `as const` 断言：const 是保留字，类型消费器需显式接收（否则在 `const` 处失步）。
    let interner = Interner::new();
    for src in [
        "const x = 1 as const;",
        "const x = (['a', 'b'] as const).map((i) => i);",
        "const y = { k: 'v' } as const;",
    ] {
        let out = parse(src, &interner, SourceType::Tsx);
        assert!(
            !out.has_errors(),
            "as const 解析错误 {src:?}: {:?}",
            out.diagnostics
        );
    }
    // `<const>expr` 前缀断言（仅 .ts，.tsx 下 `<` 归 JSX）。
    let out = parse("const z = <const>['a'];", &interner, SourceType::TypeScript);
    assert!(!out.has_errors(), "<const> 解析错误: {:?}", out.diagnostics);
}

/// 无诊断地解析（指定 source type），返回 [`crate::ParseOutput`]。
fn parse_ok(src: &str, st: SourceType) -> crate::ParseOutput {
    let interner = Interner::new();
    let out = parse(src, &interner, st);
    assert!(
        !out.has_errors(),
        "parse errors for {src:?}: {:?}",
        out.diagnostics
    );
    out
}

fn automatic_runtime_import<'a>(program: &'a Program<'a>) -> &'a ImportDeclaration<'a> {
    program
        .body
        .iter()
        .find_map(|statement| match statement {
            Statement::Import(import) => Some(*import),
            _ => None,
        })
        .expect("automatic-runtime import")
}

fn automatic_runtime_alias(
    import: &ImportDeclaration<'_>,
    interner: &Interner,
    imported_name: &str,
) -> Atom {
    import
        .specifiers
        .iter()
        .find_map(|specifier| match specifier {
            ImportSpecifier::Named {
                imported: ModuleExportName::Ident(imported),
                local,
                ..
            } if interner.resolve(imported.name) == imported_name => Some(local.name),
            _ => None,
        })
        .unwrap_or_else(|| panic!("automatic-runtime binding `{imported_name}`"))
}

fn automatic_runtime_binding_names(
    import: &ImportDeclaration<'_>,
    interner: &Interner,
) -> Vec<String> {
    import
        .specifiers
        .iter()
        .map(|specifier| match specifier {
            ImportSpecifier::Named {
                imported: ModuleExportName::Ident(imported),
                ..
            } => interner.resolve(imported.name),
            _ => panic!("automatic-runtime imports must stay named: {specifier:?}"),
        })
        .collect()
}

fn variable_initializer<'a>(
    program: &'a Program<'a>,
    interner: &Interner,
    name: &str,
) -> Expression<'a> {
    program
        .body
        .iter()
        .find_map(|statement| {
            let Statement::VariableDeclaration(declaration) = statement else {
                return None;
            };
            declaration
                .declarations
                .iter()
                .find_map(|declarator| match declarator.id {
                    Pattern::Ident(ident) if interner.resolve(ident.name) == name => {
                        declarator.init
                    }
                    _ => None,
                })
        })
        .unwrap_or_else(|| panic!("initializer for `{name}`"))
}

fn call_expression(expression: Expression<'_>) -> &CallExpression<'_> {
    let Expression::Call(call) = expression else {
        panic!("expected call expression, got {expression:?}")
    };
    call
}

fn identifier_atom(expression: Expression<'_>) -> Atom {
    let Expression::Identifier(identifier) = expression else {
        panic!("expected identifier, got {expression:?}")
    };
    identifier.name
}

fn object_property<'a>(
    expression: Expression<'a>,
    interner: &Interner,
    name: &str,
) -> Expression<'a> {
    let Expression::Object(object) = expression else {
        panic!("expected object expression, got {expression:?}")
    };
    object
        .properties
        .iter()
        .find_map(|member| match member {
            ObjectMember::Property(property)
                if matches!(
                    property.key,
                    PropertyKey::Ident(identifier)
                        if interner.resolve(identifier.name) == name
                ) =>
            {
                Some(property.value)
            }
            _ => None,
        })
        .unwrap_or_else(|| panic!("object property `{name}`"))
}

#[test]
fn bundled_dev_mounts_only_specialize_proven_trees() {
    let helpers = |source: &str| {
        let it = Interner::new();
        let output = crate::parse_for_output(
            source,
            &it,
            SourceType::Tsx,
            ParseOptions {
                jsx_dev: true,
                file_name: "app.tsx",
                ..ParseOptions::default()
            },
            true,
        );
        assert!(!output.has_errors(), "{:?}", output.diagnostics);
        output.module.with_ast(|program| {
            automatic_runtime_binding_names(automatic_runtime_import(program), &it)
        })
    };
    let html = |tree: &str| {
        helpers(&format!(
            "import {{mount}} from '@crab-dev/aot-dom';mount(document.body,{tree})"
        ))
    };
    assert_eq!(html("<div>Wake</div>"), ["jsxStatic"]);
    assert_eq!(
        html("<div title='ok' className='x'>Wake</div>"),
        ["jsxStaticAttrs"]
    );
    let counter = "import {mount,useCell} from '@crab-dev/aot-dom';function C(){const [v,set]=useCell(1);return <button onClick={()=>set(v()+1)}>{v()}</button>}mount(document.body,<C/>)";
    assert!(helpers(counter).iter().any(|s| s == "jsxBasic"));
    let escaped = counter.replace("return <button", "inspect(<span/>);return <button");
    assert!(helpers(&escaped).iter().any(|s| s == "jsxDEV"));
    let unknown_child = counter.replace("{v()}</button>", "{external()}</button>");
    assert!(helpers(&unknown_child).iter().any(|s| s == "jsxDEV"));
    let scalar = counter.replace("useCell", "useState").replace("v()", "v");
    assert!(helpers(&scalar).iter().any(|s| s == "jsxText"));
    let unknown = scalar.replace("set(v+1)", "set(compute(v))");
    assert!(!helpers(&unknown).iter().any(|s| s == "jsxText"));
    for input in [
        "<input value={v()}/>",
        "<div style={{color:'red'}}/>",
        "<div key={v()}/>",
        "<div ref={ref}/>",
    ] {
        let changed = counter.replace("{v()}</button>", &format!("{input}</button>"));
        assert!(helpers(&changed).iter().any(|s| s == "jsxDEV"), "{input}");
    }
    for tree in [
        "<div key='a'/>",
        "<div {...props}/>",
        "<div id={id}/>",
        "<svg/>",
        "<div>{read()}</div>",
    ] {
        assert!(html(tree).iter().any(|s| s == "jsxDEV"), "{tree}");
    }
}

#[test]
fn basic_jsx_is_only_selected_for_a_closed_production_mount() {
    fn helpers(source: &str, options: ParseOptions<'_>) -> Vec<String> {
        let interner = Interner::new();
        let output = parse_with(source, &interner, SourceType::Tsx, options);
        assert!(!output.has_errors(), "{source}: {:?}", output.diagnostics);
        output.module.with_ast(|program| {
            automatic_runtime_binding_names(automatic_runtime_import(program), &interner)
        })
    }
    let source = "import { mount as show, useState } from '@crab-dev/aot-dom';
        function Counter(){const [n,set] = useState(0);return <button onClick={()=>set(advance(n))}>{n}</button>}
        show(document.getElementById('app'), <main><Counter/><Counter/></main>)";
    assert_eq!(
        helpers(source, ParseOptions::default()),
        ["jsxBasic", "jsxBasic"]
    );
    for options in [
        ParseOptions {
            jsx_dev: true,
            ..ParseOptions::default()
        },
        ParseOptions {
            jsx_import_source: "custom",
            ..ParseOptions::default()
        },
    ] {
        assert!(!helpers(source, options).iter().any(|s| s == "jsxBasic"));
    }
    for (old, replacement) in [
        ("<Counter/>", "<Counter key={n}/>"),
        ("<Counter/>", "<Counter label='a'/>"),
        ("<Counter/>", "<Elsewhere/>"),
        ("<Counter/>", "<UI.Counter/>"),
        ("<Counter/>", "<svg/>"),
        ("<Counter/>", "<input/>"),
        ("<Counter/>", "<div {...attrs}/>"),
        ("<Counter/>", "<p style={{color:'red'}}/>"),
        ("<Counter/>", "<>{count}</>"),
        ("<Counter/>", "<div ref={handle}/>"),
        ("()=>set(advance(n))", "enabled ? run : cancel"),
        ("()=>set(advance(n))", "() => <input value={n}/>"),
        ("function Counter()", "export function Counter()"),
        ("function Counter()", "function Counter(options)"),
        ("function Counter()", "import './other'; function Counter()"),
        ("show(document", "other(document"),
    ] {
        let changed = source.replacen(old, replacement, 1);
        assert_ne!(changed, source);
        assert!(
            !helpers(&changed, ParseOptions::default())
                .iter()
                .any(|s| s == "jsxBasic"),
            "{changed}"
        );
    }
}

#[test]
fn automatic_jsx_imports_only_the_helpers_used_by_lowered_calls() {
    let cases: &[(&str, bool, &[&str])] = &[
        ("const view = <C />;", false, &["jsx"]),
        (
            "const view = <C {...props} />;",
            false,
            &["jsx", "mergeProps"],
        ),
        (
            "const view = <C {...props} />;",
            true,
            &["jsxDEV", "mergeProps"],
        ),
        ("const view = <C>{a}</C>;", false, &["jsx"]),
        ("const view = <C>{[a, b]}</C>;", false, &["jsx"]),
        ("const view = <C>{a}{b}</C>;", false, &["jsxs"]),
        ("const view = <C><i /><b /></C>;", false, &["jsx", "jsxs"]),
        ("const view = <>{a}</>;", false, &["jsx", "Fragment"]),
        ("const view = <>{a}{b}</>;", false, &["jsxs", "Fragment"]),
        (
            "const view = <><i /><b /></>;",
            false,
            &["jsx", "jsxs", "Fragment"],
        ),
        (
            "const Fragment = C; const view = <Fragment />;",
            false,
            &["jsx"],
        ),
        ("const view = <C>{a}{b}</C>;", true, &["jsxDEV"]),
        ("const view = <>{a}{b}</>;", true, &["jsxDEV", "Fragment"]),
    ];

    for &(source, development, expected) in cases {
        let interner = Interner::new();
        let output = parse_with(
            source,
            &interner,
            SourceType::Tsx,
            ParseOptions {
                jsx_dev: development,
                file_name: "view.tsx",
                ..ParseOptions::default()
            },
        );
        assert!(!output.has_errors(), "{source}: {:?}", output.diagnostics);
        assert_eq!(output.dependencies.len(), 1, "{source}");
        let dependency = &output.dependencies[0];
        assert_eq!(dependency.kind, DependencyKind::Import, "{source}");
        assert_eq!(dependency.span, Span::DUMMY, "{source}");
        assert_eq!(
            dependency.specifier.as_str().unwrap(),
            if development {
                "@crab-dev/aot-dom/jsx-dev-runtime"
            } else {
                "@crab-dev/aot-dom/jsx-runtime"
            },
            "{source}"
        );
        output.module.with_ast(|program| {
            let import = automatic_runtime_import(program);
            assert_eq!(
                automatic_runtime_binding_names(import, &interner),
                expected,
                "{source}"
            );
            assert_eq!(import.span, Span::DUMMY, "{source}");
            for specifier in &import.specifiers {
                let ImportSpecifier::Named {
                    span,
                    imported: ModuleExportName::Ident(imported),
                    local,
                } = specifier
                else {
                    panic!("automatic-runtime imports must stay named")
                };
                assert_eq!(*span, Span::DUMMY, "{source}");
                assert_eq!(imported.span, Span::DUMMY, "{source}");
                assert_eq!(local.span, Span::DUMMY, "{source}");
            }
        });
    }
}

#[test]
fn automatic_jsx_aliases_avoid_unicode_escaped_identifier_collisions() {
    let interner = Interner::new();
    let output = parse(
        r"const _\u006asx = 1, __wake_\u{6a}sx = 2; const view = <div />;",
        &interner,
        SourceType::Tsx,
    );
    assert!(!output.has_errors(), "{:?}", output.diagnostics);
    output.module.with_ast(|program| {
        let import = automatic_runtime_import(program);
        let jsx = automatic_runtime_alias(import, &interner, "jsx");
        assert_eq!(interner.resolve(jsx), "__wake_jsx1");
        let view = call_expression(variable_initializer(program, &interner, "view"));
        assert_eq!(identifier_atom(view.callee), jsx);
    });
}

#[test]
fn automatic_jsx_helper_pruning_preserves_call_fragment_and_child_spans() {
    let interner = Interner::new();
    let source = "const element = <Box key={key}>{a}{b}</Box>; const fragment = <>{value}</>;";
    let output = parse(source, &interner, SourceType::Tsx);
    assert!(!output.has_errors(), "{:?}", output.diagnostics);
    output.module.with_ast(|program| {
        let element = call_expression(variable_initializer(program, &interner, "element"));
        let element_lo = source.find("<Box").unwrap() as u32;
        let element_hi = (source.find("</Box>").unwrap() + "</Box>".len()) as u32;
        assert_eq!(element.span, Span::new(element_lo, element_hi));
        let Expression::Identifier(element_callee) = element.callee else {
            panic!("element callee must remain an identifier")
        };
        assert_eq!(element_callee.span, element.span);
        let children = object_property(element.arguments[1], &interner, "children");
        let Expression::Array(children) = children else {
            panic!("two children must remain an array")
        };
        assert_eq!(children.span, element.span);

        let fragment = call_expression(variable_initializer(program, &interner, "fragment"));
        let fragment_lo = source.find("<>{value}").unwrap() as u32;
        let fragment_hi = (source.find("</>").unwrap() + "</>".len()) as u32;
        assert_eq!(fragment.span, Span::new(fragment_lo, fragment_hi));
        let Expression::Identifier(fragment_name) = fragment.arguments[0] else {
            panic!("fragment runtime argument must remain an identifier")
        };
        assert_eq!(fragment_name.span, Span::new(fragment_lo, fragment_lo));
    });
}

#[test]
fn automatic_jsx_production_children_key_and_spread_contract() {
    let interner = Interner::new();
    let transform_features =
        wake_transform_ecma_env::TargetEnv::new(vec![wake_transform_ecma_env::BrowserTarget::new(
            "chrome", "69",
        )])
        .required_features();
    let out = parse_with(
        "const single = <Box key={token}>child</Box>;\n\
         const multiple = <Box {...props}><i /><b /></Box>;",
        &interner,
        SourceType::Tsx,
        ParseOptions {
            transform_features,
            ..ParseOptions::default()
        },
    );
    assert!(!out.has_errors(), "{:?}", out.diagnostics);
    assert_eq!(out.dependencies.len(), 1);
    assert_eq!(
        out.dependencies[0].specifier.as_str().unwrap(),
        "@crab-dev/aot-dom/jsx-runtime"
    );

    out.module.with_ast(|program| {
        let import = automatic_runtime_import(program);
        assert_eq!(
            interner.resolve_js(import.source).as_str(),
            Some("@crab-dev/aot-dom/jsx-runtime")
        );
        let jsx = automatic_runtime_alias(import, &interner, "jsx");
        let jsxs = automatic_runtime_alias(import, &interner, "jsxs");
        assert_eq!(interner.resolve(jsx), "_jsx");
        assert_eq!(interner.resolve(jsxs), "_jsxs");

        let single = call_expression(variable_initializer(program, &interner, "single"));
        assert_eq!(identifier_atom(single.callee), jsx);
        assert_eq!(
            single.arguments.len(),
            3,
            "key is the production third argument"
        );
        let single_props = single.arguments[1];
        assert!(
            matches!(
                object_property(single_props, &interner, "children"),
                Expression::StringLiteral(_)
            ),
            "one child stays scalar"
        );
        let Expression::Object(single_props) = single_props else {
            unreachable!()
        };
        assert!(
            single_props.properties.iter().all(|member| !matches!(
                member,
                ObjectMember::Property(property)
                    if matches!(
                        property.key,
                        PropertyKey::Ident(identifier)
                            if interner.resolve(identifier.name) == "key"
                    )
            )),
            "key must not remain in props"
        );

        let multiple = call_expression(variable_initializer(program, &interner, "multiple"));
        assert_eq!(identifier_atom(multiple.callee), jsxs);
        assert_eq!(
            multiple.arguments.len(),
            2,
            "missing key keeps the two-argument ABI"
        );
        let merge = call_expression(multiple.arguments[1]);
        assert_eq!(
            identifier_atom(merge.callee),
            automatic_runtime_alias(import, &interner, "mergeProps")
        );
        assert_eq!(merge.arguments.len(), 2);
        assert_eq!(
            interner.resolve(identifier_atom(merge.arguments[0])),
            "props"
        );
        assert!(matches!(
            object_property(merge.arguments[1], &interner, "children"),
            Expression::Array(_)
        ));
        assert!(program.object_spread_helper.is_none());
    });
}

#[test]
fn automatic_jsx_spread_preserves_order_groups_and_aliases() {
    let source = "const _mergeProps = 1, __wake_merge_props = 2; \
        const view = <Box a={a} b={b} {...first} {...second()} key={id} c={c}>{z}</Box>; \
        const only = <i {...all} />;";
    for jsx_dev in [false, true] {
        let interner = Interner::new();
        let out = parse_with(
            source,
            &interner,
            SourceType::Tsx,
            ParseOptions {
                jsx_dev,
                ..ParseOptions::default()
            },
        );
        assert!(!out.has_errors(), "{:?}", out.diagnostics);
        assert_eq!(out.dependencies.len(), 1);
        out.module.with_ast(|program| {
            let import = automatic_runtime_import(program);
            let alias = automatic_runtime_alias(import, &interner, "mergeProps");
            assert_eq!(interner.resolve(alias), "__wake_merge_props1");
            assert_eq!(import.specifiers.len(), 2);
            let view = call_expression(variable_initializer(program, &interner, "view"));
            assert_eq!(view.arguments[2].span().slice(source), "id");
            let merge = call_expression(view.arguments[1]);
            assert_eq!(identifier_atom(merge.callee), alias);
            assert_eq!(merge.span, view.span);
            let [head, first, second, tail] = merge.arguments.as_slice() else {
                panic!("expected a leading group, two spreads and a trailing group");
            };
            assert_eq!(first.span().slice(source), "first");
            assert_eq!(second.span().slice(source), "second()");
            for (group, keys) in [(*head, ["a", "b"]), (*tail, ["c", "children"])] {
                let Expression::Object(object) = group else {
                    panic!("expected a property group")
                };
                assert_eq!(object.properties.len(), keys.len());
                for (member, expected) in object.properties.iter().zip(keys) {
                    let ObjectMember::Property(prop) = member else {
                        panic!("unexpected spread")
                    };
                    let PropertyKey::Ident(name) = prop.key else {
                        panic!("expected a named property")
                    };
                    assert_eq!(interner.resolve(name.name), expected);
                }
            }
            assert_eq!(
                object_property(*tail, &interner, "children")
                    .span()
                    .slice(source),
                "z"
            );
            let only = call_expression(variable_initializer(program, &interner, "only"));
            let one = call_expression(only.arguments[1]);
            assert_eq!(identifier_atom(one.callee), alias);
            assert_eq!(one.arguments.len(), 1);
            assert_eq!(one.arguments[0].span().slice(source), "all");
        });
    }
}

#[test]
fn automatic_jsx_spread_custom_source_keeps_native_spread_at_floor() {
    for floor in [false, true] {
        let interner = Interner::new();
        let mut options = ParseOptions {
            jsx_import_source: "custom",
            ..ParseOptions::default()
        };
        if floor {
            options.transform_features = wake_transform_ecma_env::TargetEnv::new(vec![
                wake_transform_ecma_env::BrowserTarget::new("chrome", "69"),
            ])
            .required_features();
        }
        let out = parse_with(
            "const view = <Box {...attrs} />;",
            &interner,
            SourceType::Tsx,
            options,
        );
        assert!(!out.has_errors(), "{:?}", out.diagnostics);
        out.module.with_ast(|program| {
            let import = automatic_runtime_import(program);
            assert_eq!(automatic_runtime_binding_names(import, &interner), ["jsx"]);
            let view = call_expression(variable_initializer(program, &interner, "view"));
            {
                assert!(program.object_spread_helper.is_none());
                assert!(matches!(view.arguments[1], Expression::Object(obj)
                    if matches!(obj.properties.as_slice(), [ObjectMember::Spread(_)])));
            }
        });
    }
}

#[test]
fn automatic_jsx_development_runtime_preserves_unicode_source_location() {
    let interner = Interner::new();
    let source = "const label = '界'; const view = <Box><i /><b /></Box>;";
    let out = parse_with(
        source,
        &interner,
        SourceType::Tsx,
        ParseOptions {
            jsx_dev: true,
            file_name: "src/界面.tsx",
            ..ParseOptions::default()
        },
    );
    assert!(!out.has_errors(), "{:?}", out.diagnostics);
    assert_eq!(out.dependencies.len(), 1);
    assert_eq!(
        out.dependencies[0].specifier.as_str().unwrap(),
        "@crab-dev/aot-dom/jsx-dev-runtime"
    );

    out.module.with_ast(|program| {
        let import = automatic_runtime_import(program);
        let jsx_dev = automatic_runtime_alias(import, &interner, "jsxDEV");
        assert_eq!(interner.resolve(jsx_dev), "_jsxDEV");
        let view = call_expression(variable_initializer(program, &interner, "view"));
        assert_eq!(identifier_atom(view.callee), jsx_dev);
        assert_eq!(
            view.arguments.len(),
            6,
            "development calls always have six arguments"
        );
        assert!(matches!(view.arguments[2], Expression::Identifier(_)));
        assert!(
            matches!(view.arguments[3], Expression::BooleanLiteral(value) if value.value),
            "multiple children are static"
        );
        let source_object = view.arguments[4];
        let Expression::StringLiteral(file_name) =
            object_property(source_object, &interner, "fileName")
        else {
            panic!("fileName must be a string")
        };
        assert_eq!(interner.resolve_js(file_name.value), "src/界面.tsx");
        let Expression::NumberLiteral(line) =
            object_property(source_object, &interner, "lineNumber")
        else {
            panic!("lineNumber must be numeric")
        };
        assert_eq!(line.value, 1.0);
        let Expression::NumberLiteral(column) =
            object_property(source_object, &interner, "columnNumber")
        else {
            panic!("columnNumber must be numeric")
        };
        let opening = source.find("<Box>").unwrap();
        let expected_column = source[..opening].encode_utf16().count() as f64 + 1.0;
        assert_eq!(
            column.value, expected_column,
            "columns count UTF-16 code units, not UTF-8 bytes"
        );
        assert!(matches!(view.arguments[5], Expression::This(_)));
    });
}

#[test]
fn automatic_jsx_development_columns_use_utf16_across_js_line_endings() {
    let interner = Interner::new();
    for separator in ["\n", "\r", "\r\n", "\u{2028}", "\u{2029}"] {
        let source = format!(
            "const first = 1;{separator}const emoji = '{}'; const view = <Box />;",
            "😀".repeat(200)
        );
        let output = parse_with(
            &source,
            &interner,
            SourceType::Tsx,
            ParseOptions {
                jsx_dev: true,
                file_name: "src/view.tsx",
                ..ParseOptions::default()
            },
        );
        assert!(!output.has_errors(), "{:?}", output.diagnostics);
        output.module.with_ast(|program| {
            let view = call_expression(variable_initializer(program, &interner, "view"));
            let source_object = view.arguments[4];
            let Expression::NumberLiteral(line) =
                object_property(source_object, &interner, "lineNumber")
            else {
                panic!("lineNumber must be numeric")
            };
            let Expression::NumberLiteral(column) =
                object_property(source_object, &interner, "columnNumber")
            else {
                panic!("columnNumber must be numeric")
            };
            // 200 supplementary characters occupy 400 UTF-16 code units.
            let expected_column = "const emoji = ''; const view = ".len() as f64 + 400.0 + 1.0;
            assert_eq!(line.value, 2.0, "separator {separator:?}");
            assert_eq!(column.value, expected_column);
        });
    }
}

#[test]
fn automatic_jsx_custom_source_keeps_directives_and_dependency_in_sync() {
    let interner = Interner::new();
    let out = parse_with(
        "\"use client\"; \"wake marker\"; const view = <div />;",
        &interner,
        SourceType::Tsx,
        ParseOptions {
            jsx_import_source: "@example/jsx",
            ..ParseOptions::default()
        },
    );
    assert!(!out.has_errors(), "{:?}", out.diagnostics);
    assert_eq!(out.dependencies.len(), 1);
    assert_eq!(
        out.dependencies[0].specifier.as_str().unwrap(),
        "@example/jsx/jsx-runtime"
    );
    out.module.with_ast(|program| {
        assert!(matches!(program.body[0], Statement::Expression(_)));
        assert!(matches!(program.body[1], Statement::Expression(_)));
        let Statement::Import(import) = program.body[2] else {
            panic!("runtime import must follow the complete directive prologue")
        };
        assert_eq!(
            interner.resolve_js(import.source).as_str(),
            Some("@example/jsx/jsx-runtime")
        );
    });
}

#[test]
fn automatic_jsx_production_runtime_aliases_avoid_source_name_collisions() {
    let interner = Interner::new();
    let out = parse(
        "const _jsx = 1, _jsxs = 2, _Fragment = 3;\n\
         const view = <><i /><b /></>;",
        &interner,
        SourceType::Tsx,
    );
    assert!(!out.has_errors(), "{:?}", out.diagnostics);
    out.module.with_ast(|program| {
        let import = automatic_runtime_import(program);
        let jsx = automatic_runtime_alias(import, &interner, "jsx");
        let jsxs = automatic_runtime_alias(import, &interner, "jsxs");
        let fragment = automatic_runtime_alias(import, &interner, "Fragment");
        assert_ne!(interner.resolve(jsx), "_jsx");
        assert_ne!(interner.resolve(jsxs), "_jsxs");
        assert_ne!(interner.resolve(fragment), "_Fragment");

        let view = call_expression(variable_initializer(program, &interner, "view"));
        assert_eq!(identifier_atom(view.callee), jsxs);
        assert_eq!(identifier_atom(view.arguments[0]), fragment);
        let children = object_property(view.arguments[1], &interner, "children");
        let Expression::Array(children) = children else {
            panic!("fragment children must be an array")
        };
        for child in children.elements.iter().flatten() {
            assert_eq!(identifier_atom(call_expression(*child).callee), jsx);
        }
    });
}

#[test]
fn automatic_jsx_runtime_aliases_are_not_captured_by_nested_bindings() {
    let interner = Interner::new();
    let out = parse(
        "const render = (_jsx, _jsxs, _Fragment) => <><i /><b /></>;",
        &interner,
        SourceType::Tsx,
    );
    assert!(!out.has_errors(), "{:?}", out.diagnostics);
    out.module.with_ast(|program| {
        let import = automatic_runtime_import(program);
        let jsx = automatic_runtime_alias(import, &interner, "jsx");
        let jsxs = automatic_runtime_alias(import, &interner, "jsxs");
        let fragment = automatic_runtime_alias(import, &interner, "Fragment");
        let Expression::Arrow(render) = variable_initializer(program, &interner, "render") else {
            panic!("render must remain an arrow")
        };
        let ArrowBody::Expression(view) = render.body else {
            panic!("render must keep its expression body")
        };
        let view = call_expression(view);
        assert_eq!(identifier_atom(view.callee), jsxs);
        assert_eq!(identifier_atom(view.arguments[0]), fragment);
        let children = object_property(view.arguments[1], &interner, "children");
        let Expression::Array(children) = children else {
            panic!("fragment children must be an array")
        };
        for child in children.elements.iter().flatten() {
            assert_eq!(identifier_atom(call_expression(*child).callee), jsx);
        }
    });
}

#[test]
fn automatic_jsx_development_runtime_aliases_avoid_source_name_collisions() {
    let interner = Interner::new();
    let out = parse_with(
        "const _jsxDEV = 1, _Fragment = 2; const view = <><i /></>;",
        &interner,
        SourceType::Tsx,
        ParseOptions {
            jsx_dev: true,
            file_name: "view.tsx",
            ..ParseOptions::default()
        },
    );
    assert!(!out.has_errors(), "{:?}", out.diagnostics);
    out.module.with_ast(|program| {
        let import = automatic_runtime_import(program);
        let jsx_dev = automatic_runtime_alias(import, &interner, "jsxDEV");
        let fragment = automatic_runtime_alias(import, &interner, "Fragment");
        assert_ne!(interner.resolve(jsx_dev), "_jsxDEV");
        assert_ne!(interner.resolve(fragment), "_Fragment");
        let view = call_expression(variable_initializer(program, &interner, "view"));
        assert_eq!(identifier_atom(view.callee), jsx_dev);
        assert_eq!(identifier_atom(view.arguments[0]), fragment);
    });
}

#[test]
fn decorators_before_export_are_retained_on_exported_classes() {
    let interner = Interner::new();
    let source = "@first @second export default class Defaulted {}\n\
                  @sealed export class Named {}";
    let output = parse(source, &interner, SourceType::TypeScript);
    assert!(
        !output.has_errors(),
        "decorated exports must parse without diagnostics: {:?}",
        output.diagnostics
    );

    output.module.with_ast(|program| {
        assert_eq!(program.body.len(), 2, "unexpected AST: {:?}", program.body);

        let Statement::ExportDefault(default_export) = program.body[0] else {
            panic!("expected a default export: {:?}", program.body[0]);
        };
        let ExportDefaultKind::Class(default_class) = default_export.declaration else {
            panic!("expected a default-exported class");
        };
        let default_decorators = default_class
            .decorators
            .iter()
            .map(|decorator| match decorator {
                Expression::Identifier(ident) => interner.resolve(ident.name),
                other => panic!("expected identifier decorator, got {other:?}"),
            })
            .collect::<Vec<_>>();
        assert_eq!(default_decorators, ["first", "second"]);

        let Statement::ExportNamed(named_export) = program.body[1] else {
            panic!("expected a named export: {:?}", program.body[1]);
        };
        let Some(Statement::ClassDeclaration(named_class)) = named_export.declaration else {
            panic!("expected a named exported class declaration");
        };
        assert_eq!(named_class.decorators.len(), 1);
        assert!(matches!(
            named_class.decorators[0],
            Expression::Identifier(ident) if interner.resolve(ident.name) == "sealed"
        ));
    });
}

#[test]
fn decorator_call_does_not_consume_the_decorated_computed_key() {
    let interner = Interner::new();
    let source = "class C { @make('field') [key('value')] = 1; }";
    let output = parse(source, &interner, SourceType::TypeScript);
    assert!(
        !output.has_errors(),
        "decorated computed field must parse: {:?}",
        output.diagnostics
    );
    output.module.with_ast(|program| {
        let Statement::ClassDeclaration(class) = program.body[0] else {
            panic!("expected class declaration");
        };
        let ClassMember::Property(property) = class.body[0] else {
            panic!("expected property definition");
        };
        assert!(property.computed);
        assert!(matches!(property.key, PropertyKey::Computed(_)));
        assert_eq!(property.decorators.len(), 1);
        assert!(matches!(property.decorators[0], Expression::Call(_)));
    });
}

#[test]
fn ts_arrow_parameters_support_optional_types_and_defaults() {
    parse_ok(
        "type Item = { id: string };
         const sort = (items: Item[] = []): Item[] => items;
         const lookup = (value?: string | null) => value;
         const destructured = ({ id }: Item = { id: 'x' }) => id;",
        SourceType::Tsx,
    );
}

#[test]
fn parenthesized_conditionals_are_not_optional_arrow_parameters() {
    parse_ok(
        "const payload = { ...(enabled ? { key: value } : {}) };
         const selected = useMemo(
             () => (activeId ? values.get(activeId) ?? null : null),
             [activeId, values],
         );",
        SourceType::Tsx,
    );
}

#[test]
fn ts_generic_arrows_disambiguate_before_jsx_and_type_assertions() {
    let source = "interface Row { id: string }
        const trailing = <T,>(value: T): T => value;
        const constrained = <T extends Row>(prev: Readonly<T>, next: Readonly<T>): boolean => {
            return prev.id === next.id;
        };
        const defaulted = <T = object>(value: T): T => value;
        const constrainedDefault = <T extends object = object>(value: T): T => value;
        const multiple = <T, U extends T = T>(first: T, second: U): U => second;
        const post = async <T,>(body: T): Promise<T> => body;";

    for source_type in [SourceType::TypeScript, SourceType::Tsx] {
        let output = parse_ok(source, source_type);
        assert!(
            output.dependencies.is_empty(),
            "generic arrows must not inject JSX dependencies for {source_type:?}: {:?}",
            output.dependencies
        );
    }

    parse_ok(
        "const single = <T>(value: T): T => value;",
        SourceType::TypeScript,
    );
}

#[test]
fn tsx_single_unconstrained_type_parameter_remains_jsx_ambiguous() {
    let interner = Interner::new();
    let output = parse(
        "const ambiguous = <T>(value: T): T => value;",
        &interner,
        SourceType::Tsx,
    );
    assert!(
        output.has_errors(),
        "TSX <T> must remain JSX-ambiguous like TypeScript"
    );
}

#[test]
fn failed_generic_arrow_probe_rolls_back_dependencies() {
    let output = parse_ok(
        "const pending = async<T>(import('./value.js'));",
        SourceType::TypeScript,
    );
    assert_eq!(
        output.dependencies.len(),
        1,
        "failed arrow speculation must not duplicate dependencies: {:?}",
        output.dependencies
    );
}

#[test]
fn tsx_generic_arrows_coexist_with_real_and_generic_jsx() {
    let output = parse_ok(
        "interface Row { id: string }
         interface Props<T> { value: T }
         declare const Form: unknown;
         const before = <div />;
         const compare = <T extends Row>(prev: T, next: T): boolean => prev.id === next.id;
         const after = <Form<Row> value={{ id: 'row' }} />;",
        SourceType::Tsx,
    );
    assert_eq!(
        output.dependencies.len(),
        1,
        "real JSX must inject exactly one runtime dependency: {:?}",
        output.dependencies
    );
}

#[test]
fn typescript_7_compatibility_matrix_parses_without_false_dependencies() {
    let cases = [
        (
            "advanced types",
            "interface Row { readonly id: string; label: string }
             type Producer<out Value> = () => Value;
             type Consumer<in Value> = (value: Value) => void;
             type AwaitedValue<Value> = Value extends Promise<infer Inner> ? Inner : Value;
             type Getters<Value extends Row> = { [Key in keyof Value as `get${Capitalize<string & Key>}`]-?: () => Value[Key] };
             type Tuple = [head: string, count?: number, ...flags: boolean[]];
             type HeadTail<Value extends string> = Value extends `${infer Head}${infer Tail}` ? [Head, Tail] : never;
             type Imported = import('./types.js').Row;
             const rows = [{ id: 'a', label: 'A' }] as const satisfies readonly Row[];
             type RowId = typeof rows[number]['id'];",
            SourceType::TypeScript,
            0,
        ),
        (
            "functions",
            "interface Row { id: string; label: string }
             function isRow(value: unknown): value is Row { return value != null; }
             function assertRow(value: unknown): asserts value is Row { if (!value) throw Error(); }
             export function format(value: string): string;
             export function format(value: number): string;
             export function format(value: string | number): string { return String(value); }
             function prefixed(this: { prefix: string }, value: string): string { return this.prefix + value; }
             function collect<const Values extends readonly unknown[]>(values: Values): Values { return values; }
             const identity = <Value>(value: Value): Value => value;
             const asyncIdentity = async <Value,>(value: Value): Promise<Value> => value;",
            SourceType::TypeScript,
            0,
        ),
        (
            "classes and decorators",
            "interface Named { readonly name: string }
             function logged(target: Function, context: ClassMethodDecoratorContext) { return target; }
             abstract class Entity implements Named {
               abstract readonly name: string;
               constructor(public readonly id: string, private rank = 1) {}
               protected score(): number { return this.rank; }
             }
             class User extends Entity {
               accessor nickname: string = 'wake';
               constructor(id: string, public override readonly name: string) { super(id); }
               @logged label(): string { return this.name; }
             }
             declare class AmbientService { readonly ready: boolean; }",
            SourceType::TypeScript,
            0,
        ),
        (
            "type declarations and inline type bindings",
            "import type { Row } from './row.js';
             import { type Config } from './config.js';
             export type { Result } from './result.js';
             export { type Options } from './options.js';
             type Imported = import('./types.js').Value;
             export const ready = true;",
            SourceType::TypeScript,
            2,
        ),
        (
            "runtime modules",
            "import metadata from './data.json' with { type: 'json' };
             export { value } from './value.js' with { type: 'javascript' };
             export const loaded = import('./dynamic.js');
             export const name: string = metadata.name;",
            SourceType::TypeScript,
            3,
        ),
        (
            "value-bearing TypeScript",
            "enum Color { Red, Green, Blue }
             const enum Direction { Up = 1, Down }
             namespace Metrics { export const base = 7; }
             namespace Metrics { export function score(value: number): number { return Metrics.base * value; } }
             class Point { constructor(public x: number, public y: number) {} }
             class Resource { [Symbol.dispose](): void {} }
             function useResource(): number { using resource = new Resource(); return Color.Blue + Direction.Down; }",
            SourceType::TypeScript,
            0,
        ),
        (
            "TSX generics and JSX",
            "interface Row { id: string; label: string }
             interface FormProps<Value> { value: Value }
             declare function Form<Value>(props: FormProps<Value>): unknown;
             const before = <div />;
             const trailing = <Value,>(value: Value): Value => value;
             const constrained = <Value extends Row>(value: Value): string => value.label;
             const defaulted = <Value = Row>(value: Value): Value => value;
             const constant = <const Value extends Row>(value: Value): Value => value;
             const asyncIdentity = async <Value,>(value: Value): Promise<Value> => value;
             const after = <Form<Row> value={{ id: 'row', label: 'TSX' }} />;",
            SourceType::Tsx,
            1,
        ),
    ];

    for (name, source, source_type, expected_dependencies) in cases {
        let interner = Interner::new();
        let output = parse(source, &interner, source_type);
        assert!(
            !output.has_errors(),
            "TypeScript 7 case {name:?} failed: {:?}",
            output.diagnostics
        );
        assert_eq!(
            output.dependencies.len(),
            expected_dependencies,
            "TypeScript 7 case {name:?} produced false or missing dependencies: {:?}",
            output
                .dependencies
                .iter()
                .map(|dependency| dependency.specifier.as_str().unwrap().to_owned())
                .collect::<Vec<_>>()
        );
    }
}

#[test]
fn ts_type_queries_allow_indexed_access() {
    parse_ok(
        "const VALUES = { A: 0, B: 1 } as const;
         export type Value = typeof VALUES[keyof typeof VALUES];",
        SourceType::TypeScript,
    );
}

#[test]
fn tsx_jsx_elements_erase_type_arguments() {
    parse_ok(
        "interface Props<T> { value: T }
         declare const Form: unknown;
         function View<T>({ value }: Props<T>) {
             return <Form<T> value={value} />;
         }",
        SourceType::Tsx,
    );
}

#[test]
fn ts_import_equals_and_export_assign() {
    let interner = Interner::new();
    let src = "import fs = require('fs');
        import A = N.B.C;
        export import Pub = require('pub');
        export = { fs, A };";
    let out = parse(src, &interner, SourceType::TypeScript);
    assert!(!out.has_errors(), "{:?}", out.diagnostics);

    // `= require('x')` 形态记为 Require 依赖（复用既有 CJS 链路）。
    let requires: Vec<String> = out
        .dependencies
        .iter()
        .filter(|d| d.kind == DependencyKind::Require)
        .map(|d| d.specifier.as_str().unwrap().to_owned())
        .collect();
    assert_eq!(requires, vec!["fs".to_string(), "pub".to_string()]);

    out.module.with_ast(|p| {
        // import-equals 降级为变量声明：require 形态用 const，实体名别名用 var。
        assert!(matches!(
            p.body[0],
            Statement::VariableDeclaration(d) if d.kind == VarKind::Const
        ));
        assert!(matches!(
            p.body[1],
            Statement::VariableDeclaration(d) if d.kind == VarKind::Var
        ));
        // `export import` 仍是具名导出，内层是降级后的声明。
        assert!(matches!(p.body[2], Statement::ExportNamed(_)));
        // `export =` 降级为普通赋值语句 → 该模块不含 ESM 语句，按 CJS 语义处理。
        assert!(matches!(p.body[3], Statement::Expression(_)));
    });
}

#[test]
fn ts_type_only_import_equals_erased() {
    // 类型-only 的 import-equals 整条擦除，且**不得**留下 require 依赖。
    let interner = Interner::new();
    let src = "import type T = require('./types');
        import type { X } from './x';
        export as namespace Lib;
        export const v = 1;";
    let out = parse(src, &interner, SourceType::TypeScript);
    assert!(!out.has_errors(), "{:?}", out.diagnostics);
    assert!(
        out.dependencies.is_empty(),
        "类型-only 声明不应产生运行时依赖：{:?}",
        out.dependencies
            .iter()
            .map(|d| d.specifier.as_str().unwrap().to_owned())
            .collect::<Vec<_>>()
    );
}

#[test]
fn import_attributes_parsed() {
    let out = parse_ok(
        "import d from './d.json' with { type: 'json' };
         import './s.css' with { type: 'css' };
         export { a } from './m.js' with { type: 'json' };
         export * from './n.js' with { type: 'json' };
         import o from './o.json' assert { type: 'json' };",
        SourceType::Module,
    );
    // 依赖照常抽取（属性不影响模块图）。
    assert_eq!(out.dependencies.len(), 5);
    fn attrs<'a>(s: &Statement<'a>) -> Option<&'a ImportAttributes<'a>> {
        match s {
            Statement::Import(d) => d.attributes,
            Statement::ExportNamed(d) => d.attributes,
            Statement::ExportAll(d) => d.attributes,
            _ => None,
        }
    }
    out.module.with_ast(|p| {
        for (i, stmt) in p.body.iter().enumerate() {
            let a = attrs(stmt).unwrap_or_else(|| panic!("第 {i} 条语句缺少引入属性"));
            assert_eq!(a.items.len(), 1);
        }
        assert_eq!(attrs(&p.body[0]).unwrap().keyword, AttributesKeyword::With);
        // 已废弃的 import assertions 保留原关键字，不静默改写为 `with`。
        assert_eq!(
            attrs(&p.body[4]).unwrap().keyword,
            AttributesKeyword::Assert
        );
    });
}

#[test]
fn import_attributes_do_not_swallow_with_statement() {
    // 反例：`with` 前有换行时是 with 语句，不是引入属性（规范的 [no LineTerminator here]）。
    let out = parse(
        "import x from 'm'\nwith (o) { y }",
        &Interner::new(),
        SourceType::Module,
    );
    assert_eq!(out.diagnostics.len(), 1);
    assert!(out.diagnostics[0].message.contains("with"));
    out.module.with_ast(|p| {
        assert!(matches!(p.body[0], Statement::Import(d) if d.attributes.is_none()));
        assert!(matches!(p.body[1], Statement::With(_)));
    });
}

#[test]
fn using_declarations() {
    let out = parse_ok(
        "{ using a = mk(); }
         async function f() {
             using c = mk();
             await using b = mkAsync();
             for (using r of rs) {}
             for (await using k of ks) {}
         }
         class C { static { using s = mk(); } }",
        SourceType::Module,
    );
    out.module.with_ast(|p| {
        let Statement::Block(b) = &p.body[0] else {
            panic!("期望块语句")
        };
        assert!(matches!(
            b.body[0],
            Statement::VariableDeclaration(d) if d.kind == VarKind::Using
        ));
        let Statement::FunctionDeclaration(f) = &p.body[1] else {
            panic!("期望函数声明")
        };
        let body = f.body.expect("函数应有体");
        assert!(matches!(
            body.statements[0],
            Statement::VariableDeclaration(d) if d.kind == VarKind::Using
        ));
        assert!(matches!(
            body.statements[1],
            Statement::VariableDeclaration(d) if d.kind == VarKind::AwaitUsing
        ));
    });
}

#[test]
fn top_level_await_using_marks_module_async() {
    // 顶层 `await using` 合乎规范（模块顶层即 async 上下文）。关键在于它**必须**置位
    // `has_top_level_await`：否则 bundler 把它包进非 async 的模块包装器，产物加载即抛
    // SyntaxError。`await` 运算符由 expr.rs 置位，`await using` 声明不走那条路径。
    let interner = Interner::new();
    let out = parse("await using a = mkAsync();", &interner, SourceType::Module);
    assert!(!out.has_errors(), "{:?}", out.diagnostics);
    assert!(
        out.has_top_level_await,
        "顶层 await using 未标记 has_top_level_await → 产物会被包进同步包装器"
    );
    out.module.with_ast(|p| {
        assert!(matches!(
            p.body[0],
            Statement::VariableDeclaration(d) if d.kind == VarKind::AwaitUsing
        ));
    });
    // 非 async 函数内仍非法（不因模块顶层放行而泄漏进去）。
    let out = parse(
        "function f() { await using a = mkAsync(); }",
        &interner,
        SourceType::Module,
    );
    assert!(out.has_errors(), "非 async 函数内的 await using 应报错");
    assert!(!out.has_top_level_await);
}

#[test]
fn using_as_plain_identifier() {
    // 反例：`using` 是上下文关键字——下列每一处都必须仍按普通标识符解析。
    let out = parse_ok(
        "let using = 1;
         using = 2;
         using;
         using
         x = 3;
         foo(using);
         using.prop;
         for (using of xs) {}
         async function g() { await using(1); await usingThing(); }",
        SourceType::Module,
    );
    out.module.with_ast(|p| {
        // 无一条语句被解析成 using 声明。
        for s in p.body.iter() {
            assert!(
                !matches!(s, Statement::VariableDeclaration(d) if d.kind.is_using()),
                "`using` 被误判为声明：{s:?}"
            );
        }
        // `using\nx = 3` 经 ASI 断成两条表达式语句。
        assert!(matches!(p.body[2], Statement::Expression(_)));
        assert!(matches!(p.body[3], Statement::Expression(_)));
        // `for (using of xs)` 是 for-of，左侧是赋值目标而非声明。
        let for_of = p
            .body
            .iter()
            .find_map(|s| match s {
                Statement::ForOf(f) => Some(f),
                _ => None,
            })
            .expect("应有 for-of");
        assert!(matches!(for_of.left, ForLeft::Target(_)));
    });
}

// ============================================================
// 顶层 await（ES2022）
// ============================================================

#[test]
fn top_level_await_parses_in_modules() {
    let interner = Interner::new();
    for st in [
        SourceType::Module,
        SourceType::TypeScript,
        SourceType::Jsx,
        SourceType::Tsx,
    ] {
        let out = parse("const a = await fetch('u');", &interner, st);
        assert!(
            !out.has_errors(),
            "{st:?} 顶层 await 解析错误: {:?}",
            out.diagnostics
        );
        assert!(out.has_top_level_await, "{st:?} 未标记 has_top_level_await");
    }
}

#[test]
fn top_level_await_forms() {
    let interner = Interner::new();
    for src in [
        "await import('./m.js');",
        "for await (const x of xs) { use(x); }",
        "export const v = await load();",
        "if (cond) { const r = await go(); }",
        "const [a, b] = await Promise.all([p1, p2]);",
    ] {
        let out = parse(src, &interner, SourceType::Module);
        assert!(
            !out.has_errors(),
            "顶层 await 解析错误 {src:?}: {:?}",
            out.diagnostics
        );
        assert!(
            out.has_top_level_await,
            "{src:?} 未标记 has_top_level_await"
        );
    }
}

#[test]
fn await_inside_functions_is_not_top_level() {
    // 函数/方法/箭头/static 块内的 await 不得把模块标成 async 模块。
    let interner = Interner::new();
    for src in [
        "async function f() { await p; }",
        "const f = async () => await p;",
        "class C { async m() { await p; } }",
        "async function* g() { for await (const x of xs) {} }",
        "const o = { async m() { await p; } };",
    ] {
        let out = parse(src, &interner, SourceType::Module);
        assert!(!out.has_errors(), "解析错误 {src:?}: {:?}", out.diagnostics);
        assert!(!out.has_top_level_await, "{src:?} 被误标为顶层 await");
    }
}

#[test]
fn top_level_await_rejected_in_script_and_sync_fn() {
    let interner = Interner::new();
    // Script 不是模块：`await x` 不是 await 表达式（`await` 退化为标识符，两个标识符相邻 → 报错）。
    let out = parse("const a = await fetch('u');", &interner, SourceType::Script);
    assert!(out.has_errors(), "Script 顶层 await 不应被接受");
    assert!(!out.has_top_level_await);
    // 非 async 函数体内仍禁止（不因模块顶层放行而泄漏进去）。
    let out = parse(
        "function f() { const a = await g(); }",
        &interner,
        SourceType::Module,
    );
    assert!(out.has_errors(), "非 async 函数内 await 不应被接受");
    assert!(!out.has_top_level_await);
    // class static 块同理（规范禁止）。
    let out = parse(
        "class C { static { const a = await g(); } }",
        &interner,
        SourceType::Module,
    );
    assert!(out.has_errors(), "static 块内 await 不应被接受");
}

#[test]
fn parse_fingerprint_isolated_by_parse_configuration() {
    let interner = Interner::new();
    let source = "const value = input?.field;";
    let module = parse(source, &interner, SourceType::Module);
    let script = parse(source, &interner, SourceType::Script);
    assert_ne!(
        module.module.structure_hash(),
        script.module.structure_hash(),
        "同一源码的 module/script 解析结果必须使用不同指纹"
    );

    let mut transform_features = wake_transform_ecma_env::FeatureSet::default();
    transform_features.insert(wake_transform_ecma_env::EcmaFeature::OptionalChaining);
    let lowered = parse_with(
        source,
        &interner,
        SourceType::Module,
        ParseOptions {
            transform_features,
            ..ParseOptions::default()
        },
    );
    assert_ne!(
        module.module.structure_hash(),
        lowered.module.structure_hash(),
        "lowering 配置必须参与指纹"
    );

    let jsx = "const view = <Widget />;";
    let production = parse_with(jsx, &interner, SourceType::Jsx, ParseOptions::default());
    let development = parse_with(
        jsx,
        &interner,
        SourceType::Jsx,
        ParseOptions {
            jsx_dev: true,
            file_name: "src/view.jsx",
            ..ParseOptions::default()
        },
    );
    assert_ne!(
        production.module.structure_hash(),
        development.module.structure_hash(),
        "JSX dev 与 production 解析结果必须使用不同指纹"
    );
}

#[test]
fn parse_output_owns_the_exact_source_used_by_ast_spans() {
    let interner = Interner::new();
    let output = {
        let source = String::from("export const answer = 42;");
        parse(&source, &interner, SourceType::Module)
    };

    assert_eq!(output.module.source(), Some("export const answer = 42;"));
}

#[test]
fn parser_owned_ast_records_whether_recovery_reported_errors() {
    let interner = Interner::new();
    let valid = parse("value", &interner, SourceType::Module);
    assert!(!valid.has_errors(), "{:?}", valid.diagnostics);
    assert_eq!(valid.module.parser_had_errors(), Some(false));

    let invalid = parse("0x", &interner, SourceType::Module);
    assert!(invalid.has_errors(), "bare radix prefix must be rejected");
    assert_eq!(invalid.module.parser_had_errors(), Some(true));
}

#[test]
fn no_panic_on_garbage() {
    // 错误恢复：乱码不应 panic，且总能到达 EOF。
    let interner = Interner::new();
    for src in [
        "}{)(",
        "const = = =",
        "function (",
        "class {",
        "if if if",
        "((((",
        "]]]",
        "({ ; })",
    ] {
        let out = parse(src, &interner, SourceType::Module);
        let _ = out.dependencies;
    }
}

#[test]
fn runtime_polyfills_are_module_local_and_scope_aware() {
    use wake_transform_ecma_env::{BrowserTarget, TargetEnv};
    let dependencies = |version: &str, enabled: bool, source: &str| {
        let env =
            TargetEnv::new(vec![BrowserTarget::new("chrome", version)]).with_polyfills(enabled);
        let interner = Interner::new();
        let parsed = parse_with(
            source,
            &interner,
            SourceType::Module,
            ParseOptions {
                transform_features: env.required_features(),
                ..Default::default()
            },
        );
        assert!(!parsed.has_errors(), "{:?}", parsed.diagnostics);
        parsed
            .dependencies
            .iter()
            .map(|d| d.specifier.as_str().unwrap().to_owned())
            .collect::<Vec<_>>()
    };
    let source = "const a=[2,1]; a.toSorted();a.toSorted();a.includes(2);Promise.allSettled([])";
    assert_eq!(
        dependencies("70", true, source),
        [
            "@crab-dev/wake-polyfill/es.array.to-sorted",
            "@crab-dev/wake-polyfill/es.promise.all-settled"
        ]
    );
    assert_eq!(
        dependencies(
            "70",
            true,
            "import '@crab-dev/wake-polyfill/es.array.to-sorted'; [2,1].toSorted();"
        ),
        ["@crab-dev/wake-polyfill/es.array.to-sorted"]
    );
    assert!(dependencies("70", false, source).is_empty());
    assert!(dependencies("120", true, "Promise.allSettled([]);").is_empty());
    assert!(
        dependencies(
            "70",
            true,
            "function f(Promise){Promise.allSettled([])} const obj={toSorted(){}};obj.toSorted();"
        )
        .is_empty()
    );
    assert_eq!(
        dependencies("70", true, "const {groupBy}=Object; Object['groupBy']([]);"),
        ["@crab-dev/wake-polyfill/es.object.group-by"]
    );
}

#[test]
fn polyfill_usage_above_chrome_69() {
    use wake_transform_ecma_env::{BrowserTarget, TargetEnv};
    let target = TargetEnv::new(vec![BrowserTarget::new("unknown", "1")]).with_polyfills(true);
    let interner = Interner::new();
    for (source, module) in [
        ("Promise.allSettled(xs)", "es.promise.all-settled"),
        ("'abc'.replaceAll('b','')", "es.string.replace-all"),
        ("Object.hasOwn(a,'x')", "es.object.has-own"),
        ("[2,1].toSorted()", "es.array.to-sorted"),
        ("Object.groupBy(xs,f)", "es.object.group-by"),
        ("RegExp.escape(s)", "es.regexp.escape"),
        ("Array.fromAsync(xs)", "es.array.from-async"),
        ("new Set().difference(other)", "es.set.difference.v2"),
        ("Iterator.from(xs).take(2)", "es.iterator.take"),
        ("new Uint8Array(2).toHex()", "es.uint8-array.to-hex"),
        ("new Map().getOrInsert('x',2)", "es.map.get-or-insert"),
        ("Symbol.dispose", "es.symbol.dispose"),
        ("[].values().map(f)", "es.iterator.map"),
        ("new Error(msg, {cause})", "es.error.cause"),
        (
            "new AggregateError([], msg, {cause})",
            "es.aggregate-error.cause",
        ),
        (
            "Uint8Array.fromHex(s).toSorted()",
            "es.typed-array.to-sorted",
        ),
    ] {
        let parsed = parse_with(
            source,
            &interner,
            SourceType::Module,
            ParseOptions {
                transform_features: target.required_features(),
                ..Default::default()
            },
        );
        assert!(!parsed.has_errors(), "{source} {:?}", parsed.diagnostics);
        assert!(
            parsed.dependencies.iter().any(|d| d.specifier.as_str()
                == Some(format!("@crab-dev/wake-polyfill/{module}").as_str())),
            "{source} {module} {:?}",
            parsed.dependencies
        );
    }
}

#[test]
fn polyfills_skip_unreachable_uses_and_shadowed_loop_names() {
    use wake_transform_ecma_env::{BrowserTarget, TargetEnv};
    let env = TargetEnv::new(vec![BrowserTarget::new("chrome", "70")]).with_polyfills(true);
    let interner = Interner::new();
    for source in [
        "if(false) Object.groupBy(a,f);",
        "false && [2,1].toSorted();",
        "function read(xs){ return xs.map(f).filter(g).includes(x) }",
        "new Map().set(key,value);Promise.resolve(1);Object.entries(o);",
        "true ? 42 : Promise.allSettled([]);",
        "for (const Object of objects) Object.groupBy(a,f);",
        "const custom={toSorted(){}};custom.toSorted()",
        "import {Promise} from 'user'; Promise.allSettled([])",
        "function f(){if(flag){var Promise=custom} Promise.allSettled([])}",
        "function f({Object}) {Object.groupBy([])}",
    ] {
        let parsed = parse_with(
            source,
            &interner,
            SourceType::Module,
            ParseOptions {
                transform_features: env.required_features(),
                ..Default::default()
            },
        );
        assert!(!parsed.has_errors(), "{source} {:?}", parsed.diagnostics);
        assert!(
            !parsed.dependencies.iter().any(|d| d
                .specifier
                .as_str()
                .unwrap()
                .starts_with("@crab-dev/wake-polyfill/")),
            "{source} {:?}",
            parsed.dependencies
        );
    }
}

#[test]
fn every_runtime_entry_has_a_usage_or_prerequisite() {
    use wake_transform_ecma_env::{BrowserTarget, TargetEnv};
    let target = TargetEnv::new(vec![BrowserTarget::new("unknown", "1")]).with_polyfills(true);
    let names = Interner::new();
    let cases = include_str!("../tests/fixtures/polyfill.tsv");
    let mut missing = Vec::new();
    assert!(
        target
            .required_polyfills()
            .iter()
            .eq(cases.lines().map(|row| row.split_once('\t').unwrap().0))
    );
    for row in cases.lines() {
        let (module, source) = row.split_once('\t').unwrap();
        let result = parse_with(
            source,
            &names,
            SourceType::Module,
            ParseOptions {
                transform_features: target.required_features(),
                ..Default::default()
            },
        );
        assert!(!result.has_errors(), "{source} {:?}", result.diagnostics);
        let expected = format!("@crab-dev/wake-polyfill/{module}");
        if !result
            .dependencies
            .iter()
            .any(|dep| dep.specifier.as_str() == Some(&expected))
        {
            missing.push(row)
        }
    }
    assert!(missing.is_empty(), "{missing:#?}");
}

#[test]
fn script_lexical_goals_and_loop_heads() {
    for (kind, src, valid) in [
        (
            SourceType::Script,
            "a/*\u{2028}*/b; delete\u{a0}x; /x/g\u{3000};",
            true,
        ),
        (
            SourceType::Script,
            "<!-- open\n x = y-->10;\n --> close",
            true,
        ),
        (SourceType::Module, "<!-- open\nx()", false),
        (
            SourceType::Script,
            "for (let in xs) {} for (async of => {}; ; ) {}",
            true,
        ),
        (SourceType::Module, "for (let in xs) {}", false),
        (SourceType::Script, "for (async of xs) {}", false),
        (SourceType::Module, "for await (async of xs) {}", true),
        (
            SourceType::Module,
            "for (const [x='a' in obj] of list) {}",
            true,
        ),
        (SourceType::Module, "import 'm'\nwith {type:'json'}", true),
        (
            SourceType::Module,
            "const x = function(){} / 2; if(x) /re/.test(s)",
            true,
        ),
    ] {
        let parsed = parse(src, &Interner::new(), kind);
        assert_eq!(
            !parsed.has_errors(),
            valid,
            "{src} {:?}",
            parsed.diagnostics
        );
    }
}

#[test]
fn typescript_contexts_keep_nested_conditionals_bounded() {
    let nested = format!("{}done;", "a ? (b) : c => ".repeat(32));
    for src in [
        &nested[..],
        "type R<F> = F extends (...args: infer A) => infer T ? T : never;",
        "type T<X> = X extends (infer U extends number ? 1 : 0) ? U : never;",
        "class C { #x = 0; get<T>(a:C):typeof a.#x {return a.#x} }",
        "export default interface I { is(): boolean }",
        "try {} catch (e: unknown) {}",
        "import {type as, type default as T} from 'm';",
        "const C = class implements I {}",
    ] {
        let parsed = parse(src, &Interner::new(), SourceType::TypeScript);
        assert!(!parsed.has_errors(), "{src} {:?}", parsed.diagnostics);
    }
}

#[test]
fn require_dependencies_only_intern_used_names() {
    let interner = Interner::new();
    let result = parse(
        "export const x = render('x');",
        &interner,
        SourceType::Module,
    );
    assert!(!result.has_errors());
    assert!(interner.lookup("require").is_none());
    let result = parse(r"re\u0071uire('dep');", &interner, SourceType::Module);
    assert!(!result.has_errors());
    assert_eq!(result.dependencies.len(), 1);
    assert_eq!(result.dependencies[0].specifier, "dep");
}

#[test]
fn early_errors_respect_context_and_cover_grammar() {
    for (bad, good) in [
        ("'use strict'; with(x){}", r#"'use\x20strict'; with(x){}"#),
        ("function f(a,a){'use strict'}", "function f(a,a){}"),
        ("function f(x=1){'use strict'}", "function f(x=1){}"),
        (
            "class C {#x;static #x;}",
            "class C {get #x(){} set #x(v){}}",
        ),
        (
            "class C {m(){super.#x}}",
            "class C extends B {m(){super.x()}}",
        ),
        ("let x; {var x;}", "let x; {let x;}"),
        (
            "outer:{continue outer;}",
            "outer:while(true){continue outer;}",
        ),
        (
            "while(1){function f(){break;}}",
            "while(1){function f(){}break;}",
        ),
        ("async(x=await)=>x", "async(x=1)=>x"),
        ("(a?.b)++", "(a?.b).c++"),
        ("({a=1})", "({a=1}=obj)"),
        ("[...x,]=obj", "[...x]=obj"),
        (
            "({__proto__:0,__proto__:1})",
            "({__proto__:0,['__proto__']:1})",
        ),
        ("try{}catch({a}){var a}", "try{}catch(a){var a}"),
        ("function* g(){(x=yield)=>x}", "function* g(){yield 1}"),
        ("var x=/a/gg;", "var x=/a/gi;"),
    ] {
        let result = parse(bad, &Interner::new(), SourceType::Script);
        assert!(result.has_errors(), "accepted {bad}");
        parse_ok(good, SourceType::Script);
    }
}
#[test]
fn module_declarations_and_exports_have_one_scope() {
    for bad in [
        "export {missing}",
        "export const x=1;export {x};",
        "export default 1;export default 2;",
        "import {eval} from 'm';",
        "var x;function x(){}",
    ] {
        assert!(
            parse(bad, &Interner::new(), SourceType::Module).has_errors(),
            "{bad}"
        );
    }
    parse_ok(
        "export {x};const x=1;export {y} from 'm';",
        SourceType::Module,
    );
}

#[test]
fn standalone_grammar_restrictions_preserve_default_typescript() {
    let interner = Interner::new();
    for src in [
        "module M {}",
        "declare module M.P {}",
        "namespace N { const a = 1; export {a}; }",
        "import('x',)",
    ] {
        let normal = parse(src, &interner, SourceType::TypeScript);
        assert!(!normal.has_errors(), "{src}");
        let restricted = crate::parse_with_syntax(
            src,
            &interner,
            SourceType::TypeScript,
            crate::SyntaxOptions {
                strict_namespaces: true,
                legacy_import_call: true,
                ..Default::default()
            },
        );
        assert!(restricted.has_errors(), "{src}");
    }
}

#[test]
fn strict_namespace_exports_are_allowed_in_ambient_declarations() {
    let out = crate::parse_with_syntax(
        "var x: number; declare namespace N { export { x }; }",
        &Interner::new(),
        SourceType::TypeScript,
        crate::SyntaxOptions {
            strict_namespaces: true,
            ..Default::default()
        },
    );
    assert!(!out.has_errors(), "{:?}", out.diagnostics);
}

#[test]
fn typed_early_errors_precede_erasure() {
    for (bad, good) in [
        (
            "export default class A {} export default class B {}",
            "export default class A {} export class B {}",
        ),
        (
            "class C { constructor() {} constructor(x: number) {} }",
            "class C { constructor(); constructor(x?: number) {} }",
        ),
        (
            "try {} catch ({x}) { if (ok) var x; }",
            "try {} catch ({x}) { function inner() { var x; } }",
        ),
        (
            "with (obj) {} export {obj};",
            "const obj = {}; export {obj};",
        ),
        (
            "class C { f(x: any) { return x.#a } }",
            "class C { #a = 0; f() {return this.#a} }",
        ),
    ] {
        assert!(
            parse(bad, &Interner::new(), SourceType::TypeScript).has_errors(),
            "{bad}"
        );
        parse_ok(good, SourceType::TypeScript);
    }
}

#[test]
fn hoisting_follows_function_boundaries_and_loop_heads() {
    for (bad, good) in [
        (
            "let x; if (a) { for (var {x} of b) {} }",
            "let x; if (a) { (()=>{var x})() }",
        ),
        (
            "for (let x of a) { if (ok) var x; }",
            "for (let x of a) { function f() {var x;} }",
        ),
        ("let x; {var x;}", "let x; class C {static {var x}}"),
        ("try{}catch({x}) {var x;}", "try{}catch(x) {var x;}"),
        ("let x; {var x;}", "{var x;} {let x;}"),
    ] {
        assert!(
            parse(bad, &Interner::new(), SourceType::Script).has_errors(),
            "{bad}"
        );
        parse_ok(good, SourceType::Script);
    }
}

#[test]
fn cover_targets_survive_nested_literals_without_lowering() {
    for bad in [
        "[{key: (a = 1)}] = src",
        "for ([{key: (a = 1)}] of src) {}",
        "const o = { nested: { a = 1 } };",
        "const o = { nested: { __proto__: 1, __proto__: 2 } };",
        "const f = ([{key: (a)}]) => a;",
        r"consume(\u0069f);",
    ] {
        assert!(
            parse(bad, &Interner::new(), SourceType::Module).has_errors(),
            "{bad}"
        );
    }
    for good in [
        "[{key: a = 1, ...rest}] = src;",
        "for ([{key: a, ...rest}] of src) {}",
        "const f = ([{key: a = 1}]) => a;",
        r"consume(\u0061, a);",
    ] {
        parse_ok(good, SourceType::Module);
    }
}
