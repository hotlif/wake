use super::*;

#[test]
fn super_member_spread_preserves_receiver_order_and_direct_super_call() {
    let fs = Arc::new(MemoryFileSystem::from_files([(
        "src/index.js",
        "const order=[]; \
         function key(){order.push('key');return 'collect'} \
         const iterable={\
           [Symbol.iterator](){\
             order.push('iterator');let index=0;\
             return {next(){order.push('next'+index);return index<2?{done:false,value:++index}:{done:true}}}\
           }\
         };\
         class Base {\
           constructor(value){this.base=value}\
           collect(a,b){order.push('call');return [this.base,a,b,this instanceof Derived]}\
         }\
         class Derived extends Base {\
           constructor(...args){super(...args)}\
           simple(args){return super.collect(...args)}\
           computed(){return super[key()](...iterable)}\
         }\
         const value=new Derived(10);\
         const simple=value.simple([3,4]);\
         order.length=0;\
         const computed=value.computed();\
         export {simple,computed,order};",
    )]));
    let mut bundler = IncrementalBundler::new(fs);
    bundler.set_target_env(wake_ecma_transform::TargetEnv::new(vec![
        wake_ecma_transform::BrowserTarget::new("chrome", "40"),
    ]));
    let out = bundler.build(Path::new("src/index.js"));
    assert!(!out.has_errors(), "{:?}", out.diagnostics);
    assert!(
        out.bundle.contains("super.collect.apply(this"),
        "simple super member call must use lexical this: {}",
        out.bundle
    );
    assert!(
        out.bundle.contains("super[key()].apply(this"),
        "computed super member call must use lexical this: {}",
        out.bundle
    );
    assert!(
        out.bundle.contains("super(...args)"),
        "direct super spread must remain syntactic until class lowering: {}",
        out.bundle
    );
    assert!(
        !out.bundle.contains("super.apply"),
        "direct super spread must never become super.apply: {}",
        out.bundle
    );

    if !node_available() {
        return;
    }
    let dir = std::env::temp_dir().join("wake_super_spread_transform_e2e");
    std::fs::create_dir_all(&dir).unwrap();
    let bundle_path = dir.join("bundle.cjs");
    std::fs::write(&bundle_path, &out.bundle).unwrap();
    let script = format!(
        "const r=require({:?});\
         if(JSON.stringify(r.simple)!=='[10,3,4,true]'||\
            JSON.stringify(r.computed)!=='[10,1,2,true]'||\
            JSON.stringify(r.order)!=='[\"key\",\"iterator\",\"next0\",\"next1\",\"next2\",\"call\"]')process.exit(2);",
        bundle_path.to_string_lossy()
    );
    let output = std::process::Command::new("node")
        .arg("-e")
        .arg(script)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "super spread runtime failed: {}\n{}",
        String::from_utf8_lossy(&output.stderr),
        out.bundle
    );
}

#[test]
fn optional_calls_with_spread_short_circuit_and_preserve_receiver() {
    let fs = Arc::new(MemoryFileSystem::from_files([(
        "src/index.js",
        "let iterations=0,receiverCalls=0; \
         const args={ [Symbol.iterator](){let done=false;return {next(){iterations++;if(done)return {done:true};done=true;return {done:false,value:4}}}}}; \
         const missing=null; const skipped=missing?.(...args); \
         const receiver={base:3,method(value){return this.base+value}}; \
         function getReceiver(){receiverCalls++;return receiver} \
         const result=getReceiver().method?.(...args); \
         export {skipped,result,iterations,receiverCalls};",
    )]));
    let mut bundler = IncrementalBundler::new(fs);
    // Chrome 45 supports arrows, but still needs spread and optional-chaining lowering.
    bundler.set_target_env(wake_ecma_transform::TargetEnv::new(vec![
        wake_ecma_transform::BrowserTarget::new("chrome", "45"),
    ]));
    let out = bundler.build(Path::new("src/index.js"));
    assert!(!out.has_errors(), "{:?}", out.diagnostics);
    assert!(!out.bundle.contains("?."), "{}", out.bundle);
    assert!(!out.bundle.contains("...args"), "{}", out.bundle);

    if !node_available() {
        return;
    }
    let dir = std::env::temp_dir().join("wake_optional_spread_e2e");
    std::fs::create_dir_all(&dir).unwrap();
    let bundle_path = dir.join("bundle.cjs");
    std::fs::write(&bundle_path, &out.bundle).unwrap();
    let script = format!(
        "const r=require({:?});if(r.skipped!==undefined||r.result!==7||r.iterations!==2||r.receiverCalls!==1)process.exit(2);",
        bundle_path.to_string_lossy()
    );
    let output = std::process::Command::new("node")
        .arg("-e")
        .arg(script)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "optional spread runtime failed: {}\n{}",
        String::from_utf8_lossy(&output.stderr),
        out.bundle
    );
}

#[test]
fn variable_destructuring_lowers_nested_defaults_and_array_rest() {
    let fs = Arc::new(MemoryFileSystem::from_files([(
        "src/index.js",
        "let rhsCalls=0,nestedGets=0; \
         function source(){rhsCalls++;return {a:2,get nested(){nestedGets++;return {b:undefined}}}} \
         const {a,nested:{b=5}}=source(); \
         const iterable=new Set([10,20,30,40]); \
         const [first,,third,...tail]=iterable; \
         export {a,b,first,third,tail,rhsCalls,nestedGets};",
    )]));
    let mut bundler = IncrementalBundler::new(fs);
    bundler.set_target_env(wake_ecma_transform::TargetEnv::new(vec![
        wake_ecma_transform::BrowserTarget::new("chrome", "40"),
    ]));
    let out = bundler.build(Path::new("src/index.js"));
    assert!(!out.has_errors(), "{:?}", out.diagnostics);
    assert!(!out.bundle.contains("const {"), "{}", out.bundle);
    assert!(!out.bundle.contains("const ["), "{}", out.bundle);
    assert!(out.bundle.contains("Symbol.iterator"), "{}", out.bundle);

    if !node_available() {
        return;
    }
    let dir = std::env::temp_dir().join("wake_destructuring_e2e");
    std::fs::create_dir_all(&dir).unwrap();
    let bundle_path = dir.join("bundle.cjs");
    std::fs::write(&bundle_path, &out.bundle).unwrap();
    let script = format!(
        "const r=require({:?});if(r.a!==2||r.b!==5||r.first!==10||r.third!==30||JSON.stringify(r.tail)!=='[40]'||r.rhsCalls!==1||r.nestedGets!==1)process.exit(2);",
        bundle_path.to_string_lossy()
    );
    let output = std::process::Command::new("node")
        .arg("-e")
        .arg(script)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "destructuring runtime failed: {}\n{}",
        String::from_utf8_lossy(&output.stderr),
        out.bundle
    );
}

