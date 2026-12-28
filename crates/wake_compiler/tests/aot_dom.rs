use wake_compiler::{
    AutomaticJsxOptions, Language, SourceText, TranspileOptions, transpile_module,
};

fn compile(source: &str) -> String {
    let output = transpile_module(
        SourceText::new("widget.tsx", source),
        &TranspileOptions::new(Language::TypeScript).with_jsx(AutomaticJsxOptions::production()),
    )
    .expect("AOT DOM output");
    output.code().to_string()
}

#[test]
fn collections_share_live_reads_without_replaying_arbitrary_calls() {
    let source = r#"import {useState} from '@crab-dev/aot-dom'
    export function Catalog({products}) {
        const [query,set] = useState('')
        const filtered = products.filter(p => p.name.includes(query))
        const total = filtered.reduce((n,p) => n + p.price, 0)
        const names = filtered.map(p => p.name)
        const initial = products.filter(p => register(p, query))
        const _derive = 42
        return <div>{filtered.length}/{total}/{names.length}/{initial.length}/{_derive}</div>
    }"#;
    let code = compile(source);
    assert!(
        code.contains("derive as ") && code.contains("filtered().reduce("),
        "{code}"
    );
    assert!(
        code.contains("filtered().map(") && code.contains("names().length"),
        "{code}"
    );
    assert!(
        code.contains("includes(query())") && code.contains("filtered().length"),
        "{code}"
    );
    assert!(
        code.contains("initial.length") && !code.contains("initial().length"),
        "{code}"
    );
    let second = compile(&code);
    assert!(
        !second.contains("filtered()()") && !second.contains("query()()"),
        "{second}"
    );
}

#[test]
fn collection_callbacks_can_read_state_even_if_the_array_is_static() {
    let code = compile(
        r#"import {useState} from '@crab-dev/aot-dom'
    const rows = [1,2,3]
    function App() {
        const [min,set] = useState(1)
        const visible = rows.filter(n => n > min)
        const previous = rows.filter(n => { log(n); return n > min })
        return <button onClick={() => { const snap = rows.filter(n => n > min); set(2); log(snap) }}>{visible.length + previous.length}</button>
    }"#,
    );
    assert!(
        code.contains("visible().length") && code.contains("previous.length"),
        "{code}"
    );
    assert!(
        code.contains("const snap = rows.filter") && !code.contains("log(snap())"),
        "{code}"
    );
}

#[test]
fn chained_collections_share_one_reader_and_unrelated_code_keeps_its_imports() {
    let code = compile(
        r#"import {useState} from '@crab-dev/aot-dom'
    const rows = [1, 2, 3]
    function App() {
        const [min, set] = useState(1)
        const visible = rows.filter(n => n > min).map(n => n * 2)
        return <b>{visible.length + visible[0]}</b>
    }"#,
    );
    assert!(
        code.contains("visible().length") && code.contains("visible()[0]"),
        "{code}"
    );
    assert_eq!(code.matches("_derive(").count(), 1, "{code}");
    let ordinary = compile(
        r#"function App({items}) {
        const init = items.map(x => register(x))
        return <p>{init.length}</p>
    }"#,
    );
    assert!(
        !ordinary.contains("derive") && ordinary.contains("init.length"),
        "{ordinary}"
    );
}

#[test]
fn jsx_imports_only_the_aot_dom_runtime() {
    let code = compile("export const view = <b>Wake</b>");
    assert!(code.contains("@crab-dev/aot-dom/jsx-runtime"), "{code}");
    assert_eq!(
        code.lines()
            .filter(|line| line.starts_with("import "))
            .count(),
        1,
        "{code}"
    );
}

#[test]
fn component_library_props_preserve_defaults_rest_callbacks_and_pure_derivation() {
    let code = compile(
        r#"export const Button=({loading=false,disabled:off,onClick,...rest})=>{
        const inactive=Boolean(off||loading);
        return <button {...rest} disabled={inactive} onClick={onClick}>{loading}</button>
    }"#,
    );
    assert!(
        code.contains("__aot0.loading") && code.contains("__aot0.disabled"),
        "{code}"
    );
    assert!(
        code.contains("get disabled()") && code.contains("get onClick()"),
        "{code}"
    );
    assert!(
        code.contains("...rest") && code.contains("=> Boolean("),
        "{code}"
    );
}

#[test]
fn repeated_wide_rest_shares_only_the_projector_and_keeps_reads_live() {
    let code = compile(
        r#"const __aot1 = 5;
        export function Grid({columns, rows, 'aria-label': label, width=8, padding, onResize, ...rest}) {
          return <div {...rest} dir={rest.dir} title={rest.title} onClick={()=>log(rest.role, __aot1)}/>
        }"#,
    );
    assert_eq!(code.matches("...rest").count(), 1, "{code}");
    assert_eq!(code.matches("(__aot0)").count(), 5, "{code}");
    assert!(!code.contains("function __aot1("), "{code}");
    assert!(!code.contains("width = 8"), "{code}");
    let small = compile("export const Chip=({label,...rest})=><span {...rest}>{label}</span>");
    assert!(
        !small.contains("function __aot") && small.matches("...rest").count() == 1,
        "{small}"
    );
}

#[test]
fn context_and_hook_tuple_reads_survive_forwarding_without_reinvoking_hooks() {
    let code = compile(
        r#"import {useState,useContext} from '@crab-dev/aot-dom';
        export function useValue(options){
            const [v,set]=useState(0);
            const merged=options.value===undefined?v:options.value;
            return [merged,set] as const
        }
        export function Field({value}) {
            const theme=useContext(Context);
            const [v,write]=useValue({value});
            return <input value={v} onInput={write} title={theme.mode}/>;
        }"#,
    );
    assert!(
        code.contains("useContext(Context, true)") && code.contains("theme().mode"),
        "{code}"
    );
    assert!(
        code.contains("get value()") && code.contains("__aot1[0]"),
        "{code}"
    );
    assert!(
        code.contains("defineProperties") && code.matches("useValue(").count() == 2,
        "{code}"
    );
}

#[test]
fn local_boolean_and_event_snapshots_are_not_automatically_repeated() {
    let code = compile(
        r#"export function View({open, Boolean}) {
        const snapshot = Boolean(open);
        return <button onClick={()=>{const previous=open;log(previous)}}>{snapshot}</button>
    }"#,
    );
    assert!(
        !code.contains("=> Boolean(") && code.contains("const previous = __aot0.open"),
        "{code}"
    );
}

#[test]
fn anonymous_render_callback_keeps_request_snapshot_across_await() {
    let code = compile(
        r#"import {useCell, bind} from '@crab-dev/aot-dom';
        export function useConfirm(){
            const [request, set] = useCell(null);
            return bind(() => {
                const current = request();
                return <Dialog confirm={async () => {
                    await save(); if (current === request()) set(null)
                }}/>;
            });
        }"#,
    );
    assert!(
        code.contains("const current = request()") && code.contains("current === request()"),
        "{code}"
    );
}

#[test]
fn related_destructuring_defaults_retain_native_evaluation_order() {
    for source in [
        "export function View({a=1,b=a}){return <b>{b}</b>}",
        "export function View({a:first=1,'a':second=2}){return <b>{first+second}</b>}",
    ] {
        let code = compile(source);
        assert!(!code.contains("__aot0"), "{code}");
    }
}

