use super::*;
use crate::typed_ir::IrNodeData;
use crate::typed_modules::TypedModulePhase;
use crate::{ConstVal, LinkerExportLiveness, ValidatedDefine};
use wake_ecma_ast::SourceType;
use wake_ecma_parser::parse;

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
