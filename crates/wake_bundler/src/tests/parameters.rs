use super::*;

#[test]
fn structured_rest_parameters_lower_for_chrome_40() {
    let fs = Arc::new(MemoryFileSystem::from_files([(
        "src/index.js",
        "const log=[];function mark(value){log.push(value);return value} \
         function old(a=mark('a'),{b=mark('b')}={},...[c=mark('c'),...tail]){return [this.base,a,b,c,tail.length]} \
         const functionResult=old.call({base:10},undefined,undefined,undefined,4,5); \
         const holder={base:20,method(...[x,y]){return this.base+x+y},run(){const arrow=(...{length,...rest})=>this.base+length+rest[1]+Object.keys(rest).length;return arrow(3,4,5)}}; \
         const methodResult=holder.method(1,2);const arrowResult=holder.run(); \
         export {log,functionResult,methodResult,arrowResult};",
    )]));
    let mut bundler = IncrementalBundler::new(fs);
    bundler.set_target_env(wake_ecma_transform::TargetEnv::new(vec![
        wake_ecma_transform::BrowserTarget::new("chrome", "40"),
    ]));
    let out = bundler.build(Path::new("src/index.js"));
    assert!(!out.has_errors(), "{:?}", out.diagnostics);
    assert!(!out.bundle.contains("...["), "{}", out.bundle);
    assert!(!out.bundle.contains("...{"), "{}", out.bundle);
    assert!(
        out.bundle.contains("slice.call(arguments"),
        "structured rest must read the owning function's arguments: {}",
        out.bundle
    );
    assert!(out.bundle.contains(".bind(this)"), "{}", out.bundle);

    if !node_available() {
        return;
    }
    let dir = std::env::temp_dir().join("wake_structured_rest_chrome40_e2e");
    std::fs::create_dir_all(&dir).unwrap();
    let bundle_path = dir.join("bundle.cjs");
    std::fs::write(&bundle_path, &out.bundle).unwrap();
    let script = format!(
        "const r=require({:?});if(JSON.stringify(r.log)!=='[\"a\",\"b\",\"c\"]'||JSON.stringify(r.functionResult)!=='[10,\"a\",\"b\",\"c\",2]'||r.methodResult!==23||r.arrowResult!==30)process.exit(2);",
        bundle_path.to_string_lossy()
    );
    let output = std::process::Command::new("node")
        .arg("-e")
        .arg(script)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "chrome 40 structured-rest runtime failed: {}\n{}",
        String::from_utf8_lossy(&output.stderr),
        out.bundle
    );
}

#[test]
fn structured_rest_parameters_keep_native_collection_for_chrome_55() {
    let fs = Arc::new(MemoryFileSystem::from_files([(
        "src/index.js",
        "function collect(...{0:first,...rest}){return [this.tag,first,rest[1]]} \
         const functionResult=collect.call({tag:'f'},1,2); \
         const holder={tag:'m',method(...{0:first,...rest}){return [this.tag,first,rest[1]]},run(...values){const arrow=(...{0:first,...rest})=>[this.tag,first,rest[1]];return arrow(...values)}}; \
         const methodResult=holder.method(3,4);const arrowResult=holder.run(5,6); \
         export {functionResult,methodResult,arrowResult};",
    )]));
    let mut bundler = IncrementalBundler::new(fs);
    bundler.set_target_env(wake_ecma_transform::TargetEnv::new(vec![
        wake_ecma_transform::BrowserTarget::new("chrome", "55"),
    ]));
    let out = bundler.build(Path::new("src/index.js"));
    assert!(!out.has_errors(), "{:?}", out.diagnostics);
    assert!(!out.bundle.contains("...{"), "{}", out.bundle);
    assert!(
        out.bundle.contains("...__wake_t"),
        "native rest should collect into a collision-free binding: {}",
        out.bundle
    );
    assert!(
        out.bundle.contains("=>"),
        "arrow syntax should remain native: {}",
        out.bundle
    );
    assert!(!out.bundle.contains(".bind(this)"), "{}", out.bundle);

    if !node_available() {
        return;
    }
    let dir = std::env::temp_dir().join("wake_structured_rest_chrome55_e2e");
    std::fs::create_dir_all(&dir).unwrap();
    let bundle_path = dir.join("bundle.cjs");
    std::fs::write(&bundle_path, &out.bundle).unwrap();
    let script = format!(
        "const r=require({:?});if(JSON.stringify(r.functionResult)!=='[\"f\",1,2]'||JSON.stringify(r.methodResult)!=='[\"m\",3,4]'||JSON.stringify(r.arrowResult)!=='[\"m\",5,6]')process.exit(2);",
        bundle_path.to_string_lossy()
    );
    let output = std::process::Command::new("node")
        .arg("-e")
        .arg(script)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "chrome 55 structured-rest runtime failed: {}\n{}",
        String::from_utf8_lossy(&output.stderr),
        out.bundle
    );
}

