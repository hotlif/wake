use super::*;
use wake_common::Interner;
use wake_ecma_ast::SourceType;

fn lower(source: &str, source_type: SourceType) -> TypedProgram {
    let interner = Interner::new();
    let parsed = wake_ecma_parser::parse(source, &interner, source_type);
    assert!(!parsed.has_errors(), "{:?}", parsed.diagnostics);
    parsed.module.with_ast(|program| {
        let semantic = wake_ecma_semantic::analyze(program, &interner);
        TypedProgram::lower(program, &interner, Some(&semantic)).unwrap()
    })
}

fn cjs_options() -> TypedModuleOptions {
    TypedModuleOptions {
        mode: TypedModuleMode::BundledCommonJs,
        ..TypedModuleOptions::default()
    }
}

fn plan(program: &mut TypedProgram, options: &TypedModuleOptions) -> TypedModulePlan {
    let analysis = TypedAnalysis::rebuild(program).unwrap();
    plan_typed_modules(program, &analysis, options).unwrap()
}

fn external_facts(specifiers: &[&str]) -> TypedFinalModuleFacts {
    TypedFinalModuleFacts {
        modules: specifiers
            .iter()
            .map(|specifier| TypedResolvedModule {
                specifier: (*specifier).to_owned(),
                request_kind: TypedModuleRequestKind::StaticImport,
                target: TypedFinalModuleTarget::External {
                    rewritten_specifier: (*specifier).to_owned(),
                },
            })
            .collect(),
        ..TypedFinalModuleFacts::default()
    }
}

fn count_nodes(program: &TypedProgram, predicate: impl Fn(&IrNodeData) -> bool) -> usize {
    program
        .preorder()
        .unwrap()
        .into_iter()
        .filter(|&node| predicate(program.node(node).unwrap().data()))
        .count()
}

fn name_text(program: &TypedProgram, node: NodeId) -> Option<&str> {
    name_record(program, node).map(|(_, name)| name.original())
}

fn emitted_string(program: &TypedProgram, node: NodeId) -> Option<&str> {
    match program.node(node)?.data() {
        IrNodeData::StringLiteral { value } => value.as_str(),
        IrNodeData::Name { name } => {
            let name = program.name(*name)?;
            (name.syntax() == NameSyntax::String).then(|| name.emitted())
        }
        _ => None,
    }
}

#[test]
fn wide_import_lowering_keeps_directive_validation_linear() {
    use crate::typed_ir::DIRECTIVE_ITEMS;
    const COUNT: usize = 256;
    let mut source = String::from("'use strict';import * as ns from 'namespace';log(ns);");
    for i in 0..COUNT {
        source.push_str(&format!("import {{v as v{i}}} from 'dep{i}';log(v{i});"));
    }
    let mut program = lower(&source, SourceType::Module);
    DIRECTIVE_ITEMS.set(0);
    let planned = plan(&mut program, &cjs_options());
    let scanned = DIRECTIVE_ITEMS.get();
    eprintln!("directive checks visited {scanned} statements");
    assert_eq!(planned.requests.len(), COUNT + 1);
    for (i, request) in planned.requests[1..].iter().enumerate() {
        assert_eq!(request.specifier, format!("dep{i}"));
    }
    program.validate().unwrap();
    assert!(scanned <= 24 * COUNT, "scanned {scanned} statements");
}

#[test]
fn wide_namespace_requests_use_one_index_and_one_spelling_walk() {
    use super::finalize::{INDEXED_REQUESTS, LINEAR_COMPARISONS, SPELLING_WALKS};
    for n in [4, 128] {
        let mut source = String::new();
        let mut facts = TypedFinalModuleFacts::default();
        for i in 0..n {
            source.push_str(&format!(
                "import d{i}, * as ns{i} from 'mod{i}';use(d{i},ns{i});"
            ));
            facts.modules.push(TypedResolvedModule {
                specifier: format!("mod{i}"),
                request_kind: TypedModuleRequestKind::StaticImport,
                target: TypedFinalModuleTarget::Internal {
                    module_id: TypedModuleId(i as u32),
                    is_esm: i % 2 == 0,
                    async_dependency: false,
                    dynamic_chunk: None,
                },
            });
        }
        let mut program = lower(&source, SourceType::Module);
        let mut plan = plan(&mut program, &cjs_options());
        assert_eq!(plan.namespace_requests.len(), n);
        seal_typed_module_plan(&program, &mut plan).unwrap();
        INDEXED_REQUESTS.set(0);
        LINEAR_COMPARISONS.set(0);
        SPELLING_WALKS.set(0);
        let report = finalize_typed_modules(&mut program, &mut plan, &facts).unwrap();
        assert_eq!(report.lowered_default_reads, n);
        assert_eq!(report.lowered_static_requests, n);
        // Each CJS target produces a default read and a namespace wrapper.
        assert_eq!(
            count_nodes(&program, |node| matches!(
                node,
                IrNodeData::ConditionalExpression { .. }
            )),
            n
        );
        validate_no_pending_module_requests(&program, &plan).unwrap();
        if n == 4 {
            assert_eq!(INDEXED_REQUESTS.get(), 0);
            assert!(LINEAR_COMPARISONS.get() > 0);
        } else {
            assert_eq!(INDEXED_REQUESTS.get(), 3 * n);
            assert_eq!(LINEAR_COMPARISONS.get(), 0);
            assert_eq!(SPELLING_WALKS.get(), 1);
        }
    }
}

#[test]
fn directive_after_expanded_imports_is_still_rejected() {
    let mut program = lower(
        "'use strict'; import 'a'; import 'b'; 'late';",
        SourceType::Module,
    );
    plan(&mut program, &cjs_options());
    let body = program_body(&program).unwrap();
    let late = *program.list(body).unwrap().items().last().unwrap();
    let mut data = program.node(late).unwrap().data().clone();
    let IrNodeData::ExpressionStatement { directive, .. } = &mut data else {
        panic!("expected an expression statement");
    };
    *directive = true;
    let before = program.clone();
    let err = program.replace_node_data(late, data).unwrap_err();
    assert!(err.to_string().contains("contiguous list prefix"));
    assert_eq!(program, before);
}

#[test]
fn named_export_lowering_keeps_declaration_subtrees_and_directives() {
    let mut program = lower(
        "export function f(x){'use strict';return x+1} export const a=f(1), b=f(2); export class C { m(){ return a; } }",
        SourceType::Module,
    );
    let exports = program
        .nodes()
        .iter()
        .filter_map(|node| {
            let IrNodeData::ExportNamedDeclaration {
                declaration: Some(child),
                ..
            } = node.data()
            else {
                return None;
            };
            let origins = program
                .subtree_preorder(*child)
                .unwrap()
                .into_iter()
                .map(|id| (id, program.node(id).unwrap().origin()))
                .collect::<Vec<_>>();
            Some((node.id(), *child, origins))
        })
        .collect::<Vec<_>>();
    assert_eq!(exports.len(), 3);
    let mut plan = plan(&mut program, &cjs_options());
    program.validate().unwrap();
    for (export, child, origins) in exports {
        assert!(program.node(export).unwrap().is_tombstone());
        assert_eq!(
            program.node(child).unwrap().parent().unwrap().role(),
            ChildRole::ProgramBody
        );
        for (id, origin) in origins {
            let node = program.node(id).unwrap();
            assert!(!node.is_tombstone());
            assert_eq!(node.origin(), origin);
        }
    }
    assert_eq!(
        count_nodes(&program, |data| matches!(
            data,
            IrNodeData::ExpressionStatement {
                directive: true,
                ..
            }
        )),
        1
    );
    seal_typed_module_plan(&program, &mut plan).unwrap();
    finalize_typed_modules(&mut program, &mut plan, &external_facts(&[])).unwrap();
    validate_no_pending_module_requests(&program, &plan).unwrap();
}

