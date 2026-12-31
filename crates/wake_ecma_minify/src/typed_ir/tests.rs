use std::collections::{HashMap, HashSet};

use super::*;
use wake_common::Interner;
use wake_ecma_ast::{SourceType, Statement};

fn lower_source(source: &str, source_type: SourceType) -> TypedProgram {
    let interner = Interner::new();
    let parsed = wake_ecma_parser::parse(source, &interner, source_type);
    assert!(
        !parsed.has_errors(),
        "fixture failed to parse: {:?}",
        parsed.diagnostics
    );
    parsed.module.with_ast(|program| {
        let semantic = wake_ecma_semantic::analyze(program, &interner);
        TypedProgram::lower(program, &interner, Some(&semantic)).unwrap()
    })
}

fn root_body(ir: &TypedProgram) -> ListId {
    match ir.node(ir.root()).unwrap().data() {
        IrNodeData::Program { body, .. } => *body,
        other => panic!("expected Program root, found {other:?}"),
    }
}

#[test]
fn template_preserves_owned_arenas_and_independent_data_on_a_hit() {
    fn rename(program: &mut TypedProgram) {
        program.set_emitted_name(NameId(0), "a").unwrap();
        program.set_symbol_emitted_name(0, "a").unwrap();
        program.allocate_symbol("extra", DeclKind::Param).unwrap();
        program
            .append_detached_leaf(
                IrNodeData::NumberLiteral { value: 5.0 },
                program.nodes[0].origin,
            )
            .unwrap();
    }
    let input = lower_source("const data={value:12}", SourceType::Module);
    let mut optimized = input.clone();
    rename(&mut optimized);
    let mut current = lower_source("const data={value:98}", SourceType::Module);
    let mut expected = current.clone();
    rename(&mut expected);
    current.nodes.reserve(1);
    current.symbols.reserve(1);
    let arenas = |p: &TypedProgram| {
        (
            p.nodes.as_ptr(),
            p.lists.as_ptr(),
            p.names.as_ptr(),
            p.symbols.as_ptr(),
            p.lists[root_body(p).index()].items.as_ptr(),
        )
    };
    let previous = arenas(&current);
    let template = ProgramTemplate::new(input, &optimized).unwrap();
    assert!(template.instantiate(&mut current));
    assert_eq!(current, expected);
    assert_eq!(arenas(&current), previous);
}

#[test]
fn terminal_template_guards_parameters_copied_by_a_later_transformation() {
    let input = lower_source("const data={x:12,y:34}", SourceType::Module);
    let mut output = input.clone();
    output
        .append_detached_leaf(
            IrNodeData::NumberLiteral { value: 12.0 },
            output.nodes[0].origin,
        )
        .unwrap();
    let template = SealedTemplate::new(input, &output).unwrap();
    let mut invalid = lower_source("const data={x:98,y:34}", SourceType::Module);
    let before = invalid.clone();
    assert!(!template.instantiate(&mut invalid));
    assert_eq!(invalid, before);
    let mut allowed = lower_source("const data={x:12,y:98}", SourceType::Module);
    let mut expected = allowed.clone();
    expected
        .append_detached_leaf(
            IrNodeData::NumberLiteral { value: 12.0 },
            expected.nodes[0].origin,
        )
        .unwrap();
    assert!(template.instantiate(&mut allowed));
    assert_eq!(allowed, expected);
}

#[test]
fn rejected_template_reverts_replacements_and_growth_without_losing_literals() {
    let input = lower_source("const data={value:12}", SourceType::Module);
    let mut optimized = input.clone();
    optimized.set_emitted_name(NameId(0), "a").unwrap();
    optimized.allocate_symbol("extra", DeclKind::Param).unwrap();
    let body = root_body(&optimized);
    let statement = optimized.lists[body.index()].items[0];
    optimized.lists[body.index()].items.push(statement);
    assert!(optimized.validate().is_err());
    let template = ProgramTemplate::new(input, &optimized).unwrap();
    let mut current = lower_source("const data={value:98}", SourceType::Module);
    let original = current.clone();
    assert!(!template.instantiate(&mut current));
    assert_eq!(current, original);
    current.validate().unwrap();
}

#[test]
fn reachability_checks_all_roots_and_reports_duplicate_missing_and_cyclic_children() {
    let mut ir = lower_source("{}{}", SourceType::Script);
    let body = root_body(&ir);
    let first = ir.lists[body.index()].items[0];
    let second = ir.lists[body.index()].items[1];
    ir.lists[body.index()].items.extend([second, first]);
    assert_eq!(
        ir.validate().unwrap_err(),
        error(
            Some(second),
            "live structure contains a cycle or duplicate child"
        )
    );
    ir.lists[body.index()].items.clear();
    assert_eq!(
        ir.validate().unwrap_err(),
        error(
            Some(first),
            "live node is unreachable from every detached root"
        )
    );
    ir.nodes[first.index()].parent = None;
    ir.nodes[second.index()].parent = None;
    ir.validate().unwrap();
    for (parent, child) in [(first, second), (second, first)] {
        let IrNodeData::Block { body } = ir.nodes[parent.index()].data else {
            panic!("expected block");
        };
        ir.lists[body.index()].items.push(child);
        ir.nodes[child.index()].parent = Some(ParentLink {
            parent,
            role: ChildRole::BlockBody,
            list: Some(body),
        });
    }
    assert_eq!(
        ir.validate().unwrap_err(),
        error(
            Some(first),
            "live node is unreachable from every detached root"
        )
    );
}

