use super::*;
use wake_common::Interner;
use wake_ecma_ast::SourceType;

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

fn count(program: &TypedProgram, predicate: impl Fn(&IrNodeData) -> bool) -> usize {
    program
        .preorder()
        .unwrap()
        .into_iter()
        .filter(|node| predicate(program.node(*node).unwrap().data()))
        .count()
}

fn original_names(program: &TypedProgram) -> Vec<&str> {
    program
        .preorder()
        .unwrap()
        .into_iter()
        .filter_map(|node| match program.node(node)?.data() {
            IrNodeData::Name { name } => Some(program.name(*name)?.original()),
            IrNodeData::Program { .. }
            | IrNodeData::VariableDeclaration { .. }
            | IrNodeData::VariableDeclarator { .. }
            | IrNodeData::Function { .. }
            | IrNodeData::FunctionBody { .. }
            | IrNodeData::Class { .. }
            | IrNodeData::Block { .. }
            | IrNodeData::EmptyStatement
            | IrNodeData::DebuggerStatement
            | IrNodeData::ExpressionStatement { .. }
            | IrNodeData::IfStatement { .. }
            | IrNodeData::ForStatement { .. }
            | IrNodeData::ForInStatement { .. }
            | IrNodeData::ForOfStatement { .. }
            | IrNodeData::WhileStatement { .. }
            | IrNodeData::DoWhileStatement { .. }
            | IrNodeData::SwitchStatement { .. }
            | IrNodeData::SwitchCase { .. }
            | IrNodeData::ReturnStatement { .. }
            | IrNodeData::BreakStatement { .. }
            | IrNodeData::ContinueStatement { .. }
            | IrNodeData::ThrowStatement { .. }
            | IrNodeData::TryStatement { .. }
            | IrNodeData::CatchClause { .. }
            | IrNodeData::LabeledStatement { .. }
            | IrNodeData::WithStatement { .. }
            | IrNodeData::NumberLiteral { .. }
            | IrNodeData::StringLiteral { .. }
            | IrNodeData::BooleanLiteral { .. }
            | IrNodeData::NullLiteral
            | IrNodeData::BigIntLiteral { .. }
            | IrNodeData::RegExpLiteral { .. }
            | IrNodeData::TemplateLiteral { .. }
            | IrNodeData::TemplateElement { .. }
            | IrNodeData::Identifier { .. }
            | IrNodeData::ThisExpression
            | IrNodeData::SuperExpression
            | IrNodeData::MetaProperty { .. }
            | IrNodeData::ArrayExpression { .. }
            | IrNodeData::Elision
            | IrNodeData::ObjectExpression { .. }
            | IrNodeData::ObjectProperty { .. }
            | IrNodeData::UnaryExpression { .. }
            | IrNodeData::UpdateExpression { .. }
            | IrNodeData::BinaryExpression { .. }
            | IrNodeData::PrivateInExpression { .. }
            | IrNodeData::LogicalExpression { .. }
            | IrNodeData::AssignmentExpression { .. }
            | IrNodeData::ConditionalExpression { .. }
            | IrNodeData::CallExpression { .. }
            | IrNodeData::JsxElement { .. }
            | IrNodeData::NewExpression { .. }
            | IrNodeData::MemberExpression { .. }
            | IrNodeData::SequenceExpression { .. }
            | IrNodeData::TaggedTemplateExpression { .. }
            | IrNodeData::SpreadElement { .. }
            | IrNodeData::AwaitExpression { .. }
            | IrNodeData::YieldExpression { .. }
            | IrNodeData::ImportExpression { .. }
            | IrNodeData::ArrowFunction { .. }
            | IrNodeData::MethodDefinition { .. }
            | IrNodeData::PropertyDefinition { .. }
            | IrNodeData::StaticBlock { .. }
            | IrNodeData::ArrayPattern { .. }
            | IrNodeData::ObjectPattern { .. }
            | IrNodeData::ObjectPatternProperty { .. }
            | IrNodeData::AssignmentPattern { .. }
            | IrNodeData::RestPattern { .. }
            | IrNodeData::ImportDeclaration { .. }
            | IrNodeData::ImportSpecifier { .. }
            | IrNodeData::ImportAttributes { .. }
            | IrNodeData::ImportAttribute { .. }
            | IrNodeData::ExportNamedDeclaration { .. }
            | IrNodeData::ExportSpecifier { .. }
            | IrNodeData::ExportDefaultDeclaration { .. }
            | IrNodeData::ExportAllDeclaration { .. } => None,
        })
        .collect()
}