#[test]
fn finalizing_live_exports_transfers_the_original_getter_and_name() {
    let mut program = lower("export let value = 1; value++;", SourceType::Module);
    let mut plan = plan(&mut program, &cjs_options());
    seal_typed_module_plan(&program, &mut plan).unwrap();
    let (call, arguments) = program
        .preorder()
        .unwrap()
        .into_iter()
        .find_map(|id| {
            let IrNodeData::CallExpression {
                callee, arguments, ..
            } = program.node(id)?.data()
            else {
                return None;
            };
            (identifier_symbol(&program, *callee) == Some(plan.runtime.export_live.symbol))
                .then(|| (id, program.list(*arguments).unwrap().items().to_vec()))
        })
        .expect("live export");
    assert_eq!(arguments.len(), 3);
    let origins = arguments
        .into_iter()
        .flat_map(|node| program.subtree_preorder(node).unwrap())
        .map(|node| (node, program.node(node).unwrap().origin()))
        .collect::<Vec<_>>();
    finalize_typed_modules(&mut program, &mut plan, &external_facts(&[])).unwrap();
    validate_no_pending_module_requests(&program, &plan).unwrap();
    assert!(program.node(call).unwrap().is_tombstone());
    let live = program.preorder().unwrap();
    for (node, origin) in origins {
        assert!(live.contains(&node), "copied live export argument {node:?}");
        assert_eq!(program.node(node).unwrap().origin(), origin);
    }
}

#[test]
fn runtime_binding_reservations_cover_source_emitted_and_suffixed_names() {
    let mut program = lower(
        "const module = 1, module$1 = 2, exports = 3, __wake_require__ = 4, __wake_namespace_0 = 5; use(other);",
        SourceType::Module,
    );
    let other = program
        .nodes()
        .iter()
        .find_map(|node| {
            let IrNodeData::Name { name } = node.data() else {
                return None;
            };
            (program.name(*name)?.original() == "other").then_some(*name)
        })
        .unwrap();
    program
        .set_emitted_name(other, "__wake_namespace_0$1")
        .unwrap();
    let mut reserved = collect_reserved_names(&program);
    assert!(!reserved.contains("other"));
    for (requested, expected) in [
        ("module", "module$2"),
        ("exports", "exports$1"),
        ("__wake_require__", "__wake_require__$1"),
        ("__wake_namespace_0", "__wake_namespace_0$2"),
        ("__wake_namespace_0", "__wake_namespace_0$3"),
    ] {
        let binding =
            allocate_runtime_binding(&mut program, &mut reserved, requested, DeclKind::Var)
                .unwrap();
        assert_eq!(binding.original_name, expected);
    }
}

#[test]
fn imports_are_structural_and_receiver_safe() {
    let mut program = lower(
        "import value,{named as local} from 'dep';import * as ns from 'other';value();local();use(ns.item);",
        SourceType::Module,
    );
    let mut plan = plan(&mut program, &cjs_options());
    assert_eq!(
        count_nodes(&program, |data| matches!(
            data,
            IrNodeData::ImportDeclaration { .. }
        )),
        0
    );
    assert!(matches!(
        validate_no_pending_module_requests(&program, &plan),
        Err(TypedModuleError::PendingRequests { .. })
    ));
    seal_typed_module_plan(&program, &mut plan).unwrap();
    assert_eq!(plan.requests().len(), 2);
    finalize_typed_modules(&mut program, &mut plan, &external_facts(&["dep", "other"])).unwrap();
    validate_no_pending_module_requests(&program, &plan).unwrap();
    assert!(
        count_nodes(&program, |data| matches!(
            data,
            IrNodeData::SequenceExpression { .. }
        )) >= 1
    );
    assert!(
        count_nodes(&program, |data| matches!(
            data,
            IrNodeData::ConditionalExpression { .. }
        )) >= 1
    );
    program.validate().unwrap();
}

#[test]
fn many_import_reads_are_rewritten_from_analysis_identity() {
    let source = format!(
        "import{{value}}from'dep';{}",
        "consume(value);".repeat(1_024)
    );
    let mut program = lower(&source, SourceType::Module);
    let plan = plan(&mut program, &cjs_options());

    assert_eq!(plan.requests().len(), 1);
    assert!(
        count_nodes(&program, |data| matches!(
            data,
            IrNodeData::MemberExpression { .. }
        )) >= 1_024
    );
    program.validate().unwrap();
}

#[test]
fn bundled_module_attributes_are_consumed_but_preserved_commonjs_rejects_them() {
    let source = "import data from 'a' with {type:'json'};use(data);export {value} from 'b' with {type:'json'};export * from 'c' with {type:'json'};";
    let mut bundled = lower(source, SourceType::Module);
    let plan = plan(&mut bundled, &cjs_options());
    assert_eq!(plan.requests().len(), 3);
    assert_eq!(
        count_nodes(&bundled, |data| matches!(
            data,
            IrNodeData::ImportAttributes { .. }
        )),
        0
    );

    let mut preserved = lower(source, SourceType::Module);
    let analysis = TypedAnalysis::rebuild(&preserved).unwrap();
    let error = plan_typed_modules(
        &mut preserved,
        &analysis,
        &TypedModuleOptions {
            mode: TypedModuleMode::PreserveCommonJs,
            ..TypedModuleOptions::default()
        },
    )
    .unwrap_err();
    assert!(error.to_string().contains("import attributes"), "{error}");
}

#[test]
fn imported_binding_can_be_reexported_when_export_occurrence_has_no_symbol() {
    let mut program = lower(
        "import {changing} from 'dep';export {changing as observed};",
        SourceType::Module,
    );
    let mut plan = plan(&mut program, &cjs_options());
    seal_typed_module_plan(&program, &mut plan).unwrap();
    finalize_typed_modules(
        &mut program,
        &mut plan,
        &TypedFinalModuleFacts {
            modules: vec![TypedResolvedModule {
                specifier: "dep".into(),
                request_kind: TypedModuleRequestKind::StaticImport,
                target: TypedFinalModuleTarget::Internal {
                    module_id: TypedModuleId(1),
                    is_esm: true,
                    async_dependency: false,
                    dynamic_chunk: None,
                },
            }],
            ..TypedFinalModuleFacts::default()
        },
    )
    .unwrap();
    validate_no_pending_module_requests(&program, &plan).unwrap();
    let strings = program
        .preorder()
        .unwrap()
        .into_iter()
        .filter_map(|node| emitted_string(&program, node).map(str::to_owned))
        .collect::<BTreeSet<_>>();
    assert!(strings.contains("changing"));
    assert!(strings.contains("observed"));
}