#[test]
fn conditional_component_returns_preserve_initialization_and_branch_identity() {
    let code = compile(
        r#"export function Results({loading, items}){
      const id=register();
      if (loading) { return <Spin /> }
      if (!items.length) return null;
      return <List id={id} items={items}/>;
    }"#,
    );
    assert!(
        code.contains("return () => {") && code.matches("??=").count() == 2,
        "{code}"
    );
    assert!(
        code.find("register()") < code.find("return () => {"),
        "{code}"
    );
    let code = compile(
        r#"export function Page({ok}) {
        if (ok) return log();
        return <button/>;
    }"#,
    );
    assert!(!code.contains("??="), "{code}");
}

#[test]
fn layout_and_handle_dependencies_use_the_right_argument() {
    let code = compile(
        r#"import {useBeforeUpdate,useLayoutEffect,useImperativeHandle} from '@crab-dev/aot-dom';
        export function View({label,ref}){
        useBeforeUpdate(measure,[label]);
        useLayoutEffect(write,[label]);
        useImperativeHandle(ref,make,[label]);
        return <input/>}"#,
    );
    assert_eq!(code.matches("() => [__aot0.label]").count(), 3, "{code}");
}

#[test]
fn explicit_reader_calls_in_props_are_live_without_wrapping_the_reader_itself() {
    let code = compile(
        r#"import {useCell,useSyncExternalStore,useContextReader} from '@crab-dev/aot-dom';
        export function View(){
            const [read,set]=useCell(1);
            const title=read()+1;
            const theme=useSyncExternalStore(subscribe,get);
            const locale=useContextReader(Locale);
            return <Box read={read} n={read()} title={title} theme={theme} label={locale()}/>;
        }"#,
    );
    for key in ["n", "title", "theme", "label"] {
        assert!(code.contains(&format!("get {key}()")), "{code}");
    }
    assert!(
        code.contains("read: read") && !code.contains("read()()"),
        "{code}"
    );
}

#[test]
fn library_output_rebundles_without_a_second_state_or_context_read() {
    for (import, state) in [
        (
            "import {useState as init, useContext} from '@crab-dev/aot-dom';",
            "init",
        ),
        (
            "import * as dom from '@crab-dev/aot-dom';import {useContext} from '@crab-dev/aot-dom';",
            "dom.useState",
        ),
    ] {
        let source = format!(
            r#"{import}
            export function useField(options){{
                const [inner,set]={state}(()=>options.defaultValue);
                const cfg=useContext(Context);
                return [options.value===undefined?inner:options.value,set,cfg.theme] as const
            }}"#
        );
        let first = compile(&source);
        let second = compile(&first);
        assert!(first.contains("useCell"), "{first}");
        assert!(
            second.contains("inner()") && !second.contains("inner()()"),
            "{second}"
        );
        assert!(
            second.contains("cfg().theme") && !second.contains("true, true"),
            "{second}"
        );
    }
}

#[test]
fn live_guards_can_depend_on_local_hooks_and_derived_props() {
    let code = compile(
        r#"import {usePresence} from './presence';
      export function Alert({open,'aria-label':label,ref,...rest}) {
          const presence=usePresence({open});
          const hidden=!presence.present;
          if(hidden) return null;
          return <div {...rest} aria-label={label} ref={mergeRefs(presence.ref,ref)}/>
      }"#,
    );
    assert!(
        code.contains("return () => {") && code.contains("??="),
        "{code}"
    );
    assert!(
        code.contains("__aot0[\"aria-label\"]") && code.contains("__aot0.open"),
        "{code}"
    );
    assert!(!code.contains("get ref()"), "{code}");
}

#[test]
fn state_reads_are_live_but_event_snapshots_and_shadowing_are_ordinary_values() {
    let code = compile(
        r#"import {useState as state} from '@crab-dev/aot-dom';
    export function Counter(){
      const [count,setCount]=state(0);
      const double=count*2;
      function inc(){const previous=count;setCount(count+1);log(previous,double)}
      function shadow(count){return count+3}
      return <button disabled={count>8} onClick={inc}>{double}</button>
    }"#,
    );
    assert!(code.contains("count()"), "{code}");
    assert!(code.contains("previous = count()"), "{code}");
    assert!(code.contains("return count + 3"), "{code}");
    assert!(
        code.contains("() =>") || code.contains("get children"),
        "{code}"
    );
}

#[test]
fn unrelated_state_spelling_does_not_change_javascript() {
    let code = compile(
        "import {useState} from './other.js';function f(){const [n,s]=useState(1);return n+1}",
    );
    assert!(!code.contains("n()"), "{code}");
}

#[test]
fn hook_instances_keep_live_fields_and_callback_identity() {
    let code = compile(
        r#"import { useState } from "@crab-dev/aot-dom";
    function useCounter(n:number){
        const [count,setCount]=useState(n);
        const double=count*2;
        function inc(){setCount(count+1)}
        return {count,double,inc}
    }
    export function Counter(){
        const {double,inc}=useCounter(1);
        const b=useCounter(7);
        return <div><button onClick={inc}>{double}</button><span>{b.double}</span></div>
    }"#,
    );
    assert!(
        code.contains("get count()") && code.contains("get double()"),
        "{code}"
    );
    assert!(
        code.contains("() => __aot0.double") && code.contains("() => b.double"),
        "{code}"
    );
    assert!(!code.contains("const double ="), "{code}");
}

#[test]
fn direct_cells_and_derived_values_are_not_double_invoked() {
    let code = compile(
        r#"import {useCell} from "@crab-dev/aot-dom";
    function Controls(){const [get,set]=useCell(1); const label=get()+1;return <b>{label}</b>}"#,
    );
    assert!(
        !code.contains("label()()") && !code.contains("get()()"),
        "{code}"
    );
}

#[test]
fn direct_children_forward_existing_readers_and_named_arrow_hooks_have_live_fields() {
    let code = compile(
        r#"import {useState} from "@crab-dev/aot-dom";
    const useTotal=()=>{const [total,add]=useState(1);return {total,add}};
    const View=({value})=><i>{value}</i>;
    export const App=()=>{const [count,inc]=useState(0);const {total}=useTotal();return <><b>{count}</b><View value={total}/></>}"#,
    );
    assert!(
        code.contains("children: count") && !code.contains("() => count()"),
        "{code}"
    );
    assert!(
        code.contains("get total()")
            && code.contains("get value()")
            && code.contains("() => __aot0.value"),
        "{code}"
    );
}

#[test]
fn state_requires_top_level_const_destructuring() {
    for body in [
        "if (ok) { const [x,s]=useState(0) }",
        "const pair=useState(0)",
        "let [x,s]=useState(0)",
        "const onClick=()=>{const [x,s]=useState(0)}",
    ] {
        let source = format!(
            "import {{useState}} from '@crab-dev/aot-dom';export function Widget(){{{body};return <div/>}}"
        );
        let result = transpile_module(
            SourceText::new("widget.tsx", &source),
            &TranspileOptions::new(Language::TypeScript)
                .with_jsx(AutomaticJsxOptions::production()),
        );
        assert!(result.is_err(), "unexpected state binding: {body}");
    }
}

#[test]
fn hot_inline_growth_needs_savings_in_the_same_module() {
    for (credit, looped, shared) in [
        (false, true, true),
        (true, false, true),
        (true, true, false),
    ] {
        let cheap = if credit {
            "const small=x*3; record(small);"
        } else {
            ""
        };
        let prefix = if looped { "while (more())" } else { "" };
        let code = compile(&format!(
            r#"import {{useState}} from "@crab-dev/aot-dom";
        export function Counter(){{const [x,s]=useState(0);{cheap}const big=x*2222;
        function event(){{{prefix}{{record(big,big,big,big)}}}}return <b onClick={{event}}/>}}"#
        ));
        assert_eq!(code.contains("const big ="), shared, "{code}");
    }
}

