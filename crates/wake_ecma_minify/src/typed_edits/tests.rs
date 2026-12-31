use super::*;
use wake_common::Interner;
use wake_ecma_ast::{SourceType, Statement};

fn lower(source: &str) -> TypedProgram {
    lower_as(source, SourceType::Script)
}

fn lower_as(source: &str, source_type: SourceType) -> TypedProgram {
    let interner = Interner::new();
    let parsed = wake_ecma_parser::parse(source, &interner, source_type);
    assert!(!parsed.has_errors(), "{:?}", parsed.diagnostics);
    parsed.module.with_ast(|program| {
        let semantic = wake_ecma_semantic::analyze(program, &interner);
        TypedProgram::lower(program, &interner, Some(&semantic)).unwrap()
    })
}

fn owner(source: &str) -> TypedExpressionOwner {
    let interner = Interner::new();
    let parsed = wake_ecma_parser::parse(source, &interner, SourceType::Script);
    assert!(!parsed.has_errors(), "{:?}", parsed.diagnostics);
    parsed.module.with_ast(|program| {
        let semantic = wake_ecma_semantic::analyze(program, &interner);
        let Statement::Expression(statement) = &program.body[0] else {
            panic!("owner fixture must contain one expression statement")
        };
        crate::typed_ir::lower_expression_owner(&statement.expression, &interner, Some(&semantic))
            .unwrap()
    })
}

fn body(program: &TypedProgram) -> Vec<NodeId> {
    let IrNodeData::Program { body, .. } =
        program.node(program.root()).expect("program root").data()
    else {
        panic!("expected program root")
    };
    program.list(*body).unwrap().items().to_vec()
}

fn source_span(program: &TypedProgram, predicate: impl Fn(NodeId, &IrNodeData) -> bool) -> Span {
    program
        .preorder()
        .unwrap()
        .into_iter()
        .find_map(|node| {
            let record = program.node(node).unwrap();
            let IrOrigin::Source(span) = record.origin() else {
                return None;
            };
            predicate(node, record.data()).then_some(span)
        })
        .expect("source-backed fixture node")
}

fn binding_span(program: &TypedProgram, spelling: &str) -> Span {
    source_span(program, |_, data| {
        let IrNodeData::Identifier { name } = data else {
            return false;
        };
        let IrNodeData::Name { name } = program.node(*name).unwrap().data() else {
            return false;
        };
        let name = program.name(*name).unwrap();
        name.role() == NameRole::Binding && name.original() == spelling
    })
}

fn call_name(program: &TypedProgram, expression: NodeId) -> Option<&str> {
    let IrNodeData::CallExpression { callee, .. } =
        program.node(expression).expect("expression node").data()
    else {
        return None;
    };
    let IrNodeData::Identifier { name } = program.node(*callee)?.data() else {
        return None;
    };
    let IrNodeData::Name { name } = program.node(*name)?.data() else {
        return None;
    };
    Some(program.name(*name)?.original())
}

fn declaration_initializer(program: &TypedProgram, statement: NodeId) -> NodeId {
    let IrNodeData::VariableDeclaration { declarations, .. } =
        program.node(statement).unwrap().data()
    else {
        panic!("expected declaration")
    };
    let declarator = program.list(*declarations).unwrap().items()[0];
    let IrNodeData::VariableDeclarator {
        initializer: Some(initializer),
        ..
    } = program.node(declarator).unwrap().data()
    else {
        panic!("expected initialized declarator")
    };
    *initializer
}

#[test]
fn css_expression_edit_is_structural_and_reanchored() {
    let mut program = lower("const style=css`color:red`; ");
    let target = source_span(&program, |_, data| {
        matches!(data, IrNodeData::TaggedTemplateExpression { .. })
    });
    let input = TypedEditInput {
        expression_edits: vec![TypedTrustedExpressionEdit::new(
            target,
            owner("({className:'wake'})"),
        )],
        ..TypedEditInput::default()
    };
    let report = apply_typed_edits(&mut program, &input).unwrap();
    assert_eq!(report.change_count, 1);
    let initializer = declaration_initializer(&program, body(&program)[0]);
    assert!(matches!(
        program.node(initializer).unwrap().data(),
        IrNodeData::ObjectExpression { .. }
    ));
    assert_eq!(
        program.node(initializer).unwrap().origin(),
        trusted_origin(target)
    );
    assert!(program.preorder().unwrap().into_iter().all(|node| {
        if node == initializer || is_descendant(&program, node, initializer) {
            program.node(node).unwrap().origin() == trusted_origin(target)
        } else {
            true
        }
    }));
    assert!(!program.preorder().unwrap().into_iter().any(|node| {
        matches!(
            program.node(node).unwrap().data(),
            IrNodeData::TaggedTemplateExpression { .. }
        )
    }));
}

