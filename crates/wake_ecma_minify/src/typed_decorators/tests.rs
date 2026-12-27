use wake_common::Interner;
use wake_ecma_ast::SourceType;
use wake_ecma_parser::parse;

use super::*;

fn lower(source: &str, source_type: SourceType) -> TypedProgram {
    let interner = Interner::new();
    let parsed = parse(source, &interner, source_type);
    assert!(
        !parsed.has_errors(),
        "decorator fixture did not parse:\n{source}\n{:?}",
        parsed.diagnostics
    );
    parsed.module.with_ast(|program| {
        let semantic = wake_ecma_semantic::analyze(program, &interner);
        TypedProgram::lower(program, &interner, Some(&semantic))
            .expect("decorator fixture should lower to typed IR")
    })
}

#[test]
fn materializes_private_computed_and_auto_accessor_elements_without_residual_syntax() {
    let mut program = lower(
        concat!(
            "function dec(value,context){return value}\n",
            "@dec class Supported {\n",
            " @dec field=1; @dec #privateField=2;\n",
            " @dec method(value){return value+this.#privateField}\n",
            " @dec get value(){return this.field}\n",
            " @dec set value(next){this.field=next}\n",
            " @dec static staticMethod(){return 5}\n",
            "}\n",
            "@dec class Complete extends Base {\n",
            " #privateField;\n",
            " @dec #privateMethod(value){return value + 1}\n",
            " @dec get #privateValue(){return this.#privateField}\n",
            " @dec set #privateValue(next){this.#privateField=next}\n",
            " @dec accessor automatic=3;\n",
            " @dec accessor #privateAutomatic=4;\n",
            "}\n"
        ),
        SourceType::TypeScript,
    );

    let report = materialize_decorators(&mut program).expect("complete decorator lowering");

    assert_eq!(report.decorated_classes, 2);
    assert!(report.es_decorate_name.is_some());
    assert!(report.run_initializers_name.is_some());
    let residual_decorator_lists = program
        .preorder()
        .expect("preorder")
        .into_iter()
        .filter(|&node| {
            matches!(
                program.node(node).expect("node").data(),
                IrNodeData::Class { decorators, .. }
                    | IrNodeData::MethodDefinition { decorators, .. }
                    | IrNodeData::PropertyDefinition { decorators, .. }
                    if !list_items(&program, *decorators).is_empty()
            )
        })
        .collect::<Vec<_>>();
    assert!(
        residual_decorator_lists.is_empty(),
        "successful lowering must never leave decorator syntax in the emitted IR"
    );
    assert!(program.preorder().expect("preorder").iter().any(|&node| {
        matches!(
            program.node(node).expect("node").origin(),
            IrOrigin::Synthetic { anchor: None, .. }
        )
    }));
    program
        .validate()
        .expect("materialized decorators validate");
}

#[test]
fn derived_constructor_with_complex_super_is_an_explicit_transactional_error() {
    let mut expression = lower(
        "class C extends B{@dec field=1;constructor(flag){flag ? super(1) : super(2)}}",
        SourceType::TypeScript,
    );
    let before = expression.fingerprint();
    let expression_error = materialize_decorators(&mut expression)
        .expect_err("expression-position super must be diagnosed");
    assert!(matches!(
        expression_error,
        DecoratorLoweringError::Unsupported { .. }
    ));
    assert!(
        expression_error
            .to_string()
            .contains("derived constructor requires expression-position super initialization")
    );
    assert_eq!(
        expression.fingerprint(),
        before,
        "lowering is transactional"
    );

    let mut branch = lower(
        "class C extends B{@dec field=1;constructor(flag){if(flag){super(1)}else{super(2)}}}",
        SourceType::TypeScript,
    );
    let branch_error =
        materialize_decorators(&mut branch).expect_err("branch-position super must fail");
    assert!(matches!(
        branch_error,
        DecoratorLoweringError::Unsupported { .. }
    ));

    let mut private_super = lower(
        "class C extends B{@dec #method(){return super.method()}}",
        SourceType::TypeScript,
    );
    let private_super_error = materialize_decorators(&mut private_super)
        .expect_err("moving a private method with lexical super must fail");
    assert!(
        private_super_error
            .to_string()
            .contains("decorated private method/accessor contains lexical super")
    );
}