#[test]
fn structured_rest_parameters_are_preserved_for_modern_targets() {
    let fs = Arc::new(MemoryFileSystem::from_files([(
        "src/index.js",
        "function collect(...{length,...rest}){return length+rest[1]}const arrow=(...[first,second])=>first*second;export const result=collect(2,3)+arrow(4,5);",
    )]));
    let mut bundler = IncrementalBundler::new(fs);
    bundler.set_target_env(wake_ecma_transform::TargetEnv::new(vec![
        wake_ecma_transform::BrowserTarget::new("chrome", "120"),
    ]));
    let out = bundler.build(Path::new("src/index.js"));
    assert!(!out.has_errors(), "{:?}", out.diagnostics);
    assert!(out.bundle.contains("...{"), "{}", out.bundle);
    assert!(out.bundle.contains("...["), "{}", out.bundle);
    assert!(
        !out.bundle.contains("slice.call(arguments"),
        "{}",
        out.bundle
    );
    assert!(
        !out.bundle.contains("getOwnPropertySymbols"),
        "{}",
        out.bundle
    );

    if !node_available() {
        return;
    }
    let dir = std::env::temp_dir().join("wake_structured_rest_modern_e2e");
    std::fs::create_dir_all(&dir).unwrap();
    let bundle_path = dir.join("bundle.cjs");
    std::fs::write(&bundle_path, &out.bundle).unwrap();
    let script = format!(
        "const r=require({:?});if(r.result!==25)process.exit(2);",
        bundle_path.to_string_lossy()
    );
    let output = std::process::Command::new("node")
        .arg("-e")
        .arg(script)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "modern structured-rest runtime failed: {}\n{}",
        String::from_utf8_lossy(&output.stderr),
        out.bundle
    );
}

#[test]
fn async_arrow_binding_parameters_lower_for_chrome_55() {
    let fs = Arc::new(MemoryFileSystem::from_files([(
        "src/index.js",
        "function build(){const fn=async ({head,...rest}={head:this.prefix,value:3},...{0:[first],1:second,...tail})=>[this.prefix,head,rest.value,first,second,tail[2],await Promise.resolve(7)];return fn(undefined,[4],5,6)}export const result=build.call({prefix:'P'});",
    )]));
    let mut bundler = IncrementalBundler::new(fs);
    bundler.set_target_env(wake_ecma_transform::TargetEnv::new(vec![
        wake_ecma_transform::BrowserTarget::new("chrome", "55"),
    ]));
    let out = bundler.build(Path::new("src/index.js"));
    assert!(!out.has_errors(), "{:?}", out.diagnostics);
    assert!(out.bundle.contains("async"), "{}", out.bundle);
    assert!(out.bundle.contains("=>"), "{}", out.bundle);
    assert!(
        !out.bundle.contains("...{"),
        "structured async-arrow rest must lower: {}",
        out.bundle
    );
    assert!(
        out.bundle.contains("getOwnPropertySymbols"),
        "object rest helper must be emitted: {}",
        out.bundle
    );
    assert!(
        !out.bundle.contains("slice.call(arguments"),
        "native async-arrow rest collection must not read lexical arguments: {}",
        out.bundle
    );
    assert!(
        !out.bundle.contains(".bind(this)"),
        "the async arrow itself must remain lexical: {}",
        out.bundle
    );

    if !node_available() {
        return;
    }
    let dir = std::env::temp_dir().join("wake_async_arrow_params_chrome55_e2e");
    std::fs::create_dir_all(&dir).unwrap();
    let bundle_path = dir.join("bundle.cjs");
    std::fs::write(&bundle_path, &out.bundle).unwrap();
    let script = format!(
        "Promise.resolve(require({:?}).result).then(value=>{{if(JSON.stringify(value)!=='[\"P\",\"P\",3,4,5,6,7]')process.exit(2)}}).catch(error=>{{console.error(error);process.exit(3)}});",
        bundle_path.to_string_lossy()
    );
    let output = std::process::Command::new("node")
        .arg("-e")
        .arg(script)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "chrome 55 async-arrow parameter runtime failed: {}\n{}",
        String::from_utf8_lossy(&output.stderr),
        out.bundle
    );
}

#[test]
fn async_arrow_binding_parameters_stay_conservative_for_chrome_40() {
    let fs = Arc::new(MemoryFileSystem::from_files([(
        "src/index.js",
        "const fn=async ({head,...rest}={head:1,value:2},...{0:[first],...tail})=>[head,rest.value,first,tail[1]];export const result=fn(undefined,[3],4);",
    )]));
    let mut bundler = IncrementalBundler::new(fs);
    bundler.set_target_env(wake_ecma_transform::TargetEnv::new(vec![
        wake_ecma_transform::BrowserTarget::new("chrome", "40"),
    ]));
    let out = bundler.build(Path::new("src/index.js"));
    assert!(!out.has_errors(), "{:?}", out.diagnostics);
    assert!(out.bundle.contains("async"), "{}", out.bundle);
    assert!(out.bundle.contains("=>"), "{}", out.bundle);
    assert!(
        out.bundle.contains("...{"),
        "unsupported async/arrow/parameter syntax must retain the whole parameter list: {}",
        out.bundle
    );
    assert!(
        !out.bundle.contains("slice.call(arguments"),
        "async-arrow rest must never be emulated through lexical arguments: {}",
        out.bundle
    );
    assert!(
        !out.bundle.contains("getOwnPropertySymbols"),
        "the conservative path must not allocate an unused object-rest helper: {}",
        out.bundle
    );
}