#[test]
fn primitive_object_and_arrow_defines_replace_only_unresolved_reads() {
    let mut program = lower("const a=FLAG,b=CONFIG,c=FACTORY;");
    let input = TypedEditInput {
        defines: vec![
            TypedValidatedDefine::primitive("FLAG", ConstVal::Bool(false)),
            TypedValidatedDefine::expression("CONFIG", owner("({mode:'test'})")),
            TypedValidatedDefine::expression("FACTORY", owner("value=>value")),
        ],
        ..TypedEditInput::default()
    };
    let report = apply_typed_edits(&mut program, &input).unwrap();
    assert_eq!(report.change_count, 3);
    let variants = program
        .preorder()
        .unwrap()
        .into_iter()
        .filter_map(|node| match program.node(node).unwrap().data() {
            IrNodeData::BooleanLiteral { value: false } => Some("bool"),
            IrNodeData::ObjectExpression { .. } => Some("object"),
            IrNodeData::ArrowFunction { .. } => Some("arrow"),
            _ => None,
        })
        .collect::<Vec<_>>();
    assert!(variants.contains(&"bool"));
    assert!(variants.contains(&"object"));
    assert!(variants.contains(&"arrow"));
}

#[test]
fn dotted_define_matches_an_import_meta_root() {
    let mut program = lower_as(
        "consume(import.meta.hot,import.meta.url);",
        SourceType::Module,
    );
    let input = TypedEditInput {
        defines: vec![TypedValidatedDefine::primitive(
            "import.meta.hot",
            ConstVal::Bool(false),
        )],
        ..TypedEditInput::default()
    };
    let report = apply_typed_edits(&mut program, &input).unwrap();
    assert_eq!(report.change_count, 1);
    assert!(program.preorder().unwrap().into_iter().any(|node| matches!(
        program.node(node).unwrap().data(),
        IrNodeData::BooleanLiteral { value: false }
    )));
    assert_eq!(
        program
            .preorder()
            .unwrap()
            .into_iter()
            .filter(|node| matches!(
                program.node(*node).unwrap().data(),
                IrNodeData::MetaProperty { .. }
            ))
            .count(),
        1,
        "the unrelated import.meta.url chain must remain"
    );
}

#[test]
fn shorthand_define_expands_value_without_renaming_the_key() {
    let mut program = lower("const value={DEBUG};");
    let input = TypedEditInput {
        defines: vec![TypedValidatedDefine::primitive(
            "DEBUG",
            ConstVal::Bool(false),
        )],
        ..TypedEditInput::default()
    };
    apply_typed_edits(&mut program, &input).unwrap();
    let property = program
        .preorder()
        .unwrap()
        .into_iter()
        .find(|node| {
            matches!(
                program.node(*node).unwrap().data(),
                IrNodeData::ObjectProperty { .. }
            )
        })
        .unwrap();
    let IrNodeData::ObjectProperty {
        key,
        value,
        shorthand,
        ..
    } = program.node(property).unwrap().data()
    else {
        unreachable!()
    };
    assert!(!shorthand);
    assert_eq!(property_key_text(&program, *key).as_deref(), Some("DEBUG"));
    assert!(matches!(
        program.node(*value).unwrap().data(),
        IrNodeData::BooleanLiteral { value: false }
    ));
}

#[test]
fn define_never_rewrites_assignment_update_delete_or_for_of_targets() {
    let mut program = lower("FLAG=1;FLAG++;delete FLAG;for(FLAG of values){};consume(FLAG);");
    let input = TypedEditInput {
        defines: vec![TypedValidatedDefine::primitive(
            "FLAG",
            ConstVal::Bool(false),
        )],
        ..TypedEditInput::default()
    };
    let report = apply_typed_edits(&mut program, &input).unwrap();
    assert_eq!(report.change_count, 1);
    let remaining = program
        .preorder()
        .unwrap()
        .into_iter()
        .filter(|node| match program.node(*node).unwrap().data() {
            IrNodeData::Name { name } => program.name(*name).unwrap().original() == "FLAG",
            _ => false,
        })
        .count();
    assert_eq!(remaining, 4);
}

