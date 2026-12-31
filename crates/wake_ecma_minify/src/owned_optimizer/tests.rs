use super::*;
use crate::typed_ir::IrNodeData;
use crate::typed_modules::TypedModulePhase;
use crate::{ConstVal, LinkerExportLiveness, ValidatedDefine};
use wake_ecma_ast::SourceType;
use wake_ecma_parser::parse;

fn compare_one_shot(optimizer: &crate::OneShotOptimizer, source: &str, id: u32, live: &[&str]) {
    let interner = Interner::new();
    let parsed = parse(source, &interner, SourceType::Module);
    assert!(!parsed.has_errors(), "{:?}", parsed.diagnostics);
    let mut input = OptimizeInput::new(source);
    input.set_bundled_commonjs(true);
    input.set_compact_bundled_loader(true);
    let definition = parse("getUrl()", &interner, SourceType::Script);
    input.defines.push(ValidatedDefine::expression(
        "import.meta.url",
        crate::TrustedExpression::from_parsed_program(&definition.module, &interner),
    ));
    input.linker_liveness = Some(LinkerExportLiveness::new(id, live.iter().copied()));
    let expected = crate::optimize_one_shot(parsed.module.clone(), &interner, &input).unwrap();
    let actual = optimizer
        .optimize(parsed.module, &interner, &input)
        .unwrap();
    actual.typed_program().validate().unwrap();
    assert_eq!(actual.typed_program(), expected.typed_program());
    assert_eq!(actual.typed_module_plan(), expected.typed_module_plan());
    assert_eq!(actual.typed_report(), expected.typed_report());
    assert_eq!(
        actual.retained_dependencies(),
        expected.retained_dependencies()
    );
    assert_eq!(actual.linker_module_id(), Some(id));
}

#[test]
fn one_shot_reuses_only_matching_data_positions_and_rebinds_module_identity() {
    let optimizer = crate::OneShotOptimizer::default();
    let source = "import {f} from 'dep';const x=Object.freeze({name:'a',limit:12});export function run(p){return f(x,p.n*32,p*15+21)}";
    for id in 0..3 {
        compare_one_shot(&optimizer, source, id, &["run"]);
    }
    let hits = optimizer.hits();
    let changed = source
        .replace("'a'", "'z'")
        .replace("12", "89")
        .replace("32", "99")
        .replace("15+21", "27+13");
    compare_one_shot(&optimizer, &changed, 7, &["run"]);
    assert_eq!(optimizer.hits(), hits + 1);
    compare_one_shot(&optimizer, &source.replace("p.n*", "p.n/"), 8, &["run"]);
    compare_one_shot(&optimizer, &source.replace("dep", "new"), 9, &["run"]);
    compare_one_shot(&optimizer, &source.replace("'a'", "'long'"), 10, &["run"]);
    compare_one_shot(&optimizer, &source.replace("name:", "kind:"), 11, &["run"]);
    compare_one_shot(&optimizer, source, 12, &[]);
    assert_eq!(optimizer.hits(), hits + 1);
}

#[test]
fn static_import_replay_rebinds_only_typed_requests_and_preserves_literal_data() {
    let optimizer = crate::OneShotOptimizer::default();
    let check = |id: u32, first: &str, second: &str| {
        let source = format!(
            "import a from '{first}';import b from '{second}';export default Object.freeze([a,b,'./c.js']);"
        );
        let interner = Interner::new();
        let parsed = parse(&source, &interner, SourceType::Module);
        assert!(!parsed.has_errors(), "{:?}", parsed.diagnostics);
        let mut input = OptimizeInput::new(&source);
        input.set_bundled_commonjs(true);
        input.set_compact_bundled_loader(true);
        input.linker_liveness = Some(LinkerExportLiveness::new(id, ["default"]));
        input.dependencies = parsed
            .dependencies
            .iter()
            .map(|dep| OptimizeDependency {
                specifier: dep.specifier.as_str().unwrap().to_owned(),
                kind: dep.kind.into(),
                origin: NodeOrigin::Source(dep.span),
            })
            .collect();
        let reference = crate::optimize_one_shot(parsed.module.clone(), &interner, &input).unwrap();
        let actual = optimizer
            .optimize(parsed.module, &interner, &input)
            .unwrap();
        actual.typed_program().validate().unwrap();
        assert_eq!(actual.typed_program(), reference.typed_program());
        assert_eq!(actual.typed_module_plan(), reference.typed_module_plan());
        assert_eq!(actual.typed_report(), reference.typed_report());
        assert_eq!(
            actual.retained_dependencies(),
            reference.retained_dependencies()
        );
    };
    check(1, "./a.js", "./b.js");
    check(2, "./a.js", "./b.js");
    check(3, "./c.js", "./d.js");
    assert_eq!(optimizer.hits(), 1);
    check(4, "./b.js", "./a.js");
    assert_eq!(optimizer.hits(), 2);
    check(5, "./c.js", "./c.js");
    assert_eq!(optimizer.hits(), 2);
    // Equal specifiers, or extra copies of a matching data string in the
    // lowered export, require a fresh plan.
    check(6, "./c.js", "./d.js");
    check(7, "./a.js", "./b.js");
    assert_eq!(optimizer.hits(), 2);
}