fn analyze(source: &str) -> (TypedProgram, TypedAnalysis) {
    let program = lower(source);
    let analysis = TypedAnalysis::rebuild(&program).unwrap();
    (program, analysis)
}

fn analyze_as(source: &str, source_type: SourceType) -> (TypedProgram, TypedAnalysis) {
    let program = lower_as(source, source_type);
    let analysis = TypedAnalysis::rebuild(&program).unwrap();
    (program, analysis)
}

fn assert_change_partition(stats: &TypedInlineStats) {
    assert_eq!(
        stats.changes(),
        stats.function_changes() + stats.inline_changes() + stats.dce_changes()
    );
}

#[test]
fn inlines_zero_argument_primitive_function_and_its_definition_origin() {
    let (mut program, analysis) = analyze("function one(){return 1}one();");
    let source_origin = program
        .preorder()
        .unwrap()
        .into_iter()
        .find_map(|node| match program.node(node).unwrap().data() {
            IrNodeData::NumberLiteral { value } if *value == 1.0 => {
                Some(program.node(node).unwrap().origin())
            }
            IrNodeData::Program { .. }
            | IrNodeData::VariableDeclaration { .. }
            | IrNodeData::VariableDeclarator { .. }
            | IrNodeData::Function { .. }
            | IrNodeData::FunctionBody { .. }
            | IrNodeData::Class { .. }
            | IrNodeData::Block { .. }
            | IrNodeData::EmptyStatement
            | IrNodeData::DebuggerStatement
            | IrNodeData::ExpressionStatement { .. }
            | IrNodeData::IfStatement { .. }
            | IrNodeData::ForStatement { .. }
            | IrNodeData::ForInStatement { .. }
            | IrNodeData::ForOfStatement { .. }
            | IrNodeData::WhileStatement { .. }
            | IrNodeData::DoWhileStatement { .. }
            | IrNodeData::SwitchStatement { .. }
            | IrNodeData::SwitchCase { .. }
            | IrNodeData::ReturnStatement { .. }
            | IrNodeData::BreakStatement { .. }
            | IrNodeData::ContinueStatement { .. }
            | IrNodeData::ThrowStatement { .. }
            | IrNodeData::TryStatement { .. }
            | IrNodeData::CatchClause { .. }
            | IrNodeData::LabeledStatement { .. }
            | IrNodeData::WithStatement { .. }
            | IrNodeData::NumberLiteral { .. }
            | IrNodeData::StringLiteral { .. }
            | IrNodeData::BooleanLiteral { .. }
            | IrNodeData::NullLiteral
            | IrNodeData::BigIntLiteral { .. }
            | IrNodeData::RegExpLiteral { .. }
            | IrNodeData::TemplateLiteral { .. }
            | IrNodeData::TemplateElement { .. }
            | IrNodeData::Name { .. }
            | IrNodeData::Identifier { .. }
            | IrNodeData::ThisExpression
            | IrNodeData::SuperExpression
            | IrNodeData::MetaProperty { .. }
            | IrNodeData::ArrayExpression { .. }
            | IrNodeData::Elision
            | IrNodeData::ObjectExpression { .. }
            | IrNodeData::ObjectProperty { .. }
            | IrNodeData::UnaryExpression { .. }
            | IrNodeData::UpdateExpression { .. }
            | IrNodeData::BinaryExpression { .. }
            | IrNodeData::PrivateInExpression { .. }
            | IrNodeData::LogicalExpression { .. }
            | IrNodeData::AssignmentExpression { .. }
            | IrNodeData::ConditionalExpression { .. }
            | IrNodeData::CallExpression { .. }
            | IrNodeData::JsxElement { .. }
            | IrNodeData::NewExpression { .. }
            | IrNodeData::MemberExpression { .. }
            | IrNodeData::SequenceExpression { .. }
            | IrNodeData::TaggedTemplateExpression { .. }
            | IrNodeData::SpreadElement { .. }
            | IrNodeData::AwaitExpression { .. }
            | IrNodeData::YieldExpression { .. }
            | IrNodeData::ImportExpression { .. }
            | IrNodeData::ArrowFunction { .. }
            | IrNodeData::MethodDefinition { .. }
            | IrNodeData::PropertyDefinition { .. }
            | IrNodeData::StaticBlock { .. }
            | IrNodeData::ArrayPattern { .. }
            | IrNodeData::ObjectPattern { .. }
            | IrNodeData::ObjectPatternProperty { .. }
            | IrNodeData::AssignmentPattern { .. }
            | IrNodeData::RestPattern { .. }
            | IrNodeData::ImportDeclaration { .. }
            | IrNodeData::ImportSpecifier { .. }
            | IrNodeData::ImportAttributes { .. }
            | IrNodeData::ImportAttribute { .. }
            | IrNodeData::ExportNamedDeclaration { .. }
            | IrNodeData::ExportSpecifier { .. }
            | IrNodeData::ExportDefaultDeclaration { .. }
            | IrNodeData::ExportAllDeclaration { .. } => None,
        })
        .unwrap();
    let stats = inline_closed_functions(&mut program, &analysis).unwrap();
    program.validate().unwrap();
    assert_eq!(stats.functions_inlined(), 1);
    assert_eq!(stats.calls_inlined(), 1);
    assert_eq!(stats.function_changes(), 2);
    assert_eq!(stats.inline_changes(), 0);
    assert_eq!(stats.dce_changes(), 0);
    assert_change_partition(&stats);
    assert_eq!(
        count(&program, |node| matches!(
            node,
            IrNodeData::Function { .. } | IrNodeData::CallExpression { .. }
        )),
        0
    );
    let replacement = program
        .preorder()
        .unwrap()
        .into_iter()
        .find(|node| {
            matches!(
                program.node(*node).unwrap().data(),
                IrNodeData::NumberLiteral { value } if *value == 1.0
            )
        })
        .unwrap();
    assert_eq!(program.node(replacement).unwrap().origin(), source_origin);
}

