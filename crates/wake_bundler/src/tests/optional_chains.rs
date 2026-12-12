use super::*;

#[test]
fn nullish_side_effect_operand_is_evaluated_through_lexical_iife() {
    let fs = Arc::new(MemoryFileSystem::from_files([(
        "src/index.js",
        "let calls=0; function get(){ calls++; return null; } \
         const value=get() ?? 7; export { calls, value };",
    )]));
    let mut bundler = IncrementalBundler::new(fs);
    // Chrome 70 supports arrows but not nullish coalescing.
    bundler.set_target_env(wake_ecma_transform::TargetEnv::new(vec![
        wake_ecma_transform::BrowserTarget::new("chrome", "70"),
    ]));
    let out = bundler.build(Path::new("src/index.js"));
    assert!(!out.has_errors(), "{:?}", out.diagnostics);
    assert!(!out.bundle.contains("??"), "{}", out.bundle);
    assert!(out.bundle.contains("__wake_t0) =>"), "{}", out.bundle);
    assert_eq!(out.bundle.matches(")(get())").count(), 1, "{}", out.bundle);
}

#[test]
fn optional_member_chain_lowers_as_one_short_circuit_unit() {
    let fs = Arc::new(MemoryFileSystem::from_files([(
        "src/index.js",
        "let hits=0; function get(){hits++;return {x:{y:3},m(){return this.x.y}}} \
         const a=get()?.x.y; const b=get()?.m(); const c=null?.x; \
         const obj={x:9,m(){return this.x}}; const d=obj.m?.(); \
         const e=get().m?.(); export {a,b,c,d,e,hits};",
    )]));
    let mut bundler = IncrementalBundler::new(fs);
    bundler.set_target_env(wake_ecma_transform::TargetEnv::new(vec![
        wake_ecma_transform::BrowserTarget::new("chrome", "70"),
    ]));
    let out = bundler.build(Path::new("src/index.js"));
    assert!(!out.has_errors(), "{:?}", out.diagnostics);
    assert!(!out.bundle.contains("?."), "{}", out.bundle);
    assert!(out.bundle.contains("__wake_t"), "{}", out.bundle);
    assert!(out.bundle.contains(".x.y"), "suffix must stay in alternate");
    assert!(
        out.bundle.contains(".m()"),
        "method call must preserve receiver"
    );
    assert!(
        out.bundle.matches(".call(__wake_t").count() >= 2,
        "optional method calls must use their captured receivers: {}",
        out.bundle
    );
}