#[test]
fn parser_lowered_jsx_runtime_bindings_are_repaired_structurally() {
    let mut program = lower(
        "const view=<div {...props}><span>hi</span><b>bye</b></div>;use(view);",
        SourceType::Jsx,
    );
    assert!(repair_parser_lowered_import_bindings(&mut program).unwrap());
    let analysis = TypedAnalysis::rebuild(&program).unwrap();
    for expected in ["_jsx", "_jsxs", "_mergeProps"] {
        let symbol = program
            .names()
            .iter()
            .find(|name| {
                name.original() == expected
                    && name.role() == NameRole::ImportBinding
                    && name.symbol().is_some()
            })
            .and_then(crate::typed_ir::IrName::symbol)
            .unwrap_or_else(|| panic!("missing repaired {expected} import binding"));
        let occurrences = program
            .preorder()
            .unwrap()
            .into_iter()
            .filter_map(|node| {
                let (_, name) = name_record(&program, node)?;
                (name.original() == expected).then(|| {
                    (
                        node,
                        program.node(node).map(|record| record.origin()),
                        program.node(node).and_then(|record| record.parent()),
                        name.role(),
                        name.symbol(),
                    )
                })
            })
            .collect::<Vec<_>>();
        assert!(
            analysis.reference_count(symbol) > 0,
            "repaired {expected} binding has no generated call references: {occurrences:?}"
        );
    }
    let mut plan = plan(&mut program, &cjs_options());
    seal_typed_module_plan(&program, &mut plan).unwrap();
    assert!(plan.requests().iter().any(|request| {
        request.kind == TypedModuleRequestKind::StaticImport
            && request.specifier == "@crab-dev/aot-dom/jsx-runtime"
    }));
}

#[test]
fn parser_lowered_jsx_repair_preserves_collision_free_local_shadow() {
    let mut program = lower(
        "const view=<div/>;function invoke(_jsx){return _jsx('user')}use(view,invoke);",
        SourceType::Jsx,
    );
    assert!(repair_parser_lowered_import_bindings(&mut program).unwrap());
    let imported = program
        .names()
        .iter()
        .find(|name| name.original() == "__wake_jsx" && name.role() == NameRole::ImportBinding)
        .and_then(crate::typed_ir::IrName::symbol)
        .expect("repaired JSX import symbol");
    let shadow = program
        .names()
        .iter()
        .find(|name| {
            name.original() == "_jsx"
                && name.role() == NameRole::Binding
                && name.symbol().is_some_and(|symbol| symbol != imported)
        })
        .and_then(crate::typed_ir::IrName::symbol)
        .expect("function-local _jsx shadow symbol");
    assert_ne!(imported, shadow);
    let analysis = TypedAnalysis::rebuild(&program).unwrap();
    assert!(analysis.reference_count(imported) > 0);
    assert!(analysis.reference_count(shadow) > 0);

    let mut plan = plan_typed_modules(&mut program, &analysis, &cjs_options()).unwrap();
    seal_typed_module_plan(&program, &mut plan).unwrap();
    assert!(plan.requests().iter().any(|request| {
        request.kind == TypedModuleRequestKind::StaticImport
            && request.specifier == "@crab-dev/aot-dom/jsx-runtime"
    }));
}

#[test]
fn exports_reexports_all_and_final_marker_are_ordinary_ir() {
    let mut program = lower(
        "export const own=1;export {remote as renamed} from 'dep';export * from 'all';export default function named(){}",
        SourceType::Module,
    );
    let mut plan = plan(&mut program, &cjs_options());
    seal_typed_module_plan(&program, &mut plan).unwrap();
    finalize_typed_modules(&mut program, &mut plan, &external_facts(&["dep", "all"])).unwrap();
    assert_eq!(
        count_nodes(&program, |data| matches!(
            data,
            IrNodeData::ExportNamedDeclaration { .. }
                | IrNodeData::ExportAllDeclaration { .. }
                | IrNodeData::ExportDefaultDeclaration { .. }
        )),
        0
    );
    assert!(program.preorder().unwrap().into_iter().any(|node| {
        matches!(
            program.node(node).unwrap().data(),
            IrNodeData::StringLiteral { value } if value == "__esModule"
        )
    }));
    assert!(program.preorder().unwrap().into_iter().any(|node| {
        let IrNodeData::MemberExpression { property, .. } = program.node(node).unwrap().data()
        else {
            return false;
        };
        name_text(&program, *property) == Some("forEach")
    }));
    validate_no_pending_module_requests(&program, &plan).unwrap();
}

#[test]
fn exact_empty_liveness_executes_export_star_dependency_without_forwarding() {
    let mut program = lower("export * from 'dep';", SourceType::Module);
    let options = TypedModuleOptions {
        mode: TypedModuleMode::BundledCommonJs,
        preserve_all_exports: false,
        export_stars: vec![LinkerExportStar::exact("dep", Vec::new())],
        ..TypedModuleOptions::default()
    };
    let mut plan = plan(&mut program, &options);

    assert!(plan.namespace_requests.is_empty());
    assert_eq!(plan.requests().len(), 1);
    assert_eq!(
        count_nodes(&program, |data| {
            let IrNodeData::Name { name } = data else {
                return false;
            };
            program
                .name(*name)
                .and_then(crate::typed_ir::IrName::symbol)
                == Some(plan.runtime.export_all.symbol)
        }),
        0
    );

    seal_typed_module_plan(&program, &mut plan).unwrap();
    assert_eq!(
        plan.requests(),
        &[TypedModuleRequestEdge {
            specifier: "dep".into(),
            kind: TypedModuleRequestKind::StaticImport,
            origin: plan.requests()[0].origin,
        }]
    );
    finalize_typed_modules(&mut program, &mut plan, &external_facts(&["dep"])).unwrap();
    validate_no_pending_module_requests(&program, &plan).unwrap();
    assert_eq!(
        count_nodes(&program, |data| {
            let IrNodeData::CallExpression { callee, .. } = data else {
                return false;
            };
            matches!(
                program.node(*callee).map(IrNode::data),
                Some(IrNodeData::MemberExpression { property, .. })
                    if name_text(&program, *property) == Some("external")
            )
        }),
        1,
        "the re-export target must still execute for side effects"
    );
    assert_eq!(
        count_nodes(&program, |data| {
            let IrNodeData::MemberExpression { property, .. } = data else {
                return false;
            };
            name_text(&program, *property) == Some("forEach")
        }),
        0,
        "no runtime export-star forwarding should survive an exact empty proof"
    );
}