#[test]
fn identity_inline_keeps_the_exact_argument_and_call_site_origin() {
    let (mut program, analysis) = analyze("function id(value){return value}id(7);");
    let argument_origin = program
        .preorder()
        .unwrap()
        .into_iter()
        .find_map(|node| match program.node(node).unwrap().data() {
            IrNodeData::NumberLiteral { value } if *value == 7.0 => {
                Some(program.node(node).unwrap().origin())
            }
            _ => None,
        })
        .unwrap();
    let stats = inline_closed_functions(&mut program, &analysis).unwrap();
    assert_eq!(stats.functions_inlined(), 1);
    assert_eq!(stats.calls_inlined(), 1);
    assert_eq!(stats.function_changes(), 2);
    assert_change_partition(&stats);
    let result = program
        .preorder()
        .unwrap()
        .into_iter()
        .find(|node| {
            matches!(
                program.node(*node).unwrap().data(),
                IrNodeData::NumberLiteral { value } if *value == 7.0
            )
        })
        .unwrap();
    assert_eq!(program.node(result).unwrap().origin(), argument_origin);
}

#[test]
fn identity_inline_selects_one_of_multiple_effect_free_arguments() {
    let (mut program, analysis) = analyze("function pick(left,right){return right}pick(1,2);");
    let argument_origin = program
        .preorder()
        .unwrap()
        .into_iter()
        .find_map(|node| match program.node(node).unwrap().data() {
            IrNodeData::NumberLiteral { value } if *value == 2.0 => {
                Some(program.node(node).unwrap().origin())
            }
            _ => None,
        })
        .unwrap();
    let stats = inline_closed_functions(&mut program, &analysis).unwrap();
    assert_eq!(stats.functions_inlined(), 1);
    assert_eq!(stats.calls_inlined(), 1);
    assert_eq!(
        count(&program, |node| matches!(
            node,
            IrNodeData::Function { .. } | IrNodeData::CallExpression { .. }
        )),
        0
    );
    let result = program
        .preorder()
        .unwrap()
        .into_iter()
        .find(|node| {
            matches!(
                program.node(*node).unwrap().data(),
                IrNodeData::NumberLiteral { value } if *value == 2.0
            )
        })
        .unwrap();
    assert_eq!(program.node(result).unwrap().origin(), argument_origin);
}

