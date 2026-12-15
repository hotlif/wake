use wake_common::{Interner, Span};
use wake_ecma_ast::SourceType;
use wake_ecma_parser::parse;

use super::*;
use crate::ConstVal;
use crate::typed_edits::{TypedEditDependency, TypedValidatedDefine};
use crate::typed_ir::{IrOrigin, PropertyKeyKind};
use crate::typed_modules::{TypedModuleMode, TypedModuleOptions, TypedModuleRequestKind};

#[test]
fn progress_blocked_pass_child() {
    if std::env::var_os("WAKE_PROGRESS_PASS_CHILD").is_none() {
        return;
    }
    use std::io::Read;
    PASS_BLOCKER.with(|blocker| {
        *blocker.borrow_mut() = Some(Box::new(|| {
            std::io::stdin().read_exact(&mut [0]).unwrap();
        }))
    });
    let _module = wake_common::progress::task("optimize", || "blocked.js".into());
    let mut program =
        lower("function folded(){const longValue=1+2;return longValue}consume(folded());");
    run_typed_pipeline(
        &mut program,
        &TypedEditInput::default(),
        &TypedPipelineOptions {
            minify: true,
            ..TypedPipelineOptions::default()
        },
    )
    .unwrap();
}

#[test]
fn progress_observes_pass_before_it_returns() {
    use std::io::{BufRead, Write};
    use std::process::{Command, Stdio};
    use std::time::{Duration, Instant};
    let mut child = Command::new(std::env::current_exe().unwrap())
        .args([
            "--exact",
            "typed_pipeline::tests::progress_blocked_pass_child",
            "--nocapture",
        ])
        .env("WAKE_PROGRESS", "1")
        .env("WAKE_PROGRESS_PASS_CHILD", "1")
        .stdin(Stdio::piped())
        .stderr(Stdio::piped())
        .stdout(Stdio::null())
        .spawn()
        .unwrap();
    let stderr = child.stderr.take().unwrap();
    let (tx, rx) = std::sync::mpsc::channel();
    let reader = std::thread::spawn(move || {
        for row in std::io::BufReader::new(stderr).lines() {
            let _ = tx.send(row.unwrap());
        }
    });
    let deadline = Instant::now() + Duration::from_secs(3);
    let mut log = String::new();
    let mut observed = false;
    while let Ok(row) = rx.recv_timeout(deadline.saturating_duration_since(Instant::now())) {
        observed |= row.contains("active")
            && row.contains(TypedPassKind::PrimitiveFolding.name())
            && row.contains("iteration=1")
            && row.contains("blocked.js");
        log.push_str(&row);
        log.push('\n');
        if observed {
            break;
        }
    }
    child.stdin.take().unwrap().write_all(b"x").unwrap();
    let deadline = Instant::now() + Duration::from_secs(10);
    let status = loop {
        if let Some(status) = child.try_wait().unwrap() {
            break Some(status);
        }
        if Instant::now() >= deadline {
            let _ = child.kill();
            let _ = child.wait();
            break None;
        }
        std::thread::sleep(Duration::from_millis(10));
    };
    reader.join().unwrap();
    log.extend(rx.try_iter().map(|row| format!("{row}\n")));
    assert!(status.is_some_and(|status| status.success()), "{log}");
    assert!(observed, "pass was invisible before return: {log}");
    assert!(log.contains("inline-single-use-and-dce count="), "{log}");
    assert!(
        log.contains("mangle-properties-slots-identifiers count="),
        "{log}"
    );
}

fn lower(source: &str) -> TypedProgram {
    lower_as(source, SourceType::Script)
}

fn lower_as(source: &str, source_type: SourceType) -> TypedProgram {
    let interner = Interner::new();
    let parsed = parse(source, &interner, source_type);
    assert!(!parsed.has_errors(), "{:?}", parsed.diagnostics);
    parsed.module.with_ast(|program| {
        let semantic = wake_ecma_semantic::analyze(program, &interner);
        TypedProgram::lower(program, &interner, Some(&semantic)).unwrap()
    })
}