#[test]
fn large_exact_export_star_uses_one_static_loop_without_namespace_enumeration() {
    let mut program = lower("export * from 'dep';", SourceType::Module);
    let options = TypedModuleOptions {
        mode: TypedModuleMode::BundledCommonJs,
        export_stars: vec![LinkerExportStar::exact(
            "dep",
            vec!["alpha".to_owned(), "beta".to_owned(), "gamma".to_owned()],
        )],
        ..TypedModuleOptions::default()
    };
    let mut plan = plan(&mut program, &options);

    seal_typed_module_plan(&program, &mut plan).unwrap();
    finalize_typed_modules(&mut program, &mut plan, &external_facts(&["dep"])).unwrap();
    validate_no_pending_module_requests(&program, &plan).unwrap();

    assert_eq!(
        count_nodes(&program, |data| {
            let IrNodeData::MemberExpression { property, .. } = data else {
                return false;
            };
            name_text(&program, *property) == Some("forEach")
        }),
        1,
        "three or more statically resolved names should share one forwarding callback"
    );
    assert!(!plan.runtime_capabilities.object_keys);
    assert_eq!(
        count_nodes(&program, |data| {
            let IrNodeData::MemberExpression { property, .. } = data else {
                return false;
            };
            name_text(&program, *property) == Some("objectKeys")
        }),
        0,
        "a closed export surface must not enumerate the dependency namespace at runtime"
    );
}

#[test]
fn requested_or_namespace_export_star_keeps_forwarding() {
    let exact_named = TypedModuleOptions {
        mode: TypedModuleMode::BundledCommonJs,
        preserve_all_exports: false,
        export_stars: vec![LinkerExportStar::exact("dep", vec!["value".to_owned()])],
        observed_export_names: BTreeSet::from(["value".to_owned()]),
        ..TypedModuleOptions::default()
    };
    let mut named = lower("export * from 'dep';", SourceType::Module);
    let named_plan = plan(&mut named, &exact_named);
    assert_eq!(named_plan.namespace_requests.len(), 1);
    assert!(named.preorder().unwrap().into_iter().any(|node| {
        let IrNodeData::Name { name } = named.node(node).unwrap().data() else {
            return false;
        };
        named.name(*name).and_then(crate::typed_ir::IrName::symbol)
            == Some(named_plan.runtime.export_live.symbol)
    }));

    let mut namespace = lower("export * as ns from 'dep';", SourceType::Module);
    let namespace_plan = plan(
        &mut namespace,
        &TypedModuleOptions {
            export_stars: Vec::new(),
            observed_export_names: BTreeSet::from(["ns".to_owned()]),
            ..exact_named
        },
    );
    assert_eq!(namespace_plan.namespace_requests.len(), 1);
}

#[test]
fn exact_public_names_filter_reexport_getters_but_keep_source_effects() {
    let mut program = lower(
        "export {default as kept,b as dead} from 'dep';export {c as dropped} from 'other';",
        SourceType::Module,
    );
    let options = TypedModuleOptions {
        mode: TypedModuleMode::BundledCommonJs,
        preserve_all_exports: false,
        observed_export_names: BTreeSet::from(["kept".to_owned()]),
        ..TypedModuleOptions::default()
    };
    let mut plan = plan(&mut program, &options);

    assert_eq!(plan.requests.len(), 2);
    assert_eq!(plan.namespace_requests.len(), 1);
    assert_eq!(
        count_nodes(&program, |data| {
            let IrNodeData::Name { name } = data else {
                return false;
            };
            program
                .name(*name)
                .and_then(crate::typed_ir::IrName::symbol)
                == Some(plan.runtime.export_live.symbol)
        }),
        1
    );

    seal_typed_module_plan(&program, &mut plan).unwrap();
    finalize_typed_modules(&mut program, &mut plan, &external_facts(&["dep", "other"])).unwrap();
    let strings = program
        .preorder()
        .unwrap()
        .into_iter()
        .filter_map(|node| emitted_string(&program, node).map(str::to_owned))
        .collect::<BTreeSet<_>>();
    assert!(strings.contains("kept"));
    assert!(!strings.contains("dead"));
    assert!(!strings.contains("dropped"));
    assert_eq!(
        count_nodes(&program, |data| {
            let IrNodeData::CallExpression { callee, .. } = data else {
                return false;
            };
            matches!(
                program.node(*callee).map(IrNode::data),
                Some(IrNodeData::MemberExpression { property, .. })
                    if name_text(&program, *property) == Some("external")
            )
        }),
        2,
        "both re-export sources must still execute"
    );
}

#[test]
fn observed_aliases_control_getters_independently_from_binding_retention() {
    let mut program = lower(
        "const value=1;consume(value);export {value as kept,value as deadAlias};",
        SourceType::Module,
    );
    let value_symbol = program
        .names()
        .iter()
        .find(|name| name.original() == "value" && name.role() == NameRole::Binding)
        .and_then(crate::typed_ir::IrName::symbol)
        .expect("value binding");
    let mut options = TypedModuleOptions {
        mode: TypedModuleMode::BundledCommonJs,
        preserve_all_exports: false,
        observed_export_names: BTreeSet::from(["kept".to_owned()]),
        ..TypedModuleOptions::default()
    };
    options
        .linker_liveness
        .insert(options.module_id, value_symbol);
    let first_plan = plan(&mut program, &options);
    let strings = program
        .preorder()
        .unwrap()
        .into_iter()
        .filter_map(|node| emitted_string(&program, node).map(str::to_owned))
        .collect::<BTreeSet<_>>();
    assert!(strings.contains("kept"));
    assert!(!strings.contains("deadAlias"));

    let mut different = options;
    different.observed_export_names = BTreeSet::from(["deadAlias".to_owned()]);
    let mut second = lower(
        "const value=1;consume(value);export {value as kept,value as deadAlias};",
        SourceType::Module,
    );
    let second_plan = plan(&mut second, &different);
    assert_ne!(
        first_plan.fingerprint_component(),
        second_plan.fingerprint_component()
    );
}

#[test]
fn anonymous_default_getter_follows_public_name_observation() {
    let source = "export default sideEffect();";
    let mut live = lower(source, SourceType::Module);
    let live_options = TypedModuleOptions {
        mode: TypedModuleMode::BundledCommonJs,
        preserve_all_exports: false,
        observed_export_names: BTreeSet::from(["default".to_owned()]),
        ..TypedModuleOptions::default()
    };
    let live_plan = plan(&mut live, &live_options);
    assert_eq!(
        count_nodes(&live, |data| {
            let IrNodeData::Name { name } = data else {
                return false;
            };
            live.name(*name).and_then(crate::typed_ir::IrName::symbol)
                == Some(live_plan.runtime.export_live.symbol)
        }),
        1
    );

    let mut dead = lower(source, SourceType::Module);
    let dead_plan = plan(
        &mut dead,
        &TypedModuleOptions {
            observed_export_names: BTreeSet::new(),
            ..live_options
        },
    );
    assert_eq!(
        count_nodes(&dead, |data| {
            let IrNodeData::Name { name } = data else {
                return false;
            };
            dead.name(*name).and_then(crate::typed_ir::IrName::symbol)
                == Some(dead_plan.runtime.export_live.symbol)
        }),
        0
    );
    assert!(dead.preorder().unwrap().into_iter().any(|node| {
        let IrNodeData::CallExpression { callee, .. } = dead.node(node).unwrap().data() else {
            return false;
        };
        name_text(&dead, *callee) == Some("sideEffect")
    }));
}

