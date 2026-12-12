use super::*;

#[test]
fn synchronous_for_of_lowering_preserves_iterator_close_labels_bindings_and_tdz() {
    let source = r#"
        function tracked(values,options){
          options=options||{};
          let index=0;
          const stats={iteratorCalls:0,nextGets:0,nextCalls:0,returnGets:0,returnCalls:0,nextThis:true,returnThis:true};
          let iterator;
          iterator={
            get next(){
              stats.nextGets++;
              return function(){
                stats.nextThis=stats.nextThis&&this===iterator;
                stats.nextCalls++;
                if(options.nextThrow)throw new Error("next");
                if(options.primitiveStep)return 1;
                if(index>=values.length)return {done:true};
                const value=values[index++];
                if(options.valueThrow)return {done:false,get value(){throw new Error("value")}};
                return {done:false,value};
              };
            },
            get return(){
              stats.returnGets++;
              return function(){
                stats.returnThis=stats.returnThis&&this===iterator;
                stats.returnCalls++;
                if(options.closeThrow)throw new Error("close");
                if(options.returnPrimitive)return 1;
                return {done:true};
              };
            }
          };
          const iterable={
            [Symbol.iterator](){stats.iteratorCalls++;return iterator}
          };
          return {iterable,stats};
        }

        const normal=tracked([1,2]);
        const normalValues=[];
        for(const value of normal.iterable)normalValues.push(value);

        const broken=tracked([1,2]);
        for(const value of broken.iterable){if(value===1)break}

        const continued=tracked([1,2]);
        for(const value of continued.iterable){if(value===1)continue}

        const returned=tracked([7,8]);
        function first(){for(const value of returned.iterable)return value}
        const firstValue=first();

        const bodyFailure=tracked([1],{closeThrow:true});
        let bodyMessage="";
        try{for(const value of bodyFailure.iterable){throw new Error("body")}}catch(error){bodyMessage=error.message}

        const closeFailure=tracked([1],{closeThrow:true});
        let closeMessage="";
        try{for(const value of closeFailure.iterable)break}catch(error){closeMessage=error.message}

        const closePrimitive=tracked([1],{returnPrimitive:true});
        let closePrimitiveType=false;
        try{for(const value of closePrimitive.iterable)break}catch(error){closePrimitiveType=error instanceof TypeError}

        const nextFailure=tracked([1],{nextThrow:true});
        let nextMessage="";
        try{for(const value of nextFailure.iterable){}}catch(error){nextMessage=error.message}

        const primitiveStep=tracked([1],{primitiveStep:true});
        let primitiveStepType=false;
        try{for(const value of primitiveStep.iterable){}}catch(error){primitiveStepType=error instanceof TypeError}

        const valueFailure=tracked([1],{valueThrow:true});
        let valueMessage="";
        try{for(const value of valueFailure.iterable){}}catch(error){valueMessage=error.message}

        const bindingFailure=tracked([null]);
        let bindingFailureType=false;
        try{for(const {} of bindingFailure.iterable){}}catch(error){bindingFailureType=error instanceof TypeError}

        const nested=[];
        outer: for(const outerValue of [1,2]){
          const current=tracked([1,2]);
          nested.push(current.stats);
          inner: for(const innerValue of current.iterable){
            if(innerValue===1)continue outer;
          }
        }
        const sameLoop=tracked([1,2]);
        firstLabel: secondLabel: for(const value of sameLoop.iterable){
          if(value===1)continue firstLabel;
        }

        const closures=[];
        for(let value of [1,2])closures.push(()=>value);
        var varValue=0;
        for(var varValue of [3,4]){}
        let assigned=0;
        for(assigned of [5,6]){}
        let destructured=0;
        for({x:destructured} of [{x:7}]){}

        let shadow=[1];
        let directTdz=false;
        try{for(let shadow of shadow){}}catch(error){directTdz=error instanceof ReferenceError}
        let captured;
        for(let lexical of (captured=()=>lexical,[1]))break;
        let closureTdz=false;
        try{captured()}catch(error){closureTdz=error instanceof ReferenceError}

        let rhsCalls=0;
        function rhs(){rhsCalls++;return [1,2]}
        for(const value of rhs()){}

        const baseStatsOk=record=>record.stats.iteratorCalls===1&&record.stats.nextGets===1&&record.stats.nextThis&&record.stats.returnThis;
        const ok=JSON.stringify(normalValues)==="[1,2]"&&baseStatsOk(normal)&&normal.stats.nextCalls===3&&normal.stats.returnCalls===0&&
          baseStatsOk(broken)&&broken.stats.nextCalls===1&&broken.stats.returnGets===1&&broken.stats.returnCalls===1&&
          baseStatsOk(continued)&&continued.stats.nextCalls===3&&continued.stats.returnCalls===0&&
          firstValue===7&&baseStatsOk(returned)&&returned.stats.returnCalls===1&&
          bodyMessage==="body"&&bodyFailure.stats.returnCalls===1&&closeMessage==="close"&&closeFailure.stats.returnCalls===1&&
          closePrimitiveType&&closePrimitive.stats.returnCalls===1&&nextMessage==="next"&&nextFailure.stats.returnCalls===0&&
          primitiveStepType&&primitiveStep.stats.returnCalls===0&&valueMessage==="value"&&valueFailure.stats.returnCalls===0&&
          bindingFailureType&&bindingFailure.stats.returnCalls===1&&
          nested.length===2&&nested.every(stats=>stats.returnCalls===1)&&sameLoop.stats.returnCalls===0&&
          JSON.stringify(closures.map(read=>read()))==="[1,2]"&&varValue===4&&assigned===6&&destructured===7&&
          directTdz&&closureTdz&&rhsCalls===1;
        export {ok};
    "#;
    let mut readable = IncrementalBundler::new(Arc::new(MemoryFileSystem::from_files([(
        "src/index.js",
        source,
    )])));
    readable.set_target_env(wake_ecma_transform::TargetEnv::new(vec![
        wake_ecma_transform::BrowserTarget::new("chrome", "50"),
    ]));
    let readable_out = readable.build(Path::new("src/index.js"));
    assert!(!readable_out.has_errors(), "{:?}", readable_out.diagnostics);
    assert!(
        readable_out
            .bundle
            .contains("Iterator result is not an object"),
        "for-of helper must be injected: {}",
        readable_out.bundle
    );
    assert!(
        !readable_out.bundle.contains(" of "),
        "all synchronous for-of statements should be lowered: {}",
        readable_out.bundle
    );

    let mut minified = IncrementalBundler::new(Arc::new(MemoryFileSystem::from_files([(
        "src/index.js",
        source,
    )])));
    minified
        .set_target_env(wake_ecma_transform::TargetEnv::new(vec![
            wake_ecma_transform::BrowserTarget::new("chrome", "50"),
        ]))
        .enable_minify();
    let minified_out = minified.build(Path::new("src/index.js"));
    assert!(!minified_out.has_errors(), "{:?}", minified_out.diagnostics);

    if !node_available() {
        return;
    }
    for (name, output) in [("readable", &readable_out), ("minified", &minified_out)] {
        let dir = std::env::temp_dir().join(format!("wake_for_of_{name}_e2e"));
        std::fs::create_dir_all(&dir).unwrap();
        let bundle_path = dir.join("bundle.cjs");
        std::fs::write(&bundle_path, &output.bundle).unwrap();
        let script = format!(
            "const result=require({:?});if(!result.ok){{console.error(result);process.exit(2)}}",
            bundle_path.to_string_lossy()
        );
        let result = std::process::Command::new("node")
            .arg("-e")
            .arg(script)
            .output()
            .unwrap();
        assert!(
            result.status.success(),
            "{name} for-of runtime failed: {}\n{}",
            String::from_utf8_lossy(&result.stderr),
            output.bundle
        );
    }
}