#[test]
fn analyzed_constructor_matches_explicit_semantic_lowering() {
    let source = "function outer(value){const local=value+1;return()=>local}outer(2);";
    let interner = Interner::new();
    let parsed = wake_ecma_parser::parse(source, &interner, SourceType::Script);
    assert!(!parsed.has_errors(), "{:?}", parsed.diagnostics);
    parsed.module.with_ast(|program| {
        let semantic = wake_ecma_semantic::analyze(program, &interner);
        let explicit = TypedProgram::lower(program, &interner, Some(&semantic)).unwrap();
        let analyzed = TypedProgram::lower_analyzed(program, &interner).unwrap();
        assert_eq!(analyzed, explicit);
        assert_eq!(analyzed.fingerprint(), explicit.fingerprint());
        assert!(analyzed.names().iter().any(|name| name.symbol().is_some()));
        assert_eq!(analyzed.symbols(), explicit.symbols());
    });
}

#[test]
fn lowers_javascript_typescript_jsx_and_tsx_to_owned_typed_nodes() {
    let fixtures = [
        (
            SourceType::Module,
            r#"
import primary, { value as renamed } from "./dep.js";
export { renamed as visible };
export * as everything from "./more.js";
const key = "field";
const object = { __proto__: null, [key]: 1, get value(){ return 2 }, ...primary };
function* generate(input = 1, ...rest) { yield* rest; return input; }
export default class Example extends primary.Base {
  #secret = 1;
  static field = 2;
  static { this.ready = true; }
  method(optional) { return optional?.[key] ?? object.value; }
}
void generate;
"#,
        ),
        (
            SourceType::TypeScript,
            r#"
interface Shape { value: number }
enum Kind { First = 1, Second }
namespace Bag { export const value: number = Kind.Second; }
class Point { constructor(public x: number, private y = 2) {} }
export const result = new Point(Bag.value).x satisfies number;
"#,
        ),
        (
            SourceType::Jsx,
            r#"
const value = 3;
export default <section data-value={value}><span>{value}</span>{...[]}</section>;
"#,
        ),
        (
            SourceType::Tsx,
            r#"
type Props = { title: string };
const Card = ({ title }: Props) => <article><h1>{title}</h1></article>;
export default <Card title={"owned" as string} />;
"#,
        ),
    ];

    for (source_type, source) in fixtures {
        let ir = lower_source(source, source_type);
        ir.validate().unwrap();
        assert!(ir.nodes().len() > 4, "{source_type:?} did not lower a tree");
        match ir.node(ir.root()).unwrap().data() {
            IrNodeData::Program {
                source_type: actual,
                ..
            } => assert_eq!(*actual, source_type),
            other => panic!("expected Program root, found {other:?}"),
        }
        assert!(
            ir.nodes().iter().all(|node| !node.is_tombstone()),
            "fresh lowering must contain only live syntax"
        );
    }
}

#[test]
fn lowers_every_object_binding_property_form_without_losing_shorthand_syntax() {
    let ir = lower_source(
        "const {short,withDefault=1,key:alias,other:renamed=2,...rest}=source;",
        SourceType::Script,
    );
    ir.validate().unwrap();

    let object = ir
        .preorder()
        .unwrap()
        .into_iter()
        .find_map(|node| match ir.node(node)?.data() {
            IrNodeData::ObjectPattern { properties, rest } => Some((*properties, *rest)),
            _ => None,
        })
        .expect("fixture must contain one object binding pattern");
    let properties = ir.list(object.0).unwrap().items();
    assert_eq!(properties.len(), 4);
    assert!(
        object.1.is_some(),
        "object rest must remain structurally owned"
    );

    let shapes = properties
        .iter()
        .map(|property| match ir.node(*property).unwrap().data() {
            IrNodeData::ObjectPatternProperty {
                value, shorthand, ..
            } => (*shorthand, ir.node(*value).unwrap().data().category()),
            other => panic!("expected object-pattern property, found {other:?}"),
        })
        .collect::<Vec<_>>();
    assert_eq!(
        shapes,
        vec![
            (true, NodeCategory::Identifier),
            (true, NodeCategory::Pattern),
            (false, NodeCategory::Identifier),
            (false, NodeCategory::Pattern),
        ]
    );
    assert!(matches!(
        ir.node(object.1.unwrap()).unwrap().data(),
        IrNodeData::RestPattern { .. }
    ));
}