#[test]
fn namespace_aliases_lower_only_resolved_bindings_and_external_calls_execute_once() {
    let code = compile(
        r#"import * as Dom from "@crab-dev/aot-dom";
    const state=Dom.useState;
    export function Page(){const [x,s]=state(1);const ticket=register(x);return <p>{x + ticket}</p>}"#,
    );
    assert!(code.contains("const ticket = register(x())"), "{code}");
    assert!(code.contains("x() + ticket"), "{code}");
}

#[test]
fn hook_only_module_shares_derived_values() {
    let code = compile(
        r#"import {useCounter as counter} from "./counter.js";
    export function useOuter(){const {count:n,inc}=counter();const double=n*2;return {n,double,inc}}"#,
    );
    assert!(
        code.contains("get n()") && code.contains("get double()") && code.contains("__aot0.count"),
        "{code}"
    );
    assert!(
        code.contains("derive as ") && code.contains("double()"),
        "{code}"
    );
}

#[test]
fn hook_named_import_alone_does_not_rewrite_ordinary_utilities() {
    let code = compile(
        r#"import {useSomething} from "./other";
    export function calculate(){const {price}=useSomething();return {price}}"#,
    );
    assert!(
        !code.contains("__aot") && !code.contains("get price"),
        "{code}"
    );
}

#[test]
fn static_mount_loads_both_helpers_from_one_isolated_entry() {
    let code = compile(
        r#"import {mount as show} from "@crab-dev/aot-dom";
    show(document.getElementById("app")!,<main><h1>Wake</h1><p>{123}</p></main>)"#,
    );
    assert!(
        code.contains("mountStatic as show")
            && code.contains("jsxStatic as _jsx")
            && code.contains("jsxStatic as _jsxs"),
        "{code}"
    );
    assert!(
        code.contains("@crab-dev/aot-dom/static")
            && !code.contains("jsx-runtime")
            && !code.contains("from \"@crab-dev/aot-dom\""),
        "{code}"
    );
}

#[test]
fn production_mount_keeps_general_jsx_when_attributes_are_unknown() {
    let source = r#"import {mount as show, useState} from '@crab-dev/aot-dom'
    function App({rows, attrs}) {
        const [min, set] = useState(0)
        const active = rows.filter(n => n > min)
        return <><p {...attrs}>{min}</p><ul>{active.map(n => <li key={n}>{n}</li>)}</ul></>
    }
    show(root, <App rows={rows} attrs={attrs} />)"#;
    let code = compile(source);
    for marker in [
        "jsx as _jsx",
        "Fragment",
        "mergeProps",
        "derive as ",
        "active().map",
        "min()",
    ] {
        assert!(code.contains(marker), "{marker}: {code}");
    }
    assert!(!compile("export const view = <p/>").contains("jsxTemplate"));
    let dev = transpile_module(
        SourceText::new("app.tsx", source),
        &TranspileOptions::new(Language::TypeScript).with_jsx(AutomaticJsxOptions::development()),
    )
    .unwrap();
    assert!(dev.code().contains("jsxDEV") && !dev.code().contains("jsxTemplate"));
}

#[test]
fn production_hosts_select_a_writer_only_when_all_names_are_known() {
    let source = r#"import {mount} from '@crab-dev/aot-dom'
    function App(){return <button className="primary" aria-label="next" onClick={act}>OK</button>}
    mount(root, <App/>)"#;
    assert!(compile(source).contains("jsxHtml as _jsx"));
    for prop in [
        "style={css}",
        "ref={ref}",
        "value={text}",
        "defaultChecked={ok}",
        "disabled",
        "strokeWidth={1}",
        "xlinkHref={url}",
        "panose1={font}",
        "{...attrs}",
    ] {
        let code = compile(&source.replace("onClick={act}", prop));
        assert!(
            code.contains("jsx as _jsx") && !code.contains("jsxHtml"),
            "{prop}: {code}"
        );
    }
}

#[test]
fn immutable_host_rows_select_a_fixed_writer_only_for_closed_template_views() {
    let source = r#"import {mount, keyed as byId, useCell} from '@crab-dev/aot-dom'
    function App() {
      const [items] = useCell([])
      const list = byId(items, {key: item => item.id, render: item =>
        <article className="entry"><p className="title">{item.id}</p>
          <section className="body"><span className="icon"/><a>{item.name}</a></section>
          <footer className="actions"/></article>})
      return <main>{list}</main>
    }
    mount(root, <App/>)"#;
    let code = compile(source);
    assert!(
        code.contains("jsxRows as ") && code.contains("jsxTemplate as "),
        "{code}"
    );
    let cells = source
        .replace("byId, useCell", "byId, useCell, createTextCell as label")
        .replace("useCell([])", "useCell([{id: 1, name: label('ready')}])");
    let text = compile(&cells);
    assert!(
        text.contains("jsxRows as ") && text.contains("jsxTemplate as "),
        "{text}"
    );
    assert!(text.contains("s3: item.name }, true)"), "{text}");
    let list = cells
        .replace("byId, useCell", "byId, useList as records")
        .replace("[items] = useCell(", "[items, set, swap] = records(");
    let typed = compile(&list);
    assert!(
        typed.contains("jsxRows as ") && typed.contains("s3: item.name }, true)"),
        "{typed}"
    );
    let observed = compile(&list.replace("<main>", "<main title={items().length}>"));
    assert!(observed.contains("get title()"), "{observed}");
    let live = compile(&source.replace(
        "className=\"entry\"",
        "className={items().length ? 'entry' : ''}",
    ));
    assert!(
        live.contains("get s0()") && !live.contains("}, true)"),
        "{live}"
    );
    let manual = compile(
        "import {jsxTemplate} from '@crab-dev/aot-dom/jsx-runtime'; export const view = jsxTemplate(spec, {s1: item.name})",
    );
    assert!(!manual.contains("}, true)"), "{manual}");
    for ambiguous in [
        source.replace("function App()", "function App(byId)"),
        source.replace("const list =", "const other = byId; const list ="),
        source.replace("render: item =>", "render: item => item.alt ? <p/> :"),
        source.replace("<main>", "<main ref={ref}>"),
        source.replace("item.id, render", "item.id, ...overrides, render"),
    ] {
        let output = compile(&ambiguous);
        assert!(!output.contains("jsxRows as "), "{output}");
    }
}

#[test]
fn editable_records_keep_native_field_semantics_and_reject_unsafe_shapes() {
    let source = r#"export function Row({item, active}) {
        return <div className={active ? 'selected' : 'order'} role="listitem" data-id={item.id}>
          <button type="button" aria-pressed={active}>{'#'+item.id}</button>
          <span>{item.name}</span><span>{item.status}</span><strong>{item.amount}</strong>
          <input aria-label={'Note '+item.id} defaultValue={item.note} />
        </div>
    }"#;
    let code = compile(source);
    assert!(code.contains("jsxRecord as "), "{code}");
    let shadowed = compile(&format!("const _jsxRecord = 1; {source}"));
    assert!(
        shadowed.contains("jsxRecord as __wake_jsx_record"),
        "{shadowed}"
    );
    assert!(
        code.contains("defaultValue") && code.contains("aria-pressed"),
        "{code}"
    );
    for change in [
        "value={item.note}",
        "ref={item.ref}",
        "type='file'",
        "{...item}",
        "checked={active}",
        "onInput={item.write}",
        "type='file' defaultValue={item.note}",
        "defaultValue={item.note} value={item.note}",
        "defaultValue={item.note} ref={item.ref}",
        "defaultValue={item.note} {...item}",
    ] {
        let output = compile(&source.replace("defaultValue={item.note}", change));
        assert!(!output.contains("jsxRecord"), "{output}");
    }
    let listener = compile(&source.replace("<button ", "<button onClick={() => save(item)} "));
    assert!(!listener.contains("jsxRecord"), "{listener}");
    let dev = transpile_module(
        SourceText::new("record.tsx", source),
        &TranspileOptions::new(Language::TypeScript).with_jsx(AutomaticJsxOptions::development()),
    )
    .unwrap();
    assert!(!dev.code().contains("jsxRecord"));
}

