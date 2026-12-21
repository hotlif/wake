use std::process::Command;
use wake_compiler::{
    AutomaticJsxOptions, Language, SourceText, TranspileOptions, transpile_module,
};

// Observe the factory arguments independently of DOM reconciliation.
fn check(source: &str, probe: &str, expected: &str, holders: usize) {
    for jsx in [
        AutomaticJsxOptions::production(),
        AutomaticJsxOptions::development(),
    ] {
        let output = transpile_module(
            SourceText::new("branch.tsx", source),
            &TranspileOptions::new(Language::TypeScript).with_jsx(jsx),
        )
        .expect("AOT DOM output");
        let code = output.code();
        assert_eq!(code.matches("??=").count(), holders, "{code}");
        if Command::new("node").arg("--version").output().is_err() {
            continue;
        }
        let runtime = "data:text/javascript,export function jsx(type,props,key){return {props,key}};export {jsx as jsxs,jsx as jsxDEV,jsx as jsxRows,jsx as jsxHtml,jsx as jsxBasic,jsx as jsxBasicAttrs}";
        let module = code
            .replace("@crab-dev/aot-dom/jsx-runtime", runtime)
            .replace("@crab-dev/aot-dom/jsx-dev-runtime", runtime);
        let result = Command::new("node")
            .args(["--input-type=module", "-e", &format!("{module}\n{probe}")])
            .output()
            .expect("execute compiled JSX");
        assert!(
            result.status.success(),
            "{code}\n{}",
            String::from_utf8_lossy(&result.stderr)
        );
        assert_eq!(String::from_utf8_lossy(&result.stdout), expected, "{code}");
    }
}

#[test]
fn only_stable_branches_keep_a_factory_holder() {
    check(
        r#"export function View({visible, id}) {
          if (visible) return <button key={id}/>
          return <span key="static"/>
        }"#,
        r#"let reads = 0, id = 1;
        const props = {visible:false, get id(){ reads++; return id }};
        const read = View(props);
        const first = read();
        props.visible = true;
        const one = read();
        id = 2;
        const two = read();
        props.visible = false;
        process.stdout.write(JSON.stringify([one.key, two.key, first === read(), reads]))"#,
        "[1,2,true,2]",
        1,
    );
}

#[test]
fn live_keys_create_their_own_read_even_with_a_static_guard() {
    check(
        r#"export function Direct({id}) { return <button key={id}/> }
        export const Short = ({id}) => <button key={id}/>
        export const Choice = ({id}) => true ? <button key={id}/> : null
        export function Logic({id}) { return true && <button key={id}/> }
        export const Fallback = ({id}) => false || <button key={id}/>"#,
        r#"process.stdout.write(JSON.stringify([Direct, Short, Choice, Logic, Fallback].map(View => {
          const props = {id:1}, read = View(props);
          const first = read().key;
          props.id = 2;
          return [first, read().key]
        })))"#,
        "[[1,2],[1,2],[1,2],[1,2],[1,2]]",
        0,
    );
}

#[test]
fn nested_key_reads_stay_with_the_child_instead_of_remounting_its_parent() {
    check(
        r#"export const Direct = ({id}) => <section><b key={id}/></section>
        export const Logic = ({id}) => <section>{true && <b key={id}/>}</section>
        export const Siblings = ({id}) => <section><b key={id}/><i title={id}/></section>"#,
        r#"process.stdout.write(JSON.stringify([Direct, Logic, Siblings].map(View => {
          const props = {id:1}, parent = View(props);
          const children = parent.props.children;
          const read = Array.isArray(children) ? children[0] : children;
          const one = read().key;
          props.id = 2;
          return [one, read().key]
        })))"#,
        "[[1,2],[1,2],[1,2]]",
        0,
    );
}

#[test]
fn repeated_identity_reads_do_not_rebuild_event_factories() {
    check(
        r#"const calls = []
        function factory(value) { calls.push(value); return () => value }
        export const Direct = ({id, n}) => <button key={id} onClick={factory(n)}/>
        export function Branch({id, n}) {
            return n >= 0 ? <button key={id} onClick={factory(n)}/> : null
        }
        export const Child = ({id, n}) => <main><button key={id} onClick={factory(n)}/></main>
        export const Nested = ({id, n}) =>
            <main>{n >= 0 && <button key={id} onClick={factory(n)}/>}</main>"#,
        r#"for (const View of [Direct, Branch, Child, Nested]) {
          let reads = 0, id = 1;
          const props = {get id() { reads++; return id }, n:0};
          const get = () => {
            const output = View(props);
            return typeof output === 'function' ? output : output.props.children
          };
          const read = get();
          const one = read();
          props.n++;
          if (read() !== one || one.props.onClick() !== 0) throw Error('same key rebuilt');
          const other = get();
          if (other() === one) throw Error('shared across instances');
          id = 2;
          props.n++;
          if (read().props.onClick() !== 2) throw Error('new key kept old callback');
          id = 1;
          props.n++;
          if (read().props.onClick() !== 3) throw Error('kept historical key');
          if (reads !== 5) throw Error('expected one key read per pass, got '+reads)
        }
        process.stdout.write(JSON.stringify(calls))"#,
        "[0,1,2,3,0,1,2,3,0,1,2,3,0,1,2,3]",
        0,
    );
}

#[test]
fn key_cache_matches_map_equality_and_skips_explicit_readers() {
    check(
        r#"export const View = ({id}) => <button key={id}/>
        export const Explicit = ({id}) => () => <button key={id}/>
        export const List = ({id}) => <main>{[0,1].map(x => <b key={x + id}/>)}</main>"#,
        r#"const props = {id:NaN}, read = View(props), explicit = Explicit(props);
        const nan = read() === read();
        props.id = -0;
        const zero = read();
        props.id = 0;
        const list = List(props).props.children;
        process.stdout.write(JSON.stringify([
          nan, zero === read(), explicit() !== explicit(), list()[0] !== list()[0]
        ]))"#,
        "[true,true,true,true]",
        0,
    );
}

#[test]
fn mapped_identity_reads_follow_the_list_but_row_properties_do_not() {
    let source = r#"const rows = [1, 2]
        export function Rows({id}) {
            const keyed = rows.map(x => <b key={x + id}/>)
            const fixed = rows.map(x => <b key={x} title={id}/>)
            return <main>{rows.map(x => <b key={x + id}/>)}{keyed}{fixed}</main>
        }"#;
    let output = transpile_module(
        SourceText::new("branch.tsx", source),
        &TranspileOptions::new(Language::TypeScript).with_jsx(AutomaticJsxOptions::production()),
    )
    .expect("AOT DOM output");
    let code = output.code();
    assert!(code.contains("keyed = _derive("), "{code}");
    assert!(code.contains("children: [() => rows.map("), "{code}");
    assert!(code.contains("fixed = rows.map("), "{code}");
}
