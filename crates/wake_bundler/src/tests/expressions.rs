use super::*;

#[test]
fn complex_member_assignments_preserve_evaluation_order() {
    let fs = Arc::new(MemoryFileSystem::from_files([(
        "src/index.js",
        r#"
        const log=[];
        let backing=2;
        const target={
          get value(){log.push("get");return backing},
          set value(v){log.push("set:"+v);backing=v}
        };
        function object(){log.push("object");return target}
        function key(){log.push("key");return "value"}
        object()[key()] **= (log.push("rhs-exp"),3);
        object()[key()] ||= (log.push("rhs-or"),9);
        backing=0;
        object()[key()] ||= (log.push("rhs-or2"),5);
        backing=null;
        object()[key()] ??= (log.push("rhs-null"),7);
        export default JSON.stringify({backing,log});
        "#,
    )]));
    let mut bundler = IncrementalBundler::new(fs);
    bundler.set_target_env(wake_ecma_transform::TargetEnv::new(vec![
        wake_ecma_transform::BrowserTarget::new("chrome", "49"),
    ]));
    let out = bundler.build(Path::new("src/index.js"));
    assert!(!out.has_errors(), "{:?}", out.diagnostics);
    assert!(!out.bundle.contains("**="), "{}", out.bundle);
    assert!(!out.bundle.contains("||="), "{}", out.bundle);
    assert!(!out.bundle.contains("??="), "{}", out.bundle);
    assert!(out.bundle.contains("Math.pow"), "{}", out.bundle);

    if !node_available() {
        return;
    }
    let dir = std::env::temp_dir().join("wake_transform_member_assignment");
    let _ = std::fs::create_dir_all(&dir);
    let path = dir.join("bundle.js");
    std::fs::write(
        &path,
        format!("{}\nconsole.log(module.exports.default);", out.bundle),
    )
    .unwrap();
    let output = std::process::Command::new("node")
        .arg(&path)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let stdout = String::from_utf8_lossy(&output.stdout);
    let expected = r#"{"backing":7,"log":["object","key","get","rhs-exp","set:8","object","key","get","object","key","get","rhs-or2","set:5","object","key","get","rhs-null","set:7"]}"#;
    assert_eq!(stdout.trim(), expected);
}

#[test]
fn chrome_40_member_assignments_use_execution_scope_temporaries() {
    let fs = Arc::new(MemoryFileSystem::from_files([(
        "src/index.js",
        r#"
        "use strict";
        const log=[];
        const results=[];
        let backing=2;
        let current;
        const second={set value(v){log.push("set:second:"+v)}};
        const first={
          get value(){log.push("get:first");current=second;return backing},
          set value(v){log.push("set:first:"+v);backing=v}
        };
        const key={
          [Symbol.toPrimitive](hint){log.push("key:"+hint);return "value"}
        };
        current=first;
        results.push(current[key] **= (log.push("rhs:exp"),3));
        current=first;backing=0;
        results.push(current[key] &&= (log.push("rhs:and"),4));
        current=first;backing=0;
        results.push(current[key] ||= (log.push("rhs:or"),5));
        current=first;backing=null;
        results.push(current[key] ??= (log.push("rhs:null"),7));
        function normal(box){return box.value ||= 9}
        const holder={method(box){return box.value &&= 10}};
        const arrow=box=>{return box.value ??= 11};
        normal({value:1});holder.method({value:1});arrow({value:null});
        export default JSON.stringify({backing,results,log});
        "#,
    )]));
    let mut bundler = IncrementalBundler::new(fs);
    bundler.set_target_env(wake_ecma_transform::TargetEnv::new(vec![
        wake_ecma_transform::BrowserTarget::new("chrome", "40"),
    ]));
    let out = bundler.build(Path::new("src/index.js"));
    assert!(!out.has_errors(), "{:?}", out.diagnostics);
    assert!(!out.bundle.contains("**="), "{}", out.bundle);
    assert!(!out.bundle.contains("&&="), "{}", out.bundle);
    assert!(!out.bundle.contains("||="), "{}", out.bundle);
    assert!(!out.bundle.contains("??="), "{}", out.bundle);
    assert!(!out.bundle.contains("=>"), "{}", out.bundle);
    assert!(out.bundle.contains("Math.pow"), "{}", out.bundle);
    assert!(
        out.bundle.matches("var __wake_t").count() >= 4,
        "Program, function, method and arrow must own their temporaries: {}",
        out.bundle
    );
    let directive = out.bundle.find("\"use strict\"").unwrap();
    let first_temp = out.bundle.find("var __wake_t").unwrap();
    assert!(directive < first_temp, "{}", out.bundle);

    if !node_available() {
        return;
    }
    let dir = std::env::temp_dir().join("wake_scoped_member_assignment_chrome40");
    let _ = std::fs::create_dir_all(&dir);
    let path = dir.join("bundle.js");
    std::fs::write(
        &path,
        format!("{}\nconsole.log(module.exports.default);", out.bundle),
    )
    .unwrap();
    let output = std::process::Command::new("node")
        .arg(&path)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let expected = r#"{"backing":7,"results":[8,0,5,7],"log":["key:string","get:first","rhs:exp","set:first:8","key:string","get:first","key:string","get:first","rhs:or","set:first:5","key:string","get:first","rhs:null","set:first:7"]}"#;
    assert_eq!(String::from_utf8_lossy(&output.stdout).trim(), expected);
}