#[test]
fn no_esmodule_is_a_final_link_fact_not_a_plan_identity() {
    let source = "export const value=1;";
    let mut marked = lower(source, SourceType::Module);
    let mut marked_plan = plan(&mut marked, &cjs_options());
    let plan_fingerprint = marked_plan.fingerprint_component();
    seal_typed_module_plan(&marked, &mut marked_plan).unwrap();
    let mut unmarked = marked.clone();
    let mut unmarked_plan = marked_plan.clone();

    finalize_typed_modules(
        &mut marked,
        &mut marked_plan,
        &TypedFinalModuleFacts::default(),
    )
    .unwrap();
    finalize_typed_modules(
        &mut unmarked,
        &mut unmarked_plan,
        &TypedFinalModuleFacts {
            no_esmodule: true,
            ..TypedFinalModuleFacts::default()
        },
    )
    .unwrap();
    let marker_count = |program: &TypedProgram| {
        count_nodes(
            program,
            |data| matches!(data, IrNodeData::StringLiteral { value } if value == "__esModule"),
        )
    };
    assert_eq!(marker_count(&marked), 1);
    assert_eq!(marker_count(&unmarked), 0);
    assert_ne!(marked.fingerprint(), unmarked.fingerprint());
    assert_ne!(plan_fingerprint, 0);
}

#[test]
fn absent_empty_and_exact_linker_liveness_have_distinct_export_semantics() {
    let source = "export const first=1,second=2;";
    let exported_names = |program: &TypedProgram| {
        program
            .preorder()
            .unwrap()
            .into_iter()
            .filter_map(|node| emitted_string(program, node).map(str::to_owned))
            .filter(|name| name == "first" || name == "second")
            .collect::<BTreeSet<_>>()
    };

    let mut preserve_all = lower(source, SourceType::Module);
    let preserve_plan = plan(&mut preserve_all, &cjs_options());
    assert!(preserve_plan.preserve_all_exports);
    assert_eq!(
        exported_names(&preserve_all),
        BTreeSet::from(["first".to_owned(), "second".to_owned()])
    );

    let mut preserve_none = lower(source, SourceType::Module);
    let none_options = TypedModuleOptions {
        mode: TypedModuleMode::BundledCommonJs,
        preserve_all_exports: false,
        ..TypedModuleOptions::default()
    };
    let none_plan = plan(&mut preserve_none, &none_options);
    assert!(!none_plan.preserve_all_exports);
    assert!(exported_names(&preserve_none).is_empty());
    assert_ne!(
        preserve_plan.fingerprint_component(),
        none_plan.fingerprint_component(),
        "None (preserve all) and Some(empty) liveness must not share cache identity"
    );

    let mut preserve_first = lower(source, SourceType::Module);
    let first_symbol = preserve_first
        .names()
        .iter()
        .find(|name| name.original() == "first" && name.role() == NameRole::Binding)
        .and_then(crate::typed_ir::IrName::symbol)
        .expect("first export symbol");
    let mut exact_options = none_options;
    exact_options
        .observed_export_names
        .insert("first".to_owned());
    exact_options
        .linker_liveness
        .insert(exact_options.module_id, first_symbol);
    let exact_plan = plan(&mut preserve_first, &exact_options);
    assert_eq!(
        exported_names(&preserve_first),
        BTreeSet::from(["first".to_owned()])
    );
    assert!(exact_plan.retained_liveness().contains(&TypedModuleSymbol {
        module: exact_options.module_id,
        symbol: first_symbol,
    }));
}

#[test]
fn exported_function_exposes_only_its_own_declaration_name() {
    let mut program = lower(
        "export function factorial(n){return n<2?1:n*factorial(n-1)}",
        SourceType::Module,
    );
    let _plan = plan(&mut program, &cjs_options());
    let strings = program
        .preorder()
        .unwrap()
        .into_iter()
        .filter_map(|node| emitted_string(&program, node).map(str::to_owned))
        .collect::<BTreeSet<_>>();
    assert!(strings.contains("factorial"));
    assert!(
        !strings.contains("n"),
        "function parameters are not exports"
    );
}

#[test]
fn exact_liveness_filters_aliases_and_named_default_export() {
    let source =
        "const keep=1,drop=2;export {keep as kept,drop as dropped};export default function App(){}";
    let mut program = lower(source, SourceType::Module);
    let keep = program
        .names()
        .iter()
        .find(|name| name.original() == "keep" && name.role() == NameRole::Binding)
        .and_then(crate::typed_ir::IrName::symbol)
        .expect("keep symbol");
    let mut options = cjs_options();
    options.preserve_all_exports = false;
    options.observed_export_names.insert("kept".to_owned());
    options.linker_liveness.insert(options.module_id, keep);
    let _plan = plan(&mut program, &options);
    let strings = program
        .preorder()
        .unwrap()
        .into_iter()
        .filter_map(|node| emitted_string(&program, node).map(str::to_owned))
        .collect::<BTreeSet<_>>();
    assert!(strings.contains("kept"));
    assert!(!strings.contains("dropped"));
    assert!(!strings.contains("default"));
}

#[test]
fn require_dynamic_import_cycles_and_external_fallback_lower_structurally() {
    let mut program = lower(
        "const a=require('a');const b=import('b');const c=require('external');",
        SourceType::Module,
    );
    let mut plan = plan(&mut program, &TypedModuleOptions::default());
    seal_typed_module_plan(&program, &mut plan).unwrap();
    let facts = TypedFinalModuleFacts {
        modules: vec![
            TypedResolvedModule {
                specifier: "a".into(),
                request_kind: TypedModuleRequestKind::Require,
                target: TypedFinalModuleTarget::Internal {
                    module_id: TypedModuleId(2),
                    is_esm: false,
                    async_dependency: false,
                    dynamic_chunk: None,
                },
            },
            TypedResolvedModule {
                specifier: "b".into(),
                request_kind: TypedModuleRequestKind::DynamicImport,
                target: TypedFinalModuleTarget::Internal {
                    module_id: TypedModuleId(1),
                    is_esm: false,
                    async_dependency: false,
                    dynamic_chunk: Some(TypedChunkId(9)),
                },
            },
        ],
        request_rewrites: vec![TypedModuleSpecifierRewrite {
            specifier: "external".into(),
            request_kind: TypedModuleRequestKind::Require,
            rewritten_specifier: "pkg".into(),
        }],
        resource_urls: Vec::new(),
        lower_external_dynamic_to_require: false,
        ordered_async_evaluation: false,
        no_esmodule: false,
    };
    let report = finalize_typed_modules(&mut program, &mut plan, &facts).unwrap();
    assert_eq!(report.lowered_static_requests, 0);
    assert_eq!(report.lowered_require_requests, 2);
    assert_eq!(report.lowered_dynamic_requests, 1);
    assert!(program.preorder().unwrap().into_iter().any(|node| {
        let IrNodeData::MemberExpression { property, .. } = program.node(node).unwrap().data()
        else {
            return false;
        };
        name_text(&program, *property) == Some("import")
    }));
    assert!(program.preorder().unwrap().into_iter().any(|node| {
        matches!(
            program.node(node).unwrap().data(),
            IrNodeData::StringLiteral { value } if value == "pkg"
        )
    }));
    validate_no_pending_module_requests(&program, &plan).unwrap();
}