#[test]
fn for_of_target_gate_and_conservative_async_using_boundaries() {
    let sync_source = "let total=0;for(const value of [1,2])total+=value;export {total};";
    let mut old = IncrementalBundler::new(Arc::new(MemoryFileSystem::from_files([(
        "src/index.js",
        sync_source,
    )])));
    old.set_target_env(wake_ecma_transform::TargetEnv::new(vec![
        wake_ecma_transform::BrowserTarget::new("chrome", "50"),
    ]));
    let old_out = old.build(Path::new("src/index.js"));
    assert!(!old_out.has_errors(), "{:?}", old_out.diagnostics);
    assert!(old_out.bundle.contains("Iterator result is not an object"));
    assert!(!old_out.bundle.contains(" of "), "{}", old_out.bundle);

    let mut native = IncrementalBundler::new(Arc::new(MemoryFileSystem::from_files([(
        "src/index.js",
        sync_source,
    )])));
    native.set_target_env(wake_ecma_transform::TargetEnv::new(vec![
        wake_ecma_transform::BrowserTarget::new("chrome", "51"),
    ]));
    let native_out = native.build(Path::new("src/index.js"));
    assert!(!native_out.has_errors(), "{:?}", native_out.diagnostics);
    assert!(native_out.bundle.contains(" of "), "{}", native_out.bundle);
    assert!(
        !native_out
            .bundle
            .contains("Iterator result is not an object")
    );

    let boundary_source = r#"
        async function consume(values){for await(const value of values){use(value)}}
        for(using resource of resources){use(resource)}
        export {consume};
    "#;
    let mut boundaries = IncrementalBundler::new(Arc::new(MemoryFileSystem::from_files([(
        "src/index.js",
        boundary_source,
    )])));
    boundaries.set_target_env(wake_ecma_transform::TargetEnv::new(vec![
        wake_ecma_transform::BrowserTarget::new("chrome", "40"),
    ]));
    let boundary_out = boundaries.build(Path::new("src/index.js"));
    assert!(!boundary_out.has_errors(), "{:?}", boundary_out.diagnostics);
    assert!(boundary_out.bundle.contains("for await ("));
    assert!(
        boundary_out
            .bundle
            .contains("for (using resource of resources)")
    );
    assert!(
        !boundary_out
            .bundle
            .contains("Iterator result is not an object"),
        "preserved async/using loops must not allocate the sync helper: {}",
        boundary_out.bundle
    );
}