#[test]
fn parenthesized_optional_method_calls_preserve_receiver_and_argument_order() {
    let fs = Arc::new(MemoryFileSystem::from_files([(
        "src/index.js",
        r#"
        "use strict";
        const order=[];
        const replacement={tag:"replacement"};
        let holder;
        const original={
          tag:"original",
          get method(){order.push("getter:normal");holder=replacement;return function(value){order.push("call:"+this.tag);return this.tag+":"+value}}
        };
        holder=original;
        const normal=(holder?.method)((order.push("arg:normal"),"normal"));

        let spreadHolder;
        const spreadReplacement={tag:"spread-replacement"};
        const spreadOriginal={
          tag:"spread-original",
          get method(){order.push("getter:spread");spreadHolder=spreadReplacement;return function(value){order.push("call:"+this.tag);return this.tag+":"+value}}
        };
        spreadHolder=spreadOriginal;
        const spreadArgs={
          [Symbol.iterator](){order.push("iterator:spread");let done=false;return {next(){order.push(done?"next:spread:done":"next:spread:value");if(done)return {done:true};done=true;return {done:false,value:"spread"}}}}
        };
        const spread=(spreadHolder?.method)(...spreadArgs);

        let nullCallThrew=false;
        try{(null?.method)((order.push("arg:null"),0))}catch(error){nullCallThrew=error instanceof TypeError}
        const nullArgs={
          [Symbol.iterator](){order.push("iterator:null");let done=false;return {next(){order.push(done?"next:null:done":"next:null:value");if(done)return {done:true};done=true;return {done:false,value:0}}}}
        };
        let nullSpreadThrew=false;
        try{(null?.method)(...nullArgs)}catch(error){nullSpreadThrew=error instanceof TypeError}
        let optionalArgumentCalls=0;
        const optionalSkipped=(null?.method)?.(optionalArgumentCalls++);
        export {normal,spread,nullCallThrew,nullSpreadThrew,optionalArgumentCalls,optionalSkipped,order};
        "#,
    )]));
    let mut bundler = IncrementalBundler::new(fs);
    bundler.set_target_env(wake_ecma_transform::TargetEnv::new(vec![
        wake_ecma_transform::BrowserTarget::new("chrome", "40"),
    ]));
    let out = bundler.build(Path::new("src/index.js"));
    assert!(!out.has_errors(), "{:?}", out.diagnostics);
    assert!(!out.bundle.contains("?."), "{}", out.bundle);
    assert!(!out.bundle.contains("...spreadArgs"), "{}", out.bundle);
    assert!(!out.bundle.contains("...nullArgs"), "{}", out.bundle);

    if !node_available() {
        return;
    }
    let dir = std::env::temp_dir().join("wake_parenthesized_optional_call_chrome40_e2e");
    std::fs::create_dir_all(&dir).unwrap();
    let bundle_path = dir.join("bundle.cjs");
    std::fs::write(&bundle_path, &out.bundle).unwrap();
    let expected = r#"["getter:normal","arg:normal","call:original","getter:spread","iterator:spread","next:spread:value","next:spread:done","call:spread-original","arg:null","iterator:null","next:null:value","next:null:done"]"#;
    let script = format!(
        "const r=require({:?});\
         if(r.normal!=='original:normal'||r.spread!=='spread-original:spread'||\
            !r.nullCallThrew||!r.nullSpreadThrew||r.optionalArgumentCalls!==0||\
            r.optionalSkipped!==undefined||JSON.stringify(r.order)!=={:?})process.exit(2);",
        bundle_path.to_string_lossy(),
        expected
    );
    let output = std::process::Command::new("node")
        .arg("-e")
        .arg(script)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "parenthesized optional-call runtime failed: {}\n{}",
        String::from_utf8_lossy(&output.stderr),
        out.bundle
    );
}

#[test]
fn modern_parenthesized_optional_method_call_keeps_chain_boundary() {
    let fs = Arc::new(MemoryFileSystem::from_files([(
        "src/index.js",
        r#"
        "use strict";
        const obj={tag:"native",method(value){return this.tag+value}};
        let argumentCalls=0;
        const value=(obj?.method)("!");
        let threw=false;
        try{(null?.method)(argumentCalls++)}catch(error){threw=error instanceof TypeError}
        let optionalArgumentCalls=0;
        const optionalSkipped=(null?.method)?.(optionalArgumentCalls++);
        export {value,threw,argumentCalls,optionalArgumentCalls,optionalSkipped};
        "#,
    )]));
    let mut bundler = IncrementalBundler::new(fs);
    bundler.set_target_env(wake_ecma_transform::TargetEnv::new(vec![
        wake_ecma_transform::BrowserTarget::new("chrome", "120"),
    ]));
    let out = bundler.build(Path::new("src/index.js"));
    assert!(!out.has_errors(), "{:?}", out.diagnostics);
    assert!(
        out.bundle.contains("(obj?.method)(\"!\")"),
        "{}",
        out.bundle
    );
    assert!(
        out.bundle.contains("(null?.method)(argumentCalls++)"),
        "{}",
        out.bundle
    );
    assert!(!out.bundle.contains("__wake_t"), "{}", out.bundle);

    if !node_available() {
        return;
    }
    let dir = std::env::temp_dir().join("wake_parenthesized_optional_call_modern_e2e");
    std::fs::create_dir_all(&dir).unwrap();
    let bundle_path = dir.join("bundle.cjs");
    std::fs::write(&bundle_path, &out.bundle).unwrap();
    let script = format!(
        "const r=require({:?});if(r.value!=='native!'||!r.threw||r.argumentCalls!==1||\
         r.optionalArgumentCalls!==0||r.optionalSkipped!==undefined)process.exit(2);",
        bundle_path.to_string_lossy()
    );
    let output = std::process::Command::new("node")
        .arg("-e")
        .arg(script)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "modern parenthesized optional-call runtime failed: {}\n{}",
        String::from_utf8_lossy(&output.stderr),
        out.bundle
    );
}