#[test]
fn lowers_initialized_object_assignment_targets_with_owned_default_values() {
    for source in [
        "let target=0;({target=7}={});",
        "let target=0;({key:target=7}={});",
        "let target=0;({nested:{target=7}={}}={});",
        "let target=0;([{target=7}={}]=[]);",
        "let target=0;for({target=7} of [{}]){}",
    ] {
        let ir = lower_source(source, SourceType::Script);
        ir.validate().unwrap();
        let default = ir
            .nodes()
            .iter()
            .find_map(|node| match node.data() {
                IrNodeData::AssignmentExpression { left, right, .. }
                    if matches!(
                        ir.node(*right).unwrap().data(),
                        IrNodeData::NumberLiteral { value: 7.0 }
                    ) =>
                {
                    Some(*left)
                }
                _ => None,
            })
            .expect("assignment default must remain a structured expression");
        let IrNodeData::Identifier { name } = ir.node(default).unwrap().data() else {
            panic!("default must write to the target identifier: {source}")
        };
        let IrNodeData::Name { name } = ir.node(*name).unwrap().data() else {
            unreachable!()
        };
        assert_eq!(ir.name(*name).unwrap().role(), NameRole::AssignmentTarget);
    }
}

#[test]
fn initialized_assignment_property_preserves_key_and_reference_identity_when_renamed() {
    let mut ir = lower_source(
        "let target=0,fallback=7;({target=fallback}={});",
        SourceType::Script,
    );
    let binding_symbol = ir
        .names()
        .iter()
        .find(|name| name.original() == "target" && name.role() == NameRole::Binding)
        .and_then(IrName::symbol)
        .expect("target binding must have a semantic symbol");
    let target_names = ir
        .names()
        .iter()
        .enumerate()
        .filter_map(|(index, name)| {
            (name.symbol() == Some(binding_symbol)).then_some(NameId(index as u32))
        })
        .collect::<Vec<_>>();
    assert_eq!(
        target_names.len(),
        2,
        "binding and assignment target must resolve together"
    );
    for name in target_names {
        ir.set_emitted_name(name, "a").unwrap();
    }
    ir.validate().unwrap();
    let property = ir
        .names()
        .iter()
        .find(|name| name.original() == "target" && name.role() == NameRole::Property)
        .unwrap();
    assert_eq!(property.emitted(), "target");
    assert_eq!(property.symbol(), None);
    let default_reference = ir
        .names()
        .iter()
        .find(|name| name.original() == "fallback" && name.role() == NameRole::Reference)
        .unwrap();
    assert!(default_reference.symbol().is_some());
    assert_ne!(default_reference.symbol(), Some(binding_symbol));
}

#[test]
fn initialized_shorthand_remains_invalid_in_object_literal_values() {
    for source in [
        "let target=0;const object={target=7};",
        "let target=0;({target}={target=7});",
        "let target=0;({nested:{target}={target=7}}={});",
    ] {
        let interner = Interner::new();
        let parsed = wake_ecma_parser::parse(source, &interner, SourceType::Script);
        parsed.module.with_ast(|program| {
            let error = TypedProgram::lower_analyzed(program, &interner)
                .expect_err("initialized shorthand cannot become an ordinary object value");
            assert!(
                error.message.contains("object shorthand"),
                "{source}: {error:?}"
            );
        });
    }
}

#[test]
fn shared_and_dummy_spans_still_produce_distinct_occurrence_ids() {
    let ir = lower_source(
        r#"
interface Gone { value: number }
class Box { constructor(public value: number) {} }
const view = <Box value={1} />;
export default view;
"#,
        SourceType::Tsx,
    );

    let unique: HashSet<_> = ir.nodes().iter().map(IrNode::id).collect();
    assert_eq!(unique.len(), ir.nodes().len());

    let dummy_nodes: Vec<_> = ir
        .nodes()
        .iter()
        .filter(|node| {
            matches!(
                node.origin(),
                IrOrigin::Derived {
                    kind: DerivedOriginKind::ParserLowering,
                    ..
                }
            )
        })
        .map(IrNode::id)
        .collect();
    assert!(
        dummy_nodes.len() >= 2,
        "TSX lowering should create several DUMMY-span occurrences: {dummy_nodes:?}"
    );
    assert_eq!(
        dummy_nodes.iter().copied().collect::<HashSet<_>>().len(),
        dummy_nodes.len()
    );

    let mut by_span: HashMap<(u32, u32), Vec<NodeId>> = HashMap::new();
    for node in ir.nodes() {
        if let IrOrigin::Source(span) = node.origin() {
            by_span
                .entry((span.lo, span.hi))
                .or_default()
                .push(node.id());
        }
    }
    let shared = by_span
        .values()
        .find(|nodes| nodes.len() >= 2)
        .expect("parent/child or lowered occurrences should share a real source span");
    assert_eq!(
        shared.iter().copied().collect::<HashSet<_>>().len(),
        shared.len()
    );

    // DUMMY occurrence names are intentionally unbound: a span collision must never attach
    // an arbitrary semantic symbol to every generated occurrence.
    for node in ir.nodes().iter().filter(|node| {
        matches!(
            node.origin(),
            IrOrigin::Derived {
                kind: DerivedOriginKind::ParserLowering,
                ..
            }
        )
    }) {
        if let IrNodeData::Name { name } = node.data() {
            assert_eq!(ir.name(*name).unwrap().symbol(), None);
        }
    }
}