#[test]
fn destructuring_materializes_only_needed_iterator_values() {
    let fs = Arc::new(MemoryFileSystem::from_files([(
        "src/index.js",
        r#"
        const log=[];
        function tracked(name,values){
          return {[Symbol.iterator](){
            log.push(name+":iterator");
            let index=0;
            return {
              next(){
                log.push(name+":next"+index);
                return index<values.length
                  ? {done:false,value:values[index++]}
                  : {done:true};
              },
              return(){log.push(name+":return");return {done:true}}
            };
          }};
        }
        const []=tracked("empty",[1]);
        const [,second,third=30]=tracked("limited",[10,20,undefined,40]);
        const [head,...tail]=tracked("rest",[1,2,3]);
        let assigned;
        [assigned]=tracked("assignment",[9,10]);
        let generatorClosed=false,generatorYieldedSecond=false;
        function* generated(){try{yield 11;generatorYieldedSecond=true;yield 12}finally{generatorClosed=true}}
        const [generatedFirst]=generated();
        const [unicodeFirst]="😀x";
        const originalSymbol=Symbol;
        global.Symbol=undefined;
        const [unicodeFallback]="😀x";
        global.Symbol=originalSymbol;
        let arrayTailReads=0;
        const arrayValue=[4];
        Object.defineProperty(arrayValue,1,{get(){arrayTailReads++;return 5}});
        const [arrayFirst]=arrayValue;
        const [...[nestedFirst,nestedSecond]]=tracked("nested",[6,7,8]);
        export {log,second,third,head,tail,assigned,generatorClosed,generatorYieldedSecond,generatedFirst,unicodeFirst,unicodeFallback,arrayFirst,arrayTailReads,nestedFirst,nestedSecond};
        "#,
    )]));
    let mut bundler = IncrementalBundler::new(fs);
    bundler.set_target_env(wake_ecma_transform::TargetEnv::new(vec![
        wake_ecma_transform::BrowserTarget::new("chrome", "40"),
    ]));
    let out = bundler.build(Path::new("src/index.js"));
    assert!(!out.has_errors(), "{:?}", out.diagnostics);
    assert!(out.bundle.contains("(value, limit)"), "{}", out.bundle);
    assert!(out.bundle.contains(", 0)"), "{}", out.bundle);
    assert!(out.bundle.contains(", 3)"), "{}", out.bundle);

    if !node_available() {
        return;
    }
    let dir = std::env::temp_dir().join("wake_destructuring_iterator_limit_e2e");
    std::fs::create_dir_all(&dir).unwrap();
    let bundle_path = dir.join("bundle.cjs");
    std::fs::write(&bundle_path, &out.bundle).unwrap();
    let script = format!(
        r#"const r=require({:?});
        const expected=["empty:iterator","empty:return","limited:iterator","limited:next0","limited:next1","limited:next2","limited:return","rest:iterator","rest:next0","rest:next1","rest:next2","rest:next3","assignment:iterator","assignment:next0","assignment:return","nested:iterator","nested:next0","nested:next1","nested:next2","nested:next3"];
        if(JSON.stringify(r.log)!==JSON.stringify(expected)||r.second!==20||r.third!==30||r.head!==1||JSON.stringify(r.tail)!=='[2,3]'||r.assigned!==9||!r.generatorClosed||r.generatorYieldedSecond||r.generatedFirst!==11||r.unicodeFirst!=="😀"||r.unicodeFallback!=="😀"||r.arrayFirst!==4||r.arrayTailReads!==0||r.nestedFirst!==6||r.nestedSecond!==7)process.exit(2);"#,
        bundle_path.to_string_lossy()
    );
    let output = std::process::Command::new("node")
        .arg("-e")
        .arg(script)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "limited destructuring runtime failed: {}\n{}",
        String::from_utf8_lossy(&output.stderr),
        out.bundle
    );
}

#[test]
fn complex_destructuring_parameters_lower_in_functions_and_methods() {
    let fs = Arc::new(MemoryFileSystem::from_files([(
        "src/index.js",
        "function sum({a,nested:{b=2}}={a:1,nested:{}},[first,...rest]=[3,4,5]){return a+b+first+rest.length} \
         const object={method({value}){return value*2}}; \
         const direct=sum({a:10,nested:{}},new Set([20,30,40])); \
         const defaults=sum(); \
         const method=object.method({value:6}); \
         export {direct,defaults,method};",
    )]));
    let mut bundler = IncrementalBundler::new(fs);
    bundler.set_target_env(wake_ecma_transform::TargetEnv::new(vec![
        wake_ecma_transform::BrowserTarget::new("chrome", "40"),
    ]));
    let out = bundler.build(Path::new("src/index.js"));
    assert!(!out.has_errors(), "{:?}", out.diagnostics);
    assert!(!out.bundle.contains("function sum({"), "{}", out.bundle);
    assert!(
        !out.bundle.contains("method: function ({"),
        "{}",
        out.bundle
    );

    if !node_available() {
        return;
    }
    let dir = std::env::temp_dir().join("wake_complex_params_e2e");
    std::fs::create_dir_all(&dir).unwrap();
    let bundle_path = dir.join("bundle.cjs");
    std::fs::write(&bundle_path, &out.bundle).unwrap();
    let script = format!(
        "const r=require({:?});if(r.direct!==34||r.defaults!==8||r.method!==12)process.exit(2);",
        bundle_path.to_string_lossy()
    );
    let output = std::process::Command::new("node")
        .arg("-e")
        .arg(script)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "complex parameters runtime failed: {}\n{}",
        String::from_utf8_lossy(&output.stderr),
        out.bundle
    );
}