#[test]
fn specializes_one_primitive_argument_for_a_later_global_round() {
    let (mut program, analysis) =
        analyze("function choose(flag){if(flag)return 10;return 20}choose(true);");
    let argument_origin = program
        .preorder()
        .unwrap()
        .into_iter()
        .find_map(|node| match program.node(node).unwrap().data() {
            IrNodeData::BooleanLiteral { value: true } => {
                Some(program.node(node).unwrap().origin())
            }
            _ => None,
        })
        .unwrap();

    let stats = inline_closed_functions(&mut program, &analysis).unwrap();

    assert_eq!(stats.function_changes(), 3);
    assert_eq!(stats.functions_inlined(), 0);
    assert_eq!(stats.calls_inlined(), 0);
    assert_change_partition(&stats);
    assert!(!original_names(&program).contains(&"flag"));
    let replacement = program
        .preorder()
        .unwrap()
        .into_iter()
        .find(|node| {
            matches!(
                program.node(*node).unwrap().data(),
                IrNodeData::BooleanLiteral { value: true }
            )
        })
        .unwrap();
    assert_eq!(program.node(replacement).unwrap().origin(), argument_origin);
}

#[test]
fn primitive_specialization_rejects_observable_or_non_exact_calls() {
    for source in [
        "function choose(flag){if(flag)return arguments.length;return 0}choose(true);",
        "function choose(flag){if(flag)return 1;return 0}choose(side());",
        "function choose(flag){if(flag)return 1;return 0}choose(true);choose(false);",
        "function choose(flag){if(flag)return()=>flag;return 0}choose(true);",
        "function choose(flag){eval('flag');if(flag)return 1;return 0}choose(true);",
        "function choose(flag){if(flag)return 1;return 0}choose?.(true);",
    ] {
        let (mut program, analysis) = analyze(source);
        assert_eq!(
            inline_closed_functions(&mut program, &analysis)
                .unwrap()
                .changes(),
            0,
            "unexpected specialization for {source}"
        );
    }
}

#[test]
fn rejects_unsupported_or_observable_function_calls() {
    let source = r#"
async function asyncFn(){return 1} asyncFn();
function* generator(){return 1} generator();
function optional(){return 1} optional?.();
function constructed(){return 1} new constructed();
function defaulted(value=1){return value} defaulted();
function destructured({value}){return 1} destructured({value:1});
function usesThis(){return this} usesThis();
function usesArguments(){return arguments} usesArguments();
"#;
    let (mut program, analysis) = analyze(source);
    let before = count(&program, |node| matches!(node, IrNodeData::Function { .. }));
    let stats = inline_closed_functions(&mut program, &analysis).unwrap();
    assert_eq!(stats.changes(), 0);
    assert_eq!(
        count(&program, |node| matches!(node, IrNodeData::Function { .. })),
        before
    );
}

#[test]
fn rejects_escape_capture_dynamic_scope_multiwrite_and_growth() {
    for source in [
        "function f(){return 1}const alias=f;",
        "function f(){return 1}function outer(){return()=>f()}",
        "function f(){return 1}eval('');f();",
        "function f(){return 1}f=other;f();",
        "function f(){return 1}sink(f);",
    ] {
        let (mut program, analysis) = analyze(source);
        assert_eq!(
            inline_closed_functions(&mut program, &analysis)
                .unwrap()
                .changes(),
            0,
            "unexpected inline for {source}"
        );
    }

    let long = "x".repeat(128);
    let source = format!("function f(){{return '{long}'}}f();f();");
    let (mut program, analysis) = analyze(&source);
    assert_eq!(
        inline_closed_functions(&mut program, &analysis)
            .unwrap()
            .changes(),
        0
    );
}

#[test]
fn sibling_eval_does_not_freeze_an_unrelated_function_environment() {
    let source = r#"
function dynamic(){eval("")}
function outer(){function closed(){return 1}return closed()}
outer();
"#;
    let (mut program, analysis) = analyze(source);
    let stats = inline_closed_functions(&mut program, &analysis).unwrap();
    assert_eq!(stats.functions_inlined(), 1);
    assert!(!original_names(&program).contains(&"closed"));
}

