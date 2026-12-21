use wake_compiler::{
    AutomaticJsxOptions, Language, SourceText, TranspileOptions, transpile_module,
};

fn compile(source: &str) -> String {
    transpile_module(
        SourceText::new("collections.tsx", source),
        &TranspileOptions::new(Language::TypeScript).with_jsx(AutomaticJsxOptions::production()),
    )
    .expect("AOT DOM output")
    .code()
    .to_string()
}

#[test]
fn static_collection_reads_in_jsx_follow_the_same_callback_as_an_extracted_const() {
    let code = compile(
        r#"import {useState} from '@crab-dev/aot-dom'
        const rows = [1,2,3]
        export function List() {
            const [min, set] = useState(1)
            const count = rows.filter(n => n > min).length
            return <button title={rows.filter(n => n > min).length} onClick={() => set(2)}>
                {rows.filter(n => n > min).length}/{count}
            </button>
        }"#,
    );
    assert!(code.contains("count = _derive("), "{code}");
    assert!(code.contains("get title()"), "{code}");
    assert!(code.contains("children: [() => rows.filter("), "{code}");
    assert_eq!(code.matches("n > min()").count(), 3, "{code}");
    assert!(!code.contains("get onClick()"), "{code}");
}

#[test]
fn inline_named_and_nested_synchronous_collection_callbacks_are_live() {
    let code = compile(
        r#"import {useState} from '@crab-dev/aot-dom'
        const rows = [1,2,3]
        export function List() {
            const [min] = useState(1)
            function match(n) { return n > min }
            return <View
                found={rows.find(match)}
                count={rows.filter(function (n) { const x = n + 1; return x > min }).length}
                sum={rows.reduce((total, n) => total + (n > min ? n : 0), 0)}
                nested={rows.map(n => rows.some(x => x + n > min)).length}
                chain={rows.filter(n => n > min).map(n => n + 1).length}
                fallback={rows.map((n = min) => n)}
                optional={rows?.findLastIndex(n => n > min)}
            />
        }"#,
    );
    for name in [
        "found", "count", "sum", "nested", "chain", "fallback", "optional",
    ] {
        assert!(code.contains(&format!("get {name}()")), "{code}");
    }
}

#[test]
fn named_predicates_calling_explicit_readers_track_late_reader_bindings() {
    let code = compile(
        r#"import {useCell, useContextReader} from '@crab-dev/aot-dom'
        const rows = [1,2,3]
        export function List() {
            function keep(n) { return n > min() }
            const [min, set] = useCell(1)
            const alias = min
            const other = useContextReader(ctx)
            const selected = rows.filter(keep)
            const nested = n => keep(n)
            const aliased = n => n > alias()
            function fromContext(n) { return n > other() }
            return <View byAlias={rows.some(aliased)} byHelper={rows.some(nested)}
                byContext={rows.some(fromContext)} selected={selected.length}>
                {rows.filter(keep).length}
            </View>
        }"#,
    );
    assert!(code.contains("selected = _derive("), "{code}");
    assert!(code.contains("children: () => rows.filter(keep)"), "{code}");
    for name in ["byAlias", "byHelper", "byContext", "selected"] {
        assert!(code.contains(&format!("get {name}()")), "{code}");
    }
}

#[test]
fn forwarding_a_reader_and_deferred_named_callbacks_do_not_create_dependencies() {
    let code = compile(
        r#"import {useCell} from '@crab-dev/aot-dom'
        const rows = [1,2,3]
        export function List() {
            const [min] = useCell(1)
            function forward() { return min }
            const future = async n => n > min()
            async function delayed(n) { return n > min() }
            function* generate() { yield min() }
            const late = () => () => min()
            const forwarded = rows.map(forward)
            return <View reads={forwarded} byName={rows.map(forward)}
                later={rows.map(late)} arrow={rows.map(future)}
                named={rows.filter(delayed)} generator={rows.map(generate)} />
        }"#,
    );
    assert!(code.contains("forwarded = rows.map("), "{code}");
    for name in ["reads", "byName", "later", "arrow", "named", "generator"] {
        assert!(!code.contains(&format!("get {name}()")), "{code}");
    }
}

#[test]
fn hook_fields_and_locals_track_reads_from_callback_parameters() {
    let code = compile(
        r#"import {useState} from '@crab-dev/aot-dom'
        const rows = [1, undefined]
        export function useList() {
            const [min] = useState(1)
            function positive(n = min) { return n > 0 }
            const byName = rows.filter(positive)
            const byInline = rows.filter((n = min) => n > 0)
            return {last: rows.findLast(n => n > min), byName, byInline}
        }"#,
    );
    assert!(code.contains("byName = _derive("), "{code}");
    assert!(code.contains("byInline = _derive("), "{code}");
    assert!(code.contains("get last()"), "{code}");
}

#[test]
fn collection_callbacks_skip_delayed_or_effectful_reads_and_shadowed_bindings() {
    let code = compile(
        r#"import {useState} from '@crab-dev/aot-dom'
        const rows = [1,2,3]
        export function List() {
            const [min, set] = useState(1)
            function record(n) { log(n, min); return n }
            return <View
                deferred={rows.map(n => () => n > min)}
                asyncRows={rows.filter(async n => n > min)}
                generator={rows.map(function* (n) { yield min + n })}
                local={rows.some(min => min > 1)}
                snapshot={rows.filter(n => { log(n); return n > min })}
                write={rows.map(n => set(min + n))}
                named={rows.map(record)}
                scheduled={queue(() => min)}
            />
        }"#,
    );
    for name in [
        "deferred",
        "asyncRows",
        "generator",
        "local",
        "snapshot",
        "write",
        "named",
        "scheduled",
    ] {
        assert!(!code.contains(&format!("get {name}()")), "{code}");
    }
    assert!(
        code.contains("min > 1") && code.contains("n > min()"),
        "{code}"
    );
}