#[test]
fn production_jsx_carries_a_clone_plan_for_fixed_html_hosts_with_live_content() {
    let source = r#"
    import { useState } from "@crab-dev/aot-dom";
    export function Row(props) {
      const [label, update] = useState(props.label);
      return <article className="row"><p className="title">{props.id}</p>
        <section className="panel"><a onClick={() => update("changed")}>{label}</a>
          <span className="icon" aria-hidden="true" /></section>
        <p className="notes" /></article>;
    }"#;
    let code = compile(source);
    let entry = source.replace("{ useState }", "{ mount, useState }") + "\nmount(root, <Row />)";
    let rows = entry
        .replace("export function Row", "function Row")
        .replace(
            "<Row />",
            "<main>{items.map(item => <Row key={item.id} label={item.label}/>)}</main>",
        );
    let keyed = compile(&rows);
    assert!(
        keyed.contains("jsxRows as ") && keyed.contains("jsxTemplate as "),
        "{keyed}"
    );
    for output in [
        &code,
        &compile(&entry),
        &compile(&entry.replace("<Row />", "<Row style={foo} />")),
    ] {
        assert!(output.contains("jsxTemplate as _jsxTemplate"), "{output}");
        assert!(
            output.contains("_jsxTemplate(")
                && output.contains("[\"article\", [\"class\", \"row\"]"),
            "{output}"
        );
        assert!(
            !output.contains("aot-host-") && !output.contains("_jsx(\"p\""),
            "{output}"
        );
        assert!(
            output.contains("() => props.id") && output.contains("onClick"),
            "{output}"
        );
    }
    let shadowed = compile(&format!("const _jsxTemplate = 1, _host0 = 2;{source}"));
    assert!(
        shadowed.contains("jsxTemplate as __wake_jsx_template"),
        "{shadowed}"
    );
    assert!(shadowed.contains("__wake_jsx_template("), "{shadowed}");
    let dev = transpile_module(
        SourceText::new("row.tsx", source),
        &TranspileOptions::new(Language::TypeScript).with_jsx(AutomaticJsxOptions::development()),
    )
    .unwrap();
    assert!(dev.code().contains("jsxDEV") && !dev.code().contains("jsxTemplate"));
    for changed in [
        source.replace("className=\"row\"", "{...props}"),
        source.replace("className=\"row\"", "ref={props.ref}"),
        source
            .replace("<article", "<svg")
            .replace("</article>", "</svg>"),
    ] {
        let code = compile(&changed);
        assert!(!code.contains("jsxTemplate"), "{code}");
    }
}

#[test]
fn fixed_row_components_require_an_unambiguous_local_shape() {
    let source = r#"import {mount, useState} from '@crab-dev/aot-dom';
        function Row({item}){return <li onClick={()=>pick(item)}>{item.name}</li>}
        function List(){const [items,set]=useState([]);
          return <ul>{items.map(item=><Row key={item.id} item={item}/>)}</ul>}
        mount(root,<List/>)"#;
    let code = compile(source);
    assert!(
        code.contains("jsxRows as ") && code.contains("item.name"),
        "{code}"
    );
    for (from, to) in [
        ("<Row key", "<li key"),
        ("<Row key", "<Other key"),
        ("<Row key", "<views.Row key"),
        ("item={item}", "{...item}"),
        ("item={item}", "ref={save}"),
        ("function Row", "export function Row"),
        ("function List(){", "function List(){ const Row='li';"),
        ("function List(){", "function List(){ function Row(){}"),
        ("function List(){", "function List(){ class Row{}"),
        ("function List(){", "function List(){ Row=Other;"),
        ("function List(){", "function List(){ eval('Row=Other');"),
        ("<ul>", "<ul><Row key='extra' other='value'/>"),
        ("<ul>", "<ul><style nonce='a'/>"),
        ("<ul>", "<ul><li key='extra'/>"),
    ] {
        let changed = source.replace(from, to);
        let code = compile(&changed);
        assert!(!code.contains("jsxRows as "), "{changed}: {code}");
    }
    let shadowed = source
        .replace(
            "function List(){",
            "function Host(){} function List(){const Host='style';",
        )
        .replace("<ul>", "<ul><Host nonce='abc'/>");
    assert!(!compile(&shadowed).contains("jsxRows as "));
}

#[test]
fn closed_text_state_uses_direct_bindings_only_for_proven_local_writes() {
    let source = r#"import {mount as show, useState as init} from '@crab-dev/aot-dom';
        function Counter(){const [n,set]=init(0);
          return <div><button className="add" onClick={()=>set(n+1)}>{n}</button><span>{n}</span></div>}
        show(root,<main><Counter/><Counter/></main>)"#;
    for input in [
        source.to_owned(),
        source.replace("set(n+1)", "set(last=>last+1)"),
    ] {
        let code = compile(&input);
        assert!(
            code.contains("jsxText as ")
                && code.contains("mountText as show")
                && code.contains("textState as init")
                && !code.contains("jsx-runtime"),
            "{code}"
        );
        assert!(
            code.contains("children: n") && !code.contains("children: n()"),
            "{code}"
        );
    }
    for (old, new) in [
        ("init(0)", "init(external)"),
        ("init(0)", "init(()=>0)"),
        ("set(n+1)", "set(read(n))"),
        ("set(n+1)", "set({value:n})"),
        ("set(n+1)", "leak(set)"),
        ("()=>set(n+1)", "n=>set(n+1)"),
        ("onClick", "onClickCapture"),
        ("onClick", "onDoubleClick"),
        ("{n}</span>", "{other}</span>"),
        ("{n}</span>", "{n+other}</span>"),
        ("<Counter/>", "<Counter key='first'/>"),
        ("function Counter()", "export function Counter()"),
        ("function Counter()", "function Counter(props)"),
        ("<div>", "<div title={other}>"),
        ("<div>", "<div {...props}>"),
    ] {
        let changed = source.replace(old, new);
        let code = compile(&changed);
        assert!(
            !code.contains("jsxText") && !code.contains("mountText"),
            "{changed}: {code}"
        );
    }
}