#[test]
fn single_use_const_inline_is_tdz_and_dynamic_scope_safe() {
    let (mut program, analysis) = analyze("function outer(){const value=1;return value}outer();");
    let stats = inline_single_use_and_dce(&mut program, &analysis).unwrap();
    assert_eq!(stats.variables_inlined(), 1);
    assert_eq!(stats.inline_changes(), 2);
    assert_eq!(stats.function_changes(), 0);
    assert_change_partition(&stats);
    assert_eq!(
        count(&program, |node| matches!(
            node,
            IrNodeData::VariableDeclaration { .. }
        )),
        0
    );

    for source in [
        "function outer(){value;const value=1}outer();",
        "function outer(){const value=1;return()=>value}outer();",
        "function outer(){const value=1;eval('');return value}outer();",
        "function outer(object){const value=1;with(object){value;}}outer({});",
    ] {
        let (mut program, analysis) = analyze(source);
        let stats = inline_single_use_and_dce(&mut program, &analysis).unwrap();
        assert_eq!(
            stats.variables_inlined(),
            0,
            "unexpected inline for {source}"
        );
        assert!(original_names(&program).contains(&"value"));
    }
}

#[test]
fn dce_deletes_pure_unused_bindings_and_keeps_using_and_directives() {
    let source = r#"
function outer(){"use strict";const unused=1;let empty;using resource=open();keep()}outer();
"#;
    let (mut program, analysis) = analyze(source);
    let stats = run_typed_inline_fixed_point(&mut program, &analysis).unwrap();
    assert_change_partition(&stats);
    assert_eq!(stats.initializers_preserved(), 0);
    assert!(stats.declarations_removed() >= 2);
    assert!(original_names(&program).contains(&"resource"));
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
}

#[test]
fn dce_preserves_effectful_and_may_throw_initializers_in_place() {
    let source = r#"
function calls(){const unused=unknown()}
function getter(){const unused=object.value}
function proxy(){const unused=new Proxy({}, {})}
async function suspension(){const unused=await source}
function* generator(){const unused=yield source}
unknownA?calls:getter;unknownB?proxy:suspension;unknownC&&generator;
"#;
    let (mut program, analysis) = analyze(source);
    let stats = inline_single_use_and_dce(&mut program, &analysis).unwrap();
    assert_eq!(stats.initializers_preserved(), 5);
    assert_eq!(stats.dce_changes(), 5);
    assert_change_partition(&stats);
    assert_eq!(
        count(&program, |node| matches!(
            node,
            IrNodeData::VariableDeclaration { .. }
        )),
        0
    );
    assert_eq!(
        count(&program, |node| matches!(
            node,
            IrNodeData::CallExpression { .. }
                | IrNodeData::MemberExpression { .. }
                | IrNodeData::NewExpression { .. }
                | IrNodeData::AwaitExpression { .. }
                | IrNodeData::YieldExpression { .. }
        )),
        5
    );
}

#[test]
fn dce_removes_unread_pure_function_and_class_declarations() {
    let source = r#"
function helper(){sideOnlyWhenCalled()}
class Plain {}
class PrimitiveKey {[1](){}}
class InstanceInitializer {value=sideOnlyWhenConstructed()}
keep();
"#;
    let (mut program, analysis) = analyze(source);
    let stats = inline_single_use_and_dce(&mut program, &analysis).unwrap();
    assert_eq!(stats.dce_changes(), 4);
    assert_eq!(stats.declarations_removed(), 4);
    assert_eq!(
        count(&program, |node| matches!(
            node,
            IrNodeData::Function { .. } | IrNodeData::Class { .. }
        )),
        0
    );
    assert!(original_names(&program).contains(&"keep"));
}