#[test]
fn owns_every_string_and_survives_module_ast_and_interner_drop() {
    let ir = {
        let source = r#"
import thing from "./owned-dependency.js";
import "\uD800";
export { remote as aliased } from "\uDC00";
export * from "\uFFFD";
const label = `owned-${thing}`;
export { label as "public-owned-name" };
"#
        .to_owned();
        let interner = Interner::new();
        let parsed = wake_ecma_parser::parse(&source, &interner, SourceType::Module);
        assert!(!parsed.has_errors(), "{:?}", parsed.diagnostics);
        parsed.module.with_ast(|program| {
            let semantic = wake_ecma_semantic::analyze(program, &interner);
            TypedProgram::lower(program, &interner, Some(&semantic)).unwrap()
        })
        // The source buffer, `parsed.module` and `interner` are released at block exit.
    };

    let first_walk = ir.preorder().unwrap();
    let first_fingerprint = ir.fingerprint();
    let second_walk = ir.preorder().unwrap();
    assert_eq!(first_walk, second_walk);
    assert_eq!(first_fingerprint, ir.fingerprint());
    let module_sources: Vec<Vec<u16>> = ir
        .nodes()
        .iter()
        .filter_map(|node| match node.data() {
            IrNodeData::ImportDeclaration { source, .. }
            | IrNodeData::ExportAllDeclaration { source, .. } => Some(*source),
            IrNodeData::ExportNamedDeclaration { source, .. } => *source,
            _ => None,
        })
        .map(|source| match ir.node(source).unwrap().data() {
            IrNodeData::StringLiteral { value } => value.code_units().collect(),
            _ => panic!("module source must own a lossless string value"),
        })
        .collect();
    assert_eq!(
        module_sources,
        vec![
            "./owned-dependency.js".encode_utf16().collect(),
            vec![0xd800],
            vec![0xdc00],
            vec![0xfffd],
        ]
    );
    assert!(
        ir.names()
            .iter()
            .any(|name| name.original() == "public-owned-name")
    );
    assert!(ir.nodes().iter().any(|node| {
        matches!(node.data(), IrNodeData::TemplateElement { raw, .. } if raw.contains("owned-"))
    }));
}

#[test]
fn lowering_is_pointer_independent_and_fingerprint_stable() {
    let source = "const value={answer:42};export default value.answer;";
    let first = lower_source(source, SourceType::Module);
    let second = lower_source(source, SourceType::Module);
    assert_eq!(first.preorder().unwrap(), second.preorder().unwrap());
    assert_eq!(first.fingerprint(), second.fingerprint());
    assert_eq!(first, second);
}

#[test]
fn structural_splice_and_replace_rewrite_the_real_parent_list() {
    let mut ir = lower_source("first();second();third();", SourceType::Script);
    let body = root_body(&ir);
    let before = ir.list(body).unwrap().items().to_vec();
    assert_eq!(before.len(), 3);

    let inserted = ir
        .append_detached_leaf(
            IrNodeData::DebuggerStatement,
            IrOrigin::Synthetic {
                anchor: None,
                kind: SyntheticOriginKind::Optimization,
            },
        )
        .unwrap();
    let removed = ir.splice_list(body, 1..2, &[inserted]).unwrap();
    assert_eq!(removed, vec![before[1]]);
    assert_eq!(
        ir.list(body).unwrap().items(),
        &[before[0], inserted, before[2]]
    );
    assert!(ir.node(before[1]).unwrap().is_tombstone());
    assert_eq!(
        ir.node(inserted).unwrap().parent(),
        Some(ParentLink {
            parent: ir.root(),
            role: ChildRole::ProgramBody,
            list: Some(body),
        })
    );

    let replacement = ir
        .append_detached_leaf(
            IrNodeData::EmptyStatement,
            IrOrigin::Synthetic {
                anchor: None,
                kind: SyntheticOriginKind::Optimization,
            },
        )
        .unwrap();
    ir.replace_node(inserted, replacement).unwrap();
    assert_eq!(
        ir.list(body).unwrap().items(),
        &[before[0], replacement, before[2]]
    );
    assert!(ir.node(inserted).unwrap().is_tombstone());
    ir.validate().unwrap();

    let detached = ir
        .append_detached_leaf(
            IrNodeData::NullLiteral,
            IrOrigin::Synthetic {
                anchor: None,
                kind: SyntheticOriginKind::External,
            },
        )
        .unwrap();
    ir.tombstone_subtree(detached).unwrap();
    assert!(ir.node(detached).unwrap().is_tombstone());
}

#[test]
fn every_name_occurrence_has_an_independent_name_id() {
    let ir = lower_source(
        "const value=1;const object={value};export {value};object.value;",
        SourceType::Module,
    );
    let name_nodes: Vec<_> = ir
        .nodes()
        .iter()
        .filter_map(|node| match node.data() {
            IrNodeData::Name { name } => Some((node.id(), *name)),
            _ => None,
        })
        .collect();
    assert_eq!(
        name_nodes
            .iter()
            .map(|(_, name)| *name)
            .collect::<HashSet<_>>()
            .len(),
        name_nodes.len()
    );
    assert!(name_nodes.len() >= 6);

    let value_symbols: Vec<_> = name_nodes
        .iter()
        .filter_map(|(_, name)| {
            let name = ir.name(*name).unwrap();
            (name.original() == "value" && name.symbol().is_some()).then_some(name.symbol())
        })
        .collect();
    assert!(value_symbols.len() >= 2);
    assert!(
        value_symbols
            .iter()
            .all(|symbol| *symbol == value_symbols[0])
    );
}

