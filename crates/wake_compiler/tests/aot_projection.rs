use std::process::Command;
use wake_compiler::{
    AutomaticJsxOptions, Language, SourceText, TranspileOptions, transpile_module,
};

fn compile(source: &str) -> String {
    transpile_module(
        SourceText::new("projection.tsx", source),
        &TranspileOptions::new(Language::TypeScript).with_jsx(AutomaticJsxOptions::production()),
    )
    .expect("AOT DOM output")
    .code()
    .to_string()
}

// The side-effect import enables the component transform. The probes use no
// runtime APIs, so execute the lowered code as a strict module with an empty import.
fn check_module(source: &str, expected: &str) {
    let code = compile(&format!("import '@crab-dev/aot-dom';\n{source}"));
    if Command::new("node").arg("--version").output().is_err() {
        return;
    }
    let script = code.replace("@crab-dev/aot-dom", "data:text/javascript,");
    let result = Command::new("node")
        .args(["--input-type=module", "-e", &script])
        .output()
        .expect("execute generated module");
    assert!(
        result.status.success(),
        "{code}\n{}",
        String::from_utf8_lossy(&result.stderr)
    );
    assert_eq!(String::from_utf8_lossy(&result.stdout), expected, "{code}");
}

#[test]
fn writable_parameter_fields_keep_their_native_bindings() {
    check_module(
        r#"function Page({x, title: label = 'first', ...rest}) {
            x = x || 1;
            const update = () => { label += '!'; ++x };
            update();
            return [x, label, rest.id]
        }
        const record = {x:0, id:'kept'};
        process.stdout.write(JSON.stringify([Page(record), record.x]))"#,
        r#"[[2,"first!","kept"],0]"#,
    );
}

#[test]
fn writes_to_hook_inputs_fall_back_per_pattern() {
    let code = compile(
        r#"import '@crab-dev/aot-dom'
        export function useData({field: id}, [item], {other}) {
            [id] = [2]
            item++
            return [id, item, other]
        }"#,
    );
    assert!(
        code.contains("field: id") && code.contains("[item]") && code.contains(".other"),
        "{code}"
    );
}

#[test]
fn parameter_initialization_of_a_body_var_is_preserved() {
    check_module(
        r#"function Page({label='fallback'}) {
            var label;
            return label;
        }
        process.stdout.write(JSON.stringify([Page({}), Page({label:'value'})]))"#,
        r#"["fallback","value"]"#,
    );
}

#[test]
fn rest_writes_survive_across_reads_including_expression_bodied_components() {
    check_module(
        r#"function Page({label, ...rest}) {
            rest.id = label;
            rest.count++;
            delete rest.hidden;
            return [rest.id, rest.count, 'hidden' in rest]
        }
        const Edit = ({label, ...rest}) => (rest.id = label, rest.id);
        const input = {label:'new', id:'old', hidden:true, count:1};
        process.stdout.write(JSON.stringify([Page(input), Edit(input), input.id]))"#,
        r#"[["new",2,false],"new","old"]"#,
    );
}

#[test]
fn rest_writes_in_patterns_and_loop_targets_keep_the_same_object() {
    check_module(
        r#"function Assign({...rest}) {
            ({id: [rest.id]} = {id:[1]});
            return rest.id
        }
        function Loop({...rest}) {
            for (rest.id of [2]) {}
            return rest.id
        }
        process.stdout.write(JSON.stringify([Assign({id:0}), Loop({id:0})]))"#,
        "[1,2]",
    );
}

#[test]
fn projected_callbacks_remain_free_calls_but_object_methods_keep_their_receiver() {
    check_module(
        r#"function Child({fn}) { return fn() }
        function Page({onSave: save, missing, object}) {
            return () => [save(), save?.(), save`tag`, missing?.(++reads),
                          object.method(), object.method?.(), save.call(object), Child({fn:save})]
        }
        let reads = 0;
        function callback() { return this === undefined ? 'free' : this.name }
        const object = { name: 'method', method: callback };
        const input = { name: 'wrong', get onSave() { ++reads; return callback }, object };
        process.stdout.write(JSON.stringify([Page(input)(), reads]))"#,
        r#"[["free","free","free",null,"method","method","method","free"],5]"#,
    );
}

#[test]
fn indexed_hook_callbacks_do_not_receive_the_returned_tuple() {
    check_module(
        r#"function callback() { return this === undefined }
        function useCommands() { return [callback] }
        function Button() {
            const [save] = useCommands();
            return () => [save(), save?.()]
        }
        process.stdout.write(JSON.stringify(Button()()))"#,
        "[true,true]",
    );
}

#[test]
fn unrelated_writes_do_not_block_live_fields_on_an_outer_binding() {
    let code = compile(
        r#"export function Page({title,...rest}) {
            function shadow(title, rest) { ++title; rest.id = title }
            return <button onClick={() => shadow(0,{})}>{title}{rest.id}</button>
        }"#,
    );
    assert!(code.contains("__aot0.title"), "{code}");
}