#[test]
fn closed_scalar_mounts_require_proven_local_expressions_and_simple_hosts() {
    let source = r#"import {mount as show, useState as init} from '@crab-dev/aot-dom';
        function Counter(){const [n,set]=init(0);
          return <button onClick={()=>set(n+1)}>{n}</button>}
        show(root,<Counter/>)"#;
    for input in [
        source.replace("{n}", "{n+1}"),
        source.replace("<button", "<button data-count={n}"),
        source.replace("<button", "<button disabled={n>=10}"),
        source.replace("<button", "<button title={n?'odd':'even'}"),
    ] {
        let code = compile(&input);
        assert!(
            code.contains("jsxText as ")
                && code.contains("mountDirect as show")
                && code.contains("scalarState as init")
                && code.contains("set(n() + 1)")
                && !code.contains("jsx-runtime"),
            "{input}: {code}"
        );
    }
    let source = source
        .replace("<button", "<button data-count={n} disabled={n>=10}")
        .replace("{n}</button>", "{n+1}</button>");
    let code = compile(&source);
    assert!(code.contains("children: () => n() + 1"), "{code}");
    assert!(
        code.contains("get disabled()") && code.contains("n() >= 10"),
        "{code}"
    );
    assert!(code.contains("get \"data-count\"()"), "{code}");
    assert!(!compile(&code).contains("n()()"));
    for (old, new) in [
        ("n+1}", "n+read()}"),
        ("n+1}", "n+external}"),
        ("n>=10", "config.flag"),
        ("n>=10", "getDisabled(n)"),
        ("data-count={n}", "data-count={()=>set(1)}"),
        ("data-count", "value"),
        ("data-count", "style"),
        ("data-count", "ref"),
        ("set(n+1)", "set(compute(n))"),
        ("onClick", "onClickCapture"),
        ("<button", "<button {...more}"),
        ("<button", "<button key={n}"),
        ("function Counter()", "function Counter(props)"),
        ("function Counter()", "export function Counter()"),
        ("init(0)", "init({})"),
    ] {
        let changed = source.replace(old, new);
        let code = compile(&changed);
        assert!(
            !code.contains("mountScalar")
                && !code.contains("mountDirect")
                && !code.contains("mountMixed")
                && !code.contains("mountText")
                && !code.contains("jsxBasic"),
            "{changed}: {code}"
        );
    }
}

#[test]
fn fixed_string_attributes_keep_closed_mounts_small() {
    let page = r#"import {mount as show} from '@crab-dev/aot-dom';
        show(root,<main id="page" className="hero"><label htmlFor="field" data-id="42">Name</label>
        <p title="Hello" role="status" aria-live="polite">Ready</p></main>)"#;
    let counter = r#"import {mount as show, useState} from '@crab-dev/aot-dom';
        function Counter(){const [n,set]=useState(0);
            return <button className="hero" aria-label="more" onClick={()=>set(advance(n))}>{n}</button>}
        show(root,<Counter/>)"#;
    let code = compile(page);
    assert!(
        code.contains("jsxStaticAttrs as _jsx") && code.contains("mountStatic as show"),
        "{code}"
    );
    let code = compile(counter);
    assert!(
        code.contains("jsxBasicAttrs as _jsx") && code.contains("n()"),
        "{code}"
    );
    let void = compile(
        "import {mount} from '@crab-dev/aot-dom';mount(root,<input id='x'>ignored</input>)",
    );
    assert!(!void.contains("jsxStaticAttrs"), "{void}");
    for source in [page, counter] {
        for replacement in [
            "id={value}",
            "className={getClass()}",
            "disabled",
            "data-id={1}",
            "style='color:red'",
            "ref={ref}",
            "onClick='handler'",
            "{...attrs}",
            "key='x'",
        ] {
            let output = compile(&source.replace("className=\"hero\"", replacement));
            assert!(
                !output.contains("jsxStaticAttrs") && !output.contains("jsxBasicAttrs"),
                "{output}"
            );
        }
    }
}

#[test]
fn closed_controlled_fields_keep_live_values_without_the_row_factory() {
    let app = r#"import { mount, useState } from '@crab-dev/aot-dom'
        function Form() {
            const [text, set] = useState('')
            return <div><input value={text} onInput={e => set(e.currentTarget.value)} />
              <label>{text}</label></div>
        }
        mount(root, <Form />)"#;
    for field in [
        "input value",
        "textarea value",
        "input type='checkbox' checked",
    ] {
        let code = compile(&app.replace("input value", field));
        assert!(
            code.contains("jsxFields as ") && code.contains("text()"),
            "{code}"
        );
    }
    for field in [
        "select value",
        "input ref={ref} value",
        "input key='x' value",
        "input {...extra} value",
        "input style={style} value",
        "input type={kind} value",
    ] {
        let code = compile(&app.replace("input value", field));
        assert!(!code.contains("jsxFields as "), "{code}");
    }
}

#[test]
fn dynamic_or_unproven_mounts_keep_the_general_abi() {
    for body in [
        "mount(app, <p>{value}</p>)",
        "mount(app,<p id={id}/>)",
        "mount(app,<Widget/>)",
        "mount(app,<svg/>)",
        "mount(app,<span key='x'/>)",
        "mount(find(<p/>),<p/>)",
        "log(mount);mount(app,<p/>)",
        "mount(app,<p onClick={f}/>)",
        "mount(app,<p>{other()}</p>)",
    ] {
        let code = compile(&format!("import {{mount}} from '@crab-dev/aot-dom';{body}"));
        assert!(
            !code.contains("jsxStatic") && !code.contains("mountStatic"),
            "{code}"
        );
    }
    let source = "import {mount} from '@crab-dev/aot-dom';mount(root,<p>Hello</p>)";
    let output = transpile_module(
        SourceText::new("dev.tsx", source),
        &TranspileOptions::new(Language::TypeScript).with_jsx(AutomaticJsxOptions::development()),
    )
    .unwrap();
    assert!(!output.code().contains("mountStatic") && output.code().contains("jsxDEV"));
}

#[test]
fn a_delete_with_a_live_key_is_not_deferred_or_replayed() {
    let code = compile(
        r#"import {useState} from "@crab-dev/aot-dom";
        export function Card(){const [x,s]=useState(1);const removed=delete cache[x];return <b>{removed}</b>}"#,
    );
    assert!(code.contains("const removed = delete cache[x()]"), "{code}");
}

#[test]
fn derived_values_named_layout_dependencies_and_rebundling() {
    let code = compile(
        r#"import {useState,useLayoutEffect,useEffect} from '@crab-dev/aot-dom'
    import {format} from './helpers'
    import * as dom from '@crab-dev/aot-dom'
    export function List(){
        const [min,set]=useState(0)
        const deps=[min]
        const price=format(min)
        const data=dom.useSyncExternalStore(subscribe,get)
        const result=price.length+1
        useLayoutEffect(()=>measure(min),deps)
        useEffect(()=>show(min))
        return <p>{price+data.name+result}</p>
    }"#,
    );
    assert!(
        code.contains("price()") && code.contains("data().name") && code.contains("result()"),
        "{code}"
    );
    assert!(code.contains("const deps = () => [min()]"), "{code}");
    let second = compile(&code);
    for name in ["price", "result", "data", "min"] {
        assert!(!second.contains(&format!("{name}()()")), "{second}");
    }
}

#[test]
fn single_returns_and_local_pure_helpers_are_live() {
    let code = compile(
        r#"import {useState} from '@crab-dev/aot-dom'
    function select(rows,min){return rows.filter(n=>{return n>min})}
    const twice=n=>n*2
    export function View({rows}){
        const [min,set]=useState(1)
        const filtered=rows.filter(n=>{ return n>min })
        const picked=select(rows,min)
        const scaled=twice(min)
        return <p>{filtered.length+picked.length+scaled}</p>
    }"#,
    );
    for read in ["filtered().length", "picked().length", "scaled()"] {
        assert!(code.contains(read), "{code}");
    }
}

#[test]
fn equivalent_component_return_forms_share_branch_holders() {
    for body in [
        "return ok?<A/>:<B/>",
        "if(ok){return <A/>}else{return <B/>}",
        "switch(ok){case true:return <A/>;default:return <B/>}",
        "if(!ok)return null;return ok===1?<A/>:<B/>",
    ] {
        let code = compile(&format!(
            "export function View({{ok}}){{const x=init();{body}}}"
        ));
        assert!(
            code.contains("return () =>") && code.matches("??=").count() == 2,
            "{code}"
        );
        assert!(code.find("init()") < code.find("return () =>"), "{code}");
    }
}