#[test]
fn async_arrow_binding_parameters_are_preserved_for_modern_targets() {
    let fs = Arc::new(MemoryFileSystem::from_files([(
        "src/index.js",
        "const fn=async ({head,...rest}={head:1,value:2},...{0:[first],...tail})=>[head,rest.value,first,tail[1]];export const result=fn(undefined,[3],4);",
    )]));
    let mut bundler = IncrementalBundler::new(fs);
    bundler.set_target_env(wake_ecma_transform::TargetEnv::new(vec![
        wake_ecma_transform::BrowserTarget::new("chrome", "120"),
    ]));
    let out = bundler.build(Path::new("src/index.js"));
    assert!(!out.has_errors(), "{:?}", out.diagnostics);
    assert!(out.bundle.contains("async"), "{}", out.bundle);
    assert!(out.bundle.contains("=>"), "{}", out.bundle);
    assert!(out.bundle.contains("...{"), "{}", out.bundle);
    assert!(
        !out.bundle.contains("getOwnPropertySymbols"),
        "{}",
        out.bundle
    );
    assert!(
        !out.bundle.contains("slice.call(arguments"),
        "{}",
        out.bundle
    );
}

#[test]
fn transformed_helpers_preserve_directive_prologue_in_minified_bundle() {
    let fs = Arc::new(MemoryFileSystem::from_files([(
        "src/index.js",
        r#"
        "wake-prologue";
        "use strict";
        var values=[0,...new Set([1,2])];
        var copy={...{value:3}};
        var strictThis=(function(){return this})()===void 0;
        var undeclaredThrows=false;
        try{__wake_directive_probe__=1}catch(error){undeclaredThrows=error instanceof ReferenceError}
        module.exports={values:values,copy:copy,strictThis:strictThis,undeclaredThrows:undeclaredThrows};
        "#,
    )]));
    let mut bundler = IncrementalBundler::new(fs);
    bundler
        .set_target_env(wake_ecma_transform::TargetEnv::new(vec![
            wake_ecma_transform::BrowserTarget::new("chrome", "40"),
        ]))
        .enable_minify();
    let out = bundler.build(Path::new("src/index.js"));
    assert!(!out.has_errors(), "{:?}", out.diagnostics);
    assert!(!out.bundle.contains("..."), "{}", out.bundle);

    let marker = out
        .bundle
        .find("\"wake-prologue\";")
        .expect("marker directive");
    let strict = out.bundle[marker..]
        .find("\"use strict\";")
        .map(|offset| marker + offset)
        .expect("source strict directive");
    let iterator = out.bundle[strict..]
        .find("function ")
        .map(|offset| strict + offset)
        .expect("iterator helper");
    let after_iterator = iterator + "function ".len();
    let object = out.bundle[after_iterator..]
        .find("function ")
        .map(|offset| after_iterator + offset)
        .expect("object-spread helper");
    let body = out.bundle[object..]
        .find("new Set")
        .map(|offset| object + offset)
        .expect("first source body statement");
    assert!(
        marker < strict && strict < iterator && iterator < object && object < body,
        "directives, helpers, and source body are out of order:\n{}",
        out.bundle
    );

    if !node_available() {
        return;
    }
    let dir = std::env::temp_dir().join("wake_directive_helper_e2e");
    std::fs::create_dir_all(&dir).unwrap();
    let bundle_path = dir.join("bundle.cjs");
    std::fs::write(&bundle_path, &out.bundle).unwrap();
    let script = format!(
        "const r=require({:?});if(JSON.stringify(r.values)!=='[0,1,2]'||r.copy.value!==3||!r.strictThis||!r.undeclaredThrows)process.exit(2);",
        bundle_path.to_string_lossy()
    );
    let output = std::process::Command::new("node")
        .arg("-e")
        .arg(script)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "directive/helper runtime failed: {}\n{}",
        String::from_utf8_lossy(&output.stderr),
        out.bundle
    );
}

#[test]
fn chrome_40_nullish_temporaries_are_local_to_each_execution_scope() {
    let fs = Arc::new(MemoryFileSystem::from_files([(
        "src/index.js",
        "\"use strict\";\
         let calls=0;function read(value){calls++;return value}\
         const programValue=read(null)??'program';\
         function outer(fallback){\"use strict\";\
           const local=read(null)??fallback;\
           function nested(){return read(null)??'nested'}\
           const arrow=()=>read(null)??'arrow';\
           return [local,nested(),arrow()]}\
         function context(arg){return [read(this.missing)??'this',read(arguments[0])??'arguments',new.target??'target']}\
         async function asynchronous(){return (await Promise.resolve(null))??'async'}\
         function* generated(){return (yield null)??'generator'}\
         const outerValue=outer('local');const contextValue=context.call({},null);\
         const iterator=generated();iterator.next();const generatorValue=iterator.next(null).value;\
         const asyncValue=asynchronous();\
         export {programValue,outerValue,contextValue,generatorValue,asyncValue,calls};",
    )]));
    let mut bundler = IncrementalBundler::new(fs);
    bundler.set_target_env(wake_ecma_transform::TargetEnv::new(vec![
        wake_ecma_transform::BrowserTarget::new("chrome", "40"),
    ]));
    let out = bundler.build(Path::new("src/index.js"));
    assert!(!out.has_errors(), "{:?}", out.diagnostics);
    assert!(!out.bundle.contains("??"), "{}", out.bundle);
    assert!(
        out.bundle.matches("var __wake_t").count() >= 7,
        "each program/function/arrow execution scope must own its temp: {}",
        out.bundle
    );
    let program_directive = out.bundle.find("  \"use strict\";").unwrap();
    let program_temp = out.bundle.find("  var __wake_t").unwrap();
    assert!(
        program_directive < program_temp,
        "program directive must precede its temp declaration: {}",
        out.bundle
    );
    assert!(
        out.bundle
            .contains("function outer(fallback) {\n    \"use strict\";\n    var __wake_t"),
        "function directive must precede its temp declaration: {}",
        out.bundle
    );

    if !node_available() {
        return;
    }
    let dir = std::env::temp_dir().join("wake_scoped_nullish_chrome40_e2e");
    std::fs::create_dir_all(&dir).unwrap();
    let bundle_path = dir.join("bundle.cjs");
    std::fs::write(&bundle_path, &out.bundle).unwrap();
    let script = format!(
        "(async()=>{{const r=require({:?});const a=await r.asyncValue;if(r.programValue!=='program'||JSON.stringify(r.outerValue)!=='[\"local\",\"nested\",\"arrow\"]'||JSON.stringify(r.contextValue)!=='[\"this\",\"arguments\",\"target\"]'||r.generatorValue!=='generator'||a!=='async'||r.calls!==6)process.exit(2)}})().catch(e=>{{console.error(e);process.exit(3)}});",
        bundle_path.to_string_lossy()
    );
    let output = std::process::Command::new("node")
        .arg("-e")
        .arg(script)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "scoped-nullish runtime failed: {}\n{}",
        String::from_utf8_lossy(&output.stderr),
        out.bundle
    );
}