#[test]
fn top_level_await_and_async_static_dependency_report_async_wrapper() {
    let mut program = lower(
        "import value from 'dep';await consume(value);",
        SourceType::Module,
    );
    let mut plan = plan(&mut program, &cjs_options());
    assert!(plan.has_top_level_await());
    seal_typed_module_plan(&program, &mut plan).unwrap();
    let facts = TypedFinalModuleFacts {
        modules: vec![TypedResolvedModule {
            specifier: "dep".into(),
            request_kind: TypedModuleRequestKind::StaticImport,
            target: TypedFinalModuleTarget::Internal {
                module_id: TypedModuleId(3),
                is_esm: true,
                async_dependency: true,
                dynamic_chunk: None,
            },
        }],
        ..TypedFinalModuleFacts::default()
    };
    let report = finalize_typed_modules(&mut program, &mut plan, &facts).unwrap();
    assert!(report.requires_async_module);
    assert!(
        count_nodes(&program, |data| matches!(
            data,
            IrNodeData::AwaitExpression { .. }
        )) >= 2
    );
}

#[test]
fn seal_rebuilds_only_live_requests_and_liveness_is_monotonic() {
    let mut program = lower("import 'drop';const live=1;use(live);", SourceType::Module);
    let live_symbol = program
        .preorder()
        .unwrap()
        .into_iter()
        .find_map(|node| {
            let (_, name) = name_record(&program, node)?;
            (name.original() == "live" && name.role() == NameRole::Binding)
                .then_some(name.symbol()?)
        })
        .unwrap();
    let mut options = cjs_options();
    options
        .linker_liveness
        .insert(options.module_id, live_symbol);
    options.linker_liveness.insert(TypedModuleId(99), u32::MAX);
    let mut plan = plan(&mut program, &options);
    let body = program_body(&program).unwrap();
    let request_statement = program.list(body).unwrap().items()[0];
    program.splice_list(body, 0..1, &[]).unwrap();
    assert!(program.node(request_statement).unwrap().is_tombstone());
    seal_typed_module_plan(&program, &mut plan).unwrap();
    assert!(plan.requests().is_empty());
    assert_eq!(plan.retained_liveness().len(), 1);
    assert!(plan.retained_liveness().contains(&TypedModuleSymbol {
        module: options.module_id,
        symbol: live_symbol,
    }));
}

#[test]
fn runtime_capabilities_follow_bound_typed_nodes_not_text_or_local_lures() {
    let mut runtime = lower("consume(__wake_require__.metaUrl());", SourceType::Script);
    let mut runtime_plan = plan(&mut runtime, &cjs_options());
    seal_typed_module_plan(&runtime, &mut runtime_plan).unwrap();
    assert!(runtime_plan.runtime_capabilities().meta_url);

    let mut lures = lower(
        r#"const module=1,exports=2,__wake_require__={metaUrl(){return "local"}};
consume(module,exports,__wake_require__.metaUrl(),"__wake_interop_default",`__wake_interop_star`,/__wake_require__\.metaUrl/);"#,
        SourceType::Script,
    );
    let mut lure_plan = plan(&mut lures, &cjs_options());
    seal_typed_module_plan(&lures, &mut lure_plan).unwrap();
    assert_eq!(
        lure_plan.runtime_capabilities(),
        &TypedModuleRuntimeCapabilities::default()
    );
}

#[test]
fn finalize_is_revision_checked_and_failure_is_atomic() {
    let mut program = lower("const value=require('dep');", SourceType::Script);
    let mut plan = plan(&mut program, &TypedModuleOptions::default());
    seal_typed_module_plan(&program, &mut plan).unwrap();
    let origin = program.node(program.root()).unwrap().origin();
    program.set_origin(program.root(), origin).unwrap();
    let program_before = program.fingerprint();
    let plan_before = plan.clone();
    assert!(matches!(
        finalize_typed_modules(&mut program, &mut plan, &TypedFinalModuleFacts::default()),
        Err(TypedModuleError::StalePlan { .. })
    ));
    assert_eq!(program.fingerprint(), program_before);
    assert_eq!(plan, plan_before);
}

#[test]
fn consuming_finalize_reuses_owned_arena_and_matches_atomic_output() {
    let mut program = lower("const value=1;use(value);", SourceType::Script);
    let mut module_plan = plan(&mut program, &TypedModuleOptions::default());
    seal_typed_module_plan(&program, &mut module_plan).unwrap();

    let original_nodes = program.nodes().as_ptr();
    let mut atomic_program = program.clone();
    let mut atomic_plan = module_plan.clone();
    let atomic_report = finalize_typed_modules(
        &mut atomic_program,
        &mut atomic_plan,
        &TypedFinalModuleFacts::default(),
    )
    .unwrap();

    let (finalized, consuming_report) =
        finalize_owned_typed_modules(program, module_plan, &TypedFinalModuleFacts::default())
            .unwrap();

    assert_eq!(finalized.program().nodes().as_ptr(), original_nodes);
    assert_eq!(finalized.program(), &atomic_program);
    assert_eq!(finalized.plan(), &atomic_plan);
    assert_eq!(consuming_report, atomic_report);
}

#[test]
fn finalize_copies_post_mangle_spelling_for_new_namespace_reads() {
    let mut program = lower(
        "import value from 'dep';function consume(){return value}consume();",
        SourceType::Module,
    );
    let mut plan = plan(&mut program, &cjs_options());
    let namespace = plan.namespace_requests[0].symbol;
    let analysis = TypedAnalysis::rebuild(&program).unwrap();
    crate::typed_mangle::mangle_typed_program(
        &mut program,
        &analysis,
        &["exports", "__wake_require__"],
        None,
    )
    .unwrap();
    seal_typed_module_plan(&program, &mut plan).unwrap();
    finalize_typed_modules(
        &mut program,
        &mut plan,
        &TypedFinalModuleFacts {
            modules: vec![TypedResolvedModule {
                specifier: "dep".into(),
                request_kind: TypedModuleRequestKind::StaticImport,
                target: TypedFinalModuleTarget::Internal {
                    module_id: TypedModuleId(4),
                    is_esm: true,
                    async_dependency: false,
                    dynamic_chunk: None,
                },
            }],
            ..TypedFinalModuleFacts::default()
        },
    )
    .unwrap();
    let spellings = program
        .preorder()
        .unwrap()
        .into_iter()
        .filter_map(|node| {
            let IrNodeData::Name { name } = program.node(node)?.data() else {
                return None;
            };
            let record = program.name(*name)?;
            (record.symbol() == Some(namespace)).then(|| record.emitted().to_owned())
        })
        .collect::<BTreeSet<_>>();
    assert_eq!(spellings.len(), 1);
    validate_no_pending_module_requests(&program, &plan).unwrap();
}