#[test]
fn terminal_reuse_requires_the_same_linker_facts_and_preserves_data_and_provenance() {
    use crate::typed_modules::{
        TypedFinalModuleFacts, TypedFinalModuleTarget, TypedModuleRequestKind, TypedResolvedModule,
        finalize_owned_typed_modules,
    };
    let optimizer = crate::OneShotOptimizer::default();
    let mut passes = Vec::new();
    let mut layouts = Vec::new();
    for (id, target) in [(10, 8), (11, 8), (12, 8), (13, 8), (14, 99), (15, 8)] {
        let interner = Interner::new();
        let source = format!(
            "import {{f}} from 'dep';export function run(p){{return f({{key:'部件{id}'}},p*{id})}}"
        );
        let parsed = parse(&source, &interner, SourceType::Module);
        let mut input = OptimizeInput::new(&source);
        input.set_bundled_commonjs(true);
        input.set_compact_bundled_loader(true);
        input.linker_liveness = Some(LinkerExportLiveness::new(id, ["run"]));
        let facts = TypedFinalModuleFacts {
            modules: vec![TypedResolvedModule {
                specifier: "dep".into(),
                request_kind: TypedModuleRequestKind::StaticImport,
                target: TypedFinalModuleTarget::Internal {
                    module_id: TypedModuleId(target),
                    is_esm: true,
                    async_dependency: false,
                    dynamic_chunk: None,
                },
            }],
            ..Default::default()
        };
        let reference = crate::optimize_one_shot(parsed.module.clone(), &interner, &input).unwrap();
        let (program, plan) = reference.into_typed_parts();
        let (expected, _) = finalize_owned_typed_modules(program, plan, &facts).unwrap();
        let current = optimizer
            .optimize(parsed.module, &interner, &input)
            .unwrap();
        let before = crate::typed_modules::FINALIZATION_PASSES.get();
        layouts.push(current.emission_parameters(&facts).is_some());
        let actual = current.into_finalized(&facts).unwrap();
        passes.push(crate::typed_modules::FINALIZATION_PASSES.get() - before);
        assert_eq!(actual.program(), expected.program());
        assert_eq!(actual.plan(), expected.plan());
        assert_eq!(
            actual.generated_module_requests(),
            expected.generated_module_requests()
        );
    }
    assert_eq!(passes, [1, 1, 1, 0, 1, 0]);
    assert_eq!(layouts, [false, false, false, true, false, true]);
}

#[test]
fn concurrent_one_shot_matches_independent_optimization_under_collisions() {
    let optimizer = crate::OneShotOptimizer::default();
    let source = "import {f} from 'dep';export function run(p){return f({n:12},p*34)}";
    for id in 0..3 {
        compare_one_shot(&optimizer, source, id, &["run"]);
    }
    let hits = optimizer.hits();
    std::thread::scope(|scope| {
        for worker in 0..4 {
            let optimizer = &optimizer;
            scope.spawn(move || {
                for round in 0..12 {
                    let id = 10 + 12 * worker + round;
                    let mut changed = source.replace("12", &id.to_string());
                    if round % 3 == 2 {
                        changed = changed.replace("dep", "new");
                    }
                    compare_one_shot(optimizer, &changed, id, &["run"]);
                }
            });
        }
    });
    assert!(optimizer.hits() > hits);
}

