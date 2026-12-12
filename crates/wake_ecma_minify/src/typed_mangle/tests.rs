use wake_common::Interner;
use wake_ecma_ast::SourceType;

use super::*;

fn lower(source: &str, source_type: SourceType) -> TypedProgram {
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

fn run(
    source: &str,
    source_type: SourceType,
    reserved: &[&str],
) -> (TypedProgram, TypedMangleStats) {
    let mut program = lower(source, source_type);
    let analysis = TypedAnalysis::rebuild(&program).unwrap();
    let stats = mangle_typed_program(&mut program, &analysis, reserved, None).unwrap();
    (program, stats)
}

fn symbol_named(program: &TypedProgram, spelling: &str) -> SymbolId {
    program
        .symbols()
        .iter()
        .enumerate()
        .find_map(|(symbol, metadata)| {
            (metadata.original_name() == spelling).then_some(symbol as SymbolId)
        })
        .unwrap_or_else(|| panic!("missing symbol {spelling}"))
}

fn emitted_symbol(program: &TypedProgram, spelling: &str) -> String {
    let symbol = symbol_named(program, spelling);
    let emitted = all_symbol_occurrences(program, symbol)
        .into_iter()
        .map(|name| program.name(name).unwrap().emitted().to_owned())
        .collect::<BTreeSet<_>>();
    assert_eq!(emitted.len(), 1, "all SymbolId occurrences must agree");
    emitted.into_iter().next().unwrap()
}

fn emitted_private(program: &TypedProgram, spelling: &str) -> BTreeSet<String> {
    program
        .names()
        .iter()
        .filter(|name| name.role() == NameRole::PrivateProperty && name.original() == spelling)
        .map(|name| name.emitted().to_owned())
        .collect()
}

fn emitted_property(program: &TypedProgram, spelling: &str) -> BTreeSet<String> {
    program
        .names()
        .iter()
        .filter(|name| name.role() == NameRole::Property && name.original() == spelling)
        .map(|name| name.emitted().to_owned())
        .collect()
}

#[test]
fn renames_every_symbol_occurrence_and_respects_reserved_candidates() {
    let (program, stats) = run(
        "function calculate(longParameter){let longLocal=longParameter+1;return longLocal}calculate(1);",
        SourceType::Script,
        &["a"],
    );
    assert!(stats.renamed_symbols() >= 3);
    assert!(stats.changed_occurrences() >= 6);
    for spelling in ["calculate", "longParameter", "longLocal"] {
        let emitted = emitted_symbol(&program, spelling);
        assert_ne!(emitted, spelling);
        assert_ne!(emitted, "a");
        assert!(!is_reserved(&emitted));
    }

    let (program, _) = run("function wrapper(a){return a}", SourceType::Script, &["a"]);
    assert_ne!(
        emitted_symbol(&program, "a"),
        "a",
        "an existing one-byte binding must move away from a reserved wrapper slot"
    );
}

#[test]
fn eval_and_with_freeze_only_visible_symbols() {
    let (program, _) = run(
        "function guarded(box){let evalVisible=1;eval('evalVisible');with(box){let withVisible=2;evalVisible+withVisible}}function sibling(longParameter){let longLocal=longParameter+1;return longLocal}",
        SourceType::Script,
        &[],
    );
    assert_eq!(emitted_symbol(&program, "evalVisible"), "evalVisible");
    assert_eq!(emitted_symbol(&program, "withVisible"), "withVisible");
    assert_ne!(emitted_symbol(&program, "longParameter"), "longParameter");
    assert_ne!(emitted_symbol(&program, "longLocal"), "longLocal");
}

#[test]
fn import_export_public_names_and_direct_export_binding_are_preserved() {
    let (program, _) = run(
        "import {publicName as longLocal} from 'dep';export const publicBinding=longLocal;export{longLocal as publicAlias};",
        SourceType::Module,
        &[],
    );
    assert_eq!(emitted_symbol(&program, "publicBinding"), "publicBinding");
    assert_ne!(emitted_symbol(&program, "longLocal"), "longLocal");
    for public in ["publicName", "publicAlias"] {
        assert!(program.names().iter().any(|name| {
            name.original() == public && name.emitted() == public && name.symbol().is_none()
        }));
    }

    let (program, _) = run(
        "export function publicFunction(descriptiveParameter){return descriptiveParameter+1}",
        SourceType::Module,
        &[],
    );
    assert_eq!(emitted_symbol(&program, "publicFunction"), "publicFunction");
    assert_ne!(
        emitted_symbol(&program, "descriptiveParameter"),
        "descriptiveParameter",
        "only the exported declaration name is public; its local parameter may shrink"
    );
}

#[test]
fn observable_and_escaped_runtime_names_stay_fixed() {
    let (program, _) = run(
        "function descriptive(){};consume(descriptive.name);const inferred=()=>1;consume(inferred.name);const escaped=()=>1;consume(escaped);const holder=function Inner(){return Inner};holder();",
        SourceType::Script,
        &[],
    );
    for spelling in ["descriptive", "inferred", "escaped", "Inner"] {
        assert_eq!(emitted_symbol(&program, spelling), spelling);
    }
    assert_ne!(emitted_symbol(&program, "holder"), "holder");
}

#[test]
fn direct_only_function_name_can_shrink_when_its_result_escapes() {
    let (program, stats) = run(
        "function calculate(value){return value+1}globalThis.result=calculate(1);",
        SourceType::Script,
        &[],
    );
    assert_ne!(emitted_symbol(&program, "calculate"), "calculate");
    assert!(stats.renamed_symbols() >= 2);
}

#[test]
fn fixed_descendant_name_cannot_capture_renamed_ancestor() {
    let (program, _) = run(
        "let longAncestor=1;{let a=2;consume(longAncestor,a)}",
        SourceType::Script,
        &[],
    );
    assert_eq!(emitted_symbol(&program, "a"), "a");
    assert_ne!(emitted_symbol(&program, "longAncestor"), "a");
    assert_ne!(emitted_symbol(&program, "longAncestor"), "longAncestor");
}

#[test]
fn short_names_follow_total_slot_weight_across_sibling_scopes() {
    let cold = (0..60)
        .map(|i| format!("cold{i}"))
        .collect::<Vec<_>>()
        .join(",");
    let source = format!(
        "let {cold};function left(leftValue){{return leftValue+leftValue}}
         function right(rightValue){{return rightValue+rightValue}}"
    );
    let (program, _) = run(&source, SourceType::Script, &[]);
    let shared = emitted_symbol(&program, "leftValue");
    assert_eq!(shared, emitted_symbol(&program, "rightValue"));
    assert_eq!(shared.len(), 1);
    for i in 0..60 {
        assert_ne!(emitted_symbol(&program, &format!("cold{i}")), shared);
    }
}

#[test]
fn uncaptured_disjoint_scopes_reuse_slots_but_captures_do_not() {
    let (program, stats) = run(
        "function first(longParameter){let firstLocal=longParameter;return firstLocal}function second(otherParameter){let secondLocal=otherParameter;return secondLocal}",
        SourceType::Script,
        &[],
    );
    assert!(stats.reused_slots() >= 2);
    assert_eq!(
        emitted_symbol(&program, "longParameter"),
        emitted_symbol(&program, "otherParameter")
    );

    let (captured, _) = run(
        "function first(longCaptured){return()=>longCaptured}function second(otherParameter){return otherParameter}",
        SourceType::Script,
        &[],
    );
    assert_ne!(
        emitted_symbol(&captured, "longCaptured"),
        emitted_symbol(&captured, "otherParameter")
    );
}

#[test]
fn private_names_are_consistent_and_dynamic_or_decorated_classes_stay_fixed() {
    let (program, stats) = run(
        "class Example{#longSecret=1;read(){return this.#longSecret}}new Example().read();",
        SourceType::Script,
        &[],
    );
    assert_eq!(stats.renamed_private_names(), 1);
    let emitted = emitted_private(&program, "longSecret");
    assert_eq!(emitted.len(), 1);
    assert_ne!(emitted.iter().next().unwrap(), "longSecret");

    let (private_host_spelling, private_stats) = run(
        "class Example{#value=1;read(){return this.#value}}",
        SourceType::Script,
        &[],
    );
    assert_eq!(private_stats.renamed_private_names(), 1);
    assert_ne!(
        emitted_private(&private_host_spelling, "value"),
        BTreeSet::from(["value".to_owned()]),
        "host-property reservations apply only to public names, never lexical #private names"
    );

    for source in [
        "class Example{#longSecret=1;read(){return eval('this.#longSecret')}}",
        "function dec(value,context){consume(context.name)}class Example{@dec #longSecret=1;read(){return this.#longSecret}}",
    ] {
        let (program, stats) = run(source, SourceType::Script, &[]);
        assert_eq!(stats.renamed_private_names(), 0);
        assert_eq!(
            emitted_private(&program, "longSecret"),
            BTreeSet::from(["longSecret".to_owned()])
        );
    }
}

#[test]
fn closed_const_shape_and_alias_are_renamed_consistently() {
    let (program, stats) = run(
        "function read(){const object={longProperty:1,otherProperty:2};const alias=object;return alias.longProperty+object.otherProperty}read();",
        SourceType::Script,
        &[],
    );
    assert_eq!(stats.renamed_properties(), 2);
    for spelling in ["longProperty", "otherProperty"] {
        let emitted = emitted_property(&program, spelling);
        assert_eq!(emitted.len(), 1, "key and every access must agree");
        assert_ne!(emitted.iter().next().unwrap(), spelling);
    }
}

#[test]
fn unsafe_or_public_object_shapes_never_rename() {
    let fixtures = [
        "function f(key){const object={longProperty:1};return object[key]}f('longProperty');",
        "function f(){const object={longProperty:1};return object}f();",
        "const object={longProperty:1};Object.keys(object);",
        "const object={longProperty:1};JSON.stringify(object);",
        "const object={longProperty:1};new Proxy(object,{});",
        "const object={longProperty:1};delete object.longProperty;",
        "const source={longProperty:1};const object={...source};object.longProperty;",
        "const object={longProperty:1};const {longProperty,...rest}=object;",
        "const object={longProperty:1};for(const key in object)consume(key);",
        "const object={longProperty(){return 1}};object.longProperty();",
        "const object={get longProperty(){return 1}};object.longProperty;",
        "export const object={longProperty:1};object.longProperty;",
    ];
    for source in fixtures {
        let source_type = if source.starts_with("export") {
            SourceType::Module
        } else {
            SourceType::Script
        };
        let (program, stats) = run(source, source_type, &[]);
        assert_eq!(
            stats.renamed_properties(),
            0,
            "unsafe shape was renamed for {source}"
        );
        assert!(emitted_property(&program, "longProperty").contains("longProperty"));
    }
}

#[test]
fn protocol_host_and_public_class_properties_stay_fixed() {
    let (program, stats) = run(
        "const object={value:1,children:2,__proto__:null};consume(object.value,object.children);class Example{longPublic=1;read(){return this.longPublic}}",
        SourceType::Script,
        &[],
    );
    assert_eq!(stats.renamed_properties(), 0);
    for spelling in ["value", "children", "__proto__", "longPublic"] {
        assert!(emitted_property(&program, spelling).contains(spelling));
    }
}

#[test]
fn output_is_deterministic_and_large_sources_do_not_disable_renaming() {
    let mut source = String::new();
    for index in 0..2_000 {
        source.push_str(&format!(
            "let veryLongBinding{index}={index};consume(veryLongBinding{index});"
        ));
    }
    assert!(source.len() > 4096);
    let (first, first_stats) = run(&source, SourceType::Script, &[]);
    let (second, second_stats) = run(&source, SourceType::Script, &[]);
    assert!(first_stats.changed());
    assert_eq!(first_stats, second_stats);
    assert_ne!(
        emitted_symbol(&first, "veryLongBinding1999"),
        "veryLongBinding1999"
    );
    assert_eq!(
        first
            .names()
            .iter()
            .map(|name| name.emitted())
            .collect::<Vec<_>>(),
        second
            .names()
            .iter()
            .map(|name| name.emitted())
            .collect::<Vec<_>>()
    );
}

#[test]
fn stale_analysis_is_rejected_before_any_name_write() {
    let mut program = lower(
        "let longBinding=1;consume(longBinding);",
        SourceType::Script,
    );
    let analysis = TypedAnalysis::rebuild(&program).unwrap();
    let name = program
        .names()
        .iter()
        .position(|name| name.original() == "longBinding")
        .and_then(|index| {
            program.nodes().iter().find_map(|node| match node.data() {
                IrNodeData::Name { name } if name.index() == index => Some(*name),
                _ => None,
            })
        })
        .unwrap();
    program.set_emitted_name(name, "changed").unwrap();
    let error = mangle_typed_program(&mut program, &analysis, &[], None).unwrap_err();
    assert!(matches!(error, TypedMangleError::StaleAnalysis { .. }));
}