#[test]
fn cloned_programs_share_immutable_spellings_but_not_renames() {
    let before = lower_source("let original = 1; use(original);", SourceType::Module);
    let mut after = before.clone();
    let id = NameId(
        before
            .names()
            .iter()
            .position(|name| name.role() == NameRole::Binding)
            .unwrap() as u32,
    );
    let symbol = before.name(id).unwrap().symbol().unwrap();
    let spelling = before.symbol(symbol).unwrap().original_name();
    assert_eq!(spelling, "original");
    for occurrence in after
        .names()
        .iter()
        .filter(|name| name.symbol() == Some(symbol))
    {
        assert!(std::ptr::eq(occurrence.original(), spelling));
        assert!(std::ptr::eq(occurrence.emitted(), spelling));
    }
    after.set_symbol_emitted_name(symbol, "a").unwrap();
    after.set_emitted_name(id, "b").unwrap();
    assert_eq!(before.symbol(symbol).unwrap().emitted_name(), "original");
    assert_eq!(before.name(id).unwrap().emitted(), "original");
    assert_eq!(after.symbol(symbol).unwrap().emitted_name(), "a");
    assert_eq!(after.name(id).unwrap().emitted(), "b");
    assert_eq!(after.name(id).unwrap().original(), "original");
    assert!(
        after
            .names()
            .iter()
            .any(|name| name.role() == NameRole::Reference
                && name.symbol() == Some(symbol)
                && name.emitted() == "original")
    );
}

#[test]
fn ambiguous_shared_span_bindings_are_unbound_instead_of_cross_wired() {
    let interner = Interner::new();
    let parsed = wake_ecma_parser::parse(
        "let collision=1;{let collision=2;}",
        &interner,
        SourceType::Script,
    );
    assert!(!parsed.has_errors(), "{:?}", parsed.diagnostics);
    let ir = parsed.module.with_ast(|program| {
        let mut semantic = wake_ecma_semantic::analyze(program, &interner);
        assert_eq!(semantic.symbols.len(), 2);
        // Model a lowering which inherited the exact same occurrence span for two distinct
        // symbols. The resolver must treat the coordinate as ambiguous, never choose one.
        let collision_span = semantic.binding_occurrences[0].span;
        for occurrence in &mut semantic.binding_occurrences {
            occurrence.span = collision_span;
        }
        TypedProgram::lower(program, &interner, Some(&semantic)).unwrap()
    });
    let bindings = ir
        .nodes()
        .iter()
        .filter_map(|node| match node.data() {
            IrNodeData::Name { name } => {
                let name = ir.name(*name).unwrap();
                (name.original() == "collision" && name.role() == NameRole::Binding)
                    .then_some((node.id(), name.symbol()))
            }
            _ => None,
        })
        .collect::<Vec<_>>();
    assert_eq!(bindings.len(), 2);
    assert_ne!(bindings[0].0, bindings[1].0);
    assert_eq!(bindings[0].1, None);
    assert_eq!(bindings[1].1, None);
}

#[test]
fn standalone_expression_owner_is_owned_and_imports_as_distinct_subtrees() {
    let owner = {
        let interner = Interner::new();
        let parsed = wake_ecma_parser::parse(
            "({message:`owned-${41+1}`,answer:42})",
            &interner,
            SourceType::Script,
        );
        assert!(!parsed.has_errors(), "{:?}", parsed.diagnostics);
        parsed.module.with_ast(|program| {
            let semantic = wake_ecma_semantic::analyze(program, &interner);
            let Statement::Expression(statement) = &program.body[0] else {
                panic!("standalone expression parser envelope changed")
            };
            lower_expression_owner(&statement.expression, &interner, Some(&semantic)).unwrap()
        })
    };
    owner.validate().unwrap();
    let copy = owner.clone();
    assert!(std::sync::Arc::ptr_eq(&owner.ir, &copy.ir));
    assert_eq!(owner.root(), copy.root());
    let owner_fingerprint = owner.fingerprint();
    assert_eq!(owner_fingerprint, owner.fingerprint());
    assert!(
        owner
            .names()
            .iter()
            .any(|name| name.original() == "message")
    );

    let mut target = lower_source("globalThis.result=0;", SourceType::Script);
    let first = target.import_expression_owner(&owner).unwrap();
    let second = target.import_expression_owner(&owner).unwrap();
    assert_ne!(first, second);
    assert_eq!(
        std::mem::discriminant(target.node(first).unwrap().data()),
        std::mem::discriminant(target.node(second).unwrap().data())
    );

    let body = root_body(&target);
    let statement = target.list(body).unwrap().items()[0];
    let IrNodeData::ExpressionStatement { expression, .. } = target.node(statement).unwrap().data()
    else {
        panic!("expected expression statement")
    };
    let assignment = *expression;
    let IrNodeData::AssignmentExpression { right, .. } = target.node(assignment).unwrap().data()
    else {
        panic!("expected assignment expression")
    };
    let old_right = *right;
    target.replace_node(old_right, first).unwrap();
    target.tombstone_subtree(second).unwrap();
    target.validate().unwrap();
    assert!(target.node(old_right).unwrap().is_tombstone());
    assert!(target.node(second).unwrap().is_tombstone());
}