#[test]
fn dce_keeps_exported_and_dynamic_scope_visible_declarations() {
    let (mut exported, analysis) = analyze_as(
        "export function helper(){} export default class Widget{}",
        SourceType::Module,
    );
    assert_eq!(
        inline_single_use_and_dce(&mut exported, &analysis)
            .unwrap()
            .dce_changes(),
        0
    );

    for source in [
        "function helper(){}eval('helper');",
        "function helper(){}with({}){}",
    ] {
        let (mut program, analysis) = analyze(source);
        assert_eq!(
            inline_single_use_and_dce(&mut program, &analysis)
                .unwrap()
                .dce_changes(),
            0,
            "dynamic scope declaration was removed for {source}"
        );
        assert!(original_names(&program).contains(&"helper"));
    }
}

#[test]
fn dce_preserves_unused_class_evaluation_as_an_expression() {
    let source = r#"
class Heritage extends unknownBase {}
class InvalidHeritage extends 1 {}
class Computed {[key()](){}}
class StaticField {static value=side()}
class StaticBlock {static {cleanup()}}
"#;
    let (mut program, analysis) = analyze(source);
    let stats = run_typed_inline_fixed_point(&mut program, &analysis).unwrap();
    assert_eq!(stats.dce_changes(), 5);
    assert_eq!(stats.declarations_removed(), 5);
    assert_eq!(
        count(&program, |node| matches!(
            node,
            IrNodeData::Class {
                context: crate::typed_ir::ClassContext::Declaration,
                ..
            }
        )),
        0
    );
    assert_eq!(
        count(&program, |node| matches!(
            node,
            IrNodeData::Class {
                context: crate::typed_ir::ClassContext::Expression,
                ..
            }
        )),
        5
    );
    for observable in ["unknownBase", "key", "side", "cleanup"] {
        assert!(original_names(&program).contains(&observable));
    }
}

#[test]
fn dce_distinguishes_deferred_captures_from_eager_tdz_reads() {
    let (mut program, analysis) = analyze(
        "const unused={capture(x=late){return late(x)},get value(){return late()},read:()=>late};const late=make();",
    );
    run_typed_inline_fixed_point(&mut program, &analysis).unwrap();
    assert!(!original_names(&program).contains(&"late"));
    assert!(original_names(&program).contains(&"make"));
    for source in [
        "const unused={read:()=>late,value:late};const late=1;",
        "const unused={[late](){return late}};const late=1;",
        "const unused={read:()=>late,value:effect()};const late=1;",
    ] {
        let (mut program, analysis) = analyze(source);
        run_typed_inline_fixed_point(&mut program, &analysis).unwrap();
        let expected = if source.contains("effect()") {
            "effect"
        } else {
            "late"
        };
        assert!(original_names(&program).contains(&expected), "{source}");
    }
}

#[test]
fn fixed_point_recursively_removes_dead_binding_chains() {
    let source = "function helper(){}const alias=helper;const first=1;const second=first;keep();";
    let (mut program, analysis) = analyze(source);
    let stats = run_typed_inline_fixed_point(&mut program, &analysis).unwrap();
    assert!(stats.rounds() >= 2);
    for removed in ["helper", "alias", "first", "second"] {
        assert!(!original_names(&program).contains(&removed));
    }
    assert!(original_names(&program).contains(&"keep"));
}

#[test]
fn dce_removes_unrooted_recursive_function_components_but_keeps_live_ones() {
    let source = r#"
function selfDead(value){return value?selfDead(value-1):0}
function firstDead(value){return value?secondDead(value-1):0}
function secondDead(value){return value?firstDead(value-1):0}
function live(value){return value?live(value-1):0}
consume(live);
"#;
    let (mut program, analysis) = analyze(source);
    let stats = inline_single_use_and_dce(&mut program, &analysis).unwrap();
    assert_eq!(stats.dce_changes(), 3);
    for removed in ["selfDead", "firstDead", "secondDead"] {
        assert!(!original_names(&program).contains(&removed));
    }
    assert!(original_names(&program).contains(&"live"));
}