#[test]
fn object_spread_copies_enumerable_string_and_symbol_properties() {
    let fs = Arc::new(MemoryFileSystem::from_files([(
        "src/index.js",
        "const symbol=Symbol('value');let gets=0; \
         const source={get a(){gets++;return 2},[symbol]:3}; \
         Object.defineProperty(source,'hidden',{value:9,enumerable:false}); \
         const result={before:1,...null,...source,a:4,after:5}; \
         export {result,symbol,gets};",
    )]));
    let mut bundler = IncrementalBundler::new(fs);
    bundler.set_target_env(wake_ecma_transform::TargetEnv::new(vec![
        wake_ecma_transform::BrowserTarget::new("chrome", "40"),
    ]));
    let out = bundler.build(Path::new("src/index.js"));
    assert!(!out.has_errors(), "{:?}", out.diagnostics);
    assert!(!out.bundle.contains("...source"), "{}", out.bundle);
    assert!(
        out.bundle.contains("getOwnPropertySymbols"),
        "{}",
        out.bundle
    );

    if !node_available() {
        return;
    }
    let dir = std::env::temp_dir().join("wake_object_spread_e2e");
    std::fs::create_dir_all(&dir).unwrap();
    let bundle_path = dir.join("bundle.cjs");
    std::fs::write(&bundle_path, &out.bundle).unwrap();
    let script = format!(
        "const r=require({:?});if(r.result.before!==1||r.result.a!==4||r.result.after!==5||r.result[r.symbol]!==3||'hidden' in r.result||r.gets!==1)process.exit(2);",
        bundle_path.to_string_lossy()
    );
    let output = std::process::Command::new("node")
        .arg("-e")
        .arg(script)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "object spread runtime failed: {}\n{}",
        String::from_utf8_lossy(&output.stderr),
        out.bundle
    );
}

#[test]
fn object_spread_preserves_explicit_descriptors_and_proto_setters() {
    let fs = Arc::new(MemoryFileSystem::from_files([(
        "src/index.js",
        "let getCalls=0,setCalls=0,pairSet=0; \
         const baseA={base:'a'},baseB={base:'b'},inherited={}; \
         Object.defineProperty(inherited,'blocked',{set(v){setCalls++}}); \
         const sym=Symbol('s'),order=[]; \
         const key={toString(){order.push('key');return 'computed'}}; \
         function makeSpread(){order.push('spread');return {spread:1,blocked:4}} \
         const result={__proto__:inherited,...makeSpread(),get kept(){getCalls++;return 7},set pair(v){pairSet=v},get pair(){return 6},method(){return this.spread+10},blocked:5,[key]:(order.push('value'),2),[sym]:(order.push('symbol'),3)}; \
         const builtGetCalls=getCalls,builtSetCalls=setCalls,kept=Object.getOwnPropertyDescriptor(result,'kept'); \
         result.pair=8;const firstPairSet=pairSet,pairValue=result.pair; \
         const overwritten={...{},get x(){getCalls++;return 1},...{x:9}}; \
         const overwrittenDescriptor=Object.getOwnPropertyDescriptor(overwritten,'x'); \
         const pairedAcrossSpread={...{},get y(){return 4},...{},set y(v){pairSet=v}}; \
         const acrossValue=pairedAcrossSpread.y;pairedAcrossSpread.y=12; \
         const acrossPairSet=pairSet,acrossDescriptor=Object.getOwnPropertyDescriptor(pairedAcrossSpread,'y'); \
         const before={__proto__:baseA,...{x:1}},after={...{x:1},__proto__:baseB}; \
         const ignored={...{},__proto__:1},nil={...{},__proto__:null}; \
         const functionProto=function(){};const functionBased={...{},__proto__:functionProto}; \
         const computed={...{},['__proto__']:23}; \
         const __proto__=31,shorthand={...{},__proto__}; \
         const protoMethod={...{},__proto__(){return 33}}; \
         const ownKeys=Reflect.ownKeys(result); \
         export {result,sym,order,builtGetCalls,builtSetCalls,kept,firstPairSet,pairValue,overwrittenDescriptor,getCalls,acrossValue,acrossPairSet,acrossDescriptor,before,after,baseA,baseB,ignored,nil,functionBased,functionProto,computed,shorthand,protoMethod,ownKeys};",
    )]));

    let mut old = IncrementalBundler::new(fs.clone());
    old.set_target_env(wake_ecma_transform::TargetEnv::new(vec![
        wake_ecma_transform::BrowserTarget::new("chrome", "40"),
    ]));
    let lowered = old.build(Path::new("src/index.js"));
    assert!(!lowered.has_errors(), "{:?}", lowered.diagnostics);
    assert!(
        !lowered.bundle.contains("...makeSpread"),
        "{}",
        lowered.bundle
    );
    assert!(
        lowered.bundle.contains(".define = function"),
        "{}",
        lowered.bundle
    );
    assert!(
        lowered.bundle.contains(".proto = function"),
        "{}",
        lowered.bundle
    );

    let modern = IncrementalBundler::new(fs).build(Path::new("src/index.js"));
    assert!(!modern.has_errors(), "{:?}", modern.diagnostics);
    assert!(modern.bundle.contains("...makeSpread"), "{}", modern.bundle);
    assert!(
        !modern.bundle.contains(".define = function"),
        "{}",
        modern.bundle
    );

    if !node_available() {
        return;
    }
    let dir = std::env::temp_dir().join("wake_object_spread_descriptors_e2e");
    std::fs::create_dir_all(&dir).unwrap();
    let bundle_path = dir.join("bundle.cjs");
    std::fs::write(&bundle_path, &lowered.bundle).unwrap();
    let script = format!(
        "const r=require({:?});const own=Object.prototype.hasOwnProperty;\
         if(r.builtGetCalls!==0||r.builtSetCalls!==0||typeof r.kept.get!=='function'||'value' in r.kept||\
            r.firstPairSet!==8||r.pairValue!==6||r.result.method()!==11||r.result.blocked!==5||\
            r.overwrittenDescriptor.value!==9||r.getCalls!==0||r.acrossValue!==4||r.acrossPairSet!==12||\
            typeof r.acrossDescriptor.get!=='function'||typeof r.acrossDescriptor.set!=='function'||\
            Object.getPrototypeOf(r.before)!==r.baseA||Object.getPrototypeOf(r.after)!==r.baseB||\
            Object.getPrototypeOf(r.ignored)!==Object.prototype||Object.getPrototypeOf(r.nil)!==null||\
            Object.getPrototypeOf(r.functionBased)!==r.functionProto||\
            !own.call(r.computed,'__proto__')||r.computed.__proto__!==23||Object.getPrototypeOf(r.computed)!==Object.prototype||\
            !own.call(r.shorthand,'__proto__')||r.shorthand.__proto__!==31||\
            !own.call(r.protoMethod,'__proto__')||r.protoMethod.__proto__()!==33||\
            r.order.join(',')!=='spread,key,value,symbol'||r.ownKeys[r.ownKeys.length-1]!==r.sym)process.exit(2);",
        bundle_path.to_string_lossy()
    );
    let output = std::process::Command::new("node")
        .arg("-e")
        .arg(script)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "object descriptor/proto spread runtime failed: {}\n{}",
        String::from_utf8_lossy(&output.stderr),
        lowered.bundle
    );
}

