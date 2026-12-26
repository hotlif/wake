use super::*;
use wake_common::{Interner, Span};
use wake_ecma_ast::{SourceType, Statement};

use crate::typed_edits::{TypedEditInput, TypedTrustedExpressionEdit, apply_typed_edits};
use crate::typed_ir::{IrOrigin, TypedExpressionOwner, lower_expression_owner};

fn lower(source: &str) -> TypedProgram {
    lower_with_source_type(source, SourceType::Script)
}

#[test]
fn branch_candidates_match_a_fresh_walk_after_folding() {
    let source = "if(1+2===3){use(false?lost():true&&ok())}else{gone()} let z=(2-2)||live();";
    let mut reference = lower(source);
    let mut fused = reference.clone();
    let mut candidates = BranchCandidates::default();
    let nodes = fused.preorder_validated().unwrap();
    let folds = candidates.fold(&mut fused, &nodes).unwrap();
    assert_eq!(candidates.0.len(), 4);
    let branches = candidates.simplify(&mut fused).unwrap();
    assert!(folds > 0 && branches > 0);
    for (kind, count) in [
        (TypedPassKind::PrimitiveFolding, folds),
        (TypedPassKind::BranchSimplification, branches),
    ] {
        assert_eq!(
            run_typed_pass(&mut reference, TypedPassOptions::default(), kind).unwrap(),
            count
        );
    }
    fused.validate().unwrap();
    assert_eq!(fused.fingerprint(), reference.fingerprint());
}

#[test]
fn consecutive_statement_passes_match_fresh_walks_after_each_rewrite() {
    for source in [
        "function f(){return value}",
        "let a=f();let b=g();log(a);log(b['name']);",
        "function f(){return void 0;dead(()=>{a();b()})} f(); g()['name'];",
    ] {
        let mut reference = lower(source);
        let mut actual = reference.clone();
        let mut passes = StructuralPasses::new(&mut actual);
        let mut expected_walks = 1;
        let options = TypedPassOptions::default();
        for kind in [
            TypedPassKind::DeadStatementCleanup,
            TypedPassKind::StatementMerging,
            TypedPassKind::LatePeephole,
        ] {
            let count = passes.run(options, kind).unwrap();
            assert_eq!(
                count,
                run_typed_pass(&mut reference, options, kind).unwrap()
            );
            assert_eq!(passes.walks, expected_walks);
            expected_walks += usize::from(count > 0);
        }
        actual.validate().unwrap();
        assert_eq!(actual.fingerprint(), reference.fingerprint());
    }
}

#[test]
fn declaration_merging_reuses_declarators_and_nested_initializers() {
    let mut program = lower("const a=f(1);const b=()=>a;let c=g(b);let d={c};let e=[d];");
    let before = (program.nodes().len(), program.names().len());
    let declarators = |p: &TypedProgram| {
        live_nodes(p)
            .into_iter()
            .filter(|&id| {
                matches!(
                    p.node(id).unwrap().data(),
                    IrNodeData::VariableDeclarator { .. }
                )
            })
            .collect::<Vec<_>>()
    };
    let ids = declarators(&program);
    assert_eq!(ids.len(), 5);
    let changes = run_typed_pass(
        &mut program,
        TypedPassOptions::default(),
        TypedPassKind::StatementMerging,
    )
    .unwrap();
    program.validate().unwrap();
    assert_eq!(changes, 3);
    assert_eq!(declarators(&program), ids);
    assert_eq!((program.nodes().len(), program.names().len()), before);
}

fn lower_with_source_type(source: &str, source_type: SourceType) -> TypedProgram {
    let interner = Interner::new();
    let parsed = wake_ecma_parser::parse(source, &interner, source_type);
    assert!(!parsed.has_errors(), "{:?}", parsed.diagnostics);
    parsed.module.with_ast(|program| {
        let semantic = wake_ecma_semantic::analyze(program, &interner);
        TypedProgram::lower(program, &interner, Some(&semantic)).unwrap()
    })
}