#[test]
fn multi_declarator_effect_order_and_try_finally_structure_are_preserved() {
    let source = r#"
function mixed(){const unused=side(),kept=1;return kept}
function guarded(){try{const unused=side()}finally{cleanup()}}
consume(mixed,guarded);
"#;
    let (mut program, analysis) = analyze(source);
    let stats = inline_single_use_and_dce(&mut program, &analysis).unwrap();
    assert_eq!(stats.initializers_preserved(), 1);
    assert!(original_names(&program).contains(&"unused"));
    let try_block = program
        .preorder()
        .unwrap()
        .into_iter()
        .find_map(|node| match program.node(node).unwrap().data() {
            IrNodeData::TryStatement { block, .. } => Some(*block),
            _ => None,
        })
        .unwrap();
    let IrNodeData::Block { body } = program.node(try_block).unwrap().data() else {
        panic!("try block must remain a block")
    };
    assert!(matches!(
        program
            .node(program.list(*body).unwrap().items()[0])
            .unwrap()
            .data(),
        IrNodeData::ExpressionStatement { .. }
    ));
}

#[test]
fn fixed_point_takes_a_second_opportunity_after_local_inline() {
    let (mut program, analysis) = analyze("function outer(){const value=1;value;}outer();");
    let stats = run_typed_inline_fixed_point(&mut program, &analysis).unwrap();
    assert_change_partition(&stats);
    assert!(stats.rounds() >= 2);
    assert_eq!(stats.variables_inlined(), 1);
    assert_eq!(stats.pure_statements_removed(), 1);
    let body = program
        .preorder()
        .unwrap()
        .into_iter()
        .find_map(|node| match program.node(node).unwrap().data() {
            IrNodeData::FunctionBody { statements, .. } => Some(*statements),
            _ => None,
        })
        .unwrap();
    assert!(program.list(body).unwrap().items().is_empty());
}

#[test]
fn stale_analysis_returns_a_diagnostic_before_any_rewrite() {
    let (mut program, analysis) = analyze("function outer(){const value=1;return value}");
    let name = program
        .preorder()
        .unwrap()
        .into_iter()
        .find_map(|node| match program.node(node).unwrap().data() {
            IrNodeData::Name { name } => Some(*name),
            _ => None,
        })
        .unwrap();
    let emitted = program.name(name).unwrap().emitted().to_owned();
    program.set_emitted_name(name, emitted).unwrap();
    assert!(matches!(
        inline_single_use_and_dce(&mut program, &analysis),
        Err(TypedInlineError::StaleAnalysis { .. })
    ));
}

#[test]
fn output_is_deterministic_and_large_sources_do_not_disable_inline() {
    let padding = "x".repeat(5000);
    let source =
        format!("/*{padding}*/function outer(){{function closed(){{return 1}}closed();}}outer();");
    let mut left = lower(&source);
    let left_analysis = TypedAnalysis::rebuild(&left).unwrap();
    let left_stats = run_typed_inline_fixed_point(&mut left, &left_analysis).unwrap();
    let mut right = lower(&source);
    let right_analysis = TypedAnalysis::rebuild(&right).unwrap();
    run_typed_inline_fixed_point(&mut right, &right_analysis).unwrap();
    assert!(left_stats.functions_inlined() >= 1);
    assert_eq!(left.fingerprint(), right.fingerprint());
}

#[test]
fn deferred_readable_dce_matches_eager_flow() {
    for source in [
        "const x=1;const a=x;const b=x;consume(x);",
        "const a=x;let x=1;consume(x);",
        "let x; if(cond){x=1} x;const unused=()=>x;",
        "function f(){a;let a=1;return a} keep(f);",
        "const unused={ [key]: 1 };let key='x';",
        "class A{[x](){} static y=z} let x='key',z=1;",
        "try { use(t);let t=1; } catch (e) { e; }",
        "let a=1;eval('a'); const b=a;",
    ] {
        let mut actual = lower(source);
        let mut expected = actual.clone();
        let nodes = actual.preorder_validated().unwrap();
        let full = TypedAnalysis::rebuild(&expected).unwrap();
        let plan = plan_locals_and_dce(&expected, &LocalFacts::Solved(&full), &nodes).unwrap();
        // Only compare inputs with no eligible value inlining.
        assert!(plan.inlines.is_empty(), "{source}");
        let reference = commit_local_plan(&mut expected, plan).unwrap();
        let pending = TypedAnalysis::bind_validated(&actual);
        let stats = eliminate_dead_code_in_order(&mut actual, &pending, &nodes).unwrap();
        assert_eq!(stats, reference, "{source}");
        assert_eq!(actual, expected, "{source}");
    }
}