#[test]
fn compound_builder_and_subtree_clone_commit_real_structure_transactionally() {
    let mut ir = lower_source("left();right();", SourceType::Script);
    let body = root_body(&ir);
    let statements = ir.list(body).unwrap().items().to_vec();
    let expression = |ir: &TypedProgram, statement| {
        let IrNodeData::ExpressionStatement { expression, .. } = ir.node(statement).unwrap().data()
        else {
            panic!("expected expression statement")
        };
        *expression
    };
    let left = ir
        .clone_detached_subtree(expression(&ir, statements[0]))
        .unwrap();
    let right = ir
        .clone_detached_subtree(expression(&ir, statements[1]))
        .unwrap();
    let sequence = ir
        .append_detached_node_with(
            IrOrigin::Derived {
                anchor: Some(Span::new(0, 7)),
                kind: DerivedOriginKind::Optimization,
            },
            |builder| {
                let expressions = builder.list(ChildRole::SequenceItems, [left, right])?;
                Ok(IrNodeData::SequenceExpression { expressions })
            },
        )
        .unwrap();
    let old = expression(&ir, statements[0]);
    ir.replace_node(old, sequence).unwrap();
    ir.validate().unwrap();

    let IrNodeData::SequenceExpression { expressions } = ir.node(sequence).unwrap().data() else {
        panic!("expected committed sequence")
    };
    assert_eq!(ir.list(*expressions).unwrap().items(), &[left, right]);
    assert_ne!(left, expression(&ir, statements[1]));

    let list_count = ir.lists().len();
    let detached = ir
        .append_detached_leaf(
            IrNodeData::NullLiteral,
            IrOrigin::Synthetic {
                anchor: None,
                kind: SyntheticOriginKind::Optimization,
            },
        )
        .unwrap();
    let error = ir
        .append_detached_node_with(
            IrOrigin::Synthetic {
                anchor: None,
                kind: SyntheticOriginKind::Optimization,
            },
            |builder| {
                let _unused = builder.list(ChildRole::ArrayElements, [detached])?;
                Ok(IrNodeData::NullLiteral)
            },
        )
        .unwrap_err();
    assert!(error.message.contains("not referenced"));
    assert_eq!(ir.lists().len(), list_count);
    assert_eq!(ir.node(detached).unwrap().parent(), None);
    ir.tombstone_subtree(detached).unwrap();
    ir.validate().unwrap();
}

#[test]
fn imported_expression_symbols_are_fresh_and_foreign_spans_are_reanchored() {
    let owner = {
        let interner = Interner::new();
        let parsed = wake_ecma_parser::parse("(value=>value)", &interner, SourceType::Script);
        assert!(!parsed.has_errors(), "{:?}", parsed.diagnostics);
        parsed.module.with_ast(|program| {
            let semantic = wake_ecma_semantic::analyze(program, &interner);
            let Statement::Expression(statement) = &program.body[0] else {
                panic!("expected standalone expression")
            };
            lower_expression_owner(&statement.expression, &interner, Some(&semantic)).unwrap()
        })
    };
    assert_eq!(owner.symbols().len(), 1);

    let mut target = lower_source("const value=0;globalThis.out=1;", SourceType::Script);
    let host_symbols = target.symbols().len();
    assert_eq!(host_symbols, 1);
    let anchor = Span::new(14, 31);
    let first = target
        .import_expression_owner_at(&owner, anchor, SyntheticOriginKind::TrustedEdit)
        .unwrap();
    let second = target.import_expression_owner(&owner).unwrap();
    assert_eq!(target.symbols().len(), host_symbols + 2);

    let subtree = |ir: &TypedProgram, root: NodeId| {
        let mut nodes = Vec::new();
        let mut stack = vec![root];
        while let Some(node) = stack.pop() {
            nodes.push(node);
            stack.extend(ir.child_ids_unchecked(node));
        }
        nodes
    };
    let first_nodes = subtree(&target, first);
    let first_symbols = first_nodes
        .iter()
        .filter_map(|&node| match target.node(node).unwrap().data() {
            IrNodeData::Name { name } => target.name(*name).unwrap().symbol(),
            _ => None,
        })
        .collect::<HashSet<_>>();
    assert_eq!(first_symbols, HashSet::from([host_symbols as SymbolId]));
    assert!(first_nodes.iter().all(|&node| {
        target.node(node).unwrap().origin()
            == IrOrigin::Synthetic {
                anchor: Some(anchor),
                kind: SyntheticOriginKind::TrustedEdit,
            }
    }));

    let second_nodes = subtree(&target, second);
    let second_symbols = second_nodes
        .iter()
        .filter_map(|&node| match target.node(node).unwrap().data() {
            IrNodeData::Name { name } => target.name(*name).unwrap().symbol(),
            _ => None,
        })
        .collect::<HashSet<_>>();
    assert_eq!(
        second_symbols,
        HashSet::from([(host_symbols + 1) as SymbolId])
    );
    assert!(second_nodes.iter().all(|&node| {
        target.node(node).unwrap().origin()
            == IrOrigin::Synthetic {
                anchor: None,
                kind: SyntheticOriginKind::External,
            }
    }));

    target.tombstone_subtree(first).unwrap();
    target.tombstone_subtree(second).unwrap();
    target.validate().unwrap();
}