#[test]
fn native_esm_specifiers_rewrite_without_changing_module_syntax() {
    let mut program = lower(
        "import value from 'old';export {value};",
        SourceType::Module,
    );
    let mut plan = plan(&mut program, &TypedModuleOptions::default());
    seal_typed_module_plan(&program, &mut plan).unwrap();
    let report = finalize_typed_modules(
        &mut program,
        &mut plan,
        &TypedFinalModuleFacts {
            request_rewrites: vec![TypedModuleSpecifierRewrite {
                specifier: "old".into(),
                request_kind: TypedModuleRequestKind::StaticImport,
                rewritten_specifier: "new".into(),
            }],
            ..TypedFinalModuleFacts::default()
        },
    )
    .unwrap();
    assert_eq!(report.rewritten_native_specifiers, 1);
    assert_eq!(
        count_nodes(&program, |data| matches!(
            data,
            IrNodeData::ImportDeclaration { .. }
        )),
        1
    );
    assert!(
        program
            .preorder()
            .unwrap()
            .into_iter()
            .any(|node| emitted_string(&program, node) == Some("new"))
    );
}

#[test]
fn import_and_require_of_same_specifier_use_distinct_resolution_profiles() {
    let mut program = lower(
        "import 'same';const loaded=require('same');",
        SourceType::Module,
    );
    let mut plan = plan(&mut program, &TypedModuleOptions::default());
    seal_typed_module_plan(&program, &mut plan).unwrap();
    assert!(plan.requests().iter().any(|edge| {
        edge.specifier == "same" && edge.kind == TypedModuleRequestKind::StaticImport
    }));
    assert!(
        plan.requests().iter().any(|edge| {
            edge.specifier == "same" && edge.kind == TypedModuleRequestKind::Require
        })
    );
    let facts = TypedFinalModuleFacts {
        modules: vec![
            TypedResolvedModule {
                specifier: "same".into(),
                request_kind: TypedModuleRequestKind::StaticImport,
                target: TypedFinalModuleTarget::External {
                    rewritten_specifier: "ignored-import".into(),
                },
            },
            TypedResolvedModule {
                specifier: "same".into(),
                request_kind: TypedModuleRequestKind::Require,
                target: TypedFinalModuleTarget::External {
                    rewritten_specifier: "ignored-require".into(),
                },
            },
        ],
        request_rewrites: vec![
            TypedModuleSpecifierRewrite {
                specifier: "same".into(),
                request_kind: TypedModuleRequestKind::StaticImport,
                rewritten_specifier: "import-profile".into(),
            },
            TypedModuleSpecifierRewrite {
                specifier: "same".into(),
                request_kind: TypedModuleRequestKind::Require,
                rewritten_specifier: "require-profile".into(),
            },
        ],
        ..TypedFinalModuleFacts::default()
    };
    finalize_typed_modules(&mut program, &mut plan, &facts).unwrap();
    let values = program
        .preorder()
        .unwrap()
        .into_iter()
        .filter_map(|node| emitted_string(&program, node).map(str::to_owned))
        .collect::<Vec<_>>();
    assert!(values.contains(&"import-profile".to_owned()));
    assert!(values.contains(&"require-profile".to_owned()));
}

#[test]
fn raw_require_never_awaits_an_async_internal_target() {
    let mut program = lower("const loaded=require('dep');", SourceType::Script);
    let mut plan = plan(&mut program, &TypedModuleOptions::default());
    seal_typed_module_plan(&program, &mut plan).unwrap();
    let report = finalize_typed_modules(
        &mut program,
        &mut plan,
        &TypedFinalModuleFacts {
            modules: vec![TypedResolvedModule {
                specifier: "dep".into(),
                request_kind: TypedModuleRequestKind::Require,
                target: TypedFinalModuleTarget::Internal {
                    module_id: TypedModuleId(7),
                    is_esm: true,
                    async_dependency: true,
                    dynamic_chunk: None,
                },
            }],
            ..TypedFinalModuleFacts::default()
        },
    )
    .unwrap();
    assert!(!report.requires_async_module);
    assert_eq!(
        count_nodes(&program, |data| matches!(
            data,
            IrNodeData::AwaitExpression { .. }
        )),
        0
    );
}

#[test]
fn default_and_namespace_interop_distinguish_internal_esm_and_cjs() {
    let source = "import value,* as namespace from 'dep';use(value,namespace);";
    let build = |is_esm| {
        let mut program = lower(source, SourceType::Module);
        let mut plan = plan(&mut program, &cjs_options());
        seal_typed_module_plan(&program, &mut plan).unwrap();
        finalize_typed_modules(
            &mut program,
            &mut plan,
            &TypedFinalModuleFacts {
                modules: vec![TypedResolvedModule {
                    specifier: "dep".into(),
                    request_kind: TypedModuleRequestKind::StaticImport,
                    target: TypedFinalModuleTarget::Internal {
                        module_id: TypedModuleId(8),
                        is_esm,
                        async_dependency: false,
                        dynamic_chunk: None,
                    },
                }],
                no_esmodule: true,
                ..TypedFinalModuleFacts::default()
            },
        )
        .unwrap();
        program
    };
    let esm = build(true);
    let cjs = build(false);
    let object_assigns = |program: &TypedProgram| {
        program
            .preorder()
            .unwrap()
            .into_iter()
            .filter(|&node| {
                let IrNodeData::MemberExpression { property, .. } =
                    program.node(node).unwrap().data()
                else {
                    return false;
                };
                name_text(program, *property) == Some("objectAssign")
            })
            .count()
    };
    assert_eq!(object_assigns(&esm), 0);
    assert_eq!(object_assigns(&cjs), 1);
    assert!(
        count_nodes(&cjs, |data| matches!(
            data,
            IrNodeData::ConditionalExpression { .. }
        )) > count_nodes(&esm, |data| matches!(
            data,
            IrNodeData::ConditionalExpression { .. }
        ))
    );
}

#[test]
fn frozen_import_is_materialized_locally_without_blocking_module_planning() {
    let mut program = lower(
        "import {visible} from 'dep';function read(){eval('');return visible}const unrelated=1;use(unrelated);",
        SourceType::Module,
    );
    let analysis = TypedAnalysis::rebuild(&program).unwrap();
    let mut plan = plan_typed_modules(&mut program, &analysis, &cjs_options()).unwrap();
    let visible = program
        .names()
        .iter()
        .find(|name| name.original() == "visible" && name.role() == NameRole::Binding)
        .and_then(crate::typed_ir::IrName::symbol)
        .expect("materialized visible binding");
    assert!(
        TypedAnalysis::rebuild(&program)
            .unwrap()
            .symbol(visible)
            .is_some_and(|facts| facts.is_frozen())
    );
    assert!(
        program
            .preorder()
            .unwrap()
            .into_iter()
            .any(|node| { emitted_string(&program, node) == Some("visible") })
    );
    seal_typed_module_plan(&program, &mut plan).unwrap();
    finalize_typed_modules(
        &mut program,
        &mut plan,
        &TypedFinalModuleFacts {
            modules: vec![TypedResolvedModule {
                specifier: "dep".into(),
                request_kind: TypedModuleRequestKind::StaticImport,
                target: TypedFinalModuleTarget::Internal {
                    module_id: TypedModuleId(1),
                    is_esm: true,
                    async_dependency: false,
                    dynamic_chunk: None,
                },
            }],
            ..TypedFinalModuleFacts::default()
        },
    )
    .unwrap();
    validate_no_pending_module_requests(&program, &plan).unwrap();
}