#[test]
fn alias_destructuring_retains_custom_hook_fields() {
    let code = compile(
        r#"import {useState} from '@crab-dev/aot-dom'
        function useValue(){const [n,set]=useState(0);return {n,set}}
        export function View(){const model=useValue();const {n:count,set}=model;return <p>{count+1}</p>}"#,
    );
    assert!(
        code.contains(".n + 1") && !code.contains("count + 1"),
        "{code}"
    );
}

#[test]
fn ambiguous_dependency_arrays_require_explicit_readers() {
    for setup in [
        "let deps=[n];",
        "const deps=[n];log(deps);",
        "const deps=[register(n)];",
    ] {
        let source = format!(
            "import {{useLayoutEffect,useState}} from '@crab-dev/aot-dom';function Page(){{const [n,set]=useState(0); {setup}useLayoutEffect(()=>log(n),deps);return <p/>}}"
        );
        let error = transpile_module(
            SourceText::new("view.tsx", &source),
            &TranspileOptions::new(Language::TypeScript)
                .with_jsx(AutomaticJsxOptions::production()),
        )
        .expect_err("ambiguous dependency array");
        assert!(error.to_string().contains("dependency array"), "{error}");
    }
}

#[test]
fn nested_helpers_use_resolved_symbols_and_do_not_replay_side_effects() {
    let code = compile(
        r#"import {useState} from '@crab-dev/aot-dom'
        test('nested',()=>{
            function select(rows,n){return rows.filter(item=>item>n)}
            function logValue(n){ log(n); return n }
            function App({rows}) {
                const [n,set]=useState(0)
                const picked=select(rows,n)
                const initial=logValue(n)
                return <p>{picked.length+initial}</p>
            }
        })"#,
    );
    assert!(
        code.contains("picked().length") && code.contains("const initial = logValue(n())"),
        "{code}"
    );
}

#[test]
fn block_only_collection_preserves_the_shared_computation() {
    let code = compile(
        r#"export function Items({rows,min}){
        const selected=rows.filter(row=>{return row.price>min})
        return <p>{selected.length}/{selected.length}</p>
    }"#,
    );
    assert!(
        code.contains("derive as ") && code.matches("selected().length").count() == 2,
        "{code}"
    );
    let effect = compile(
        r#"export function Items({rows,min}){
        const initial=rows.filter(row=>{log(row);return row.price>min})
        return <p>{initial.length}</p>
    }"#,
    );
    assert!(
        !effect.contains("derive as ") && effect.contains("initial.length"),
        "{effect}"
    );
}

#[test]
fn default_cache_for_component_and_hook_values() {
    let code = compile(
        r#"import {useState} from '@crab-dev/aot-dom'
    import {filterProducts, calculateTotal, formatPrice} from './helpers'
    function Cart({rows}) {
      const [query,set]=useState('')
      const items=filterProducts(rows,query)
      const total=calculateTotal(items)
      const summary={label:formatPrice(total)}
      const pair=[summary,query]
      return <button onClick={()=>report(pair,summary===summary)}>{summary.label}</button>
    }"#,
    );
    assert_eq!(code.matches("_derive(").count(), 4, "{code}");
    assert!(
        code.contains("summary().label") && code.contains("pair()"),
        "{code}"
    );
    let hook = compile(
        r#"import {useState} from '@crab-dev/aot-dom'
      export function useCart(){ const [n,set]=useState(0); const info={n}; return {info,set} }"#,
    );
    assert!(
        hook.contains("derive as ") && hook.contains("info()"),
        "{hook}"
    );
}

#[test]
fn auto_effect_rejects_manual_dependency_lists() {
    for arg in ["[n]", "()=>[n]", "deps", "[...empty]"] {
        let code = format!(
            "import {{useEffect as run}} from '@crab-dev/aot-dom';function Page({{n}}){{run(()=>log(n),{arg});return <p/>}}"
        );
        let error = transpile_module(
            SourceText::new("widget.tsx", &code),
            &TranspileOptions::new(Language::TypeScript)
                .with_jsx(AutomaticJsxOptions::production()),
        )
        .expect_err("manual effect dependencies");
        assert!(error.to_string().contains("useEffect"), "{error}");
    }
}

#[test]
fn mutations_and_async_factories_are_never_cached_as_value_helpers() {
    let code = compile(
        r#"import {useState} from '@crab-dev/aot-dom'
    let calls = 0
    const record = value => { calls++; return value }
    const request = async id => load(id)
    function save(n) { return cache.set('key', n) }
    export function View() {
        const [n, set] = useState(0)
        const a = record(n)
        const b = request(n)
        const c = save(n)
        const d = set(n)
        return <button>{a}</button>
    }"#,
    );
    assert!(!code.contains("derive as "), "{code}");
}

#[test]
fn extracted_views_and_multi_statement_filters_keep_live_inputs() {
    let code = compile(
        r#"export function View({items, query, visible}) {
        const filtered = items.filter(item => { const label = item.name.trim(); return label.includes(query) })
        const children = filtered.map(item => <li key={item.id}>{item.name}</li>)
        const view = visible ? <ul>{children}</ul> : null
        return <div>{view}</div>
    }"#,
    );
    assert_eq!(code.matches("_derive(").count(), 3, "{code}");
}

#[test]
fn effect_only_component_keeps_shared_identity_without_jsx() {
    let code = compile(
        r#"import {useEffect,useState} from '@crab-dev/aot-dom'
    export function Demo() {
      const [min,set] = useState(0)
      const item = {min}
      const list = [item,min]
      useEffect(()=>report(item === list[0]))
      return null
    }"#,
    );
    assert_eq!(code.matches("_derive(").count(), 2, "{code}");
}

#[test]
fn derived_patterns_and_captured_helpers_follow_the_live_owner() {
    let code = compile(
        r#"import {useState} from '@crab-dev/aot-dom'
    export function View() {
        const [n,set]=useState(0)
        const record={n}
        const {n:a}=record
        const [b]=[n]
        const plus=()=>n+1
        const sum=plus()
        return <p>{a}{b}{sum}</p>
    }"#,
    );
    assert!(
        code.contains("().n") && code.contains("()[0]") && code.contains("sum = _derive("),
        "{code}"
    );
}

#[test]
fn both_package_and_relative_hooks_share_values_without_jsx() {
    for source in ["./counter", "@example/counter"] {
        let code = compile(&format!(
            r#"import {{useCounter as counter}} from '{source}';
        export function useModel() {{ const {{n}}=counter(); const info={{n}}; return {{info}} }}"#
        ));
        assert!(
            code.contains("derive as ") && code.contains("info()"),
            "{code}"
        );
    }
    let plain = compile(
        "import {useState} from 'react'; export function useModel(){const [n]=useState(0);const info={n};return {info}}",
    );
    assert!(!plain.contains("@crab-dev"), "{plain}");
}

#[test]
fn hook_inputs_survive_rebundling_without_capturing_unrelated_callbacks() {
    let first = compile(
        r#"import {useState} from '@crab-dev/aot-dom'
        export function useModel(n, scale) { const [initial]=useState(n); const total=n*scale; return {initial,total} }
        export function View({value}) { const {total}=useModel(value,2); return <p>{total}</p> }"#,
    );
    assert!(
        first.contains(".capture(") && first.contains(".invoke("),
        "{first}"
    );
    let second = compile(&first);
    assert_eq!(second.matches(".capture(").count(), 1, "{second}");
    assert_eq!(second.matches(".invoke(").count(), 1, "{second}");
}