#[test]
fn overlapping_edit_and_removal_fail_atomically() {
    let mut program = lower("const binding=compute();");
    let statement = source_span(&program, |_, data| {
        matches!(data, IrNodeData::VariableDeclaration { .. })
    });
    let expression = source_span(&program, |_, data| {
        matches!(data, IrNodeData::CallExpression { .. })
    });
    let before = program.fingerprint();
    let input = TypedEditInput {
        expression_edits: vec![TypedTrustedExpressionEdit::new(
            expression,
            owner("replacement()"),
        )],
        removals: vec![TypedTrustedRemoval::statement(statement)],
        ..TypedEditInput::default()
    };
    assert!(matches!(
        apply_typed_edits(&mut program, &input),
        Err(TypedEditError::Conflict { .. })
    ));
    assert_eq!(program.fingerprint(), before);
}

#[test]
fn trusted_literal_edit_does_not_accidentally_create_a_directive() {
    let mut program = lower("\"use strict\";\"next\";body();");
    let target = source_span(
        &program,
        |_, data| matches!(data, IrNodeData::StringLiteral { value } if value == "use strict"),
    );
    let input = TypedEditInput {
        expression_edits: vec![TypedTrustedExpressionEdit::new(
            target,
            owner("'replacement'"),
        )],
        ..TypedEditInput::default()
    };
    apply_typed_edits(&mut program, &input).unwrap();
    let directives = body(&program)
        .into_iter()
        .filter(|statement| {
            matches!(
                program.node(*statement).unwrap().data(),
                IrNodeData::ExpressionStatement {
                    directive: true,
                    ..
                }
            )
        })
        .count();
    assert_eq!(directives, 0);
}

#[test]
fn trusted_statement_removal_does_not_delete_a_directive() {
    let mut program = lower("'use strict';boot();");
    let directive = source_span(&program, |_, data| {
        matches!(
            data,
            IrNodeData::ExpressionStatement {
                directive: true,
                ..
            }
        )
    });
    let input = TypedEditInput {
        removals: vec![TypedTrustedRemoval::statement(directive)],
        ..TypedEditInput::default()
    };
    let report = apply_typed_edits(&mut program, &input).unwrap();
    assert_eq!(report.change_count, 0);
    assert!(matches!(
        program.node(body(&program)[0]).unwrap().data(),
        IrNodeData::ExpressionStatement {
            directive: true,
            ..
        }
    ));
}

#[test]
fn binding_removal_preserves_initializer_evaluation_order() {
    let mut program = lower("const a=first(),b=second(),c=third();after();");
    let target = binding_span(&program, "b");
    let input = TypedEditInput {
        removals: vec![TypedTrustedRemoval::binding(target)],
        ..TypedEditInput::default()
    };
    apply_typed_edits(&mut program, &input).unwrap();
    let statements = body(&program);
    assert_eq!(statements.len(), 4);
    assert_eq!(
        call_name(&program, declaration_initializer(&program, statements[0])),
        Some("first")
    );
    let IrNodeData::ExpressionStatement { expression, .. } =
        program.node(statements[1]).unwrap().data()
    else {
        panic!("removed initializer must become an expression statement")
    };
    assert_eq!(call_name(&program, *expression), Some("second"));
    assert_eq!(
        call_name(&program, declaration_initializer(&program, statements[2])),
        Some("third")
    );
    let IrNodeData::ExpressionStatement { expression, .. } =
        program.node(statements[3]).unwrap().data()
    else {
        panic!("expected trailing statement")
    };
    assert_eq!(call_name(&program, *expression), Some("after"));
}