#[test]
fn typescript_erasure_keeps_parenthesized_optional_call_receiver() {
    let source = r#"
        "use strict";
        const order=[];
        const replacement={tag:"replacement"};
        let holder;
        const original={
          tag:"original",
          get method(){order.push("getter");holder=replacement;return function(value){order.push("call:"+this.tag);return this.tag+":"+value}}
        };
        holder=original;
        const asserted=(holder?.method)!("asserted");
        holder=original;
        const generic=(holder?.method)<string>("generic");
        let argumentCalls=0;
        let threw=false;
        try{(null?.method)!(argumentCalls++)}catch(error){threw=error instanceof TypeError}
        export {asserted,generic,argumentCalls,threw,order};
    "#;
    let fs = Arc::new(MemoryFileSystem::from_files([("src/index.ts", source)]));
    let mut old = IncrementalBundler::new(fs);
    old.set_target_env(wake_ecma_transform::TargetEnv::new(vec![
        wake_ecma_transform::BrowserTarget::new("chrome", "40"),
    ]));
    let old_out = old.build(Path::new("src/index.ts"));
    assert!(!old_out.has_errors(), "{:?}", old_out.diagnostics);
    assert!(!old_out.bundle.contains("?."), "{}", old_out.bundle);
    assert!(!old_out.bundle.contains("<string>"), "{}", old_out.bundle);

    let modern_fs = Arc::new(MemoryFileSystem::from_files([("src/index.ts", source)]));
    let modern_out = IncrementalBundler::new(modern_fs).build(Path::new("src/index.ts"));
    assert!(!modern_out.has_errors(), "{:?}", modern_out.diagnostics);
    assert!(
        modern_out.bundle.matches("(holder?.method)(").count() >= 2,
        "{}",
        modern_out.bundle
    );

    if !node_available() {
        return;
    }
    let dir = std::env::temp_dir().join("wake_ts_parenthesized_optional_call_e2e");
    std::fs::create_dir_all(&dir).unwrap();
    let bundle_path = dir.join("bundle.cjs");
    std::fs::write(&bundle_path, &old_out.bundle).unwrap();
    let expected = r#"["getter","call:original","getter","call:original"]"#;
    let script = format!(
        "const r=require({:?});if(r.asserted!=='original:asserted'||r.generic!=='original:generic'||\
         r.argumentCalls!==1||!r.threw||JSON.stringify(r.order)!=={:?})process.exit(2);",
        bundle_path.to_string_lossy(),
        expected
    );
    let output = std::process::Command::new("node")
        .arg("-e")
        .arg(script)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "TS parenthesized optional-call runtime failed: {}\n{}",
        String::from_utf8_lossy(&output.stderr),
        old_out.bundle
    );
}

#[test]
fn parenthesized_optional_tag_and_constructor_keep_chain_boundaries() {
    let source = r#"
        "use strict";
        const order=[];
        const replacement={name:"replacement"};
        function Box(value){this.value=value}
        let holder;
        const original={
          name:"original",
          get tag(){order.push("getter:tag");holder=replacement;return function(strings,value){order.push("tag:"+this.name);return this.name+":"+value}},
          get Ctor(){order.push("getter:ctor");holder=replacement;return Box}
        };
        holder=original;
        const tagged=(holder?.tag)`prefix:${(order.push("sub:tag"),"value")}`;
        holder=original;
        const made=new (holder?.Ctor)((order.push("arg:new"),7));
        let nullTagThrew=false;
        try{(null?.tag)`missing:${(order.push("sub:null-tag"),0)}`}catch(error){nullTagThrew=error instanceof TypeError}
        let nullNewThrew=false;
        try{new (null?.Ctor)((order.push("arg:null-new"),0))}catch(error){nullNewThrew=error instanceof TypeError}
        export {tagged,made,nullTagThrew,nullNewThrew,order};
    "#;
    let fs = Arc::new(MemoryFileSystem::from_files([("src/index.js", source)]));
    let mut old = IncrementalBundler::new(fs);
    old.set_target_env(wake_ecma_transform::TargetEnv::new(vec![
        wake_ecma_transform::BrowserTarget::new("chrome", "40"),
    ]));
    let old_out = old.build(Path::new("src/index.js"));
    assert!(!old_out.has_errors(), "{:?}", old_out.diagnostics);
    assert!(!old_out.bundle.contains("?."), "{}", old_out.bundle);

    let modern_fs = Arc::new(MemoryFileSystem::from_files([("src/index.js", source)]));
    let modern_out = IncrementalBundler::new(modern_fs).build(Path::new("src/index.js"));
    assert!(!modern_out.has_errors(), "{:?}", modern_out.diagnostics);
    assert!(
        modern_out.bundle.contains("(holder?.tag)`"),
        "{}",
        modern_out.bundle
    );
    assert!(
        modern_out.bundle.contains("new (holder?.Ctor)("),
        "{}",
        modern_out.bundle
    );

    if !node_available() {
        return;
    }
    let dir = std::env::temp_dir().join("wake_parenthesized_optional_tag_new_e2e");
    std::fs::create_dir_all(&dir).unwrap();
    let bundle_path = dir.join("bundle.cjs");
    std::fs::write(&bundle_path, &old_out.bundle).unwrap();
    let expected = r#"["getter:tag","sub:tag","tag:original","getter:ctor","arg:new","sub:null-tag","arg:null-new"]"#;
    let script = format!(
        "const r=require({:?});if(r.tagged!=='original:value'||r.made.value!==7||\
         !r.nullTagThrew||!r.nullNewThrew||JSON.stringify(r.order)!=={:?})process.exit(2);",
        bundle_path.to_string_lossy(),
        expected
    );
    let output = std::process::Command::new("node")
        .arg("-e")
        .arg(script)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "parenthesized optional tag/new runtime failed: {}\n{}",
        String::from_utf8_lossy(&output.stderr),
        old_out.bundle
    );
}