fn expression_owner(source: &str) -> TypedExpressionOwner {
    let interner = Interner::new();
    let parsed = wake_ecma_parser::parse(source, &interner, SourceType::Script);
    assert!(!parsed.has_errors(), "{:?}", parsed.diagnostics);
    parsed.module.with_ast(|program| {
        let semantic = wake_ecma_semantic::analyze(program, &interner);
        let Statement::Expression(statement) = &program.body[0] else {
            panic!("owner fixture must contain one expression statement")
        };
        lower_expression_owner(&statement.expression, &interner, Some(&semantic)).unwrap()
    })
}

fn source_span(program: &TypedProgram, predicate: impl Fn(&IrNodeData) -> bool) -> Span {
    program
        .preorder()
        .unwrap()
        .into_iter()
        .find_map(|node| {
            let record = program.node(node).unwrap();
            let IrOrigin::Source(span) = record.origin() else {
                return None;
            };
            predicate(record.data()).then_some(span)
        })
        .expect("source-backed fixture node")
}

fn optimize(source: &str, options: TypedPassOptions) -> (TypedProgram, TypedPassReport) {
    let mut program = lower(source);
    let report = optimize_typed_program(&mut program, options).unwrap();
    program.validate().unwrap();
    (program, report)
}

fn live_nodes(program: &TypedProgram) -> Vec<NodeId> {
    program.preorder().unwrap()
}

fn count(program: &TypedProgram, predicate: impl Fn(&IrNodeData) -> bool) -> usize {
    live_nodes(program)
        .into_iter()
        .filter(|node| predicate(program.node(*node).unwrap().data()))
        .count()
}

fn live_names(program: &TypedProgram) -> Vec<&str> {
    live_nodes(program)
        .into_iter()
        .filter_map(|node| match program.node(node)?.data() {
            IrNodeData::Name { name } => Some(program.name(*name)?.original()),
            _ => None,
        })
        .collect()
}

#[test]
fn pass_order_is_stable_and_explicit() {
    assert_eq!(
        TYPED_PASS_ORDER.map(TypedPassKind::name),
        [
            "primitive-folding",
            "branch-simplification",
            "configured-drops",
            "dead-statement-cleanup",
            "statement-merging",
            "late-peephole",
        ]
    );
}

#[test]
fn folds_only_cost_effective_primitive_operations() {
    let (program, report) = optimize(
        r#"
const sum = 1 + 2;
const text = "a" + "b";
const expensive = 1 / 3;
const negativeZero = 0 * -1;
const bigint = 1n + 2n;
const coercion = value + 1;
"#,
        TypedPassOptions::default(),
    );
    assert!(report.total_changes >= 2);
    assert!(live_nodes(&program).into_iter().any(|node| {
        matches!(
            program.node(node).unwrap().data(),
            IrNodeData::NumberLiteral { value } if *value == 3.0
        )
    }));
    assert!(live_nodes(&program).into_iter().any(|node| {
        matches!(
            program.node(node).unwrap().data(),
            IrNodeData::StringLiteral { value } if value == "ab"
        )
    }));
    // 1/3 grows substantially, -0 is grammar/identity-sensitive, BigInt mixing and unknown
    // coercion stay represented by binary expressions.
    assert!(
        count(&program, |node| matches!(
            node,
            IrNodeData::BinaryExpression { .. }
        )) >= 4
    );
}

#[test]
fn fixed_point_exposes_a_second_constant_folding_opportunity() {
    let (program, report) = optimize("const answer=(true?1:2)+2;", TypedPassOptions::default());
    assert!(
        report.iterations >= 3,
        "one changing round per dependency plus proof round"
    );
    assert_eq!(
        count(&program, |node| matches!(
            node,
            IrNodeData::ConditionalExpression { .. }
        )),
        0
    );
    assert!(live_nodes(&program).into_iter().any(|node| {
        matches!(
            program.node(node).unwrap().data(),
            IrNodeData::NumberLiteral { value } if *value == 3.0
        )
    }));
}

#[test]
fn promotes_known_if_conditional_and_logical_branches_structurally() {
    let (program, _) = optimize(
        r#"
if (true) chosen(); else rejected();
const a = false ? rejectedA() : 1;
const b = false && rejectedB();
const c = null ?? 3;
"#,
        TypedPassOptions::default(),
    );
    assert_eq!(
        count(&program, |node| matches!(
            node,
            IrNodeData::IfStatement { .. }
        )),
        0
    );
    assert_eq!(
        count(&program, |node| matches!(
            node,
            IrNodeData::ConditionalExpression { .. }
        )),
        0
    );
    assert_eq!(
        count(&program, |node| matches!(
            node,
            IrNodeData::LogicalExpression { .. }
        )),
        0
    );
    let names = live_names(&program);
    assert!(names.contains(&"chosen"));
    assert!(!names.contains(&"rejected"));
    assert!(!names.contains(&"rejectedA"));
    assert!(!names.contains(&"rejectedB"));
}