#[test]
fn dependency_report_uses_only_live_root_reachable_origins() {
    let mut program = lower("keep(one, two, three);drop();");
    let calls = program
        .preorder()
        .unwrap()
        .into_iter()
        .filter_map(|node| match program.node(node).unwrap().data() {
            IrNodeData::CallExpression { .. } => match program.node(node).unwrap().origin() {
                IrOrigin::Source(span) => Some((node, span)),
                _ => None,
            },
            _ => None,
        })
        .collect::<Vec<_>>();
    assert_eq!(calls.len(), 2);
    let drop_statement = source_span(&program, |node, data| {
        let IrNodeData::ExpressionStatement { expression, .. } = data else {
            return false;
        };
        call_name(&program, *expression) == Some("drop") && node != calls[0].0
    });
    let input = TypedEditInput {
        removals: vec![TypedTrustedRemoval::statement(drop_statement)],
        dependencies: vec![
            TypedEditDependency {
                specifier: "keep-dependency".into(),
                origin: IrOrigin::Source(calls[0].1),
            },
            TypedEditDependency {
                specifier: "drop-dependency".into(),
                origin: IrOrigin::Source(calls[1].1),
            },
            TypedEditDependency {
                specifier: "trusted-runtime".into(),
                origin: IrOrigin::Synthetic {
                    anchor: None,
                    kind: SyntheticOriginKind::TrustedEdit,
                },
            },
        ],
        ..TypedEditInput::default()
    };
    let report = apply_typed_edits(&mut program, &input).unwrap();
    assert_eq!(
        report
            .retained_dependencies
            .iter()
            .map(|dependency| dependency.specifier.as_str())
            .collect::<Vec<_>>(),
        vec!["keep-dependency", "trusted-runtime"]
    );

    // Feed the indexed path the same removed node, live duplicates and
    // unanchored runtime edge, plus a different origin with the live span.
    let mut dependencies = input.dependencies;
    dependencies.push(TypedEditDependency {
        specifier: "unrelated".into(),
        origin: IrOrigin::Synthetic {
            anchor: Some(calls[0].1),
            kind: SyntheticOriginKind::TrustedEdit,
        },
    });
    let copies = LINEAR_RETENTION_LIMIT + 1;
    let wide: Vec<_> = dependencies
        .iter()
        .cycle()
        .take(copies * dependencies.len())
        .cloned()
        .collect();
    LINEAR_ORIGIN_CANDIDATES.set(0);
    let actual = retain_live_dependencies(&program, &wide).unwrap();
    assert_eq!(LINEAR_ORIGIN_CANDIDATES.get(), 0);
    assert_eq!(actual.len(), copies * 2);
    for pair in actual.chunks(2) {
        assert_eq!(pair, report.retained_dependencies);
    }
}

#[test]
fn dependency_only_edit_input_keeps_the_owned_arena_in_place() {
    let mut program = lower("consume(value);");
    let call_origin = program
        .preorder()
        .unwrap()
        .into_iter()
        .find_map(|node| match program.node(node).unwrap().data() {
            IrNodeData::CallExpression { .. } => Some(program.node(node).unwrap().origin()),
            _ => None,
        })
        .expect("call origin");
    let input = TypedEditInput {
        dependencies: vec![TypedEditDependency {
            specifier: "dependency".into(),
            origin: call_origin,
        }],
        ..TypedEditInput::default()
    };
    let nodes = program.nodes().as_ptr();
    let lists = program.lists().as_ptr();
    let names = program.names().as_ptr();

    let report = apply_typed_edits(&mut program, &input).unwrap();

    assert_eq!(report.change_count, 0);
    assert_eq!(report.retained_dependencies, input.dependencies);
    assert_eq!(program.nodes().as_ptr(), nodes);
    assert_eq!(program.lists().as_ptr(), lists);
    assert_eq!(program.names().as_ptr(), names);
}

#[test]
fn nonmatching_validated_defines_keep_the_owned_arena_in_place() {
    let mut program = lower("globalThis.registry=1;");
    let input = TypedEditInput {
        defines: vec![TypedValidatedDefine::primitive(
            "process.env.NODE_ENV",
            ConstVal::Str("production".into()),
        )],
        ..TypedEditInput::default()
    };
    let nodes = program.nodes().as_ptr();
    let lists = program.lists().as_ptr();
    let names = program.names().as_ptr();

    let report = apply_typed_edits(&mut program, &input).unwrap();

    assert_eq!(report.change_count, 0);
    assert!(report.retained_dependencies.is_empty());
    assert_eq!(program.nodes().as_ptr(), nodes);
    assert_eq!(program.lists().as_ptr(), lists);
    assert_eq!(program.names().as_ptr(), names);
}

#[test]
fn selected_define_prunes_its_children_but_not_later_siblings() {
    let program = lower("config.flags.debug; config.flags; config.flags.debug;");
    let mut defines = vec![
        TypedValidatedDefine::primitive("config", ConstVal::Bool(false)),
        TypedValidatedDefine::primitive("config.flags", ConstVal::Bool(false)),
        TypedValidatedDefine::primitive("config.flags.debug", ConstVal::Bool(true)),
    ];
    for _ in 0..2 {
        let indices: Vec<_> = collect_define_candidates(&program, &defines)
            .unwrap()
            .into_iter()
            .map(|candidate| candidate.define)
            .collect();
        assert_eq!(indices, [2, 1, 2]);
        for name in ["unused", "other"] {
            defines.push(TypedValidatedDefine::primitive(name, ConstVal::Bool(false)));
        }
    }
}