#[test]
fn grammar_invariants_reject_inconsistent_scalar_and_compound_edits() {
    let mut ir = lower_source(
        "const object={field:1};const text=`value`;",
        SourceType::Script,
    );
    let property = ir
        .nodes()
        .iter()
        .find(|node| matches!(node.data(), IrNodeData::ObjectProperty { .. }))
        .map(IrNode::id)
        .unwrap();
    let mut invalid_property = ir.node(property).unwrap().data().clone();
    let IrNodeData::ObjectProperty { computed, .. } = &mut invalid_property else {
        unreachable!()
    };
    *computed = true;
    let error = ir
        .replace_node_data(property, invalid_property)
        .unwrap_err();
    assert!(error.message.contains("property-key"));
    assert!(matches!(
        ir.node(property).unwrap().data(),
        IrNodeData::ObjectProperty {
            computed: false,
            ..
        }
    ));

    let quasi = ir
        .nodes()
        .iter()
        .find(|node| matches!(node.data(), IrNodeData::TemplateElement { .. }))
        .map(IrNode::id)
        .unwrap();
    let mut invalid_quasi = ir.node(quasi).unwrap().data().clone();
    let IrNodeData::TemplateElement { tail, .. } = &mut invalid_quasi else {
        unreachable!()
    };
    *tail = false;
    assert!(
        ir.replace_node_data(quasi, invalid_quasi)
            .unwrap_err()
            .message
            .contains("template tail")
    );

    let local = ir
        .append_detached_name(
            "local",
            NameRole::ImportBinding,
            NameSyntax::Identifier,
            None,
            IrOrigin::Synthetic {
                anchor: None,
                kind: SyntheticOriginKind::Optimization,
            },
        )
        .unwrap();
    let node_count = ir.nodes().len();
    let error = ir
        .append_detached_node_with(
            IrOrigin::Synthetic {
                anchor: None,
                kind: SyntheticOriginKind::Optimization,
            },
            |_| {
                Ok(IrNodeData::ImportSpecifier {
                    kind: ImportSpecifierKind::Named,
                    imported: None,
                    local,
                })
            },
        )
        .unwrap_err();
    assert!(error.message.contains("named import"));
    assert_eq!(ir.nodes().len(), node_count);
    assert_eq!(ir.node(local).unwrap().parent(), None);
    ir.tombstone_subtree(local).unwrap();
    ir.validate().unwrap();
}

#[test]
fn optimizer_created_symbols_and_origin_mutators_are_owned_and_checked() {
    let mut ir = lower_source("let value=1;value;", SourceType::Script);
    let symbol = ir.allocate_symbol("temporary", DeclKind::Let).unwrap();
    let name = ir
        .append_detached_name(
            "temporary",
            NameRole::Binding,
            NameSyntax::Identifier,
            Some(symbol),
            IrOrigin::Synthetic {
                anchor: None,
                kind: SyntheticOriginKind::Optimization,
            },
        )
        .unwrap();
    let IrNodeData::Name { name: name_id } = ir.node(name).unwrap().data() else {
        unreachable!()
    };
    assert_eq!(ir.name(*name_id).unwrap().symbol(), Some(symbol));
    assert_eq!(ir.symbol(symbol).unwrap().original_name(), "temporary");
    assert!(ir.set_name_symbol(*name_id, Some(symbol + 1)).is_err());
    let anchor = Span::new(0, 3);
    ir.set_origin(
        name,
        IrOrigin::Derived {
            anchor: Some(anchor),
            kind: DerivedOriginKind::Optimization,
        },
    )
    .unwrap();
    assert_eq!(
        ir.node(name).unwrap().origin(),
        IrOrigin::Derived {
            anchor: Some(anchor),
            kind: DerivedOriginKind::Optimization,
        }
    );
    ir.tombstone_subtree(name).unwrap();
    ir.validate().unwrap();
}

#[test]
fn directive_provenance_distinguishes_parentheses_and_prologue_boundaries() {
    let ir = lower_source(
        r#""use strict";("marker");"later";function run(){"inside";("wrapped");"late";}"#,
        SourceType::Script,
    );
    let statement_directive = |node: NodeId| match ir.node(node).unwrap().data() {
        IrNodeData::ExpressionStatement { directive, .. } => *directive,
        other => panic!("expected expression statement, found {other:?}"),
    };
    let body = root_body(&ir);
    let root = ir.list(body).unwrap().items();
    assert_eq!(
        root[..3]
            .iter()
            .copied()
            .map(statement_directive)
            .collect::<Vec<_>>(),
        vec![true, false, false]
    );

    let IrNodeData::Function {
        body: Some(function_body),
        ..
    } = ir.node(root[3]).unwrap().data()
    else {
        panic!("expected function declaration")
    };
    let IrNodeData::FunctionBody { statements, .. } = ir.node(*function_body).unwrap().data()
    else {
        panic!("expected function body")
    };
    assert_eq!(
        ir.list(*statements)
            .unwrap()
            .items()
            .iter()
            .copied()
            .map(statement_directive)
            .collect::<Vec<_>>(),
        vec![true, false, false]
    );
    ir.validate().unwrap();
}