#[test]
fn chrome_40_optional_chains_use_scope_temporaries_and_preserve_semantics() {
    let fs = Arc::new(MemoryFileSystem::from_files([(
        "src/index.js",
        r#"
        "use strict";
        let baseCalls=0,keyCalls=0,argCalls=0,iteratorSteps=0;
        function make(value){baseCalls++;return value}
        const skipped=make(null)?.[(()=>{keyCalls++;return "method"})()](argCalls++);
        const nested=make(null)?.deep.value;
        let holder;
        const replacement={tag:"replacement"};
        const original={tag:"original",get method(){holder=replacement;return function(suffix){return this.tag+suffix}}};
        holder=original;
        const rebound=holder.method?.("!");
        function scoped(value){"use strict";return make(value)?.deep?.value}
        const scopedValues=[scoped({deep:{value:8}}),scoped(null)];
        const arrow=value=>make(value)?.deep?.value;
        const arrowValue=arrow({deep:{value:9}});
        const runner={prefix:"method",run(value){return make(value)?.call(this)}};
        const callable=function(){return this.prefix};
        const methodResult=runner.run(callable);
        const iterable={
          [Symbol.iterator](){
            let done=false;
            return {next(){iteratorSteps++;if(done)return {done:true};done=true;return {done:false,value:"?"}}}
          }
        };
        let spreadHolder;
        const spreadReplacement={tag:"spread-replacement"};
        const spreadOriginal={tag:"spread-original",get method(){spreadHolder=spreadReplacement;return function(suffix){return this.tag+suffix}}};
        spreadHolder=spreadOriginal;
        const spreadResult=spreadHolder?.method(...iterable);
        const spreadSkipped=null?.method(...iterable);
        class Base{get optional(){return function(){return this.kind}}}
        class Child extends Base{constructor(){super();this.kind="child"}run(){return super.optional?.()}}
        const superResult=new Child().run();
        const doomed={x:1};
        const deleted=delete doomed?.x;
        const deleteSkipped=delete (null)?.[(()=>{keyCalls++;return "x"})()];
        const leaked=Object.keys(globalThis).some(function(key){return key.indexOf("__wake_t")===0});
        export {skipped,nested,rebound,scopedValues,arrowValue,methodResult,spreadResult,spreadSkipped,superResult,deleted,deleteSkipped,doomed,baseCalls,keyCalls,argCalls,iteratorSteps,leaked};
        "#,
    )]));
    let mut bundler = IncrementalBundler::new(fs);
    bundler.set_target_env(wake_ecma_transform::TargetEnv::new(vec![
        wake_ecma_transform::BrowserTarget::new("chrome", "40"),
    ]));
    let out = bundler.build(Path::new("src/index.js"));
    assert!(!out.has_errors(), "{:?}", out.diagnostics);
    assert!(!out.bundle.contains("?."), "{}", out.bundle);
    assert!(
        out.bundle.matches("var __wake_t").count() >= 5,
        "Program/functions/methods/sync arrows must own their temps: {}",
        out.bundle
    );
    let strict = out.bundle.find("\"use strict\";").expect("directive");
    let program_temp = out.bundle[strict..]
        .find("var __wake_t")
        .map(|offset| strict + offset)
        .expect("program temp declaration");
    assert!(
        strict < program_temp,
        "directive must precede temps: {}",
        out.bundle
    );
    assert!(
        out.bundle
            .contains("function scoped(value) {\n    \"use strict\";\n    var __wake_t"),
        "function directives must precede scoped temps: {}",
        out.bundle
    );

    if !node_available() {
        return;
    }
    let dir = std::env::temp_dir().join("wake_scoped_optional_chrome40_e2e");
    std::fs::create_dir_all(&dir).unwrap();
    let bundle_path = dir.join("bundle.cjs");
    std::fs::write(&bundle_path, &out.bundle).unwrap();
    let script = format!(
        "const r=require({:?});\
         if(r.skipped!==undefined||r.nested!==undefined||r.rebound!=='original!'||\
            JSON.stringify(r.scopedValues)!=='[8,null]'||r.arrowValue!==9||r.methodResult!=='method'||\
            r.spreadResult!=='spread-original?'||r.spreadSkipped!==undefined||r.superResult!=='child'||\
            r.deleted!==true||r.deleteSkipped!==true||Object.prototype.hasOwnProperty.call(r.doomed,'x')||\
            r.baseCalls!==6||r.keyCalls!==0||r.argCalls!==0||r.iteratorSteps!==2||r.leaked)process.exit(2);",
        bundle_path.to_string_lossy()
    );
    let output = std::process::Command::new("node")
        .arg("-e")
        .arg(script)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "scoped-optional runtime failed: {}\n{}",
        String::from_utf8_lossy(&output.stderr),
        out.bundle
    );
}