#[test]
fn parenthesized_concise_arrows_lower_inside_cover_without_leaking_parameter_temps() {
    let fs = Arc::new(MemoryFileSystem::from_files([(
        "src/index.js",
        r#"
        "use strict";
        let calls=0,holder;
        function read(value){calls++;return value}
        const nullish=((value)=>read(value)??"fallback");
        const optional=((value)=>value?.deep?.item);
        const replacement={tag:"replacement"};
        const original={
          tag:"original",
          get method(){holder=replacement;return function(a,b){return [this.tag,a,b]}}
        };
        const spread=((args)=>holder.method("head",...args));
        const parameter=((value=read(null)??"parameter")=>value);
        holder=original;
        const values=[
          nullish(null),nullish("value"),optional(null),optional({deep:{item:7}}),
          spread(["tail"]),parameter()
        ];
        export {values,calls};
        "#,
    )]));
    let mut bundler = IncrementalBundler::new(fs);
    bundler.set_target_env(wake_ecma_transform::TargetEnv::new(vec![
        wake_ecma_transform::BrowserTarget::new("chrome", "40"),
    ]));
    let out = bundler.build(Path::new("src/index.js"));
    assert!(!out.has_errors(), "{:?}", out.diagnostics);
    assert_eq!(
        out.bundle.matches("??").count(),
        1,
        "only the default-parameter cover must remain conservative: {}",
        out.bundle
    );
    assert!(!out.bundle.contains("?."), "{}", out.bundle);
    assert!(!out.bundle.contains("...args"), "{}", out.bundle);
    assert!(
        out.bundle.matches("var __wake_t").count() >= 3,
        "each nested concise arrow must own its transform temps: {}",
        out.bundle
    );

    if !node_available() {
        return;
    }
    let dir = std::env::temp_dir().join("wake_cover_concise_arrow_e2e");
    std::fs::create_dir_all(&dir).unwrap();
    let bundle_path = dir.join("bundle.cjs");
    std::fs::write(&bundle_path, &out.bundle).unwrap();
    let script = format!(
        "const r=require({:?});if(JSON.stringify(r.values)!=='[\"fallback\",\"value\",null,7,[\"original\",\"head\",\"tail\"],\"parameter\"]'||r.calls!==3)process.exit(2);",
        bundle_path.to_string_lossy()
    );
    let output = std::process::Command::new("node")
        .arg("-e")
        .arg(script)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "cover concise-arrow runtime failed: {}\n{}",
        String::from_utf8_lossy(&output.stderr),
        out.bundle
    );
}