#[test]
fn external_dynamic_import_stays_native_and_uses_dynamic_rewrite_profile() {
    let mut program = lower("const lazy=import('old');", SourceType::Module);
    let mut plan = plan(&mut program, &TypedModuleOptions::default());
    seal_typed_module_plan(&program, &mut plan).unwrap();
    finalize_typed_modules(
        &mut program,
        &mut plan,
        &TypedFinalModuleFacts {
            request_rewrites: vec![TypedModuleSpecifierRewrite {
                specifier: "old".into(),
                request_kind: TypedModuleRequestKind::DynamicImport,
                rewritten_specifier: "new".into(),
            }],
            ..TypedFinalModuleFacts::default()
        },
    )
    .unwrap();
    assert_eq!(
        count_nodes(&program, |data| matches!(
            data,
            IrNodeData::ImportExpression { .. }
        )),
        1
    );
    assert!(
        program
            .preorder()
            .unwrap()
            .into_iter()
            .any(|node| emitted_string(&program, node) == Some("new"))
    );
    assert!(!program.preorder().unwrap().into_iter().any(|node| {
        name_text(&program, node) == Some("require")
            || name_text(&program, node) == Some("__wake_require__")
    }));
}

#[test]
fn source_request_origin_anchors_the_final_external_require() {
    let mut program = lower("import 'dep';", SourceType::Module);
    let import_origin = program
        .preorder()
        .unwrap()
        .into_iter()
        .find_map(|node| {
            let record = program.node(node)?;
            matches!(record.data(), IrNodeData::ImportDeclaration { .. }).then_some(record.origin())
        })
        .unwrap();
    let options = TypedModuleOptions {
        mode: TypedModuleMode::PreserveCommonJs,
        ..TypedModuleOptions::default()
    };
    let mut plan = plan(&mut program, &options);
    seal_typed_module_plan(&program, &mut plan).unwrap();
    finalize_typed_modules(&mut program, &mut plan, &external_facts(&["dep"])).unwrap();
    let final_origin = program
        .preorder()
        .unwrap()
        .into_iter()
        .find_map(|node| {
            let record = program.node(node)?;
            let IrNodeData::CallExpression { callee, .. } = record.data() else {
                return None;
            };
            (name_text(&program, *callee) == Some("require")).then_some(record.origin())
        })
        .unwrap();
    assert_eq!(
        source_anchor_for_test(final_origin),
        source_anchor_for_test(import_origin)
    );
    assert!(matches!(final_origin, IrOrigin::Derived { .. }));
}

#[test]
fn default_reexport_uses_marker_safe_cjs_interop() {
    let mut program = lower("export {default as value} from 'dep';", SourceType::Module);
    let mut plan = plan(&mut program, &cjs_options());
    seal_typed_module_plan(&program, &mut plan).unwrap();
    finalize_typed_modules(
        &mut program,
        &mut plan,
        &TypedFinalModuleFacts {
            modules: vec![TypedResolvedModule {
                specifier: "dep".into(),
                request_kind: TypedModuleRequestKind::StaticImport,
                target: TypedFinalModuleTarget::Internal {
                    module_id: TypedModuleId(10),
                    is_esm: false,
                    async_dependency: false,
                    dynamic_chunk: None,
                },
            }],
            no_esmodule: true,
            ..TypedFinalModuleFacts::default()
        },
    )
    .unwrap();
    assert!(
        count_nodes(&program, |data| matches!(
            data,
            IrNodeData::ConditionalExpression { .. }
        )) >= 1
    );
    validate_no_pending_module_requests(&program, &plan).unwrap();
}

fn source_anchor_for_test(origin: IrOrigin) -> Option<wake_common::Span> {
    match origin {
        IrOrigin::Source(span) => Some(span),
        IrOrigin::Derived { anchor, .. } | IrOrigin::Synthetic { anchor, .. } => anchor,
    }
}

#[test]
fn sealed_requests_do_not_rescan_unrelated_calls() {
    let mut program = lower(
        "import value from 'a'; consume(value); require('b'); import('c');",
        SourceType::Module,
    );
    let mut plan = plan(&mut program, &cjs_options());
    seal_typed_module_plan(&program, &mut plan).unwrap();
    let mut reference = program.clone();
    let mut fallback = plan.clone();
    fallback.request_sites = None;
    let expected = finalize_typed_modules(
        &mut reference,
        &mut fallback,
        &TypedFinalModuleFacts::default(),
    )
    .unwrap();
    REQUEST_SCANS.set(0);
    let report =
        finalize_typed_modules(&mut program, &mut plan, &TypedFinalModuleFacts::default()).unwrap();
    assert_eq!(report.lowered_static_requests, 1);
    assert_eq!(report.lowered_require_requests, 1);
    assert_eq!(report.lowered_dynamic_requests, 1);
    assert_eq!(REQUEST_SCANS.get(), 0);
    assert_eq!(program, reference);
    assert_eq!(plan, fallback);
    assert_eq!(report, expected);
}

#[test]
fn indexed_planning_matches_full_binding_with_shadowed_and_captured_imports() {
    for (source, expect_index) in [
        (
            "import foo,{f as call} from 'dep';foo();call(foo);const x={foo};",
            true,
        ),
        (
            "import {v} from 'dep';function inner(v){return v} use(()=>v,inner);",
            true,
        ),
        ("import * as ns from 'dep';use(ns.x,()=>ns.y);", true),
        ("import {unused} from 'dep';export * from 'other';", true),
        ("import {x} from 'dep';export {x as value};", false),
        (
            "import {v} from 'dep';function outer(){eval('v')} outer();",
            false,
        ),
        ("import {v} from 'dep';v++;", false),
        ("import {v} from 'dep';v+=1;", false),
    ] {
        for mode in [
            TypedModuleMode::BundledCommonJs,
            TypedModuleMode::PreserveCommonJs,
        ] {
            let options = TypedModuleOptions {
                mode,
                ..cjs_options()
            };
            let mut input = lower(source, SourceType::Module);
            // Parser-lowered local exports may need scope-based lookup.
            let export = input.nodes().iter().find_map(|node| match node.data() {
                IrNodeData::Name { name } if input.name(*name)?.role() == NameRole::ExportLocal => {
                    Some(*name)
                }
                _ => None,
            });
            if let Some(id) = export {
                input.set_name_symbol(id, None).unwrap();
            }
            let mut reference = input.clone();
            let expected = plan(&mut reference, &options);
            let (actual, actual_plan, rebuilt) =
                plan_owned_typed_modules(input, None, &options).unwrap();
            assert_eq!(actual, reference, "{source}");
            assert_eq!(actual_plan, expected, "{source}");
            assert_eq!(!rebuilt, expect_index, "{source}");
        }
    }
}