#[test]
fn object_rest_excludes_static_computed_and_symbol_keys_once() {
    let fs = Arc::new(MemoryFileSystem::from_files([(
        "src/index.js",
        "const symbol=Symbol('s');let keyCalls=0,gets=0; \
         function key(){keyCalls++;return 'a'} \
         const source={get a(){gets++;return 1},b:2,[symbol]:3}; \
         const {[key()]:a,[symbol]:s,...rest}=source; \
         function pick({x,...tail}){return [x,tail]} \
         const picked=pick({x:4,y:5}); \
         export {a,s,rest,picked,keyCalls,gets,symbol};",
    )]));
    let mut bundler = IncrementalBundler::new(fs);
    bundler.set_target_env(wake_ecma_transform::TargetEnv::new(vec![
        wake_ecma_transform::BrowserTarget::new("chrome", "40"),
    ]));
    let out = bundler.build(Path::new("src/index.js"));
    assert!(!out.has_errors(), "{:?}", out.diagnostics);
    assert!(!out.bundle.contains("...rest"), "{}", out.bundle);
    assert!(!out.bundle.contains("...tail"), "{}", out.bundle);
    assert!(out.bundle.contains(".rest("), "{}", out.bundle);

    if !node_available() {
        return;
    }
    let dir = std::env::temp_dir().join("wake_object_rest_e2e");
    std::fs::create_dir_all(&dir).unwrap();
    let bundle_path = dir.join("bundle.cjs");
    std::fs::write(&bundle_path, &out.bundle).unwrap();
    let script = format!(
        "const r=require({:?});if(r.a!==1||r.s!==3||r.rest.b!==2||'a' in r.rest||r.symbol in r.rest||r.picked[0]!==4||r.picked[1].y!==5||'x' in r.picked[1]||r.keyCalls!==1||r.gets!==1)process.exit(2);",
        bundle_path.to_string_lossy()
    );
    let output = std::process::Command::new("node")
        .arg("-e")
        .arg(script)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "object rest runtime failed: {}\n{}",
        String::from_utf8_lossy(&output.stderr),
        out.bundle
    );
}

#[test]
fn empty_object_binding_patterns_throw_before_later_work() {
    let fs = Arc::new(MemoryFileSystem::from_files([(
        "src/index.js",
        "let calls=0;function source(value){calls++;return value} \
         function throws(callback){try{callback();return false}catch(error){return error instanceof TypeError}} \
         const variableThrows=throws(function(){const {}=source(null)}); \
         function parameter({}){} \
         const parameterThrows=throws(function(){parameter(source(undefined))}); \
         const catchThrows=throws(function(){try{throw source(null)}catch({}){}}); \
         const loopThrows=throws(function(){for(const {} of [source(undefined)]){}}); \
         export {calls,variableThrows,parameterThrows,catchThrows,loopThrows};",
    )]));
    let mut bundler = IncrementalBundler::new(fs);
    bundler.set_target_env(wake_ecma_transform::TargetEnv::new(vec![
        wake_ecma_transform::BrowserTarget::new("chrome", "40"),
    ]));
    let out = bundler.build(Path::new("src/index.js"));
    assert!(!out.has_errors(), "{:?}", out.diagnostics);
    assert!(!out.bundle.contains("const {}"), "{}", out.bundle);
    assert!(
        !out.bundle.contains("function parameter({})"),
        "{}",
        out.bundle
    );
    assert!(!out.bundle.contains("catch ({})"), "{}", out.bundle);

    if !node_available() {
        return;
    }
    let dir = std::env::temp_dir().join("wake_empty_object_bindings_e2e");
    std::fs::create_dir_all(&dir).unwrap();
    let bundle_path = dir.join("bundle.cjs");
    std::fs::write(&bundle_path, &out.bundle).unwrap();
    let script = format!(
        "const r=require({:?});if(r.calls!==4||!r.variableThrows||!r.parameterThrows||!r.catchThrows||!r.loopThrows)process.exit(2);",
        bundle_path.to_string_lossy()
    );
    let output = std::process::Command::new("node")
        .arg("-e")
        .arg(script)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "empty object binding runtime failed: {}\n{}",
        String::from_utf8_lossy(&output.stderr),
        out.bundle
    );
}

#[test]
fn object_rest_uses_property_keys_for_numeric_symbol_and_object_keys() {
    let fs = Arc::new(MemoryFileSystem::from_files([(
        "src/index.js",
        "const symbol=Symbol('symbol');let keyCalls=0,conversions=0,hints=[]; \
         const objectKey={};objectKey[Symbol.toPrimitive]=function(hint){conversions++;hints.push(hint);return 'chosen'}; \
         function key(){keyCalls++;return objectKey} \
         const source={1:'one',chosen:'selected',keep:3,[symbol]:4}; \
         const {1:one,[key()]:chosen,[symbol]:symbolValue,...rest}=source; \
         export {one,chosen,symbolValue,rest,symbol,keyCalls,conversions,hints};",
    )]));
    let mut bundler = IncrementalBundler::new(fs);
    bundler.set_target_env(wake_ecma_transform::TargetEnv::new(vec![
        wake_ecma_transform::BrowserTarget::new("chrome", "55"),
    ]));
    let out = bundler.build(Path::new("src/index.js"));
    assert!(!out.has_errors(), "{:?}", out.diagnostics);
    assert!(!out.bundle.contains("...rest"), "{}", out.bundle);
    assert!(out.bundle.contains("String("), "{}", out.bundle);

    if !node_available() {
        return;
    }
    let dir = std::env::temp_dir().join("wake_object_rest_property_keys_e2e");
    std::fs::create_dir_all(&dir).unwrap();
    let bundle_path = dir.join("bundle.cjs");
    std::fs::write(&bundle_path, &out.bundle).unwrap();
    let script = format!(
        "const r=require({:?});if(r.one!=='one'||r.chosen!=='selected'||r.symbolValue!==4||r.rest.keep!==3||'1' in r.rest||'chosen' in r.rest||r.symbol in r.rest||r.keyCalls!==1||r.conversions!==1||JSON.stringify(r.hints)!=='[\"string\"]')process.exit(2);",
        bundle_path.to_string_lossy()
    );
    let output = std::process::Command::new("node")
        .arg("-e")
        .arg(script)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "object-rest property-key runtime failed: {}\n{}",
        String::from_utf8_lossy(&output.stderr),
        out.bundle
    );
}