#[test]
fn nullish_scoped_temporaries_are_absent_for_modern_and_conservative_regions() {
    let modern_fs = Arc::new(MemoryFileSystem::from_files([(
        "src/index.js",
        "const program=get()??1;function nested(){return get()??2}const arrow=()=>get()??3;export {program,nested,arrow};",
    )]));
    let mut modern = IncrementalBundler::new(modern_fs);
    modern.set_target_env(wake_ecma_transform::TargetEnv::new(vec![
        wake_ecma_transform::BrowserTarget::new("chrome", "120"),
    ]));
    let modern_out = modern.build(Path::new("src/index.js"));
    assert!(!modern_out.has_errors(), "{:?}", modern_out.diagnostics);
    assert!(modern_out.bundle.contains("??"), "{}", modern_out.bundle);
    assert!(
        !modern_out.bundle.contains("__wake_t"),
        "modern output must not allocate transform temps: {}",
        modern_out.bundle
    );

    let conservative_fs = Arc::new(MemoryFileSystem::from_files([(
        "src/index.js",
        "const covered=(get()??1);const asyncArrow=async()=>((await get())??2);function defaulted(value=get()??3){return value}const arrowDefault=(value=get()??4)=>value;class Box{field=get()??5;static{this.value=get()??6}}export {covered,asyncArrow,defaulted,arrowDefault,Box};",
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
        conservative_out.bundle.contains("??"),
        "cover/async-arrow/class regions are intentionally preserved until they own a safe scope: {}",
        conservative_out.bundle
    );
    assert!(
        !conservative_out.bundle.contains("var __wake_t"),
        "conservative regions must not leak scoped temps into Program: {}",
        conservative_out.bundle
    );
}

#[test]
fn arrow_parameter_initializers_preserve_lexical_context() {
    let fs = Arc::new(MemoryFileSystem::from_files([(
        "src/index.js",
        "const holder={value:7,run(){const bound=(value=this.value)=>value;return bound()}};\
         function outer(value){const lexical=(item=arguments[0])=>item;return lexical()}\
         export const result=[holder.run(),outer(9)];",
    )]));
    let mut bundler = IncrementalBundler::new(fs);
    bundler.set_target_env(wake_ecma_transform::TargetEnv::new(vec![
        wake_ecma_transform::BrowserTarget::new("chrome", "40"),
    ]));
    let out = bundler.build(Path::new("src/index.js"));
    assert!(!out.has_errors(), "{:?}", out.diagnostics);
    assert!(
        out.bundle.contains(".bind(this)"),
        "a default using lexical this must bind the lowered function: {}",
        out.bundle
    );
    assert!(
        out.bundle.contains("=>"),
        "an arguments-dependent default must remain an arrow until lexical capture is available: {}",
        out.bundle
    );

    if !node_available() {
        return;
    }
    let dir = std::env::temp_dir().join("wake_arrow_parameter_lexical_e2e");
    std::fs::create_dir_all(&dir).unwrap();
    let bundle_path = dir.join("bundle.cjs");
    std::fs::write(&bundle_path, &out.bundle).unwrap();
    let script = format!(
        "const r=require({:?});if(JSON.stringify(r.result)!=='[7,9]')process.exit(2);",
        bundle_path.to_string_lossy()
    );
    let output = std::process::Command::new("node")
        .arg("-e")
        .arg(script)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "arrow parameter lexical runtime failed: {}\n{}",
        String::from_utf8_lossy(&output.stderr),
        out.bundle
    );
}

#[test]
fn chrome_40_member_spread_calls_use_scope_temps_and_preserve_native_order() {
    let fs = Arc::new(MemoryFileSystem::from_files([(
        "src/index.js",
        r#"
        "use strict";
        let holder,order=[],coercions=0;
        const replacement={tag:"replacement"};
        const original={
          tag:"original",
          get method(){
            order.push("get");
            holder=replacement;
            return function(a,b,c){order.push("call");return {receiver:this.tag,values:[a,b,c]}}
          }
        };
        const iterable={
          [Symbol.iterator](){
            order.push("iterator");
            let index=0;
            return {next(){order.push("next"+index);return index++===0?{done:false,value:"spread"}:{done:true}}}
          }
        };
        holder=original;
        const rebound=holder.method(...iterable);
        const reboundOrder=order.slice();
        order.length=0;
        const key={
          [Symbol.toPrimitive](hint){coercions++;order.push("key:"+hint);return "method"}
        };
        holder=original;
        const computed=holder[key](...iterable);
        const computedOrder=order.slice();
        function strictDirect(){"use strict";return this}
        const directThis=strictDirect(...[]);
        function context(first){
          if(new.target&&!this.tag)this.tag="constructed";
          holder=original;
          return holder.method(...[this.tag,arguments[0],new.target?"new":"call"])
        }
        const lexical=context.call({tag:"context"},"argument");
        const constructed=new context("constructor");
        async function asyncContext(value){
          holder=original;
          return holder.method(...[await value,"async","done"])
        }
        const pending=asyncContext(Promise.resolve("awaited"));
        function* generatorContext(){
          holder=original;
          return holder.method(...[yield "pause","generator","done"])
        }
        const generator=generatorContext();
        const yielded=generator.next().value;
        const generated=generator.next("resumed").value;
        let skippedSteps=0;
        const skippedIterable={
          [Symbol.iterator](){return {next(){skippedSteps++;return {done:true}}}}
        };
        const shortCircuited=false&&holder.method(...skippedIterable);
        const optionalSkipped=null?.method(...skippedIterable);
        export {rebound,reboundOrder,computed,computedOrder,coercions,directThis,lexical,constructed,pending,yielded,generated,shortCircuited,optionalSkipped,skippedSteps};
        "#,
    )]));
    let mut bundler = IncrementalBundler::new(fs);
    bundler.set_target_env(wake_ecma_transform::TargetEnv::new(vec![
        wake_ecma_transform::BrowserTarget::new("chrome", "40"),
    ]));
    let out = bundler.build(Path::new("src/index.js"));
    assert!(!out.has_errors(), "{:?}", out.diagnostics);
    assert!(!out.bundle.contains("..."), "{}", out.bundle);
    assert!(!out.bundle.contains("?."), "{}", out.bundle);
    assert!(
        out.bundle.contains("var __wake_t") && out.bundle.contains(".apply(void 0"),
        "spread calls must use scope-owned vars and an undefined direct-call receiver: {}",
        out.bundle
    );
    assert!(
        !out.bundle.contains("(function (__wake_t"),
        "member spread calls must not use ordinary-function capture IIFEs: {}",
        out.bundle
    );

    if !node_available() {
        return;
    }
    let dir = std::env::temp_dir().join("wake_scoped_member_spread_chrome40_e2e");
    std::fs::create_dir_all(&dir).unwrap();
    let bundle_path = dir.join("bundle.cjs");
    std::fs::write(&bundle_path, &out.bundle).unwrap();
    let script = format!(
        "const r=require({:?});Promise.resolve(r.pending).then(p=>{{\
         const rebound={{receiver:'original',values:['spread',null,null]}};\
         const lexical={{receiver:'original',values:['context','argument','call']}};\
         const constructed={{receiver:'original',values:['constructed','constructor','new']}};\
         const pending={{receiver:'original',values:['awaited','async','done']}};\
         const generated={{receiver:'original',values:['resumed','generator','done']}};\
         if(JSON.stringify(r.rebound)!==JSON.stringify(rebound)||JSON.stringify(r.computed)!==JSON.stringify(rebound)||\
            JSON.stringify(r.reboundOrder)!=='[\"get\",\"iterator\",\"next0\",\"next1\",\"call\"]'||\
            JSON.stringify(r.computedOrder)!=='[\"key:string\",\"get\",\"iterator\",\"next0\",\"next1\",\"call\"]'||\
            r.coercions!==1||r.directThis!==undefined||JSON.stringify(r.lexical)!==JSON.stringify(lexical)||\
            JSON.stringify(r.constructed)!==JSON.stringify(constructed)||JSON.stringify(p)!==JSON.stringify(pending)||\
            r.yielded!=='pause'||JSON.stringify(r.generated)!==JSON.stringify(generated)||r.shortCircuited!==false||\
            r.optionalSkipped!==undefined||r.skippedSteps!==0)process.exit(2);\
         }}).catch(error=>{{console.error(error);process.exit(3)}});",
        bundle_path.to_string_lossy()
    );
    let output = std::process::Command::new("node")
        .arg("-e")
        .arg(script)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "scoped member-spread runtime failed: {}\n{}",
        String::from_utf8_lossy(&output.stderr),
        out.bundle
    );
}

#[test]
fn arrow_capable_target_keeps_spread_captures_in_the_arrow_scope() {
    let fs = Arc::new(MemoryFileSystem::from_files([(
        "src/index.js",
        r#"
        const owner={
          tag:"outer",
          make(first){
            let holder;
            const replacement={tag:"replacement"};
            const original={tag:"original",get method(){holder=replacement;return function(a,b,c){return [this.tag,a,b,c]}}};
            holder=original;
            return args=>holder.method(this.tag,arguments[0],...args)
          }
        };
        const arrow=owner.make("argument");
        export const result=arrow(["tail"]);
        "#,
    )]));
    let mut bundler = IncrementalBundler::new(fs);
    // Chrome 45 supports arrows but still requires call-spread lowering.
    bundler.set_target_env(wake_ecma_transform::TargetEnv::new(vec![
        wake_ecma_transform::BrowserTarget::new("chrome", "45"),
    ]));
    let out = bundler.build(Path::new("src/index.js"));
    assert!(!out.has_errors(), "{:?}", out.diagnostics);
    assert!(!out.bundle.contains("...args"), "{}", out.bundle);
    assert!(
        out.bundle.contains("=> {") && out.bundle.contains("var __wake_t"),
        "the concise arrow must become a block that owns its spread temps: {}",
        out.bundle
    );
    assert!(
        !out.bundle.contains("(function (__wake_t"),
        "arrow-capable targets must not use an ordinary capture IIFE: {}",
        out.bundle
    );

    if !node_available() {
        return;
    }
    let dir = std::env::temp_dir().join("wake_scoped_member_spread_arrow_e2e");
    std::fs::create_dir_all(&dir).unwrap();
    let bundle_path = dir.join("bundle.cjs");
    std::fs::write(&bundle_path, &out.bundle).unwrap();
    let script = format!(
        "const r=require({:?});if(JSON.stringify(r.result)!=='[\"original\",\"outer\",\"argument\",\"tail\"]')process.exit(2);",
        bundle_path.to_string_lossy()
    );
    let output = std::process::Command::new("node")
        .arg("-e")
        .arg(script)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "arrow-scoped member-spread runtime failed: {}\n{}",
        String::from_utf8_lossy(&output.stderr),
        out.bundle
    );
}