#[test]
fn branch_promotion_clones_nested_function_directives() {
    let (program, _) = optimize(
        r#"
if (true) {
  (function () {
    "use strict";
    chosen();
  })();
}
"#,
        TypedPassOptions::default(),
    );
    assert_eq!(
        count(&program, |node| matches!(
            node,
            IrNodeData::IfStatement { .. }
        )),
        0
    );
    assert_eq!(
        count(&program, |node| matches!(
            node,
            IrNodeData::ExpressionStatement {
                directive: true,
                ..
            }
        )),
        1
    );
    assert!(live_names(&program).contains(&"chosen"));
}

#[test]
fn selected_branch_keeps_its_own_source_origin() {
    let mut program = lower("true?chosen():rejected();");
    let selected_origin = source_span(&program, |data| {
        matches!(data, IrNodeData::CallExpression { .. })
    });

    assert_eq!(
        run_typed_pass(
            &mut program,
            TypedPassOptions::default(),
            TypedPassKind::BranchSimplification,
        )
        .unwrap(),
        1
    );
    let surviving_call = program
        .preorder()
        .unwrap()
        .into_iter()
        .find(|&node| {
            matches!(
                program.node(node).unwrap().data(),
                IrNodeData::CallExpression { .. }
            )
        })
        .expect("selected call remains live");
    assert_eq!(
        program.node(surviving_call).unwrap().origin(),
        IrOrigin::Source(selected_origin)
    );
}

#[test]
fn configured_drops_remove_global_console_and_debugger_but_freeze_local_console() {
    let (program, _) = optimize(
        "debugger;console.log(effect());keep();",
        TypedPassOptions {
            drop_debugger: true,
            drop_console: true,
        },
    );
    let names = live_names(&program);
    assert!(!names.contains(&"effect"));
    assert!(names.contains(&"keep"));
    assert_eq!(
        count(&program, |node| matches!(
            node,
            IrNodeData::DebuggerStatement
        )),
        0
    );

    let (local, _) = optimize(
        "const console={log(){}};console.log(kept());",
        TypedPassOptions {
            drop_debugger: false,
            drop_console: true,
        },
    );
    assert!(live_names(&local).contains(&"kept"));
    assert!(
        count(&local, |node| matches!(
            node,
            IrNodeData::CallExpression { .. }
        )) >= 2
    );
}

#[test]
fn unreachable_expression_is_removed_but_hoisted_var_declaration_survives() {
    let (program, _) = optimize(
        "function f(){return 1;effect();var hoisted;}",
        TypedPassOptions::default(),
    );
    let names = live_names(&program);
    assert!(!names.contains(&"effect"));
    assert!(names.contains(&"hoisted"));
    assert_eq!(
        count(&program, |node| matches!(
            node,
            IrNodeData::VariableDeclaration { .. }
        )),
        1
    );
}

#[test]
fn dead_statement_cleanup_keeps_throwing_primitive_operators() {
    let (program, _) = optimize(
        "1n+1;+1n;null in null;null instanceof null;1+2;",
        TypedPassOptions::default(),
    );
    assert_eq!(
        count(&program, |node| matches!(
            node,
            IrNodeData::BinaryExpression {
                operator: BinaryOperator::Add,
                ..
            }
        )),
        1,
        "mixed BigInt addition must remain observable"
    );
    assert_eq!(
        count(&program, |node| matches!(
            node,
            IrNodeData::UnaryExpression {
                operator: UnaryOperator::Plus,
                ..
            }
        )),
        1,
        "unary plus on BigInt must retain its TypeError"
    );
    for operator in [BinaryOperator::In, BinaryOperator::Instanceof] {
        assert_eq!(
            count(&program, |node| matches!(
                node,
                IrNodeData::BinaryExpression {
                    operator: current,
                    ..
                } if *current == operator
            )),
            1,
            "{operator:?} must retain its primitive-RHS TypeError"
        );
    }
}