fn has_identifier_property(program: &TypedProgram, expected: &str) -> bool {
    program.preorder().unwrap().into_iter().any(|node| {
        let Some(IrNodeData::MemberExpression {
            property,
            property_kind: PropertyKeyKind::Identifier,
            ..
        }) = program.node(node).map(|node| node.data())
        else {
            return false;
        };
        let Some(IrNodeData::Name { name }) = program.node(*property).map(|node| node.data())
        else {
            return false;
        };
        program
            .name(*name)
            .is_some_and(|name| name.emitted() == expected)
    })
}

#[test]
fn global_order_reaches_a_real_fixed_point_and_records_each_slot() {
    let mut program =
        lower("function folded(){const longValue=1+2;return longValue}consume(folded());");
    let report = run_typed_pipeline(
        &mut program,
        &TypedEditInput::default(),
        &TypedPipelineOptions {
            minify: true,
            ..TypedPipelineOptions::default()
        },
    )
    .unwrap();
    assert!(report.stats.iterations >= 2);
    assert!(
        report
            .stats
            .pass(OptimizationPass::ConstantPropagationAndFolding)
            .runs
            >= 2
    );
    assert!(
        report
            .stats
            .pass(OptimizationPass::InlineSingleUseVariables)
            .changes
            > 0
    );
    program.validate().unwrap();
}

#[test]
fn unchanged_minifying_round_reuses_the_initial_analysis() {
    let mut program = lower("consume();");
    let report = run_typed_pipeline(
        &mut program,
        &TypedEditInput::default(),
        &TypedPipelineOptions {
            minify: true,
            ..TypedPipelineOptions::default()
        },
    )
    .unwrap();

    assert_eq!(report.stats.iterations, 1);
    assert_eq!(
        report.stats.pass(OptimizationPass::BuildSemanticModel).runs,
        1
    );
}

#[test]
fn structural_changes_rebuild_analysis_before_binding_sensitive_work() {
    let mut program = lower("if(true){consume(1)}");
    let report = run_typed_pipeline(
        &mut program,
        &TypedEditInput::default(),
        &TypedPipelineOptions {
            minify: true,
            ..TypedPipelineOptions::default()
        },
    )
    .unwrap();

    assert!(
        report
            .stats
            .pass(OptimizationPass::SimplifyControlFlow)
            .changes
            > 0
    );
    assert!(report.stats.pass(OptimizationPass::BuildSemanticModel).runs >= 2);
}

#[test]
fn primitive_call_specialization_exposes_branch_and_function_inline_opportunities() {
    let mut program =
        lower("function choose(flag){if(flag)return 10;return 20}globalThis.result=choose(true);");
    let report = run_typed_pipeline(
        &mut program,
        &TypedEditInput::default(),
        &TypedPipelineOptions {
            minify: true,
            ..TypedPipelineOptions::default()
        },
    )
    .unwrap();

    assert!(report.stats.iterations >= 3);
    assert!(
        report
            .stats
            .pass(OptimizationPass::InlineClosedFunctions)
            .changes
            >= 5
    );
    assert!(
        report
            .stats
            .pass(OptimizationPass::SimplifyControlFlow)
            .changes
            >= 1
    );
    let live = program.preorder().unwrap();
    assert!(!live.iter().any(|node| matches!(
        program.node(*node).unwrap().data(),
        crate::typed_ir::IrNodeData::Function { .. }
            | crate::typed_ir::IrNodeData::IfStatement { .. }
    )));
    assert!(live.iter().any(|node| matches!(
        program.node(*node).unwrap().data(),
        crate::typed_ir::IrNodeData::NumberLiteral { value } if *value == 10.0
    )));
    program.validate().unwrap();
}