#[test]
fn spread_calls_are_conservative_without_a_scope_and_native_for_modern_targets() {
    let conservative_fs = Arc::new(MemoryFileSystem::from_files([(
        "src/index.js",
        r#"
        const holder={method(){return 1}},args=[];
        const covered=(holder.method(...args));
        function parameter(value=holder.method(...args)){return value}
        const asyncArrow=async()=>holder.method(...args);
        const asyncOptional=async()=>holder?.method(...args);
        class Box{field=holder.method(...args);static{holder.method(...args)}}
        export {covered,parameter,asyncArrow,asyncOptional,Box};
        "#,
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
        conservative_out.bundle.matches("...args").count() >= 6
            && conservative_out.bundle.contains("holder?.method(...args)"),
        "cover/parameter/class/async-arrow spread calls must remain native: {}",
        conservative_out.bundle
    );
    assert!(
        !conservative_out.bundle.contains("(value, limit) {")
            && !conservative_out.bundle.contains("var __wake_t"),
        "conservative spread sites must not allocate unused helpers or temps: {}",
        conservative_out.bundle
    );

    let modern_fs = Arc::new(MemoryFileSystem::from_files([(
        "src/index.js",
        "const holder={method(value){return value}},args=[1];export const result=holder.method(...args);",
    )]));
    let mut modern = IncrementalBundler::new(modern_fs);
    modern.set_target_env(wake_ecma_transform::TargetEnv::new(vec![
        wake_ecma_transform::BrowserTarget::new("chrome", "120"),
    ]));
    let modern_out = modern.build(Path::new("src/index.js"));
    assert!(!modern_out.has_errors(), "{:?}", modern_out.diagnostics);
    assert!(
        modern_out.bundle.contains("holder.method(...args)"),
        "{}",
        modern_out.bundle
    );
    assert!(
        !modern_out.bundle.contains("(value, limit) {")
            && !modern_out.bundle.contains("var __wake_t"),
        "modern output must not allocate spread infrastructure: {}",
        modern_out.bundle
    );
}

#[test]
fn arrow_capable_optional_spread_keeps_await_and_yield_in_their_owner_scope() {
    let fs = Arc::new(MemoryFileSystem::from_files([(
        "src/index.js",
        r#"
        let holder,steps=0;
        const replacement={tag:"replacement"};
        const original={
          tag:"original",
          get method(){holder=replacement;return function(a,b,c){return {receiver:this.tag,values:[a,b,c]}}}
        };
        async function asyncRun(value){
          holder=original;
          return holder.method?.(...[await Promise.resolve(value),this.tag,arguments[0]])
        }
        function* generatorRun(value){
          holder=original;
          return holder.method?.(...[yield "pause",this.tag,arguments[0]])
        }
        async function asyncSkip(){return null?.method(...[await Promise.resolve(++steps)])}
        function* generatorSkip(){return null?.method(...[yield "bad"])}
        const pending=asyncRun.call({tag:"async-this"},"awaited");
        const generator=generatorRun.call({tag:"generator-this"},"argument");
        const yielded=generator.next().value;
        const generated=generator.next("resumed").value;
        const skipPending=asyncSkip();
        const skippedGenerator=generatorSkip().next();
        export {pending,yielded,generated,skipPending,skippedGenerator,steps};
        "#,
    )]));
    let mut bundler = IncrementalBundler::new(fs);
    // Chrome 70 supports arrows, async/generators and spread, but not optional chaining.
    bundler.set_target_env(wake_ecma_transform::TargetEnv::new(vec![
        wake_ecma_transform::BrowserTarget::new("chrome", "70"),
    ]));
    let out = bundler.build(Path::new("src/index.js"));
    assert!(!out.has_errors(), "{:?}", out.diagnostics);
    assert!(!out.bundle.contains("?."), "{}", out.bundle);
    assert!(
        out.bundle.contains("async function asyncRun")
            && out.bundle.contains("function* generatorRun")
            && out.bundle.contains("var __wake_t"),
        "async/generator functions must own optional-spread captures: {}",
        out.bundle
    );
    assert!(
        out.bundle.contains("...") && !out.bundle.contains("(value, limit) {"),
        "native spread must stay in place without a helper or capture arrow: {}",
        out.bundle
    );

    if !node_available() {
        return;
    }
    let dir = std::env::temp_dir().join("wake_optional_spread_async_generator_e2e");
    std::fs::create_dir_all(&dir).unwrap();
    let bundle_path = dir.join("bundle.cjs");
    std::fs::write(&bundle_path, &out.bundle).unwrap();
    let script = format!(
        "const r=require({:?});Promise.all([r.pending,r.skipPending]).then(values=>{{\
         const asyncValue={{receiver:'original',values:['awaited','async-this','awaited']}};\
         const generated={{receiver:'original',values:['resumed','generator-this','argument']}};\
         if(JSON.stringify(values[0])!==JSON.stringify(asyncValue)||values[1]!==undefined||\
            r.yielded!=='pause'||JSON.stringify(r.generated)!==JSON.stringify(generated)||\
            !r.skippedGenerator.done||r.skippedGenerator.value!==undefined||r.steps!==0)process.exit(2);\
         }}).catch(error=>{{console.error(error);process.exit(3)}});",
        bundle_path.to_string_lossy()
    );
    let output = std::process::Command::new("node")
        .arg("-e")
        .arg(script)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "optional-spread async/generator runtime failed: {}\n{}",
        String::from_utf8_lossy(&output.stderr),
        out.bundle
    );
}

#[test]
fn parameter_lowering_preserves_function_body_environment_boundaries() {
    let fs = Arc::new(MemoryFileSystem::from_files([(
        "src/index.js",
        r#"
        const outer="outer";
        function lexical(value=outer){let outer="inner";return value}
        function variable(value=outer){var outer="inner";return value}
        function declaration(value=outer){function outer(){return "inner"}return value}
        const arrow=(value=outer)=>{const outer="inner";return value};
        const holder={
          method({value=outer}={}){class outer{};return value},
          computed({[outer]:value}={outer:9}){let outer="inner";return value}
        };
        export const results=[lexical(),variable(),declaration(),arrow(),holder.method(),holder.computed()];
        "#,
    )]));
    let mut bundler = IncrementalBundler::new(fs);
    bundler.set_target_env(wake_ecma_transform::TargetEnv::new(vec![
        wake_ecma_transform::BrowserTarget::new("chrome", "40"),
    ]));
    let out = bundler.build(Path::new("src/index.js"));
    assert!(!out.has_errors(), "{:?}", out.diagnostics);
    assert!(
        out.bundle.matches("value = outer").count() >= 5
            && out.bundle.contains("[outer]")
            && out.bundle.contains("=>"),
        "conflicting parameter lists and arrow syntax must remain native: {}",
        out.bundle
    );
    assert!(
        !out.bundle.contains("var __wake_t")
            && !out.bundle.contains("(value, limit) {")
            && !out.bundle.contains("getOwnPropertySymbols"),
        "a conservative parameter site must not allocate lowering infrastructure: {}",
        out.bundle
    );

    if !node_available() {
        return;
    }
    let dir = std::env::temp_dir().join("wake_parameter_environment_chrome40_e2e");
    std::fs::create_dir_all(&dir).unwrap();
    let bundle_path = dir.join("bundle.cjs");
    std::fs::write(&bundle_path, &out.bundle).unwrap();
    let script = format!(
        "const r=require({:?});if(JSON.stringify(r.results)!=='[\"outer\",\"outer\",\"outer\",\"outer\",\"outer\",9]')process.exit(2);",
        bundle_path.to_string_lossy()
    );
    let output = std::process::Command::new("node")
        .arg("-e")
        .arg(script)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "parameter environment runtime failed: {}\n{}",
        String::from_utf8_lossy(&output.stderr),
        out.bundle
    );
}

#[test]
fn async_arrow_parameter_environment_conflict_is_target_gated() {
    let conflict_source = r#"
        let outer="outer";
        const fn=async ({x=outer,...rest}={})=>{let outer="inner";return [x,Object.keys(rest).length]};
        export const result=fn();
    "#;
    let mut conflicting = IncrementalBundler::new(Arc::new(MemoryFileSystem::from_files([(
        "src/index.js",
        conflict_source,
    )])));
    conflicting.set_target_env(wake_ecma_transform::TargetEnv::new(vec![
        wake_ecma_transform::BrowserTarget::new("chrome", "55"),
    ]));
    let conflict_out = conflicting.build(Path::new("src/index.js"));
    assert!(!conflict_out.has_errors(), "{:?}", conflict_out.diagnostics);
    assert!(
        conflict_out.bundle.contains("...rest") && conflict_out.bundle.contains("async"),
        "the conflicting Chrome 55 async-arrow parameter must remain native: {}",
        conflict_out.bundle
    );
    assert!(
        !conflict_out.bundle.contains("getOwnPropertySymbols")
            && !conflict_out.bundle.contains("var __wake_t"),
        "the conflict gate must run before helper/temp allocation: {}",
        conflict_out.bundle
    );

    let safe_source = r#"
        let outer="outer";
        const fn=async (first=outer,{x="safe",...rest}={extra:1})=>{let outer="inner";return [first,x,rest.extra]};
        export const result=fn();
    "#;
    let mut chrome_55 = IncrementalBundler::new(Arc::new(MemoryFileSystem::from_files([(
        "src/index.js",
        safe_source,
    )])));
    chrome_55.set_target_env(wake_ecma_transform::TargetEnv::new(vec![
        wake_ecma_transform::BrowserTarget::new("chrome", "55"),
    ]));
    let chrome_55_out = chrome_55.build(Path::new("src/index.js"));
    assert!(
        !chrome_55_out.has_errors(),
        "{:?}",
        chrome_55_out.diagnostics
    );
    assert!(
        !chrome_55_out.bundle.contains("...rest")
            && chrome_55_out.bundle.contains("getOwnPropertySymbols")
            && chrome_55_out.bundle.contains("first = outer"),
        "an unrelated native default must not block safe Chrome 55 object-rest lowering: {}",
        chrome_55_out.bundle
    );

    let mut modern = IncrementalBundler::new(Arc::new(MemoryFileSystem::from_files([(
        "src/index.js",
        safe_source,
    )])));
    modern.set_target_env(wake_ecma_transform::TargetEnv::new(vec![
        wake_ecma_transform::BrowserTarget::new("chrome", "120"),
    ]));
    let modern_out = modern.build(Path::new("src/index.js"));
    assert!(!modern_out.has_errors(), "{:?}", modern_out.diagnostics);
    assert!(
        modern_out.bundle.contains("...rest")
            && !modern_out.bundle.contains("getOwnPropertySymbols")
            && !modern_out.bundle.contains("var __wake_t"),
        "modern targets must keep native parameters without lowering infrastructure: {}",
        modern_out.bundle
    );

    if !node_available() {
        return;
    }
    for (name, output, expected) in [
        ("conflict", &conflict_out, "[\"outer\",0]"),
        ("safe", &chrome_55_out, "[\"outer\",\"safe\",1]"),
        ("modern", &modern_out, "[\"outer\",\"safe\",1]"),
    ] {
        let dir = std::env::temp_dir().join(format!("wake_parameter_environment_{name}_e2e"));
        std::fs::create_dir_all(&dir).unwrap();
        let bundle_path = dir.join("bundle.cjs");
        std::fs::write(&bundle_path, &output.bundle).unwrap();
        let script = format!(
            "Promise.resolve(require({:?}).result).then(value=>{{if(JSON.stringify(value)!=={:?})process.exit(2)}}).catch(error=>{{console.error(error);process.exit(3)}});",
            bundle_path.to_string_lossy(),
            expected
        );
        let result = std::process::Command::new("node")
            .arg("-e")
            .arg(script)
            .output()
            .unwrap();
        assert!(
            result.status.success(),
            "{name} async-arrow parameter runtime failed: {}\n{}",
            String::from_utf8_lossy(&result.stderr),
            output.bundle
        );
    }
}