#[test]
fn merges_safe_statement_runs_without_merging_using_or_directives() {
    let mut program = lower_with_source_type(
        r#""use strict";let a=sideA();let b=sideB();first();second();using resource=open();using other=open2();"#,
        SourceType::Module,
    );
    optimize_typed_program(&mut program, TypedPassOptions::default()).unwrap();
    program.validate().unwrap();
    assert_eq!(
        count(&program, |node| matches!(
            node,
            IrNodeData::ExpressionStatement {
                directive: true,
                ..
            }
        )),
        1
    );
    let declarations = live_nodes(&program)
        .into_iter()
        .filter_map(|node| match program.node(node)?.data() {
            IrNodeData::VariableDeclaration { kind, declarations } => {
                Some((*kind, program.list(*declarations)?.items().len()))
            }
            _ => None,
        })
        .collect::<Vec<_>>();
    assert!(declarations.contains(&(VarKind::Let, 2)));
    assert_eq!(
        declarations
            .iter()
            .filter(|(kind, _)| *kind == VarKind::Using)
            .count(),
        2
    );
    assert!(live_nodes(&program).into_iter().any(|node| {
        matches!(
            program.node(node).unwrap().data(),
            IrNodeData::SequenceExpression { expressions }
                if program.list(*expressions).unwrap().items().len() == 2
        )
    }));
}

#[test]
fn long_statement_run_planning_has_linear_classification_work() {
    const GROUPS: usize = 8_192;
    let items = (0..GROUPS * 3).collect::<Vec<_>>();
    let classifications = std::cell::Cell::new(0usize);

    let runs = mergeable_runs(&items, |item| {
        classifications.set(classifications.get() + 1);
        match item % 3 {
            0 | 1 => Some(item / 3),
            _ => None,
        }
    });

    assert_eq!(runs.len(), GROUPS);
    assert_eq!(runs.first(), Some(&(0..2)));
    assert_eq!(runs.last(), Some(&((GROUPS - 1) * 3..(GROUPS - 1) * 3 + 2)));
    assert!(
        classifications.get() <= items.len() * 2,
        "each item may terminate one run and start the next, but work must remain linear"
    );
}

#[test]
fn statement_merging_handles_many_short_runs_in_one_long_list() {
    use std::fmt::Write as _;

    const GROUPS: usize = 512;
    let mut source = String::with_capacity(GROUPS * 96);
    for index in 0..GROUPS {
        write!(
                source,
                "let a{index}=left({index});let b{index}=right({index});first({index});second({index});const barrier{index}={index};"
            )
            .unwrap();
    }

    let mut program = lower(&source);
    let changes = run_typed_pass(
        &mut program,
        TypedPassOptions::default(),
        TypedPassKind::StatementMerging,
    )
    .unwrap();

    assert_eq!(changes, GROUPS * 2);
    assert_eq!(
        count(&program, |node| matches!(
            node,
            IrNodeData::VariableDeclaration { .. }
        )),
        GROUPS * 2
    );
    assert_eq!(
        count(&program, |node| matches!(
            node,
            IrNodeData::SequenceExpression { .. }
        )),
        GROUPS
    );
    program.validate().unwrap();
}

#[test]
fn statement_merging_rewrites_nested_lists_before_their_owning_statements() {
    let mut program = lower("(()=>{first();second()})();after();");
    let changes = run_typed_pass(
        &mut program,
        TypedPassOptions::default(),
        TypedPassKind::StatementMerging,
    )
    .unwrap();
    assert_eq!(
        changes, 2,
        "inner and outer expression runs must both merge"
    );
    program.validate().unwrap();
}

#[test]
fn statement_merging_accepts_typescript_namespace_and_enum_runtime_lowering() {
    let mut program = lower_with_source_type(
        "enum Kind{First=1,Second} namespace Bag{export const value=Kind.Second}",
        SourceType::TypeScript,
    );
    run_typed_pass(
        &mut program,
        TypedPassOptions::default(),
        TypedPassKind::StatementMerging,
    )
    .unwrap();
    program.validate().unwrap();
}