#[test]
fn scoped_member_assignments_preserve_super_private_await_and_yield() {
    let fs = Arc::new(MemoryFileSystem::from_files([(
        "src/index.js",
        r#"
        const log=[];
        const key={
          [Symbol.toPrimitive](hint){log.push("key:"+hint);return "value"}
        };
        const proto={
          get value(){log.push("super-get:"+this.name);return this._value},
          set value(v){log.push("super-set:"+v+":"+this.name);this._value=v}
        };
        const child={
          __proto__:proto,name:"child",_value:null,
          run(){return super[key] ??= (log.push("super-rhs"),4)}
        };
        class Box{
          #value=null;
          update(){return this.#value ??= 5}
        }
        async function asyncUpdate(object){
          return object.value ??= await Promise.resolve(6)
        }
        function* generatorUpdate(object){
          return object.value ??= yield 7
        }
        const superValue=child.run();
        const box=new Box();
        const privateFirst=box.update();
        const privateSecond=box.update();
        const generatorObject={value:null};
        const iterator=generatorUpdate(generatorObject);
        const first=iterator.next();
        const second=iterator.next(8);
        const asyncObject={value:null};
        export default asyncUpdate(asyncObject).then(function(asyncValue){
          return JSON.stringify({
            superValue,childValue:child._value,privateFirst,privateSecond,
            yielded:[first.value,first.done,second.value,second.done],
            generatorValue:generatorObject.value,asyncValue,asyncValueOnObject:asyncObject.value,log
          })
        });
        "#,
    )]));
    let mut bundler = IncrementalBundler::new(fs);
    bundler.set_target_env(wake_ecma_transform::TargetEnv::new(vec![
        wake_ecma_transform::BrowserTarget::new("chrome", "80"),
    ]));
    let out = bundler.build(Path::new("src/index.js"));
    assert!(!out.has_errors(), "{:?}", out.diagnostics);
    assert!(!out.bundle.contains("??="), "{}", out.bundle);
    assert!(
        !out.bundle.contains("=>"),
        "member lowering must not synthesize arrows: {}",
        out.bundle
    );
    assert!(out.bundle.contains(".#value"), "{}", out.bundle);
    assert!(
        out.bundle.contains("await Promise.resolve(6)"),
        "{}",
        out.bundle
    );
    assert!(out.bundle.contains("yield 7"), "{}", out.bundle);
    assert!(out.bundle.contains("super["), "{}", out.bundle);
    assert!(out.bundle.contains("var __wake_t"), "{}", out.bundle);

    if !node_available() {
        return;
    }
    let dir = std::env::temp_dir().join("wake_scoped_member_assignment_contexts");
    let _ = std::fs::create_dir_all(&dir);
    let path = dir.join("bundle.js");
    std::fs::write(
        &path,
        format!(
            "{}\nPromise.resolve(module.exports.default).then(function(value){{console.log(value)}},function(error){{console.error(error);process.exitCode=1}});",
            out.bundle
        ),
    )
    .unwrap();
    let output = std::process::Command::new("node")
        .arg(&path)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let expected = r#"{"superValue":4,"childValue":4,"privateFirst":5,"privateSecond":5,"yielded":[7,false,8,true],"generatorValue":8,"asyncValue":6,"asyncValueOnObject":6,"log":["key:string","super-get:child","super-rhs","super-set:4:child"]}"#;
    assert_eq!(String::from_utf8_lossy(&output.stdout).trim(), expected);
}

#[test]
fn member_assignment_scoped_temps_are_gated_and_do_not_leak_from_cover_regions() {
    let modern_fs = Arc::new(MemoryFileSystem::from_files([(
        "src/index.js",
        "const box={value:null};box.value ??= 1;export default box.value;",
    )]));
    let mut modern = IncrementalBundler::new(modern_fs);
    modern.set_target_env(wake_ecma_transform::TargetEnv::new(vec![
        wake_ecma_transform::BrowserTarget::new("chrome", "120"),
    ]));
    let modern_out = modern.build(Path::new("src/index.js"));
    assert!(!modern_out.has_errors(), "{:?}", modern_out.diagnostics);
    assert!(modern_out.bundle.contains("??="), "{}", modern_out.bundle);
    assert!(
        !modern_out.bundle.contains("__wake_t"),
        "{}",
        modern_out.bundle
    );

    let conservative_fs = Arc::new(MemoryFileSystem::from_files([(
        "src/index.js",
        "const box={value:null};const covered=(box.value ??= 1);export {covered,box};",
    )]));
    let mut conservative = IncrementalBundler::new(conservative_fs);
    conservative.set_target_env(wake_ecma_transform::TargetEnv::new(vec![
        wake_ecma_transform::BrowserTarget::new("chrome", "40"),
    ]));
    let conservative_out = conservative.build(Path::new("src/index.js"));
    assert!(
        !conservative_out.has_errors(),
        "{:?}",
        conservative_out.diagnostics
    );
    assert!(
        conservative_out.bundle.contains("??="),
        "cover grammar has no safe temp scope and must preserve syntax: {}",
        conservative_out.bundle
    );
    assert!(
        !conservative_out.bundle.contains("var __wake_t"),
        "a failed cover transform must not register a Program temp: {}",
        conservative_out.bundle
    );
}

#[test]
fn arrow_functions_lower_and_preserve_lexical_this() {
    let fs = Arc::new(MemoryFileSystem::from_files([(
        "src/index.js",
        r#"
        const add=(a,b)=>a+b;
        const obj={x:4,method(){const read=()=>this.x;return read()}};
        export default add(obj.method(),3);
        "#,
    )]));
    let mut bundler = IncrementalBundler::new(fs);
    bundler.set_target_env(wake_ecma_transform::TargetEnv::new(vec![
        wake_ecma_transform::BrowserTarget::new("chrome", "40"),
    ]));
    let out = bundler.build(Path::new("src/index.js"));
    assert!(!out.has_errors(), "{:?}", out.diagnostics);
    assert!(!out.bundle.contains("=>"), "{}", out.bundle);
    assert!(out.bundle.contains(".bind(this)"), "{}", out.bundle);

    if !node_available() {
        return;
    }
    let dir = std::env::temp_dir().join("wake_transform_arrow");
    let _ = std::fs::create_dir_all(&dir);
    let path = dir.join("bundle.js");
    std::fs::write(
        &path,
        format!("{}\nconsole.log(module.exports.default);", out.bundle),
    )
    .unwrap();
    let output = std::process::Command::new("node")
        .arg(&path)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(String::from_utf8_lossy(&output.stdout).trim(), "7");
}

#[test]
fn untagged_template_literals_lower_without_numeric_addition() {
    let fs = Arc::new(MemoryFileSystem::from_files([(
        "src/index.js",
        "const x=2; export default `a${x}${3}z`;",
    )]));
    let mut bundler = IncrementalBundler::new(fs);
    bundler.set_target_env(wake_ecma_transform::TargetEnv::new(vec![
        wake_ecma_transform::BrowserTarget::new("chrome", "40"),
    ]));
    let out = bundler.build(Path::new("src/index.js"));
    assert!(!out.has_errors(), "{:?}", out.diagnostics);
    assert!(!out.bundle.contains('`'), "{}", out.bundle);
    assert!(out.bundle.contains(".concat("), "{}", out.bundle);

    if !node_available() {
        return;
    }
    let dir = std::env::temp_dir().join("wake_transform_template");
    let _ = std::fs::create_dir_all(&dir);
    let path = dir.join("bundle.js");
    std::fs::write(
        &path,
        format!("{}\nconsole.log(module.exports.default);", out.bundle),
    )
    .unwrap();
    let output = std::process::Command::new("node")
        .arg(&path)
        .output()
        .unwrap();
    assert!(output.status.success());
    assert_eq!(String::from_utf8_lossy(&output.stdout).trim(), "a23z");
}

#[test]
fn shorthand_properties_and_optional_catch_binding_lower() {
    let fs = Arc::new(MemoryFileSystem::from_files([(
        "src/index.js",
        "const x=1; const o={x,m(){return this.x}}; let caught=false; \
         try{throw 1}catch{caught=true} export default o.m()+\":\"+caught;",
    )]));
    let mut bundler = IncrementalBundler::new(fs);
    bundler.set_target_env(wake_ecma_transform::TargetEnv::new(vec![
        wake_ecma_transform::BrowserTarget::new("chrome", "40"),
    ]));
    let out = bundler.build(Path::new("src/index.js"));
    assert!(!out.has_errors(), "{:?}", out.diagnostics);
    assert!(out.bundle.contains("{ x: x, m: function"), "{}", out.bundle);
    assert!(out.bundle.contains("catch (__wake_t"), "{}", out.bundle);

    if !node_available() {
        return;
    }
    let dir = std::env::temp_dir().join("wake_transform_shorthand_catch");
    let _ = std::fs::create_dir_all(&dir);
    let path = dir.join("bundle.js");
    std::fs::write(
        &path,
        format!("{}\nconsole.log(module.exports.default);", out.bundle),
    )
    .unwrap();
    let output = std::process::Command::new("node")
        .arg(&path)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(String::from_utf8_lossy(&output.stdout).trim(), "1:true");
}

#[test]
fn object_methods_with_lexical_super_keep_home_object_on_old_targets() {
    let fs = Arc::new(MemoryFileSystem::from_files([(
        "src/index.js",
        r#"
        const base={key:"picked",value:4,read(value){return this.value+value}};
        const child={
          __proto__:base,
          plain(){return 3},
          arrowOnly(){const read=()=>super.value;return read()},
          run(value=super.value,{[super.key]:picked}={picked:5}){
            return super.read(value)+picked;
          }
        };
        export default child.plain()+":"+child.run()+":"+child.arrowOnly();
        "#,
    )]));
    let mut bundler = IncrementalBundler::new(fs);
    bundler.set_target_env(wake_ecma_transform::TargetEnv::new(vec![
        wake_ecma_transform::BrowserTarget::new("chrome", "40"),
    ]));
    let out = bundler.build(Path::new("src/index.js"));
    assert!(!out.has_errors(), "{:?}", out.diagnostics);
    assert!(
        out.bundle.contains("plain: function"),
        "ordinary methods must still lower: {}",
        out.bundle
    );
    assert!(
        out.bundle.contains("read: function"),
        "ordinary prototype methods must still lower: {}",
        out.bundle
    );
    assert!(
        out.bundle.contains("run(") && !out.bundle.contains("run: function"),
        "a method using lexical super must keep method syntax: {}",
        out.bundle
    );
    assert!(
        out.bundle.contains("arrowOnly(") && !out.bundle.contains("arrowOnly: function"),
        "super inherited by a nested arrow must keep the containing method syntax: {}",
        out.bundle
    );
    assert!(
        out.bundle.contains("super.value")
            && out.bundle.contains("super.key")
            && out.bundle.contains("super.read(value)"),
        "super in defaults, computed binding keys and the body must survive: {}",
        out.bundle
    );

    if !node_available() {
        return;
    }
    let dir = std::env::temp_dir().join("wake_object_method_super_transform");
    let _ = std::fs::create_dir_all(&dir);
    let path = dir.join("bundle.js");
    std::fs::write(
        &path,
        format!("{}\nconsole.log(module.exports.default);", out.bundle),
    )
    .unwrap();
    let output = std::process::Command::new("node")
        .arg(&path)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "object method super runtime failed: {}\n{}",
        String::from_utf8_lossy(&output.stderr),
        out.bundle
    );
    assert_eq!(String::from_utf8_lossy(&output.stdout).trim(), "3:13:4");
}