#[test]
fn destructuring_assignments_lower_in_order_and_return_the_rhs() {
    let fs = Arc::new(MemoryFileSystem::from_files([(
        "src/index.js",
        "const log=[];let sourceObject,memberHits=0,assigned=0;const holder={get value(){return assigned},set value(value){log.push('set');assigned=value}}; \
         function rhs(){log.push('rhs');sourceObject={get chosen(){log.push('get');return undefined},nested:{value:8},keep:9};return sourceObject} \
         function key(){log.push('key');return 'chosen'} \
         function fallback(){log.push('default');return 4} \
         function target(){log.push('target');memberHits++;return holder} \
         let nested,rest;const returned=({[key()]:target().value=fallback(),nested:{value:nested},...rest}=rhs()); \
         let first,nestedArray,tail;const arraySource=new Set([undefined,{deep:6},7,8]); \
         const arrayReturned=([first=5,{deep:nestedArray},...tail]=arraySource); \
         let rawNested,rawRest;[{deep:rawNested,...rawRest}]=[{deep:10,extra:11}]; \
         export {log,holder,nested,rest,memberHits,first,nestedArray,tail,returned,sourceObject,arrayReturned,arraySource,rawNested,rawRest};",
    )]));

    let mut old = IncrementalBundler::new(fs.clone());
    old.set_target_env(wake_ecma_transform::TargetEnv::new(vec![
        wake_ecma_transform::BrowserTarget::new("chrome", "40"),
    ]));
    let lowered = old.build(Path::new("src/index.js"));
    assert!(!lowered.has_errors(), "{:?}", lowered.diagnostics);
    assert!(!lowered.bundle.contains("...rest"), "{}", lowered.bundle);
    assert!(!lowered.bundle.contains("...tail"), "{}", lowered.bundle);
    assert!(!lowered.bundle.contains("...rawRest"), "{}", lowered.bundle);
    assert!(!lowered.bundle.contains("=>"), "{}", lowered.bundle);
    assert!(lowered.bundle.contains(".rest("), "{}", lowered.bundle);

    let modern = IncrementalBundler::new(fs).build(Path::new("src/index.js"));
    assert!(!modern.has_errors(), "{:?}", modern.diagnostics);
    assert!(modern.bundle.contains("...rest"), "{}", modern.bundle);
    assert!(modern.bundle.contains("...tail"), "{}", modern.bundle);
    assert!(modern.bundle.contains("...rawRest"), "{}", modern.bundle);

    if !node_available() {
        return;
    }
    let dir = std::env::temp_dir().join("wake_assignment_destructuring_e2e");
    std::fs::create_dir_all(&dir).unwrap();
    let bundle_path = dir.join("bundle.cjs");
    std::fs::write(&bundle_path, &lowered.bundle).unwrap();
    let script = format!(
        "const r=require({:?});if(JSON.stringify(r.log)!=='[\"rhs\",\"key\",\"target\",\"get\",\"default\",\"set\"]'||r.holder.value!==4||r.nested!==8||r.rest.keep!==9||'chosen' in r.rest||'nested' in r.rest||r.memberHits!==1||r.first!==5||r.nestedArray!==6||JSON.stringify(r.tail)!=='[7,8]'||r.returned!==r.sourceObject||r.arrayReturned!==r.arraySource||r.rawNested!==10||r.rawRest.extra!==11||'deep' in r.rawRest)process.exit(2);",
        bundle_path.to_string_lossy()
    );
    let output = std::process::Command::new("node")
        .arg("-e")
        .arg(script)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "assignment destructuring runtime failed: {}\n{}",
        String::from_utf8_lossy(&output.stderr),
        lowered.bundle
    );
}