#[test]
fn effect_lowering_reserves_space_for_planned_import_requests() {
    use crate::typed_modules::{TypedModuleMode, TypedModuleOptions, try_plan_readable_effects};
    let interner = Interner::new();
    let options = TypedModuleOptions {
        mode: TypedModuleMode::BundledCommonJs,
        ..Default::default()
    };
    let capacities = |ir: &TypedProgram| {
        (
            ir.nodes.capacity(),
            ir.lists.capacity(),
            ir.names.capacity(),
        )
    };
    for (source, imports, args) in [
        ("import './a'; logger.info('ok');", 1, 1),
        (
            "import './a'; import './b'; import './c'; logger.info('ok', null, true);",
            3,
            3,
        ),
        ("import './side-effect';", 1, 0),
    ] {
        let parsed = wake_ecma_parser::parse(source, &interner, SourceType::Module);
        assert!(!parsed.has_errors());
        parsed.module.with_ast(|program| {
            let ir = TypedProgram::lower_effects(program, &interner, imports, args).unwrap();
            let before = capacities(&ir);
            let (planned, plan) = try_plan_readable_effects(ir, &options).unwrap();
            assert!(plan.is_some());
            assert_eq!(capacities(&planned), before, "{source}");
        });
    }
}

#[test]
fn validation_reuses_checked_edges_and_rejects_duplicate_list_items() {
    let mut ir = lower_source("let x=0;consume(x);", SourceType::Script);
    CHILD_ENUMERATIONS.set(0);
    ir.validate().unwrap();
    assert_eq!(CHILD_ENUMERATIONS.get(), 0);
    let body = root_body(&ir);
    let items = &mut ir.lists[body.index()].items;
    items.push(items[0]);
    assert!(ir.validate().is_err());
}

#[test]
fn effect_requests_share_text_but_keep_occurrence_identity() {
    use crate::typed_modules::{TypedModuleMode, TypedModuleOptions, try_plan_readable_effects};
    let ir = lower_source(
        "import './α'; logger.info('a'); import './β';",
        SourceType::Module,
    );
    let original: Vec<_> = ir
        .nodes()
        .iter()
        .filter_map(|node| {
            if let IrNodeData::ImportDeclaration { source, .. } = node.data()
                && let IrNodeData::StringLiteral { value } = ir.node(*source)?.data()
            {
                return Some(value.clone());
            }
            None
        })
        .collect();
    let options = TypedModuleOptions {
        mode: TypedModuleMode::BundledCommonJs,
        ..Default::default()
    };
    let (mut ir, plan) = try_plan_readable_effects(ir, &options).unwrap();
    let plan = plan.unwrap();
    assert_eq!(plan.effect_sites(), Some([0, 2].as_slice()));
    let strings: Vec<_> = ir
        .nodes()
        .iter()
        .filter_map(|node| {
            if !node.is_tombstone()
                && let IrNodeData::StringLiteral { value } = node.data()
                && value.as_str()?.starts_with("./")
            {
                return value.as_str();
            }
            None
        })
        .collect();
    assert_eq!(strings, ["./α", "./β"]);
    for (old, new) in original.iter().zip(strings) {
        assert!(std::ptr::eq(old.as_str().unwrap(), new));
    }
    let references: Vec<_> = ir
        .names()
        .iter()
        .enumerate()
        .filter_map(|(id, name)| {
            (name.original() == "__wake_static_import_request").then_some(NameId(id as u32))
        })
        .collect();
    assert_eq!(references.len(), 2);
    let first = ir.name(references[0]).unwrap();
    let second = ir.name(references[1]).unwrap();
    assert!(Arc::ptr_eq(&first.original, &second.original));
    assert!(Arc::ptr_eq(
        &first.original,
        &ir.symbol(first.symbol().unwrap()).unwrap().original_name
    ));
    ir.set_emitted_name(references[0], "changed").unwrap();
    assert_eq!(
        ir.name(references[1]).unwrap().emitted(),
        "__wake_static_import_request"
    );
}

#[test]
fn detached_calls_reject_duplicate_children_before_and_after_spilling() {
    let mut ir = lower_source("", SourceType::Script);
    let origin = IrOrigin::Synthetic {
        anchor: None,
        kind: SyntheticOriginKind::External,
    };
    let ids: Vec<_> = (0..20)
        .map(|_| {
            ir.append_detached_leaf(IrNodeData::NullLiteral, origin)
                .unwrap()
        })
        .collect();
    for width in [1, 4, 5, 19] {
        let n = ir.lists().len();
        let result = ir.append_detached_node_with(origin, |builder| {
            let arguments = builder.list(ChildRole::Arguments, ids[1..=width].iter().copied())?;
            Ok(IrNodeData::CallExpression {
                callee: ids[width],
                arguments,
                optional: false,
            })
        });
        assert!(result.is_err());
        assert_eq!(ir.lists().len(), n);
        assert!(
            ids.iter()
                .all(|id| ir.node(*id).unwrap().parent().is_none())
        );
        let result = ir.append_detached_node_with(origin, |builder| {
            let arguments = builder.list(
                ChildRole::Arguments,
                ids[1..=width].iter().copied().chain([ids[1]]),
            )?;
            Ok(IrNodeData::CallExpression {
                callee: ids[0],
                arguments,
                optional: false,
            })
        });
        assert!(result.is_err());
        assert_eq!(ir.lists().len(), n);
    }
}