#[test]
fn readable_mode_applies_defines_and_drop_flags_without_mangling() {
    let mut program = lower("let descriptive=1;if(FLAG){console.log(descriptive)}debugger;");
    let edits = TypedEditInput {
        defines: vec![TypedValidatedDefine::primitive(
            "FLAG",
            ConstVal::Bool(false),
        )],
        ..TypedEditInput::default()
    };
    let report = run_typed_pipeline(
        &mut program,
        &edits,
        &TypedPipelineOptions {
            minify: false,
            drop_debugger: true,
            drop_console: true,
            ..TypedPipelineOptions::default()
        },
    )
    .unwrap();
    assert!(!report.mangling.changed());
    assert!(
        program
            .names()
            .iter()
            .any(|name| { name.original() == "descriptive" && name.emitted() == "descriptive" })
    );
}

#[test]
fn readable_mode_does_not_run_compression_passes_without_policy_edits() {
    let mut program = lower("if(true){consume(1+2)}");
    let report = run_typed_pipeline(
        &mut program,
        &TypedEditInput::default(),
        &TypedPipelineOptions::default(),
    )
    .unwrap();

    assert_eq!(
        report
            .stats
            .pass(OptimizationPass::ConstantPropagationAndFolding)
            .runs,
        0
    );
    assert_eq!(
        report
            .stats
            .pass(OptimizationPass::SimplifyControlFlow)
            .runs,
        0
    );
    let live = program.preorder().unwrap();
    assert!(live.iter().any(|node| matches!(
        program.node(*node).unwrap().data(),
        crate::typed_ir::IrNodeData::IfStatement { .. }
    )));
    assert!(live.iter().any(|node| matches!(
        program.node(*node).unwrap().data(),
        crate::typed_ir::IrNodeData::BinaryExpression { .. }
    )));
}

#[test]
fn final_dependency_scan_observes_fixed_point_deletions() {
    let source = "if(false){load('gone')}load('kept');";
    let gone = source.find("load('gone')").unwrap() as u32;
    let kept = source.rfind("load('kept')").unwrap() as u32;
    let mut program = lower(source);
    let edits = TypedEditInput {
        dependencies: vec![
            TypedEditDependency {
                specifier: "gone".into(),
                origin: IrOrigin::Source(Span::new(gone, gone + 12)),
            },
            TypedEditDependency {
                specifier: "kept".into(),
                origin: IrOrigin::Source(Span::new(kept, kept + 12)),
            },
        ],
        ..TypedEditInput::default()
    };
    let report = run_typed_pipeline(
        &mut program,
        &edits,
        &TypedPipelineOptions {
            minify: true,
            ..TypedPipelineOptions::default()
        },
    )
    .unwrap();
    assert_eq!(
        report
            .retained_dependencies
            .iter()
            .map(|dependency| dependency.specifier.as_str())
            .collect::<Vec<_>>(),
        vec!["kept"]
    );
}

#[test]
fn decorators_are_materialized_before_the_first_semantic_rebuild() {
    let mut program = lower_as(
        "function dec(value){return value}@dec class Example{@dec field=1}",
        SourceType::TypeScript,
    );
    let report = run_typed_pipeline(
        &mut program,
        &TypedEditInput::default(),
        &TypedPipelineOptions::default(),
    )
    .unwrap();
    assert_eq!(report.decorators.decorated_classes, 1);
    assert!(report.decorators.es_decorate_name.is_some());
    assert!(report.decorators.run_initializers_name.is_some());
    program.validate().unwrap();
    TypedAnalysis::rebuild(&program).unwrap();
}