#[test]
fn destructuring_assignment_for_heads_lower_for_in_of_and_for_await() {
    let fs = Arc::new(MemoryFileSystem::from_files([(
        "src/index.js",
        "let first,tail,keyValue,objectRest;const member={};let defaultHits=0;const __wake_t0='collision'; \
         for ([first=++defaultHits,...tail] of [[undefined,2,3]]) {} \
         for ({chosen:member.value,...objectRest} of [{chosen:4,keep:5}]) {} \
         for ([keyValue] in {xy:1}) {} \
         const pending=(async function(){let awaited,awaitRest;for await ({value:awaited,...awaitRest} of [{value:6,extra:7}]){}return [awaited,awaitRest.extra]})(); \
         export {first,tail,keyValue,objectRest,member,defaultHits,__wake_t0,pending};",
    )]));

    let mut old = IncrementalBundler::new(fs.clone());
    old.set_target_env(wake_ecma_transform::TargetEnv::new(vec![
        wake_ecma_transform::BrowserTarget::new("chrome", "40"),
    ]));
    let lowered = old.build(Path::new("src/index.js"));
    assert!(!lowered.has_errors(), "{:?}", lowered.diagnostics);
    assert!(!lowered.bundle.contains("for (["), "{}", lowered.bundle);
    assert!(!lowered.bundle.contains("for ({"), "{}", lowered.bundle);
    assert!(
        !lowered.bundle.contains("for await ({"),
        "{}",
        lowered.bundle
    );
    assert!(
        lowered.bundle.contains("for (var __wake_t"),
        "{}",
        lowered.bundle
    );
    assert!(lowered.bundle.contains(".rest("), "{}", lowered.bundle);
    assert!(!lowered.bundle.contains("=>"), "{}", lowered.bundle);

    let mut object_rest_only = IncrementalBundler::new(fs.clone());
    object_rest_only.set_target_env(wake_ecma_transform::TargetEnv::new(vec![
        wake_ecma_transform::BrowserTarget::new("chrome", "55"),
    ]));
    let rest_lowered = object_rest_only.build(Path::new("src/index.js"));
    assert!(!rest_lowered.has_errors(), "{:?}", rest_lowered.diagnostics);
    assert!(
        rest_lowered.bundle.contains("...tail"),
        "{}",
        rest_lowered.bundle
    );
    assert!(
        !rest_lowered.bundle.contains("...objectRest"),
        "{}",
        rest_lowered.bundle
    );
    assert!(
        !rest_lowered.bundle.contains("...awaitRest"),
        "{}",
        rest_lowered.bundle
    );

    let modern = IncrementalBundler::new(fs).build(Path::new("src/index.js"));
    assert!(!modern.has_errors(), "{:?}", modern.diagnostics);
    assert!(modern.bundle.contains("...tail"), "{}", modern.bundle);
    assert!(modern.bundle.contains("...objectRest"), "{}", modern.bundle);
    assert!(modern.bundle.contains("...awaitRest"), "{}", modern.bundle);

    if !node_available() {
        return;
    }
    let dir = std::env::temp_dir().join("wake_for_target_destructuring_e2e");
    std::fs::create_dir_all(&dir).unwrap();
    let bundle_path = dir.join("bundle.cjs");
    std::fs::write(&bundle_path, &lowered.bundle).unwrap();
    let script = format!(
        "(async()=>{{const r=require({:?});const pending=await r.pending;if(r.first!==1||JSON.stringify(r.tail)!=='[2,3]'||r.keyValue!=='x'||r.member.value!==4||r.objectRest.keep!==5||'chosen' in r.objectRest||r.defaultHits!==1||r.__wake_t0!=='collision'||JSON.stringify(pending)!=='[6,7]')process.exit(2)}})().catch(error=>{{console.error(error);process.exit(3)}});",
        bundle_path.to_string_lossy()
    );
    let output = std::process::Command::new("node")
        .arg("-e")
        .arg(script)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "for-head destructuring runtime failed: {}\n{}",
        String::from_utf8_lossy(&output.stderr),
        lowered.bundle
    );
}

#[test]
fn destructuring_assignment_for_heads_preserve_super_and_await_context() {
    let fs = Arc::new(MemoryFileSystem::from_files([(
        "src/index.js",
        "class Base{set slot(value){this.seen=value}}class Derived extends Base{run(values){for ({value:super.slot} of values){}return this.seen}} \
         async function pick(values){let value;for ([value=await Promise.resolve(3)] of values){}return value} \
         export const result=new Derived().run([{value:2}]);export const pending=pick([[undefined]]);",
    )]));
    let mut bundler = IncrementalBundler::new(fs);
    bundler.set_target_env(wake_ecma_transform::TargetEnv::new(vec![
        wake_ecma_transform::BrowserTarget::new("chrome", "40"),
    ]));
    let out = bundler.build(Path::new("src/index.js"));
    assert!(!out.has_errors(), "{:?}", out.diagnostics);
    assert!(!out.bundle.contains("for ({"), "{}", out.bundle);
    assert!(!out.bundle.contains("for (["), "{}", out.bundle);
    assert!(out.bundle.contains("super.slot ="), "{}", out.bundle);
    assert!(
        out.bundle.contains("await Promise.resolve(3)"),
        "{}",
        out.bundle
    );

    if !node_available() {
        return;
    }
    let dir = std::env::temp_dir().join("wake_for_target_context_e2e");
    std::fs::create_dir_all(&dir).unwrap();
    let bundle_path = dir.join("bundle.cjs");
    std::fs::write(&bundle_path, &out.bundle).unwrap();
    let script = format!(
        "Promise.resolve(require({:?}).pending).then(value=>{{const r=require({:?});if(r.result!==2||value!==3)process.exit(2)}}).catch(error=>{{console.error(error);process.exit(3)}});",
        bundle_path.to_string_lossy(),
        bundle_path.to_string_lossy()
    );
    let output = std::process::Command::new("node")
        .arg("-e")
        .arg(script)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "for-head context runtime failed: {}\n{}",
        String::from_utf8_lossy(&output.stderr),
        out.bundle
    );
}

#[test]
fn destructuring_assignment_preserves_await_and_yield_context() {
    let fs = Arc::new(MemoryFileSystem::from_files([(
        "src/index.js",
        "async function pick(source){let value;const returned=({value=await Promise.resolve(3)}=source);return [value,returned===source]} \
         function* choose(source){let value;const returned=({value=yield 4}=source);return [value,returned===source]} \
         const iterator=choose({});const yielded=iterator.next();const resumed=iterator.next(5);export {pick,yielded,resumed};",
    )]));
    let mut bundler = IncrementalBundler::new(fs);
    bundler.set_target_env(wake_ecma_transform::TargetEnv::new(vec![
        wake_ecma_transform::BrowserTarget::new("chrome", "40"),
    ]));
    let out = bundler.build(Path::new("src/index.js"));
    assert!(!out.has_errors(), "{:?}", out.diagnostics);
    assert!(
        out.bundle.contains("await Promise.resolve(3)"),
        "{}",
        out.bundle
    );
    assert!(out.bundle.contains("yield 4"), "{}", out.bundle);
    assert!(!out.bundle.contains("{ value = await"), "{}", out.bundle);
    assert!(!out.bundle.contains("{ value = yield"), "{}", out.bundle);

    if !node_available() {
        return;
    }
    let dir = std::env::temp_dir().join("wake_assignment_suspension_context_e2e");
    std::fs::create_dir_all(&dir).unwrap();
    let bundle_path = dir.join("bundle.cjs");
    std::fs::write(&bundle_path, &out.bundle).unwrap();
    let script = format!(
        "Promise.resolve(require({:?}).pick({{}})).then(value=>{{const r=require({:?});if(JSON.stringify(value)!=='[3,true]'||r.yielded.value!==4||r.yielded.done||JSON.stringify(r.resumed.value)!=='[5,true]'||!r.resumed.done)process.exit(2)}}).catch(error=>{{console.error(error);process.exit(3)}});",
        bundle_path.to_string_lossy(),
        bundle_path.to_string_lossy()
    );
    let output = std::process::Command::new("node")
        .arg("-e")
        .arg(script)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "assignment suspension runtime failed: {}\n{}",
        String::from_utf8_lossy(&output.stderr),
        out.bundle
    );
}