#[test]
fn nested_side_effects_cannot_turn_into_repeatable_derivations() {
    let code = compile(
        r#"import {useState} from '@crab-dev/aot-dom'
    function indirect(n) {return acquire(n)}
    function acquire(n) {const ticket = register(n); return n+1}
    function View() {
        const [n,set]=useState(0)
        const a=acquire(n)
        const b=indirect(n)
        const c=service.register(n)
        const d=[n].map(acquire)
        return <p>{a}{b}{c}{d}</p>
    }"#,
    );
    assert!(!code.contains("derive as "), "{code}");
}

#[test]
fn function_expressions_obey_the_same_derivation_rules_as_arrows() {
    let code = compile(
        r#"import {useState} from '@crab-dev/aot-dom'
        const touch=function(x){const resource=service.register(x);return x}
        function Demo() {
            const [n,set]=useState(0)
            const read=function(){return n+1}
            const value=read()
            const snapshot=touch(n)
            const list=[n].map(function(x){return service.register(x)})
            const label=new Intl.NumberFormat('en-US').format(n)
            return <output>{value}{label}{snapshot}{list}</output>
        }"#,
    );
    assert!(
        code.contains("value = _derive(") && code.contains("label = _derive("),
        "{code}"
    );
    assert_eq!(code.matches("_derive(").count(), 2, "{code}");
    let shadow = compile(
        "function Demo({Intl,n}) {const label=new Intl.NumberFormat().format(n); return <output>{label}</output>}",
    );
    assert!(!shadow.contains("derive as "), "{shadow}");
}

#[test]
fn writing_rest_properties_keeps_one_native_object_and_respects_shadowing() {
    for mutation in ["rest.open=label", "rest.count++", "delete rest.hidden"] {
        let code = compile(&format!(
            "export function Demo(input){{const {{label,...rest}}=input; {mutation}; return <p {{...rest}}/>}}"
        ));
        assert!(
            code.contains("...rest") && code.contains("= input;"),
            "{code}"
        );
    }
    let code = compile(
        "export function Demo(input){const {label,...rest}=input;function update(rest){rest.open=1}return <p>{label}{rest.title}</p>}",
    );
    assert!(code.contains("().label"), "{code}");
}

#[test]
fn hook_composite_fields_cache_inside_each_instance_and_survive_rebundling() {
    for body in [
        "return {info:{value}, list:[value], set}",
        "return [{value},[value],set]",
        "const result={info:{value},list:[value],set};return result",
        "const result=[{value},[value],set];return result",
    ] {
        let source = format!(
            "import {{useState}} from '@crab-dev/aot-dom';export function useData(){{const [value,set]=useState(1); {body} }}"
        );
        let code = compile(&source);
        assert_eq!(code.matches("_derive(").count(), 2, "{code}");
        assert!(!code.contains("return result()"), "{code}");
        let again = compile(&code);
        assert_eq!(again.matches("_derive(").count(), 2, "{again}");
        assert!(!again.contains("value()()"), "{again}");
    }
}

#[test]
fn hook_fields_do_not_defer_effectful_calls_or_capture_ordinary_component_returns() {
    let code = compile(
        r#"import {useState} from '@crab-dev/aot-dom'
    function useForm() {const [n,set]=useState(0);return [service.register(n),{n},set]}
    function View({n}){const result={n}; return result}"#,
    );
    assert!(
        code.contains("service.register(n())") && !code.contains("=> service.register"),
        "{code}"
    );
    assert!(code.contains("return result()"), "{code}");
    assert_eq!(code.matches("_derive(").count(), 2, "{code}");
}

#[test]
fn literal_host_defaults_fold_before_live_bindings_only_when_proven_safe() {
    let source = r#"import {useState} from '@crab-dev/aot-dom'
    export function App() {
        const [label] = useState('live')
        return <span {...{id: 'row', title: 'covered'}} title={label}>{label}</span>
    }"#;
    let code = compile(source);
    assert!(
        !code.contains("mergeProps") && !code.contains("covered"),
        "{code}"
    );
    assert!(code.contains("row") && code.contains("label"), "{code}");
    let dev = transpile_module(
        SourceText::new("app.tsx", source),
        &TranspileOptions::new(Language::TypeScript).with_jsx(AutomaticJsxOptions::development()),
    )
    .unwrap();
    assert!(dev.code().contains("mergeProps"));
    for element in [
        "<Widget {...{title:'x'}} />",
        "<span {...defaults} />",
        "<span {...{[name]:'x'}} />",
        "<span {...{get title(){return this.id}}} title='x' />",
        "<span {...{title:log()}} title='x' />",
        "<span {...{className:'x'}} class='y' />",
        "<span {...{title:'x'}} {...other} />",
        "<span {...{__proto__: other}} />",
    ] {
        let code = compile(&format!("export function App(){{return {element}}}"));
        assert!(code.contains("mergeProps"), "{element}: {code}");
    }
}

#[test]
fn host_spreads_preserve_winning_keys_and_explicit_bindings() {
    let source = r#"import { mount, useState } from '@crab-dev/aot-dom'
    function App() {
        const [count, set] = useState(0)
        return <button id="old-id" {...{ "id": "save", "data-kind": "old-kind", role: "button" }}
            data-kind="save" {...{ "aria-label": "Save", title: "old-title" }}
            title={count} onClick={() => set(count + 1)}>{count}</button>
    }
    mount(document.getElementById("root"), <App />)"#;
    let code = compile(source);
    assert!(code.contains("@crab-dev/aot-dom/static"), "{code}");
    for discarded in ["mergeProps", "old-id", "old-kind", "old-title"] {
        assert!(!code.contains(discarded), "{code}");
    }
    for retained in ["aria-label", "data-kind", "onclick", "save", "role"] {
        assert!(code.contains(retained), "{code}");
    }
    // Explicit expressions are evaluated in order, including those before
    // the first spread. Only the shadowed string literal can disappear.
    let ordered = compile(
        r#"export function view() {
        return <div title={first()} {...{id:"old", "data-tag":"tag"}} role={second()} {...{id:"last"}} />
    }"#,
    );
    assert!(
        !ordered.contains("mergeProps") && !ordered.contains("old"),
        "{ordered}"
    );
    let mut rest = ordered.as_str();
    for token in ["first()", "data-tag", "second()", "last"] {
        assert_eq!(ordered.matches(token).count(), 1, "{ordered}");
        rest = rest.split_once(token).expect("source order").1;
    }
    let segment = (0..100)
        .map(|n| format!("'data-k{n}':'a',"))
        .collect::<String>();
    let code = compile(&format!(
        "export const node = <div role='row' {{...{{{segment}}}}} data-k99='tail'/>"
    ));
    assert!(
        !code.contains("mergeProps") && code.contains("tail"),
        "{code}"
    );
    assert_eq!(code.matches("data-k99").count(), 1, "{code}");
}

#[test]
fn mixed_host_spreads_bail_out_without_losing_effects() {
    for element in [
        "<div title={effect()} {...{title:'last'}} />",
        "<div {...{id:'x'}} title={effect()} {...{'title':'last'}} />",
        "<div {...{id:'x'}} {...{get title(){return this.id}}} />",
        "<div {...{id:'x'}} {...{[name]:'last'}} />",
        "<div {...{title:'a',id:'b','title':'c'}} />",
        "<div {...{'data-x':'x'}} {...other} />",
        "<div {...{className:'x'}} class='other' />",
        "<div {...{title:'x'}} ref={callback} />",
        "<Widget {...{'data-x':'x'}} {...{id:'y'}} />",
    ] {
        let code = compile(&format!("export function App(){{return {element}}}"));
        assert!(code.contains("mergeProps"), "{element}: {code}");
        assert_eq!(
            code.matches("effect()").count(),
            element.matches("effect()").count(),
            "{code}"
        );
    }
}