#[test]
fn minify_keeps_live_scoped_transform_temps_with_dummy_spans() {
    let fs = Arc::new(MemoryFileSystem::from_files([(
        "src/index.js",
        r#"
        "use strict";
        let calls=0;
        function make(value){calls++;return value}
        function scoped(value){"use strict";return [typeof this,make(value)?.value]}
        const present=make({value:7})?.value;
        const missing=make(null)?.value;
        const scopedResult=scoped.call(1,{value:9});
        export {present,missing,scopedResult,calls};
        "#,
    )]));
    let mut bundler = IncrementalBundler::new(fs);
    bundler.set_target_env(wake_ecma_transform::TargetEnv::new(vec![
        wake_ecma_transform::BrowserTarget::new("chrome", "40"),
    ]));
    bundler.enable_minify();
    let out = bundler.build(Path::new("src/index.js"));
    assert!(!out.has_errors(), "{:?}", out.diagnostics);
    assert!(!out.bundle.contains("?."), "{}", out.bundle);
    assert!(
        out.bundle.contains("var __wake_t"),
        "a live transform temp must not be removed because an unused sibling shares DUMMY: {}",
        out.bundle
    );

    if !node_available() {
        return;
    }
    let dir = std::env::temp_dir().join("wake_minified_scoped_temp_e2e");
    std::fs::create_dir_all(&dir).unwrap();
    let bundle_path = dir.join("bundle.cjs");
    std::fs::write(&bundle_path, &out.bundle).unwrap();
    let script = format!(
        "const r=require({:?});if(r.present!==7||r.missing!==undefined||JSON.stringify(r.scopedResult)!=='[\"number\",9]'||r.calls!==3)process.exit(2);",
        bundle_path.to_string_lossy()
    );
    let output = std::process::Command::new("node")
        .arg("-e")
        .arg(script)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "minified scoped-temp runtime failed: {}\n{}",
        String::from_utf8_lossy(&output.stderr),
        out.bundle
    );
}