#[test]
fn one_shot_does_not_parameterize_folding_branches_or_computed_keys() {
    for (before, after) in [
        ("4*12", "4*13"),
        ("p['x']", "p['y']"),
        ("'a'+'x'", "'b'+'x'"),
        ("0?p:1", "1?p:1"),
        ("{['a']:p}", "{['b']:p}"),
        ("{__proto__:'a'}", "{__proto__:'b'}"),
    ] {
        let optimizer = crate::OneShotOptimizer::default();
        let source = format!("export function run(p){{return [{{id:42}},{before}]}}");
        for id in 0..3 {
            compare_one_shot(&optimizer, &source, id, &["run"]);
        }
        let hits = optimizer.hits();
        compare_one_shot(&optimizer, &source.replace(before, after), 5, &["run"]);
        assert_eq!(optimizer.hits(), hits, "{before}");
    }
}

#[test]
fn typed_module_unsupported_error_has_a_stable_transform_classification() {
    let error = TypedModuleError::Unsupported {
        phase: TypedModulePhase::Plan,
        node: None,
        message: "fixture".into(),
    };

    assert!(is_unsupported_transform_source(&error));
}

fn lowering_plan(
    source: &str,
    configure: impl FnOnce(&mut OptimizeInput<'_>),
) -> (TypedLoweringPlan, TypedProgram) {
    let interner = Interner::new();
    let parsed = parse(source, &interner, SourceType::Module);
    assert!(!parsed.has_errors(), "{:?}", parsed.diagnostics);
    let mut input = OptimizeInput::new(source);
    configure(&mut input);
    parsed.module.with_ast(|program| {
        let semantic = analyze(program, &interner);
        let bindings = collect_export_symbol_bindings(program, &interner, &semantic);
        let plan =
            pre_lower_export_function_elision(program, &interner, &semantic, &bindings, &input);
        let typed =
            TypedProgram::lower_with_plan(program, &interner, Some(&semantic), &plan).unwrap();
        (plan, typed)
    })
}

fn semantic_free_owner(source: &str, live_export_names: &[&str]) -> Option<TypedProgram> {
    let interner = Interner::new();
    let parsed = parse(source, &interner, SourceType::Module);
    assert!(!parsed.has_errors(), "{:?}", parsed.diagnostics);
    let mut input = OptimizeInput::new(source);
    input.set_bundled_commonjs(true);
    input.linker_liveness = Some(LinkerExportLiveness::new(
        9,
        live_export_names.iter().copied(),
    ));
    parsed
        .module
        .with_ast(|program| lower_exact_trivial_without_semantic(program, &interner, &input))
}

fn assert_first_statement_is_empty_export(program: &TypedProgram) {
    let IrNodeData::Program { body, .. } = program
        .node(program.root())
        .expect("typed program root")
        .data()
    else {
        panic!("typed root is not a program");
    };
    let statement = program.list(*body).expect("program body").items()[0];
    let IrNodeData::ExportNamedDeclaration {
        declaration: None,
        specifiers,
        source: None,
        attributes: None,
    } = program.node(statement).expect("first statement").data()
    else {
        panic!("elided declaration did not retain an empty ESM export marker");
    };
    assert!(
        program
            .list(*specifiers)
            .expect("export specifiers")
            .items()
            .is_empty()
    );
    assert!(
        program
            .nodes()
            .iter()
            .all(|node| !matches!(node.data(), IrNodeData::Function { .. })),
        "the dead function entered owned IR"
    );
}

#[test]
fn exact_trivial_module_uses_semantic_free_owner_for_global_registration() {
    let source = "export function dead(){return dead()}globalThis.__wake_registry.dead=1;";
    let owned = semantic_free_owner(source, &[]).expect("semantic-free trivial owner");

    assert!(
        owned.symbols().is_empty(),
        "parser semantic symbols leaked in"
    );
    assert_first_statement_is_empty_export(&owned);
    assert!(
        owned
            .nodes()
            .iter()
            .any(|node| { matches!(node.data(), IrNodeData::AssignmentExpression { .. }) })
    );
}

#[test]
fn exact_json_like_export_consts_never_enter_semantic_or_owned_ir() {
    let source = r#"
            globalThis.__reg||(globalThis.__reg={});
            export function dead(){return dead()}
            export const CONFIG={name:'Table',nested:{active:true},sizes:[1,,2,-3],tag:`plain`},
                         DATA=[null,false,4n,/ok/gi];
            globalThis.__reg.table=1674;
        "#;
    let interner = Interner::new();
    let parsed = parse(source, &interner, SourceType::Module);
    assert!(!parsed.has_errors(), "{:?}", parsed.diagnostics);
    let mut input = OptimizeInput::new(source);
    input.set_bundled_commonjs(true);
    input.linker_liveness = Some(LinkerExportLiveness::new(9, Vec::<String>::new()));
    // Real production builds carry NODE_ENV even when this module does not read it. Defines
    // must not disable the parser-semantic-free proof.
    input.defines = vec![ValidatedDefine::primitive(
        "process.env.NODE_ENV",
        ConstVal::Str("production".into()),
    )];

    let owned = parsed
        .module
        .with_ast(|program| {
            let plan = pre_semantic_trivial_module_elision(program, &input)
                .expect("pre-semantic lowering plan");
            assert_eq!(plan.elided_top_level_export_functions(), &[1]);
            assert_eq!(plan.elided_top_level_export_consts(), &[2]);
            lower_exact_trivial_without_semantic(program, &interner, &input)
        })
        .expect("JSON-like dead exports should use the semantic-free owner");

    assert!(owned.symbols().is_empty());
    assert!(owned.nodes().iter().all(|node| {
        !matches!(
            node.data(),
            IrNodeData::Function { .. } | IrNodeData::VariableDeclaration { .. }
        )
    }));
    let IrNodeData::Program { body, .. } = owned.node(owned.root()).expect("typed root").data()
    else {
        panic!("typed root is not a program");
    };
    assert_eq!(
        owned
            .list(*body)
            .expect("program body")
            .items()
            .iter()
            .filter(|statement| matches!(
                owned.node(**statement).map(|node| node.data()),
                Some(IrNodeData::ExportNamedDeclaration {
                    declaration: None,
                    ..
                })
            ))
            .count(),
        2,
        "the function and whole const declaration each retain one ESM marker"
    );
}

#[test]
fn observable_or_binding_sensitive_export_consts_fall_back() {
    for source in [
        "export const value=sideEffect();",
        "export const value={[sideEffect()]:1};",
        "export const value={...source};",
        "export const value=[...source];",
        "export const value={method(){}};",
        "export const value={get field(){return 1}};",
        "const field=1;export const value={field};",
        "export const {value}={value:1};",
        "export let value=1;",
        "export const value=1n+1;",
    ] {
        assert!(
            semantic_free_owner(source, &[]).is_none(),
            "unexpected semantic-free owner for {source}"
        );
    }
}

#[test]
fn live_or_trusted_edited_export_const_falls_back() {
    assert!(semantic_free_owner("export const rooted={};", &["rooted"]).is_none());

    let source = "export const edited={nested:[1,2,3]};globalThis.done=true;";
    let interner = Interner::new();
    let parsed = parse(source, &interner, SourceType::Module);
    assert!(!parsed.has_errors(), "{:?}", parsed.diagnostics);
    parsed.module.with_ast(|program| {
        let Statement::ExportNamed(export) = program.body[0] else {
            panic!("expected named export");
        };
        let Some(Statement::VariableDeclaration(declaration)) = export.declaration else {
            panic!("expected export const");
        };
        let Pattern::Ident(identifier) = declaration.declarations[0].id else {
            panic!("expected identifier binding");
        };
        let mut input = OptimizeInput::new(source);
        input.set_bundled_commonjs(true);
        input.linker_liveness = Some(LinkerExportLiveness::new(9, Vec::<String>::new()));
        input.add_binding_removal(identifier.span);

        assert!(
            lower_exact_trivial_without_semantic(program, &interner, &input).is_none(),
            "trusted structural edits must own the overlapping declaration"
        );
    });
}

#[test]
fn exact_live_root_or_local_reference_prevents_semantic_free_path() {
    let rooted = "export function rooted(){return 1}";
    assert!(semantic_free_owner(rooted, &["rooted"]).is_none());

    let locally_referenced =
        "export function retained(){return 1}globalThis.__wake_entry=retained;";
    assert!(semantic_free_owner(locally_referenced, &["retained"]).is_none());

    let locally_referenced_const = "export const retained={};globalThis.__wake_entry=retained;";
    assert!(
        semantic_free_owner(locally_referenced_const, &["retained"]).is_none(),
        "the exact graph keep set roots locally referenced const exports"
    );
}

#[test]
fn residual_direct_eval_falls_back_to_full_semantic_path() {
    let source = "export function observed(){return 1}eval('observed');";
    assert!(semantic_free_owner(source, &[]).is_none());

    let interner = Interner::new();
    let parsed = parse(source, &interner, SourceType::Module);
    assert!(!parsed.has_errors(), "{:?}", parsed.diagnostics);
    parsed.module.with_ast(|program| {
        let mut input = OptimizeInput::new(source);
        input.set_bundled_commonjs(true);
        input.linker_liveness = Some(LinkerExportLiveness::new(9, Vec::<String>::new()));
        let optimized = optimize_owned_program(program, &interner, &input).unwrap();
        assert!(optimized.dynamic_scope_hazard);
    });
}

#[test]
fn aliases_reexports_imports_and_local_declarations_reject_semantic_free_path() {
    for source in [
        "export function dead(){}export {dead as alias};",
        "export function dead(){}export {other} from 'dep';",
        "import 'dep';export function dead(){}",
        "const local=1;export function dead(){}",
    ] {
        assert!(
            semantic_free_owner(source, &[]).is_none(),
            "unexpected semantic-free owner for {source}"
        );
    }
}

#[test]
fn exact_bundled_liveness_elides_dead_export_function_before_lowering() {
    let source = "export function dead(){return dead()}";
    let (plan, typed) = lowering_plan(source, |input| {
        input.set_bundled_commonjs(true);
        input.linker_liveness = Some(LinkerExportLiveness::new(9, Vec::<String>::new()));
    });

    assert_eq!(plan.elided_top_level_export_functions(), &[0]);
    assert_first_statement_is_empty_export(&typed);
}

#[test]
fn elided_export_still_materializes_bundled_esmodule_identity() {
    let source = "export function dead(){return dead()}";
    let interner = Interner::new();
    let parsed = parse(source, &interner, SourceType::Module);
    assert!(!parsed.has_errors(), "{:?}", parsed.diagnostics);
    parsed.module.with_ast(|program| {
        let mut input = OptimizeInput::new(source);
        input.minify = true;
        input.set_bundled_commonjs(true);
        input.linker_liveness = Some(LinkerExportLiveness::new(9, Vec::<String>::new()));
        let optimized = optimize_owned_program(program, &interner, &input).unwrap();
        assert!(optimized.report.trivial_effect_module);
        assert_eq!(
            optimized
                .report
                .stats
                .pass(OptimizationPass::BuildSemanticModel)
                .runs,
            0,
            "binding-free exact liveness must not build an unused typed semantic model"
        );
        let (finalized, _) = crate::typed_modules::finalize_owned_typed_modules(
            optimized.program,
            optimized.module_plan,
            &crate::typed_modules::TypedFinalModuleFacts::default(),
        )
        .unwrap();
        let program = finalized.program();

        assert!(program.nodes().iter().any(|node| {
            matches!(
                node.data(),
                IrNodeData::StringLiteral { value } if value == "__esModule"
            )
        }));
        assert!(program.nodes().iter().all(|node| {
            !matches!(
                node.data(),
                IrNodeData::Function { name: Some(name), .. }
                    if program
                        .node(*name)
                        .and_then(|node| match node.data() {
                            IrNodeData::Identifier { name } => program.node(*name),
                            _ => None,
                        })
                        .and_then(|node| match node.data() {
                            IrNodeData::Name { name } => program.name(*name),
                            _ => None,
                        })
                        .is_some_and(|name| name.original() == "dead")
            )
        }));
    });
}

#[test]
fn pre_lower_elision_requires_bundled_commonjs_and_exact_liveness() {
    let source = "export function retained(){return 1}";
    let (without_exact_liveness, _) = lowering_plan(source, |input| {
        input.set_bundled_commonjs(true);
    });
    let (preserved_esm, _) = lowering_plan(source, |input| {
        input.linker_liveness = Some(LinkerExportLiveness::new(9, Vec::<String>::new()));
    });
    let (live_export, _) = lowering_plan(source, |input| {
        input.set_bundled_commonjs(true);
        input.linker_liveness = Some(LinkerExportLiveness::new(9, ["retained"]));
    });

    assert!(
        without_exact_liveness
            .elided_top_level_export_functions()
            .is_empty()
    );
    assert!(preserved_esm.elided_top_level_export_functions().is_empty());
    assert!(live_export.elided_top_level_export_functions().is_empty());
}

#[test]
fn live_alias_and_external_local_reference_keep_export_function() {
    let alias_source = "export function retained(){return 1}export {retained as publicName};";
    let (live_alias, _) = lowering_plan(alias_source, |input| {
        input.set_bundled_commonjs(true);
        input.linker_liveness = Some(LinkerExportLiveness::new(9, ["publicName"]));
    });
    let reference_source = "export function retained(){return 1}globalThis.consume(retained);";
    let (external_reference, _) = lowering_plan(reference_source, |input| {
        input.set_bundled_commonjs(true);
        input.linker_liveness = Some(LinkerExportLiveness::new(9, Vec::<String>::new()));
    });

    assert!(live_alias.elided_top_level_export_functions().is_empty());
    assert!(
        external_reference
            .elided_top_level_export_functions()
            .is_empty()
    );
}

#[test]
fn unresolved_eval_and_overlapping_trusted_removal_disable_elision() {
    let eval_source = "export function observed(){return 1}eval('observed');";
    let (direct_eval, _) = lowering_plan(eval_source, |input| {
        input.set_bundled_commonjs(true);
        input.linker_liveness = Some(LinkerExportLiveness::new(9, Vec::<String>::new()));
    });
    assert!(direct_eval.elided_top_level_export_functions().is_empty());

    let source = "export function edited(){return 1}";
    let interner = Interner::new();
    let parsed = parse(source, &interner, SourceType::Module);
    assert!(!parsed.has_errors(), "{:?}", parsed.diagnostics);
    parsed.module.with_ast(|program| {
        let semantic = analyze(program, &interner);
        let bindings = collect_export_symbol_bindings(program, &interner, &semantic);
        let mut input = OptimizeInput::new(source);
        input.set_bundled_commonjs(true);
        input.linker_liveness = Some(LinkerExportLiveness::new(9, Vec::<String>::new()));
        let Statement::ExportNamed(export) = &program.body[0] else {
            panic!("expected named export");
        };
        let Some(Statement::FunctionDeclaration(function)) = export.declaration else {
            panic!("expected export function");
        };
        input.add_binding_removal(function.id.expect("function name").span);

        let plan =
            pre_lower_export_function_elision(program, &interner, &semantic, &bindings, &input);
        assert!(plan.elided_top_level_export_functions().is_empty());
    });
}

#[test]
fn dead_named_default_function_is_replaced_by_esm_marker() {
    let source = "export default function dead(){return dead()}";
    let (plan, typed) = lowering_plan(source, |input| {
        input.set_bundled_commonjs(true);
        input.linker_liveness = Some(LinkerExportLiveness::new(9, Vec::<String>::new()));
    });

    assert_eq!(plan.elided_top_level_export_functions(), &[0]);
    assert_first_statement_is_empty_export(&typed);
}

#[test]
fn typed_module_options_preserve_none_vs_some_empty_liveness() {
    let export_bindings = [ExportSymbolBinding {
        export_name: "kept".into(),
        local_name: "local".into(),
        symbol_id: 3,
    }];
    let mut input = OptimizeInput::new("");
    let absent = typed_module_options(&input, &export_bindings);
    assert!(absent.preserve_all_exports);
    assert!(absent.export_stars.is_empty());
    assert!(absent.observed_export_names.is_empty());
    assert!(absent.linker_liveness.roots.is_empty());

    input.linker_liveness = Some(LinkerExportLiveness::new(7, Vec::<String>::new()));
    let empty = typed_module_options(&input, &export_bindings);
    assert!(!empty.preserve_all_exports);
    assert!(empty.export_stars.is_empty());
    assert!(empty.observed_export_names.is_empty());
    assert_eq!(empty.module_id, TypedModuleId(7));
    assert!(empty.linker_liveness.roots.is_empty());

    input.linker_liveness = Some(LinkerExportLiveness::new(7, ["kept"]));
    let exact = typed_module_options(&input, &export_bindings);
    assert!(!exact.preserve_all_exports);
    assert!(exact.export_stars.is_empty());
    assert_eq!(
        exact.observed_export_names,
        BTreeSet::from(["kept".to_owned()])
    );
    assert!(exact.linker_liveness.contains(TypedModuleId(7), 3));
}

#[test]
fn public_aliases_resolve_to_module_symbols_not_shadowed_names() {
    let source =
        "const value=1;{const value=2;void value}export {value as answer};export const dead=3;";
    let interner = Interner::new();
    let parsed = parse(source, &interner, SourceType::Module);
    assert!(!parsed.has_errors(), "{:?}", parsed.diagnostics);

    parsed.module.with_ast(|program| {
        let semantic = analyze(program, &interner);
        let bindings = collect_export_symbol_bindings(program, &interner, &semantic);
        let answer = bindings
            .iter()
            .find(|binding| binding.export_name == "answer")
            .expect("aliased export binding");
        let module_value = semantic.scopes[0].bindings[&interner.intern("value")];
        assert_eq!(answer.symbol_id, module_value);
        assert_eq!(semantic.symbols[answer.symbol_id as usize].scope, 0);
        assert_eq!(answer.local_name, "value");
        let shadow = semantic
            .symbols
            .iter()
            .enumerate()
            .find(|(_, symbol)| symbol.name == interner.intern("value") && symbol.scope != 0)
            .map(|(symbol, _)| symbol as SymbolId)
            .expect("shadow binding");
        assert!(bindings.iter().all(|binding| binding.symbol_id != shadow));
    });
}

#[test]
fn retained_module_dependencies_use_sealed_request_origin_not_only_specifier() {
    let source = "FLAG?import('same'):import('same');";
    let interner = Interner::new();
    let parsed = parse(source, &interner, SourceType::Module);
    assert!(!parsed.has_errors(), "{:?}", parsed.diagnostics);
    let dependencies = parsed
        .dependencies
        .iter()
        .map(|dependency| OptimizeDependency {
            specifier: dependency
                .specifier
                .as_str()
                .expect("fixture dependency is UTF-8")
                .to_owned(),
            kind: dependency.kind.into(),
            origin: NodeOrigin::Source(dependency.span),
        })
        .collect::<Vec<_>>();
    assert_eq!(dependencies.len(), 2);
    let expected = dependencies[0].clone();

    parsed.module.with_ast(|program| {
        let mut input = OptimizeInput::new(source);
        input.minify = true;
        input.defines = vec![ValidatedDefine::primitive("FLAG", ConstVal::Bool(true))];
        input.dependencies = dependencies;
        let result = optimize_owned_program(program, &interner, &input).unwrap();
        assert_eq!(
            result.retained_dependencies,
            vec![expected],
            "sealed requests: {:?}; report: {:?}",
            result.module_plan.requests(),
            result.report.retained_dependencies,
        );
    });
}

#[test]
fn reuse_bindings_only_for_the_same_parse_and_interner() {
    let source = "export function f(x:number){ const y=1;return x+y; }";
    let interner = Interner::new();
    let first = parse(source, &interner, SourceType::TypeScript).module;
    let fresh = parse(source, &interner, SourceType::TypeScript).module;
    let bindings = wake_ecma_semantic::BoundModule::bind(&first, &interner);
    assert!(bindings.model_for(&first, &Interner::new()).is_none());
    let mut input = OptimizeInput::new(source);
    input.bindings = Some(&bindings);
    SEMANTIC_FALLBACKS.set(0);
    let shared = crate::optimize(first.clone(), &interner, &input).unwrap();
    let once = crate::optimize_one_shot(first, &interner, &input).unwrap();
    assert_eq!(SEMANTIC_FALLBACKS.get(), 0);
    let fallback = crate::optimize(fresh, &interner, &input).unwrap();
    assert_eq!(SEMANTIC_FALLBACKS.get(), 1);
    assert_eq!(shared.typed_program(), fallback.typed_program());
    assert_eq!(once.typed_program(), fallback.typed_program());
}

#[test]
fn readable_effect_modules_match_bound_lowering_without_rebinding() {
    let interner = Interner::new();
    for (source, fallback) in [
        (
            "import './a.js';import './b.js';console.log('ok', true, null);",
            0,
        ),
        ("console.log('ok');", 0),
        (
            "import './a.js'; __wake_static_import_request.log('collision');",
            0,
        ),
        ("module.log(null); exports.log(true);", 0),
        ("import './a.js'; console.log('a', 'b', 'c', 'd', 'e');", 0),
        ("import {log} from './a.js'; log('ok');", 1),
        ("const x = 'ok'; console.log(x);", 1),
        ("console.log(eval('x'));", 1),
        ("console[foo]('ok');", 1),
    ] {
        let parsed = parse(source, &interner, SourceType::Module);
        assert!(!parsed.has_errors());
        let mut input = OptimizeInput::new(source);
        input.set_bundled_commonjs(true);
        input.minify = false;
        SEMANTIC_FALLBACKS.set(0);
        let actual = crate::optimize_one_shot(parsed.module.clone(), &interner, &input).unwrap();
        assert_eq!(SEMANTIC_FALLBACKS.get(), fallback, "{source}");
        let bindings = wake_ecma_semantic::BoundModule::bind(&parsed.module, &interner);
        input.bindings = Some(&bindings);
        let expected = crate::optimize_one_shot(parsed.module, &interner, &input).unwrap();
        assert_eq!(actual.typed_program(), expected.typed_program(), "{source}");
        assert_eq!(actual.typed_module_plan(), expected.typed_module_plan());
    }
}

#[test]
fn wide_dependency_retention_does_not_rescan_requests_or_live_nodes() {
    use crate::typed_edits::LINEAR_ORIGIN_CANDIDATES;
    let source: String = (0..256).map(|i| format!("import './m{i}.js';")).collect();
    let interner = Interner::new();
    let parsed = parse(&source, &interner, SourceType::Module);
    let mut input = OptimizeInput::new(&source);
    input.set_bundled_commonjs(true);
    input.minify = false;
    input.dependencies = parsed
        .dependencies
        .iter()
        .map(|dependency| OptimizeDependency {
            specifier: dependency.specifier.as_str().unwrap().to_owned(),
            kind: dependency.kind.into(),
            origin: NodeOrigin::Source(dependency.span),
        })
        .collect();
    assert_eq!(input.dependencies.len(), 256);
    LINEAR_EDGE_PROBES.set(0);
    LINEAR_ORIGIN_CANDIDATES.set(0);
    let actual = crate::optimize_one_shot(parsed.module, &interner, &input).unwrap();
    assert!(actual.sealed_effect_sites().is_some());
    assert_eq!(actual.retained_dependencies(), input.dependencies);
    assert_eq!(
        (LINEAR_EDGE_PROBES.get(), LINEAR_ORIGIN_CANDIDATES.get()),
        (0, 0)
    );
}

#[test]
fn indexed_retention_matches_scan_for_reordered_overlapping_and_synthetic_edges() {
    use crate::ModuleRequestKind::{DynamicImport, Require, StaticImport};

    let mut requests = Vec::new();
    // Unsorted intervals include equal starts, nesting, points and partial overlap.
    for (lo, hi) in [
        (19, 21),
        (7, 9),
        (3, 8),
        (1, 10),
        (3, 6),
        (17, 17),
        (15, 23),
        (27, 29),
        (20, 26),
    ] {
        requests.push(TypedModuleRequestEdge {
            specifier: "same".into(),
            kind: StaticImport,
            origin: IrOrigin::Source(Span::new(lo, hi)),
        });
    }
    requests.push(TypedModuleRequestEdge {
        specifier: "same".into(),
        kind: DynamicImport,
        origin: IrOrigin::Synthetic {
            anchor: None,
            kind: SyntheticOriginKind::External,
        },
    });
    let exact = NodeOrigin::Synthetic {
        anchor: Some(Span::new(7, 9)),
        reason: SyntheticReason::TrustedReplacement,
    };
    let retained = [TypedEditDependency {
        specifier: "other".into(),
        origin: typed_origin(exact),
    }];
    let mut dependencies = Vec::new();
    for kind in [Require, StaticImport, DynamicImport] {
        for name in ["other", "same"] {
            let mut push = |origin| {
                dependencies.push(OptimizeDependency {
                    specifier: name.into(),
                    kind,
                    origin,
                })
            };
            for lo in (0..=30).rev() {
                for hi in lo..=30 {
                    push(NodeOrigin::Source(Span::new(lo, hi)));
                }
            }
            push(exact);
            push(NodeOrigin::Synthetic {
                anchor: None,
                reason: SyntheticReason::LoweringGenerated,
            });
            push(exact);
        }
    }
    let expected = scan_retained_dependencies(&dependencies, &retained, &requests);
    LINEAR_EDGE_PROBES.set(0);
    assert_eq!(
        retained_dependencies(&dependencies, &retained, &requests),
        expected
    );
    assert_eq!(LINEAR_EDGE_PROBES.get(), 0);
}