#[test]
fn trivial_module_runs_late_peephole_without_semantic_or_fixed_point() {
    let program = lower_as(
        r#"globalThis.__reg||(globalThis.__reg={});globalThis.__reg["alpha_key"]=1;"#,
        SourceType::Module,
    );
    let (program, report, plan, dynamic_scope_hazard) = run_typed_pipeline_with_modules(
        program,
        &TypedEditInput::default(),
        &TypedPipelineOptions {
            minify: true,
            ..TypedPipelineOptions::default()
        },
        &TypedModuleOptions {
            mode: TypedModuleMode::BundledCommonJs,
            preserve_all_exports: false,
            ..TypedModuleOptions::default()
        },
    )
    .unwrap();

    assert!(report.trivial_effect_module);
    assert!(!dynamic_scope_hazard);
    assert_eq!(plan.sealed_revision(), Some(program.revision()));
    assert_eq!(report.stats.iterations, 0);
    assert_eq!(
        report.stats.pass(OptimizationPass::BuildSemanticModel).runs,
        0
    );
    assert_eq!(report.stats.pass(OptimizationPass::LatePeephole).runs, 1);
    assert_eq!(report.stats.pass(OptimizationPass::LatePeephole).changes, 1);
    assert_eq!(
        report
            .stats
            .pass(OptimizationPass::ConstantPropagationAndFolding)
            .runs,
        0
    );
    assert_eq!(
        report
            .stats
            .pass(OptimizationPass::InlineSingleUseVariables)
            .runs,
        0
    );
    assert!(!report.mangling.changed());

    assert!(
        has_identifier_property(&program, "alpha_key"),
        "computed registry key was not normalized"
    );
    program.validate().unwrap();
}

#[test]
fn analysis_planned_trivial_module_runs_the_same_late_compaction() {
    let program = lower_as(
        r#"globalThis.__reg||(globalThis.__reg={});globalThis.__reg["secondary_key"]=2;"#,
        SourceType::Module,
    );
    let (program, report, plan, dynamic_scope_hazard) = run_typed_pipeline_with_modules(
        program,
        &TypedEditInput::default(),
        &TypedPipelineOptions {
            minify: true,
            ..TypedPipelineOptions::default()
        },
        &TypedModuleOptions {
            mode: TypedModuleMode::BundledCommonJs,
            // Absent linker liveness keeps the semantic planner as the owner, exercising the
            // second trivial branch instead of the exact empty-liveness early return.
            preserve_all_exports: true,
            ..TypedModuleOptions::default()
        },
    )
    .unwrap();

    assert!(report.trivial_effect_module);
    assert!(!dynamic_scope_hazard);
    assert_eq!(plan.sealed_revision(), Some(program.revision()));
    assert_eq!(report.stats.iterations, 0);
    assert_eq!(
        report.stats.pass(OptimizationPass::BuildSemanticModel).runs,
        1
    );
    assert_eq!(report.stats.pass(OptimizationPass::LatePeephole).runs, 1);
    assert_eq!(report.stats.pass(OptimizationPass::LatePeephole).changes, 1);
    assert_eq!(
        report
            .stats
            .pass(OptimizationPass::ConstantPropagationAndFolding)
            .runs,
        0
    );
    assert!(!report.mangling.changed());
    assert!(
        has_identifier_property(&program, "secondary_key"),
        "semantic-planned trivial key was not normalized"
    );
    program.validate().unwrap();
}

#[test]
fn module_plan_is_built_before_the_fixed_point_and_sealed_after_names() {
    use crate::typed_analysis::CONTROL_FLOW_BUILDS;
    let mut program = lower_as(
        "import 'dep';const descriptive=1;consume(descriptive);",
        SourceType::Module,
    );
    CONTROL_FLOW_BUILDS.set(0);
    let (next, report, plan, dynamic_scope_hazard) = run_typed_pipeline_with_modules(
        program,
        &TypedEditInput::default(),
        &TypedPipelineOptions {
            minify: true,
            ..TypedPipelineOptions::default()
        },
        &TypedModuleOptions {
            mode: TypedModuleMode::BundledCommonJs,
            ..TypedModuleOptions::default()
        },
    )
    .unwrap();
    program = next;
    assert!(report.stats.iterations >= 1);
    assert_eq!(
        CONTROL_FLOW_BUILDS.get() + 1,
        report.stats.pass(OptimizationPass::BuildSemanticModel).runs,
        "module planning needs current bindings but no control flow graph"
    );
    assert!(!dynamic_scope_hazard);
    assert_eq!(plan.sealed_revision(), Some(program.revision()));
    assert_eq!(plan.requests().len(), 1);
    assert_eq!(
        plan.requests()[0].kind,
        TypedModuleRequestKind::StaticImport
    );
    assert_eq!(plan.requests()[0].specifier, "dep");
    program.validate().unwrap();
}