#[test]
fn statement_merging_accepts_materialized_decorated_default_export() {
    let mut program = lower_with_source_type(
        "function dec(value){return value}\n@dec export default class Defaulted{@dec field=1}",
        SourceType::TypeScript,
    );
    crate::typed_decorators::materialize_decorators(&mut program).unwrap();
    run_typed_pass(
        &mut program,
        TypedPassOptions::default(),
        TypedPassKind::StatementMerging,
    )
    .unwrap();
    program.validate().unwrap();
}

#[test]
fn statement_merging_accepts_trusted_directive_replacement_with_nested_body() {
    let mut program = lower("\"wake\";next();after();");
    let target = source_span(
        &program,
        |data| matches!(data, IrNodeData::StringLiteral { value } if value == "wake"),
    );
    apply_typed_edits(
        &mut program,
        &TypedEditInput {
            expression_edits: vec![TypedTrustedExpressionEdit::new(
                target,
                expression_owner("(()=>{inside();again()})()"),
            )],
            ..TypedEditInput::default()
        },
    )
    .unwrap();
    run_typed_pass(
        &mut program,
        TypedPassOptions::default(),
        TypedPassKind::StatementMerging,
    )
    .unwrap();
    program.validate().unwrap();
}

#[test]
fn late_peephole_only_converts_static_identifier_brackets() {
    let (program, _) = optimize(
        "sink=obj[\"valid\"];sink2=obj[\"not-valid\"];",
        TypedPassOptions::default(),
    );
    let kinds = live_nodes(&program)
        .into_iter()
        .filter_map(|node| match program.node(node)?.data() {
            IrNodeData::MemberExpression { property_kind, .. } => Some(*property_kind),
            _ => None,
        })
        .collect::<Vec<_>>();
    assert!(kinds.contains(&PropertyKeyKind::Identifier));
    assert!(kinds.contains(&PropertyKeyKind::Computed));
}

#[test]
fn late_peephole_elides_only_effect_free_void_return_arguments() {
    let mut program =
        lower("function compact(){return void 0}function preserve(){return void sideEffect()}");
    let changes = run_typed_pass(
        &mut program,
        TypedPassOptions::default(),
        TypedPassKind::LatePeephole,
    )
    .unwrap();
    assert_eq!(changes, 1);
    program.validate().unwrap();

    let returns = live_nodes(&program)
        .into_iter()
        .filter_map(|node| match program.node(node)?.data() {
            IrNodeData::ReturnStatement { argument } => Some(*argument),
            _ => None,
        })
        .collect::<Vec<_>>();
    assert_eq!(returns.len(), 2);
    assert_eq!(
        returns.iter().filter(|argument| argument.is_none()).count(),
        1
    );
    let preserved = returns.into_iter().flatten().next().unwrap();
    assert!(matches!(
        program.node(preserved).unwrap().data(),
        IrNodeData::UnaryExpression {
            operator: UnaryOperator::Void,
            argument
        } if matches!(
            program.node(*argument).unwrap().data(),
            IrNodeData::CallExpression { .. }
        )
    ));
}

#[test]
fn rewritten_constant_keeps_an_optimization_origin_anchor() {
    let mut program = lower("const value=1+2;");
    let binary = live_nodes(&program)
        .into_iter()
        .find(|node| {
            matches!(
                program.node(*node).unwrap().data(),
                IrNodeData::BinaryExpression { .. }
            )
        })
        .unwrap();
    let expected = match program.node(binary).unwrap().origin() {
        IrOrigin::Source(span) => span,
        other => panic!("unexpected parser origin: {other:?}"),
    };
    optimize_typed_program(&mut program, TypedPassOptions::default()).unwrap();
    let folded = live_nodes(&program)
        .into_iter()
        .find(|node| {
            matches!(
                program.node(*node).unwrap().data(),
                IrNodeData::NumberLiteral { value } if *value == 3.0
            )
        })
        .unwrap();
    assert_eq!(
        program.node(folded).unwrap().origin(),
        IrOrigin::Derived {
            anchor: Some(expected),
            kind: DerivedOriginKind::Optimization,
        }
    );
}

#[test]
fn convergence_cap_returns_a_diagnostic_instead_of_falling_back() {
    let mut rounds = 0;
    let error = run_to_fixed_point(100, || {
        rounds += 1;
        Ok(1)
    })
    .unwrap_err();
    assert_eq!(rounds, 100);
    assert!(matches!(
        error,
        TypedPassError::DidNotConverge {
            iterations: 100,
            last_round_changes: 1
        }
    ));
}