#[test]
fn optional_chain_temps_are_absent_for_modern_and_conservative_regions() {
    let modern_fs = Arc::new(MemoryFileSystem::from_files([(
        "src/index.js",
        "const obj={x:1};const value=obj?.x;const removed=delete obj?.x;export {value,removed,obj};",
    )]));
    let mut modern = IncrementalBundler::new(modern_fs);
    modern.set_target_env(wake_ecma_transform::TargetEnv::new(vec![
        wake_ecma_transform::BrowserTarget::new("chrome", "120"),
    ]));
    let modern_out = modern.build(Path::new("src/index.js"));
    assert!(!modern_out.has_errors(), "{:?}", modern_out.diagnostics);
    assert!(
        modern_out.bundle.contains("obj?.x"),
        "{}",
        modern_out.bundle
    );
    assert!(
        modern_out.bundle.contains("delete obj?.x"),
        "modern delete optional chain must remain native: {}",
        modern_out.bundle
    );
    assert!(
        !modern_out.bundle.contains("__wake_t"),
        "{}",
        modern_out.bundle
    );

    let conservative_fs = Arc::new(MemoryFileSystem::from_files([(
        "src/index.js",
        "let calls=0;function get(){calls++;return {x:1}}\
         const covered=(get()?.x);\
         const removed=delete (get()?.x);\
         const asyncArrow=async()=>((await Promise.resolve(get()))?.x);\
         function defaulted(value=get()?.x){return value}\
         const arrowDefault=(value=get()?.x)=>value;\
         class Box{field=get()?.x;static{this.value=get()?.x}}\
         export {covered,removed,asyncArrow,defaulted,arrowDefault,Box,calls};",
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
        conservative_out.bundle.matches("?.").count() >= 6,
        "cover/default/class/async-arrow chains are intentionally preserved: {}",
        conservative_out.bundle
    );
    assert!(
        conservative_out.bundle.contains("delete get()?.x"),
        "conservative delete must retain the native delete operator: {}",
        conservative_out.bundle
    );
    assert!(
        !conservative_out.bundle.contains("var __wake_t"),
        "conservative regions must not leak temps into Program: {}",
        conservative_out.bundle
    );
}

#[test]
fn parenthesized_optional_delete_keeps_its_chain_boundary() {
    let fs = Arc::new(MemoryFileSystem::from_files([(
        "src/index.js",
        r#"
        let calls=0;
        const direct={x:1};
        function getDirect(){calls++;return direct}
        const deletedDirect=delete (getDirect()?.x);
        const child={y:2};
        const parent={x:child};
        function getParent(){calls++;return parent}
        const deletedSuffix=delete (getParent()?.x).y;
        let threw=false;
        try{delete (null?.x).y}catch(error){threw=error instanceof TypeError}
        const deletedMissing=delete (null?.x);
        export {calls,direct,parent,child,deletedDirect,deletedSuffix,deletedMissing,threw};
        "#,
    )]));
    let mut bundler = IncrementalBundler::new(fs);
    // Chrome 70 retains the existing lexical-arrow capture path while still needing optional
    // chaining lowering. Parentheses must not turn `delete member` into `delete conditional`.
    bundler.set_target_env(wake_ecma_transform::TargetEnv::new(vec![
        wake_ecma_transform::BrowserTarget::new("chrome", "70"),
    ]));
    let out = bundler.build(Path::new("src/index.js"));
    assert!(!out.has_errors(), "{:?}", out.diagnostics);
    assert!(!out.bundle.contains("?."), "{}", out.bundle);

    if !node_available() {
        return;
    }
    let dir = std::env::temp_dir().join("wake_parenthesized_optional_delete_e2e");
    std::fs::create_dir_all(&dir).unwrap();
    let bundle_path = dir.join("bundle.cjs");
    std::fs::write(&bundle_path, &out.bundle).unwrap();
    let script = format!(
        "const r=require({:?});\
         if(r.calls!==2||r.deletedDirect!==true||Object.prototype.hasOwnProperty.call(r.direct,'x')||\
            r.deletedSuffix!==true||!Object.prototype.hasOwnProperty.call(r.parent,'x')||\
            Object.prototype.hasOwnProperty.call(r.child,'y')||r.deletedMissing!==true||!r.threw)process.exit(2);",
        bundle_path.to_string_lossy()
    );
    let output = std::process::Command::new("node")
        .arg("-e")
        .arg(script)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "parenthesized optional delete runtime failed: {}\n{}",
        String::from_utf8_lossy(&output.stderr),
        out.bundle
    );
}