#[test]
fn scoped_destructuring_assignment_preserves_arrow_lexical_context() {
    let fs = Arc::new(MemoryFileSystem::from_files([(
        "src/index.js",
        "const source={chosen:undefined,keep:9};function Box(fallback){this.keyHits=0;this.key=function(){this.keyHits++;return 'chosen'}; \
         const assign=input=>({[this.key()]:this.value=new.target===Box?arguments[0]:0,...this.rest}=input); \
         const returned=assign(source);this.result=[returned===source,this.value,this.rest.keep,this.keyHits]}export const result=new Box(7).result;",
    )]));

    let mut arrow_capable = IncrementalBundler::new(fs.clone());
    arrow_capable.set_target_env(wake_ecma_transform::TargetEnv::new(vec![
        wake_ecma_transform::BrowserTarget::new("chrome", "45"),
    ]));
    let lowered = arrow_capable.build(Path::new("src/index.js"));
    assert!(!lowered.has_errors(), "{:?}", lowered.diagnostics);
    assert!(lowered.bundle.contains("=>"), "{}", lowered.bundle);
    assert!(
        !lowered.bundle.contains("...this.rest"),
        "{}",
        lowered.bundle
    );
    assert!(lowered.bundle.contains(".rest("), "{}", lowered.bundle);
    assert!(lowered.bundle.contains("new.target"), "{}", lowered.bundle);
    assert!(
        lowered.bundle.contains("arguments[0]"),
        "{}",
        lowered.bundle
    );
    assert!(
        lowered.bundle.contains("var __wake_t"),
        "{}",
        lowered.bundle
    );

    let modern = IncrementalBundler::new(fs).build(Path::new("src/index.js"));
    assert!(!modern.has_errors(), "{:?}", modern.diagnostics);
    assert!(modern.bundle.contains("...this.rest"), "{}", modern.bundle);
    assert!(!modern.bundle.contains(".rest("), "{}", modern.bundle);

    if !node_available() {
        return;
    }
    let dir = std::env::temp_dir().join("wake_assignment_arrow_lexical_e2e");
    std::fs::create_dir_all(&dir).unwrap();
    let bundle_path = dir.join("bundle.cjs");
    std::fs::write(&bundle_path, &lowered.bundle).unwrap();
    let script = format!(
        "const r=require({:?});if(JSON.stringify(r.result)!=='[true,7,9,1]')process.exit(2);",
        bundle_path.to_string_lossy()
    );
    let output = std::process::Command::new("node")
        .arg("-e")
        .arg(script)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "arrow lexical assignment runtime failed: {}\n{}",
        String::from_utf8_lossy(&output.stderr),
        lowered.bundle
    );
}

#[test]
fn destructuring_assignment_keeps_conservative_regions_helper_free() {
    let fs = Arc::new(MemoryFileSystem::from_files([(
        "src/index.js",
        "let value,rest;const source={value:1,keep:2}; \
         function parameter(arg=({value,...rest}=source)){return arg} \
         const parameterArrow=(arg=({value,...rest}=source))=>arg; \
         class Holder{field=({value,...rest}=source);static{({value,...rest}=source)}} \
         const asyncArrow=async()=>({value,...rest}=source);export {parameter,parameterArrow,Holder,asyncArrow};",
    )]));
    let mut bundler = IncrementalBundler::new(fs);
    bundler.set_target_env(wake_ecma_transform::TargetEnv::new(vec![
        wake_ecma_transform::BrowserTarget::new("chrome", "40"),
    ]));
    let out = bundler.build(Path::new("src/index.js"));
    assert!(!out.has_errors(), "{:?}", out.diagnostics);
    assert!(out.bundle.matches("...rest").count() >= 3, "{}", out.bundle);
    assert!(
        !out.bundle.contains("getOwnPropertySymbols"),
        "{}",
        out.bundle
    );
    assert!(!out.bundle.contains(".rest("), "{}", out.bundle);
}

#[test]
fn arrow_complex_parameters_lower_with_object_and_array_rest() {
    let fs = Arc::new(MemoryFileSystem::from_files([(
        "src/index.js",
        "const context={base:10,run(){const calculate=({a,...rest}={a:1,b:2},[first,...tail]=new Set([3,4]))=>this.base+a+rest.b+first+tail.length;return calculate()}}; \
         export const result=context.run();",
    )]));
    let mut bundler = IncrementalBundler::new(fs);
    bundler.set_target_env(wake_ecma_transform::TargetEnv::new(vec![
        wake_ecma_transform::BrowserTarget::new("chrome", "40"),
    ]));
    let out = bundler.build(Path::new("src/index.js"));
    assert!(!out.has_errors(), "{:?}", out.diagnostics);
    assert!(!out.bundle.contains("...rest"), "{}", out.bundle);
    assert!(!out.bundle.contains("...tail"), "{}", out.bundle);
    assert!(out.bundle.contains(".bind(this)"), "{}", out.bundle);

    if !node_available() {
        return;
    }
    let dir = std::env::temp_dir().join("wake_arrow_complex_params_e2e");
    std::fs::create_dir_all(&dir).unwrap();
    let bundle_path = dir.join("bundle.cjs");
    std::fs::write(&bundle_path, &out.bundle).unwrap();
    let script = format!(
        "const r=require({:?});if(r.result!==17)process.exit(2);",
        bundle_path.to_string_lossy()
    );
    let output = std::process::Command::new("node")
        .arg("-e")
        .arg(script)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "arrow complex parameters runtime failed: {}\n{}",
        String::from_utf8_lossy(&output.stderr),
        out.bundle
    );
}