#[test]
fn canonical_void_zero_and_nested_console_drop_reach_a_real_fixed_point() {
    let (_, plain_report) = optimize("const missing=void 0;", TypedPassOptions::default());
    assert_eq!(plain_report.total_changes, 0);
    assert_eq!(plain_report.iterations, 1);

    let (program, dropped_report) = optimize(
        "const result=console.log(effect());",
        TypedPassOptions {
            drop_debugger: false,
            drop_console: true,
        },
    );
    assert!(dropped_report.iterations < MAX_TYPED_FIXED_POINT_ITERATIONS);
    assert!(!live_names(&program).contains(&"effect"));
    assert!(live_nodes(&program).into_iter().any(|node| {
        matches!(
            program.node(node).unwrap().data(),
            IrNodeData::UnaryExpression {
                operator: UnaryOperator::Void,
                ..
            }
        )
    }));
}

#[test]
fn retained_semantics_match_rebuild_after_each_local_edit() {
    for source in [
        "function f(x){first(x);second(()=>x);third(x['key'])} keep(f)",
        "let a=g();let b=()=>a;log(a);log(b['name']);",
        "function f(x){try{a();b(x)}catch(e){fail(e);retry(()=>e)}finally{c();d()}}",
        "function f(x){if(x){use(a);let a=0;let b=1;use(a);use(b)}else{a();b()}}",
        "function f(x){eval('x');use(x);return x['one']['two']}",
        "function f(x){with(x){a();b(()=>x['v'])}}",
        "function f(x){switch(x){case 1: a();b();break;default:c();d()}}",
    ] {
        let mut program = lower(source);
        let mut analysis = TypedAnalysis::rebuild(&program).unwrap();
        let mut passes = StructuralPasses::new(&mut program);
        for kind in [TypedPassKind::StatementMerging, TypedPassKind::LatePeephole] {
            passes
                .run_with_analysis(TypedPassOptions::default(), kind, Some(&mut analysis))
                .unwrap();
            let p = passes.program();
            let full = TypedAnalysis::rebuild(p).unwrap();
            assert_eq!(*analysis, *full, "{source}");
            for node in p.nodes() {
                assert_eq!(
                    analysis.effect(node.id()),
                    full.effect(node.id()),
                    "{source}"
                );
            }
            for id in p.nodes().iter().filter_map(|node| match node.data() {
                IrNodeData::Name { name } => Some(*name),
                _ => None,
            }) {
                assert_eq!(
                    analysis.read_is_definitely_initialized(id),
                    full.read_is_definitely_initialized(id),
                    "{source}"
                );
            }
        }
    }
}

#[test]
fn local_edits_do_not_revalidate_stale_facts() {
    for source in [
        "function f(x){a(x['p']);return void 0} keep(f)",
        "function f(x){(a(),b());c(x['p'])} keep(f)",
    ] {
        let mut program = lower(source);
        let mut analysis = TypedAnalysis::rebuild(&program).unwrap();
        let mut passes = StructuralPasses::new(&mut program);
        for kind in [TypedPassKind::StatementMerging, TypedPassKind::LatePeephole] {
            passes
                .run_with_analysis(TypedPassOptions::default(), kind, Some(&mut analysis))
                .unwrap();
        }
        assert_ne!(analysis.revision(), passes.program().revision(), "{source}");
        passes.program().validate().unwrap();
    }
}

#[test]
fn moving_expression_runs_preserves_nested_function_identity() {
    let mut program = lower("first();second(function inner(x){return x['key']});");
    let original = program
        .nodes()
        .iter()
        .find(|node| matches!(node.data(), IrNodeData::Function { .. }))
        .unwrap()
        .id();
    let size = program.nodes().len();
    for kind in [TypedPassKind::StatementMerging, TypedPassKind::LatePeephole] {
        assert_eq!(
            run_typed_pass(&mut program, TypedPassOptions::default(), kind).unwrap(),
            1
        );
    }
    assert_eq!(program.nodes().len(), size + 1);
    assert!(!program.node(original).unwrap().is_tombstone());
    program.validate().unwrap();
}