#[test]
fn default_and_rest_parameters_lower_across_functions_methods_and_arrows() {
    let fs = Arc::new(MemoryFileSystem::from_files([(
        "src/index.js",
        r#"
        function f(a=2,...rest){return [a,rest.join(",")]}
        const obj={m(x=4,...xs){return x+xs.length}};
        const arrow=(x=3,...xs)=>x+xs.length;
        export default JSON.stringify([f(undefined,5,6),obj.m(undefined,1,2),arrow(undefined,8)]);
        "#,
    )]));
    let mut bundler = IncrementalBundler::new(fs);
    bundler.set_target_env(wake_ecma_transform::TargetEnv::new(vec![
        wake_ecma_transform::BrowserTarget::new("chrome", "40"),
    ]));
    let out = bundler.build(Path::new("src/index.js"));
    assert!(!out.has_errors(), "{:?}", out.diagnostics);
    assert!(!out.bundle.contains("...rest"), "{}", out.bundle);
    assert!(!out.bundle.contains("...xs"), "{}", out.bundle);
    assert!(
        out.bundle.contains("Array.prototype.slice.call(arguments"),
        "{}",
        out.bundle
    );

    if !node_available() {
        return;
    }
    let dir = std::env::temp_dir().join("wake_transform_parameters");
    let _ = std::fs::create_dir_all(&dir);
    let path = dir.join("bundle.js");
    std::fs::write(
        &path,
        format!("{}\nconsole.log(module.exports.default);", out.bundle),
    )
    .unwrap();
    let output = std::process::Command::new("node")
        .arg(&path)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(
        String::from_utf8_lossy(&output.stdout).trim(),
        "[[2,\"5,6\"],6,4]"
    );
}