#[test]
fn default_browser_baseline_and_runtime_target_switch_do_not_reuse_old_ast() {
    let fs = Arc::new(MemoryFileSystem::from_files([(
        "src/index.js",
        "let total=0;for(const value of [1,2])total+=value;const nested={value:total};export const result=nested?.value;",
    )]));
    let mut bundler = IncrementalBundler::new(fs);

    let baseline = bundler.build(Path::new("src/index.js"));
    assert!(!baseline.has_errors(), "{:?}", baseline.diagnostics);
    assert!(baseline.bundle.contains(" of "), "{}", baseline.bundle);
    assert!(baseline.bundle.contains("?."), "{}", baseline.bundle);
    assert!(
        !baseline.bundle.contains("Iterator result is not an object"),
        "{}",
        baseline.bundle
    );

    bundler.set_target_env(wake_ecma_transform::TargetEnv::new(vec![
        wake_ecma_transform::BrowserTarget::new("chrome", "50"),
    ]));
    let legacy = bundler.build(Path::new("src/index.js"));
    assert!(!legacy.has_errors(), "{:?}", legacy.diagnostics);
    assert!(!legacy.bundle.contains(" of "), "{}", legacy.bundle);
    assert!(!legacy.bundle.contains("?."), "{}", legacy.bundle);
    assert!(
        legacy.bundle.contains("Iterator result is not an object"),
        "{}",
        legacy.bundle
    );

    bundler.set_target_env(wake_ecma_transform::TargetEnv::default());
    let restored = bundler.build(Path::new("src/index.js"));
    assert!(!restored.has_errors(), "{:?}", restored.diagnostics);
    assert!(restored.bundle.contains(" of "), "{}", restored.bundle);
    assert!(restored.bundle.contains("?."), "{}", restored.bundle);
    assert!(
        !restored.bundle.contains("Iterator result is not an object"),
        "{}",
        restored.bundle
    );
}

#[test]
fn lowered_for_of_destructuring_head_preserves_rhs_tdz() {
    let source = r#"
        let shadow=[{shadow:1}];
        let directTdz=false;
        try{
          for(let {shadow} of shadow){}
        }catch(error){
          directTdz=error instanceof ReferenceError;
        }

        let captured;
        for(let {value:inner} of (captured=()=>inner,[{value:1}]))break;
        let closureTdz=false;
        try{
          captured();
        }catch(error){
          closureTdz=error instanceof ReferenceError;
        }

        export const ok=directTdz&&closureTdz;
    "#;

    for (name, minify) in [("readable", false), ("minified", true)] {
        let mut bundler = IncrementalBundler::new(Arc::new(MemoryFileSystem::from_files([(
            "src/index.js",
            source,
        )])));
        bundler.set_target_env(wake_ecma_transform::TargetEnv::new(vec![
            wake_ecma_transform::BrowserTarget::new("chrome", "40"),
        ]));
        if minify {
            bundler.enable_minify();
        }
        let output = bundler.build(Path::new("src/index.js"));
        assert!(!output.has_errors(), "{:?}", output.diagnostics);
        assert!(
            !output.bundle.contains(" of "),
            "sync for-of must be lowered after destructuring: {}",
            output.bundle
        );
        if !node_available() {
            continue;
        }
        let dir = std::env::temp_dir().join(format!("wake_for_of_destructuring_tdz_{name}_e2e"));
        std::fs::create_dir_all(&dir).unwrap();
        let bundle_path = dir.join("bundle.cjs");
        std::fs::write(&bundle_path, &output.bundle).unwrap();
        let script = format!(
            "const result=require({:?});if(!result.ok){{console.error(result);process.exit(2)}}",
            bundle_path.to_string_lossy()
        );
        let result = std::process::Command::new("node")
            .arg("-e")
            .arg(script)
            .output()
            .unwrap();
        assert!(
            result.status.success(),
            "{name} destructuring for-of TDZ runtime failed: {}\n{}",
            String::from_utf8_lossy(&result.stderr),
            output.bundle
        );
    }
}