#[test]
fn evaluation_scope_hazards_are_explicit_errors_instead_of_raw_decorators() {
    let mut suspension = lower(
        "async function outer(){class C{@dec [await key()]=1}}",
        SourceType::TypeScript,
    );
    let suspension_error = materialize_decorators(&mut suspension)
        .expect_err("lexical await cannot enter the synchronous class wrapper");
    assert!(
        suspension_error
            .to_string()
            .contains("decorator/class-key evaluation contains lexical await or yield")
    );

    let mut direct_eval = lower(
        "class C{@eval('globalThis.seen=1') field=1}",
        SourceType::TypeScript,
    );
    let eval_error = materialize_decorators(&mut direct_eval)
        .expect_err("direct eval must not observe the generated wrapper scope");
    assert!(direct_eval
            .preorder()
            .expect("transactional source")
            .into_iter()
            .any(|node| matches!(direct_eval.node(node).map(|node| node.data()), Some(IrNodeData::Class { decorators, .. }) if !list_items(&direct_eval, *decorators).is_empty()) || matches!(direct_eval.node(node).map(|node| node.data()), Some(IrNodeData::PropertyDefinition { decorators, .. }) if !list_items(&direct_eval, *decorators).is_empty())));
    assert!(
        eval_error
            .to_string()
            .contains("decorator/class-key evaluation contains direct eval")
    );

    let mut member_eval = lower(
        "class C{@dec method(){return eval('typeof _classThis')}}",
        SourceType::TypeScript,
    );
    let before = member_eval.fingerprint();
    let member_eval_error = materialize_decorators(&mut member_eval)
        .expect_err("the generated wrapper must not change a direct eval environment");
    assert!(member_eval_error.to_string().contains(
        "decorated class member contains direct eval whose visible environment would change"
    ));
    assert_eq!(
        member_eval.fingerprint(),
        before,
        "lowering is transactional"
    );
}

#[test]
fn computed_decorator_and_all_computed_keys_are_owned_by_the_evaluation_prelude() {
    let mut program = lower(
        concat!(
            "function make(){return value=>value}function key(value){return value}",
            "class C{@make() [key('decorated')]=1;[key('plain')]=2}"
        ),
        SourceType::TypeScript,
    );

    let report = materialize_decorators(&mut program).expect("computed decorator lowering");
    assert_eq!(report.decorated_classes, 1);
    let computed_temporaries = program
        .symbols()
        .iter()
        .filter(|symbol| symbol.original_name().starts_with("_computedKey"))
        .count();
    assert_eq!(
        computed_temporaries, 2,
        "decorated and undecorated keys both require ordered temporaries"
    );
    assert!(
        program
            .preorder()
            .expect("preorder")
            .into_iter()
            .all(|node| {
                match program.node(node).expect("node").data() {
                    IrNodeData::Class { decorators, .. }
                    | IrNodeData::MethodDefinition { decorators, .. }
                    | IrNodeData::PropertyDefinition { decorators, .. } => {
                        list_items(&program, *decorators).is_empty()
                    }
                    _ => true,
                }
            })
    );
    program.validate().expect("computed lowering validates");
}

#[test]
fn lowers_declaration_expression_and_default_export_contexts() {
    let mut program = lower(
        concat!(
            "function dec(value){return value}\n",
            "@dec class Declared{@dec field=1}\n",
            "const Expression=class Inner{@dec method(){return 2}};\n",
            "@dec export default class Defaulted{@dec field=3};"
        ),
        SourceType::TypeScript,
    );

    let report = materialize_decorators(&mut program).expect("context lowering");
    assert_eq!(report.decorated_classes, 3);
    for node in program.preorder().expect("preorder") {
        let decorators = match program.node(node).expect("node").data() {
            IrNodeData::Class { decorators, .. }
            | IrNodeData::MethodDefinition { decorators, .. }
            | IrNodeData::PropertyDefinition { decorators, .. } => Some(*decorators),
            _ => None,
        };
        if let Some(decorators) = decorators {
            assert!(list_items(&program, decorators).is_empty());
        }
    }
    assert!(program.preorder().expect("preorder").iter().any(|&node| {
        matches!(
            program.node(node).expect("node").data(),
            IrNodeData::ExportDefaultDeclaration {
                kind: ExportDefaultValueKind::Expression,
                ..
            }
        )
    }));
    program.validate().expect("context result validates");
}

#[test]
fn helper_names_avoid_original_and_emitted_collisions() {
    let mut program = lower(
        "let __esDecorate=1,__runInitializers=2,_instance_value_accessor_storage=3;class Supported{@dec field=0}class C{@dec accessor value=1}",
        SourceType::TypeScript,
    );
    let colliding = program
        .nodes()
        .iter()
        .filter_map(|node| {
            let IrNodeData::Name { name } = node.data() else {
                return None;
            };
            (program.name(*name)?.original() == "_instance_value_accessor_storage").then_some(*name)
        })
        .collect::<Vec<_>>();
    for name in colliding {
        program
            .set_emitted_name(name, "__esDecorate$1")
            .expect("fixture rename");
    }

    let report = materialize_decorators(&mut program).expect("collision-safe lowering");
    let helper_names = [
        report.es_decorate_name.expect("decorate helper"),
        report.run_initializers_name.expect("initializer helper"),
    ];
    assert!(!helper_names.iter().any(|name| matches!(
        name.as_str(),
        "__esDecorate" | "__runInitializers" | "__esDecorate$1"
    )));
}

#[test]
fn decorator_free_program_keeps_the_owned_arena_in_place() {
    let mut program = lower("class Plain{method(){return 1}}", SourceType::Script);
    let nodes = program.nodes().as_ptr();
    let lists = program.lists().as_ptr();
    let names = program.names().as_ptr();

    let report = materialize_decorators(&mut program).expect("no-op decorator lowering");

    assert_eq!(report, DecoratorLoweringReport::default());
    assert_eq!(program.nodes().as_ptr(), nodes);
    assert_eq!(program.lists().as_ptr(), lists);
    assert_eq!(program.names().as_ptr(), names);
}