#[test]
fn scalar_mount_marks_only_stable_dom_inputs() {
    let source = r#"import {mount as show, useState as init} from '@crab-dev/aot-dom';
        function Counter() {
            const [a, setA] = init(1), [b, setB] = init(2)
            return <button title={a+b} onClick={()=>setA(a ? b : a)}>{a+a+b}</button>
        }
        show(root,<Counter/>)"#;
    for (expression, fixed) in [
        ("a+a+b", true),
        ("a ? 'yes' : 'no'", true),
        ("a ? b+1 : b-1", true),
        ("(a ? a : b) + b", true),
        ("a ? a : b", false),
        ("a ? b ? a : 0 : 0", false),
    ] {
        let code = compile(&source.replace("a+a+b", expression));
        let helper = if fixed {
            "mountDirect as show"
        } else {
            "mountMixed as show"
        };
        assert!(code.contains(helper), "{code}");
    }
    let code = compile(&source.replace("title={a+b}", "title={a ? b : 0}"));
    assert!(code.contains("mountMixed as show"), "{code}");
    let switching = compile(
        &source
            .replace("title={a+b}", "")
            .replace("a+a+b", "a ? a : b"),
    );
    assert!(
        switching.contains("mountMixed as show") && switching.contains(", [0])"),
        "{switching}"
    );
    // Per-component plans must distinguish signals with the same local names.
    let nested = source.replace(
        "show(root,<Counter/>)",
        r#"
        function Other() {
            const [a, setA] = init(1), [b, setB] = init(2)
            return <span>{a ? b : 0}</span>
        }
        show(root,<div><Other/><Counter/></div>)"#,
    );
    let code = compile(&nested);
    assert!(code.contains(", [0, 12, 2, 3, 13, 2, 3])"), "{code}");
}

#[test]
fn mixed_bindings_follow_render_order_per_component_instance() {
    let source = r#"import {mount, useState} from '@crab-dev/aot-dom'
    function Pair() {
        const [a, setA] = useState(0), [b, setB] = useState(2)
        return <div title={a ? b : 0}><button onClick={()=>setA(a+1)} title={a+b}>
            {1+2}{a ? b : 0}/{b}
        </button></div>
    }
    mount(root, <main id="root"><Pair/><Pair/></main>)"#;
    let code = compile(source);
    // Per instance: conditional text, direct text, button title, div title.
    // Literal children and listeners have no binding. The root id is last.
    assert!(
        code.contains(", [0, 8, 1, 13, 0, 1, 1, 0, 8, 3, 13, 2, 3, 1, 5])"),
        "{code}"
    );
    for changed in [
        source.replace("title={a+b}", "title={a+b} title={a ? b : 0}"),
        source.replace("{1+2}", "<Pair/>"),
        source.replace("<Pair/><Pair/>", &"<Pair/>".repeat(1024)),
    ] {
        let code = compile(&changed);
        assert!(
            code.contains("mountScalar as mount")
                && !code.contains(", false,")
                && !code.contains(", true);"),
            "{code}"
        );
    }
}

#[test]
fn direct_subscriptions_deduplicate_and_offset_component_local_sources() {
    let source = r#"import {mount, useState as state} from '@crab-dev/aot-dom'
    function Child() {
        const [n, set] = state(2)
        return <span title={n+n}>{n}</span>
    }
    function Parent() {
        const [a, setA] = state(0), [b, setB] = state(3)
        return <div title={b+a+a}><Child/>{a ? b : a}<Child/></div>
    }
    mount(root, <Parent/>)"#;
    let code = compile(source);
    assert!(
        code.contains(", [8, 2, 9, 2, 0, 8, 3, 9, 3, 13, 0, 1]"),
        "{code}"
    );
    let fixed = compile(&source.replace("a ? b : a", "a ? b : b + 1"));
    assert!(
        fixed.contains(", [8, 2, 9, 2, 12, 0, 1, 8, 3, 9, 3, 13, 0, 1]"),
        "{fixed}"
    );
}

#[test]
fn scalar_dom_instructions_encode_writers_and_inline_inputs() {
    let code = compile(
        r#"import {mount, useState} from '@crab-dev/aot-dom'
        function App() {
            const [a, setA] = useState(0), [b, setB] = useState(1)
            return <button className="btn" disabled={a>b} aria-label={a} data-x={b} title={a?b:0}>{b+b}</button>
        }
        mount(root, <App/>)"#,
    );
    // Text, constant class, disabled, two string attributes, switching title.
    assert!(code.contains("mountMixed as mount"), "{code}");
    assert!(
        code.contains(", [8, 1, 5, 14, 0, 1, 11, 0, 11, 1, 1])"),
        "{code}"
    );
}

#[test]
fn closed_host_keys_are_canonical_before_dom_creation() {
    let src = r#"import {mount, useState} from '@crab-dev/aot-dom'
    function App() {
        const [n, set] = useState(0)
        return <label className="row" htmlFor={n} onKeyDown={()=>set(1)} onKeydown={()=>set(2)}>{n+1}</label>
    }
    mount(root,<App/>)"#;
    let code = compile(src);
    assert!(code.contains("mountDirect as mount"), "{code}");
    assert!(
        code.contains("class: ") && code.contains("get for()"),
        "{code}"
    );
    assert_eq!(code.matches("onkeydown:").count(), 2, "{code}");
    let ordinary = compile(&src.replace("function App", "export function App"));
    assert!(
        ordinary.contains("className")
            && ordinary.contains("htmlFor")
            && ordinary.contains("onKeyDown"),
        "{ordinary}"
    );
}

#[test]
fn closed_templates_share_structure_and_address_nodes_without_jsx_objects() {
    let input = r#"import {mount, useState} from '@crab-dev/aot-dom'
    function Card() {
        const [n, set] = useState(0)
        return <article className="card"><header>Count</header><div><button onClick={()=>set(n+1)} data-x={n}>{n+1}</button></div><footer>{n}</footer></article>
    }
    mount(root, <main><Card/><Card/></main>)"#;
    let code = compile(input);
    assert!(
        code.contains("domTemplate as ") && !code.contains("jsxText"),
        "{code}"
    );
    assert_eq!(code.matches("\"article\"").count(), 1, "{code}");
    assert!(
        !code.contains("children:") && !code.contains("get \"data-x\""),
        "{code}"
    );
    assert!(code.contains("() => n() + 1"), "{code}");
    // Block 1 is called twice from the same parent. Static class writes
    // must not consume a subscription, even in the second instance.
    assert!(code.contains(r#"[0, 0, "main", 1, 1, 1, 1]"#), "{code}");
    assert!(
        code.contains(r#"4, "@", "click", 4, ":", "data-x""#),
        "{code}"
    );
    assert!(
        code.contains(", [8, 0, 11, 0, 8, 0, 8, 1, 11, 1, 8, 1])"),
        "{code}"
    );
    let single = input.replace("<Card/><Card/>", "<Card/>");
    assert!(compile(&single).contains("domTemplate as "));
    assert!(!compile(&single.replace("<footer>{n}</footer>", "")).contains("domTemplate"));
    for changed in [
        input.replace("data-x={n}", "title={n} title={n+1}"),
        input.replace("data-x={n}", "ref={n}"),
        input.replace("data-x={n}", "onclick={()=>set(2)}"),
        input.replace("{n+1}", "{external(n)}"),
    ] {
        assert!(!compile(&changed).contains("domTemplate"));
    }
}