#[test]
fn mixed_parameter_lowering_preserves_left_to_right_initialization() {
    let fs = Arc::new(MemoryFileSystem::from_files([(
        "src/index.js",
        "const log=[];function mark(value){log.push(value);return value} \
         function mixed(a=mark('a'),{b=mark('b')}={},c=mark('c'),...rest){return [a,b,c,rest.length]} \
         const result=mixed(undefined,undefined,undefined,1,2);export {log,result};",
    )]));
    let mut bundler = IncrementalBundler::new(fs);
    bundler.set_target_env(wake_ecma_transform::TargetEnv::new(vec![
        wake_ecma_transform::BrowserTarget::new("chrome", "40"),
    ]));
    let out = bundler.build(Path::new("src/index.js"));
    assert!(!out.has_errors(), "{:?}", out.diagnostics);

    if !node_available() {
        return;
    }
    let dir = std::env::temp_dir().join("wake_mixed_params_order_e2e");
    std::fs::create_dir_all(&dir).unwrap();
    let bundle_path = dir.join("bundle.cjs");
    std::fs::write(&bundle_path, &out.bundle).unwrap();
    let script = format!(
        "const r=require({:?});if(JSON.stringify(r.log)!=='[\"a\",\"b\",\"c\"]'||JSON.stringify(r.result)!=='[\"a\",\"b\",\"c\",2]')process.exit(2);",
        bundle_path.to_string_lossy()
    );
    let output = std::process::Command::new("node")
        .arg("-e")
        .arg(script)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "mixed parameter order failed: {}\n{}",
        String::from_utf8_lossy(&output.stderr),
        out.bundle
    );
}

#[test]
fn catch_and_declared_loop_destructuring_lower_with_separate_body_scope() {
    let fs = Arc::new(MemoryFileSystem::from_files([(
        "src/index.js",
        "let outer=7,loopTotal=0,keys='',caught; \
         for(const {a=outer,...rest} of [{a:undefined,b:2},{a:3,b:4}]){let outer=100;loopTotal+=a+rest.b} \
         for(const [first,...tail] in {ab:1,cd:1}){keys+=first+tail.join('')} \
         try{throw {message:undefined,code:5,extra:9}}catch({message=outer,code,...rest}){let outer=100;caught=[message,code,rest.extra]} \
         export {loopTotal,keys,caught};",
    )]));
    let mut bundler = IncrementalBundler::new(fs);
    bundler.set_target_env(wake_ecma_transform::TargetEnv::new(vec![
        wake_ecma_transform::BrowserTarget::new("chrome", "40"),
    ]));
    let out = bundler.build(Path::new("src/index.js"));
    assert!(!out.has_errors(), "{:?}", out.diagnostics);
    assert!(!out.bundle.contains("for (const {"), "{}", out.bundle);
    assert!(!out.bundle.contains("for (const ["), "{}", out.bundle);
    assert!(!out.bundle.contains("catch ({"), "{}", out.bundle);
    assert!(out.bundle.contains(".rest("), "{}", out.bundle);

    if !node_available() {
        return;
    }
    let dir = std::env::temp_dir().join("wake_loop_catch_destructuring_e2e");
    std::fs::create_dir_all(&dir).unwrap();
    let bundle_path = dir.join("bundle.cjs");
    std::fs::write(&bundle_path, &out.bundle).unwrap();
    let script = format!(
        "const r=require({:?});if(r.loopTotal!==16||r.keys!=='abcd'||JSON.stringify(r.caught)!=='[7,5,9]')process.exit(2);",
        bundle_path.to_string_lossy()
    );
    let output = std::process::Command::new("node")
        .arg("-e")
        .arg(script)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "loop/catch destructuring runtime failed: {}\n{}",
        String::from_utf8_lossy(&output.stderr),
        out.bundle
    );
}

#[test]
fn object_rest_only_target_lowers_every_binding_context() {
    let fs = Arc::new(MemoryFileSystem::from_files([(
        "src/index.js",
        "const source={a:1,b:2,c:3}; \
         const {a,...variableRest}=source; \
         function pick({b,...functionRest}){return b+functionRest.a+functionRest.c} \
         const arrow=({c,...arrowRest})=>c+arrowRest.a+arrowRest.b; \
         let catchResult=0;try{throw source}catch({a:caughtA,...catchRest}){catchResult=caughtA+catchRest.b+catchRest.c} \
         let loopResult=0;for(const {b:loopB,...loopRest} of [source]){loopResult+=loopB+loopRest.a+loopRest.c} \
         export const results=[a+variableRest.b+variableRest.c,pick(source),arrow(source),catchResult,loopResult];",
    )]));

    // Chrome 55 supports ordinary destructuring but not object rest/spread.
    let mut old = IncrementalBundler::new(fs.clone());
    old.set_target_env(wake_ecma_transform::TargetEnv::new(vec![
        wake_ecma_transform::BrowserTarget::new("chrome", "55"),
    ]));
    let lowered = old.build(Path::new("src/index.js"));
    assert!(!lowered.has_errors(), "{:?}", lowered.diagnostics);
    assert!(!lowered.bundle.contains("..."), "{}", lowered.bundle);
    assert!(lowered.bundle.contains(".rest("), "{}", lowered.bundle);

    let modern = IncrementalBundler::new(fs).build(Path::new("src/index.js"));
    assert!(!modern.has_errors(), "{:?}", modern.diagnostics);
    assert!(
        modern.bundle.contains("...variableRest"),
        "{}",
        modern.bundle
    );
    assert!(
        modern.bundle.contains("...functionRest"),
        "{}",
        modern.bundle
    );
    assert!(modern.bundle.contains("...arrowRest"), "{}", modern.bundle);
    assert!(modern.bundle.contains("...catchRest"), "{}", modern.bundle);
    assert!(modern.bundle.contains("...loopRest"), "{}", modern.bundle);

    if !node_available() {
        return;
    }
    let dir = std::env::temp_dir().join("wake_object_rest_only_bindings_e2e");
    std::fs::create_dir_all(&dir).unwrap();
    let bundle_path = dir.join("bundle.cjs");
    std::fs::write(&bundle_path, &lowered.bundle).unwrap();
    let script = format!(
        "const r=require({:?});if(JSON.stringify(r.results)!=='[6,6,6,6,6]')process.exit(2);",
        bundle_path.to_string_lossy()
    );
    let output = std::process::Command::new("node")
        .arg("-e")
        .arg(script)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "object-rest-only binding runtime failed: {}\n{}",
        String::from_utf8_lossy(&output.stderr),
        lowered.bundle
    );
}
