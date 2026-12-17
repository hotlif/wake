use super::*;

#[test]
fn federation_dynamic_import_is_owned_by_the_page_broker() {
    let fs = MemoryFileSystem::from_files([(
        "src/index.js",
        "export async function load(){return import('catalog/Button')}",
    )]);
    let mut bundler = IncrementalBundler::new(Arc::new(fs));
    bundler.set_federation_remotes(vec!["catalog".into()]);

    let output = bundler.build(Path::new("src/index.js"));

    assert!(!output.has_errors(), "{:?}", output.diagnostics);
    assert_eq!(output.module_count, 1);
    assert!(
        output
            .bundle
            .contains("__wake_require__.runtimeImport(\"catalog/Button\")"),
        "{}",
        output.bundle
    );
    assert!(
        output.bundle.contains("Symbol.for(\"wake.federation.v1\")"),
        "{}",
        output.bundle
    );
    assert!(!output.bundle.contains("import(\"catalog/Button\")"));
}

#[test]
fn federation_static_import_and_require_are_rejected_with_source_labels() {
    for source in [
        "import Button from 'catalog/Button';export default Button",
        "module.exports=require('catalog/Button')",
    ] {
        let fs = MemoryFileSystem::from_files([("src/index.js", source)]);
        let mut bundler = IncrementalBundler::new(Arc::new(fs));
        bundler.set_federation_remotes(vec!["catalog".into()]);

        let output = bundler.build(Path::new("src/index.js"));
        let diagnostic = output
            .diagnostics
            .iter()
            .find(|diagnostic| diagnostic.code.as_deref() == Some("FED_STATIC_REMOTE_UNSUPPORTED"))
            .unwrap_or_else(|| panic!("missing federation diagnostic: {:?}", output.diagnostics));

        assert!(output.has_errors());
        assert!(!diagnostic.labels.is_empty(), "{diagnostic:?}");
        assert_eq!(
            diagnostic
                .path
                .as_deref()
                .map(|path| path.replace('\\', "/")),
            Some("src/index.js".to_owned())
        );
    }
}

#[test]
fn federation_remote_matching_requires_an_explicit_container_boundary() {
    let fs = MemoryFileSystem::from_files([(
        "src/index.js",
        "export const load=()=>import('catalogue/Button')",
    )]);
    let mut bundler = IncrementalBundler::new(Arc::new(fs));
    bundler.set_federation_remotes(vec!["catalog".into()]);

    let output = bundler.build(Path::new("src/index.js"));

    assert!(output.has_errors());
    assert!(
        output
            .diagnostics
            .iter()
            .any(|diagnostic| diagnostic.code.as_deref() == Some("WAKE0301")),
        "{:?}",
        output.diagnostics
    );
    assert!(!output.bundle.contains("runtimeImport"));
}

#[test]
fn federation_expose_exports_are_isolated_from_container_local_module_ids() {
    let build = |container: &str, value: &str| {
        let fs = MemoryFileSystem::from_files([(
            "src/index.js",
            format!("export const value={value:?}"),
        )]);
        let mut bundler = IncrementalBundler::new(Arc::new(fs));
        bundler.set_federation_entry_export(container, "./Widget");
        let output = bundler.build(Path::new("src/index.js"));
        assert!(!output.has_errors(), "{:?}", output.diagnostics);
        assert_eq!(output.entry().module_ids, vec![0]);
        output.bundle
    };
    let alpha = build("alpha", "A");
    let beta = build("beta", "B");

    assert!(alpha.contains("wake.federation.exposes.v1"), "{alpha}");
    assert!(beta.contains("wake.federation.exposes.v1"), "{beta}");
    assert!(!alpha.contains("root.__wake_entry__ = __wake_entry__"));
    assert!(!beta.contains("root.__wake_entry__ = __wake_entry__"));

    if node_available() {
        let script = format!(
            "{alpha}\n{beta}\nconst r=globalThis[Symbol.for('wake.federation.exposes.v1')];process.stdout.write(r.alpha['./Widget'].value+r.beta['./Widget'].value);"
        );
        let executed = std::process::Command::new("node")
            .args(["-e", &script])
            .output()
            .expect("node must execute isolated federation containers");
        assert!(
            executed.status.success(),
            "{}",
            String::from_utf8_lossy(&executed.stderr)
        );
        assert_eq!(String::from_utf8_lossy(&executed.stdout), "AB");

        let build_revision = |value: &str| {
            let fs = MemoryFileSystem::from_files([(
                "src/revision.js",
                format!("export const value={value:?}"),
            )]);
            let mut bundler = IncrementalBundler::new(Arc::new(fs));
            bundler.set_federation_build_scoped_entry_export("catalog", "./Widget");
            let output = bundler.build(Path::new("src/revision.js"));
            assert!(!output.has_errors(), "{:?}", output.diagnostics);
            output.bundle
        };
        let old = build_revision("OLD");
        let new = build_revision("NEW");
        assert!(old.contains("import.meta.url"), "{old}");
        assert!(
            new.contains("__wake_federation_asset_context__.buildId"),
            "{new}"
        );

        let directory = tempfile::tempdir().unwrap();
        std::fs::write(directory.path().join("old.mjs"), old).unwrap();
        std::fs::write(directory.path().join("new.mjs"), new).unwrap();
        std::fs::write(
            directory.path().join("runner.mjs"),
            r#"const contexts=new Map();
Object.defineProperty(globalThis,Symbol.for('wake.federation.asset-contexts.v1'),{value:contexts});
const oldUrl=new URL('./old.mjs',import.meta.url).href;
const newUrl=new URL('./new.mjs',import.meta.url).href;
contexts.set(oldUrl,Object.freeze({name:'catalog',buildId:'old-build',generation:0}));
contexts.set(newUrl,Object.freeze({name:'catalog',buildId:'new-build',generation:0}));
await import(newUrl);
await import(oldUrl);
const registry=globalThis[Symbol.for('wake.federation.exposes.v1')].catalog;
process.stdout.write(registry['old-build']['./Widget'].value+registry['new-build']['./Widget'].value);
"#,
        )
        .unwrap();
        let executed = std::process::Command::new("node")
            .arg(directory.path().join("runner.mjs"))
            .output()
            .expect("node must execute build-scoped federation containers");
        assert!(
            executed.status.success(),
            "{}",
            String::from_utf8_lossy(&executed.stderr)
        );
        assert_eq!(String::from_utf8_lossy(&executed.stdout), "OLDNEW");

        let identical = {
            let fs = MemoryFileSystem::from_files([
                (
                    "src/identical.js",
                    "globalThis.__identicalBuildExecutions=(globalThis.__identicalBuildExecutions||0)+1;export const instance=globalThis.__identicalBuildExecutions;export const load=()=>import('./identical-lazy.js')",
                ),
                ("src/identical-lazy.js", "export const lazy=true"),
            ]);
            let mut bundler = IncrementalBundler::new(Arc::new(fs));
            bundler
                .enable_code_splitting()
                .set_federation_build_scoped_entry_export("catalog", "./Widget");
            let output = bundler.build(Path::new("src/identical.js"));
            assert!(!output.has_errors(), "{:?}", output.diagnostics);
            output.entry().code.clone()
        };
        assert!(
            identical.contains("wake.federation.bundle-runtimes.v1"),
            "{identical}"
        );
        let identical_dir = tempfile::tempdir().unwrap();
        std::fs::write(identical_dir.path().join("b1.mjs"), &identical).unwrap();
        std::fs::write(identical_dir.path().join("b2.mjs"), &identical).unwrap();
        std::fs::write(
            identical_dir.path().join("runner.mjs"),
            r#"const contexts=new Map();
Object.defineProperty(globalThis,Symbol.for('wake.federation.asset-contexts.v1'),{value:contexts});
const b1Url=new URL('./b1.mjs',import.meta.url).href;
const b2Url=new URL('./b2.mjs',import.meta.url).href;
contexts.set(b1Url,Object.freeze({name:'catalog',buildId:'b1',generation:1}));
contexts.set(b2Url,Object.freeze({name:'catalog',buildId:'b2',generation:2}));
await import(b2Url);
await import(b1Url);
const exposed=globalThis[Symbol.for('wake.federation.exposes.v1')].catalog;
const runtimes=globalThis[Symbol.for('wake.federation.bundle-runtimes.v1')];
const runtimeBuilds=[...runtimes.values()].map(slot=>slot.runtime.federation.buildId).sort();
process.stdout.write(JSON.stringify({b1:exposed.b1['./Widget'].instance,b2:exposed.b2['./Widget'].instance,executions:globalThis.__identicalBuildExecutions,runtimeBuilds}));
"#,
        )
        .unwrap();
        let executed = std::process::Command::new("node")
            .arg(identical_dir.path().join("runner.mjs"))
            .output()
            .expect("node must isolate byte-identical federation builds");
        assert!(
            executed.status.success(),
            "{}",
            String::from_utf8_lossy(&executed.stderr)
        );
        let observed: serde_json::Value = serde_json::from_slice(&executed.stdout).unwrap();
        assert_eq!(observed["b2"], 1);
        assert_eq!(observed["b1"], 2);
        assert_eq!(observed["executions"], 2);
        assert_eq!(observed["runtimeBuilds"], serde_json::json!(["b1", "b2"]));
    }
}

#[test]
fn build_scoped_federation_delegates_remote_and_asset_loads_with_requester_identity() {
    let fs = MemoryFileSystem::from_files([
        ("src/index.js", "export const local=()=>import('./lazy.js')"),
        (
            "src/lazy.js",
            "export const remote=()=>import('catalog/Other')",
        ),
    ]);
    let mut bundler = IncrementalBundler::new(Arc::new(fs));
    bundler
        .enable_code_splitting()
        .set_federation_remotes(vec!["catalog".into()])
        .set_federation_build_scoped_entry_export("shell", "./__wake_container__")
        .set_federation_expose_roots(vec![("lazy".into(), "./Widget".into())]);

    let output = bundler.build(Path::new("src/index.js"));

    assert!(!output.has_errors(), "{:?}", output.diagnostics);
    let entry = &output.entry().code;
    assert!(entry.contains("loadFederatedAsset"), "{entry}");
    assert!(entry.contains("preflightFederatedAsset"), "{entry}");
    assert!(entry.starts_with("/* wake:verified-module.v1 */"));
    assert!(entry.contains("__wake_federation_asset_context__.sourceUrl || import.meta.url"));
    assert!(
        entry.contains("fileName: file, kind: \"javascript\""),
        "{entry}"
    );
    assert!(entry.contains("fileName: file, kind: \"css\""), "{entry}");
    assert!(
        entry.contains("broker.loadRemote(specifier,{name:__wake_federation_asset_context__.name,buildId:__wake_federation_asset_context__.buildId,expose:expose})"),
        "{entry}"
    );
    assert!(!entry.contains("{requester:"), "{entry}");
    assert!(entry.contains("1: \"./Widget\""), "{entry}");
    let lazy = output
        .chunks
        .iter()
        .find(|chunk| chunk.name == "lazy")
        .unwrap();
    assert!(lazy.code.starts_with("/* wake:verified-module.v1 */"));
    assert!(
        lazy.code
            .contains("runtimeImport(\"catalog/Other\", \"./Widget\")")
            || lazy
                .code
                .contains("runtimeImport(\"catalog/Other\",\"./Widget\")"),
        "{}",
        lazy.code
    );
}

#[test]
fn nested_federation_runtime_import_identity_is_typed_and_persistent_cache_stable() {
    let files = || {
        MemoryFileSystem::from_files([
            ("src/index.js", "export const local=()=>import('./lazy.js')"),
            (
                "src/lazy.js",
                "export function nested(){return()=>import('catalog/Other')}",
            ),
        ])
    };

    for minify in [false, true] {
        let unique = format!(
            "wake_pcache_federation_emit_{}_{}_{}.bin",
            std::process::id(),
            minify,
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .expect("system clock must be after Unix epoch")
                .as_nanos(),
        );
        let cache_path = std::env::temp_dir().join(unique);
        let _ = std::fs::remove_file(&cache_path);
        let build = |expose: &str| {
            let mut bundler = IncrementalBundler::new(Arc::new(files()));
            bundler
                .enable_code_splitting()
                .set_federation_remotes(vec!["catalog".into()])
                .set_federation_build_scoped_entry_export("shell", "./__wake_container__")
                .set_federation_expose_roots(vec![("lazy".into(), expose.into())])
                .enable_persistent_cache(cache_path.clone());
            if minify {
                bundler.enable_minify();
            }
            let output = bundler.build(Path::new("src/index.js"));
            assert!(!output.has_errors(), "{:?}", output.diagnostics);
            (bundler, output)
        };
        let lazy_code = |output: &BuildOutput| {
            output
                .chunks
                .iter()
                .find(|chunk| chunk.name == "lazy")
                .expect("lazy chunk")
                .code
                .clone()
        };

        let (_, cold) = build("./Widget");
        assert!(
            lazy_code(&cold).contains("runtimeImport(\"catalog/Other\", \"./Widget\")")
                || lazy_code(&cold).contains("runtimeImport(\"catalog/Other\",\"./Widget\")"),
            "{}",
            lazy_code(&cold)
        );

        let (warm_bundler, warm) = build("./Widget");
        assert_eq!(
            warm_bundler.task_exec_count(),
            0,
            "body cache should be warm"
        );
        assert_eq!(lazy_code(&warm), lazy_code(&cold));

        let (changed_bundler, changed) = build("./Other");
        assert!(
            changed_bundler.task_exec_count() > 0,
            "expose identity participates in the body cache key"
        );
        assert!(
            lazy_code(&changed).contains("runtimeImport(\"catalog/Other\", \"./Other\")")
                || lazy_code(&changed).contains("runtimeImport(\"catalog/Other\",\"./Other\")"),
            "{}",
            lazy_code(&changed)
        );

        let _ = std::fs::remove_file(cache_path);
    }
}

#[test]
fn minified_build_scoped_remote_import_passes_a_direct_container_identity() {
    let fs = MemoryFileSystem::from_files([(
        "src/index.js",
        "export const load=()=>import('catalog/Other')",
    )]);
    let mut bundler = IncrementalBundler::new(Arc::new(fs));
    bundler
        .enable_minify()
        .set_federation_remotes(vec!["catalog".into()])
        .set_federation_build_scoped_entry_export("shell", "./Widget");

    let output = bundler.build(Path::new("src/index.js"));
    assert!(!output.has_errors(), "{:?}", output.diagnostics);
    let entry = &output.entry().code;
    assert!(
        entry.contains("loadRemote(s,{name:__wake_federation_asset_context__.name,buildId:__wake_federation_asset_context__.buildId,expose:x})"),
        "{entry}"
    );
    assert!(!entry.contains("{requester:"), "{entry}");
}

#[test]
fn build_scoped_local_development_loads_only_unowned_application_chunks_from_its_origin() {
    let fs = MemoryFileSystem::from_files([
        ("src/index.js", "export const app=()=>import('./app.js')"),
        (
            "src/app.js",
            "globalThis.__localAppExecutions=(globalThis.__localAppExecutions||0)+1;export const value='APP';export const load=()=>import('./lazy.js')",
        ),
        (
            "src/lazy.js",
            "globalThis.__localLazyExecutions=(globalThis.__localLazyExecutions||0)+1;export const value='LAZY'",
        ),
    ]);
    let mut bundler = IncrementalBundler::new(Arc::new(fs));
    bundler
        .enable_code_splitting()
        .set_federation_build_scoped_entry_export("shell", "./__wake_container__");

    let output = bundler.build(Path::new("src/index.js"));
    assert!(!output.has_errors(), "{:?}", output.diagnostics);
    assert!(
        output
            .entry()
            .code
            .contains("W.federation.developmentLocal === true && expose === undefined"),
        "{}",
        output.entry().code
    );
    if !node_available() {
        eprintln!("node unavailable; structural local-development assertion completed");
        return;
    }

    let directory = tempfile::tempdir().unwrap();
    std::fs::write(directory.path().join("entry.mjs"), &output.entry().code).unwrap();
    std::fs::write(
        directory.path().join("package.json"),
        r#"{"type":"module"}"#,
    )
    .unwrap();
    for chunk in output.chunks.iter().filter(|chunk| !chunk.is_entry) {
        std::fs::write(directory.path().join(&chunk.file_name), &chunk.code).unwrap();
    }
    std::fs::write(
        directory.path().join("runner.mjs"),
        r#"const contexts=new Map();
Object.defineProperty(globalThis,Symbol.for('wake.federation.asset-contexts.v1'),{value:contexts});
const brokerRequests=[];
Object.defineProperty(globalThis,Symbol.for('wake.federation.v1'),{value:{
  loadFederatedAsset(request){brokerRequests.push(request);throw new Error('local application asset reached broker')}
}});
const head={appendChild(node){import(node.src).then(()=>node.onload(),error=>node.onerror(error))}};
Object.defineProperty(globalThis,'document',{value:{
  createElement(){return {}},head,documentElement:head,getElementsByTagName(){return []}
}});
const entryUrl=new URL('./entry.mjs',import.meta.url).href;
contexts.set(entryUrl,Object.freeze({name:'shell',buildId:'local-build',generation:1,fileName:'bundle.js',kind:'javascript',developmentLocal:true}));
await import(entryUrl);
const loaders=globalThis[Symbol.for('wake.federation.exposes.v1')].shell['local-build']['./__wake_container__'];
const app=await loaders.app();
const lazy=await app.load();
const localFiles=[...contexts.values()].filter(context=>context.developmentLocal).map(context=>context.fileName).sort();
process.stdout.write(JSON.stringify({brokerRequests,localFiles,values:[app.value,lazy.value],appExecutions:globalThis.__localAppExecutions,lazyExecutions:globalThis.__localLazyExecutions}));
"#,
    )
    .unwrap();
    let executed = std::process::Command::new("node")
        .arg(directory.path().join("runner.mjs"))
        .output()
        .expect("node must execute local development application chunks");
    assert!(
        executed.status.success(),
        "{}",
        String::from_utf8_lossy(&executed.stderr)
    );
    let observed: serde_json::Value = serde_json::from_slice(&executed.stdout).unwrap();
    assert_eq!(observed["brokerRequests"], serde_json::json!([]));
    assert_eq!(observed["values"], serde_json::json!(["APP", "LAZY"]));
    assert_eq!(observed["appExecutions"], 1);
    assert_eq!(observed["lazyExecutions"], 1);
    let local_files = observed["localFiles"].as_array().unwrap();
    assert_eq!(local_files.len(), 3, "{observed:#}");
    assert!(local_files.iter().any(|file| file == "bundle.js"));
    assert!(
        output
            .chunks
            .iter()
            .filter(|chunk| !chunk.is_entry)
            .all(|chunk| local_files.iter().any(|file| file == &chunk.file_name))
    );
}

#[test]
fn concurrent_federation_exposes_keep_lazy_assets_in_their_own_closure() {
    let fs = MemoryFileSystem::from_files([
        (
            "src/index.js",
            "export const a=()=>import('./a.js');export const b=()=>import('./b.js');export const app=()=>import('./app.js')",
        ),
        (
            "src/a.js",
            "import {common} from './common.js';import {preview} from './preview-shared.js';export const value='A'+common+preview;export const load=()=>import('./a-lazy.js')",
        ),
        (
            "src/b.js",
            "import {common} from './common.js';export const value='B'+common;export const load=()=>import('./b-lazy.js')",
        ),
        (
            "src/common.js",
            "globalThis.__commonExecutions=(globalThis.__commonExecutions||0)+1;export const common='C'",
        ),
        (
            "src/app.js",
            "import {preview} from './preview-shared.js';export const app='APP'+preview",
        ),
        (
            "src/preview-shared.js",
            "globalThis.__previewSharedExecutions=(globalThis.__previewSharedExecutions||0)+1;export const preview='P'",
        ),
        ("src/a-lazy.js", "export const lazy='A-LAZY'"),
        ("src/b-lazy.js", "export const lazy='B-LAZY'"),
    ]);
    let mut bundler = IncrementalBundler::new(Arc::new(fs));
    bundler
        .enable_code_splitting()
        .set_federation_build_scoped_entry_export("catalog", "./__wake_container__")
        .set_federation_expose_roots(vec![("a".into(), "./A".into()), ("b".into(), "./B".into())]);

    let output = bundler.build(Path::new("src/index.js"));
    assert!(!output.has_errors(), "{:?}", output.diagnostics);
    let common = output
        .chunks
        .iter()
        .find(|chunk| chunk.code.contains("__commonExecutions"))
        .expect("shared common chunk");
    let preview_shared = output
        .chunks
        .iter()
        .find(|chunk| chunk.code.contains("__previewSharedExecutions"))
        .expect("chunk shared by an expose and the standalone app");
    assert!(!output.entry().code.contains("__wakeSetExpose"));
    assert!(output.entry().code.contains(&format!(
            "{}: \"./A\"",
            output
                .chunks
                .iter()
                .find(|chunk| chunk.name == "a")
                .unwrap()
                .chunk_id
        )));
    assert!(output.entry().code.contains(&format!(
            "{}: \"./B\"",
            output
                .chunks
                .iter()
                .find(|chunk| chunk.name == "b")
                .unwrap()
                .chunk_id
        )));
    assert!(
        !output
            .entry()
            .code
            .contains(&format!("{}: \"./", common.chunk_id)),
        "shared dependency must not inherit the first expose owner: {}",
        output.entry().code
    );

    if !node_available() {
        eprintln!("node unavailable; structural concurrent-expose assertions completed");
        return;
    }

    let directory = tempfile::tempdir().unwrap();
    std::fs::write(directory.path().join("entry.mjs"), &output.entry().code).unwrap();
    std::fs::write(
        directory.path().join("package.json"),
        r#"{"type":"module"}"#,
    )
    .unwrap();
    for chunk in output.chunks.iter().filter(|chunk| !chunk.is_entry) {
        std::fs::write(directory.path().join(&chunk.file_name), &chunk.code).unwrap();
    }
    let runner = r#"const contexts=new Map();
Object.defineProperty(globalThis,Symbol.for('wake.federation.asset-contexts.v1'),{value:contexts});
const requests=[];
const broker={
  async loadFederatedAsset(request){
    requests.push({...request});
    const url=new URL('./'+request.fileName,import.meta.url).href;
    contexts.set(url,Object.freeze({name:request.name,buildId:request.buildId,generation:1,...(request.expose===undefined?{}:{expose:request.expose})}));
    await import(url);
  }
};
Object.defineProperty(globalThis,Symbol.for('wake.federation.v1'),{value:broker});
const entryUrl=new URL('./entry.mjs',import.meta.url).href;
contexts.set(entryUrl,Object.freeze({name:'catalog',buildId:'build-1',generation:1}));
await import(entryUrl);
const loaders=globalThis[Symbol.for('wake.federation.exposes.v1')].catalog['build-1']['./__wake_container__'];
const [a,b,app]=await Promise.all([loaders.a(),loaders.b(),loaders.app()]);
const [aLazy,bLazy]=await Promise.all([a.load(),b.load()]);
process.stdout.write(JSON.stringify({requests,commonExecutions:globalThis.__commonExecutions,previewSharedExecutions:globalThis.__previewSharedExecutions,values:[a.value,b.value,app.app,aLazy.lazy,bLazy.lazy]}));
"#;
    std::fs::write(directory.path().join("runner.mjs"), runner).unwrap();
    let executed = std::process::Command::new("node")
        .arg(directory.path().join("runner.mjs"))
        .output()
        .expect("node must execute concurrent federation exposes");
    assert!(
        executed.status.success(),
        "{}",
        String::from_utf8_lossy(&executed.stderr)
    );
    let observed: serde_json::Value = serde_json::from_slice(&executed.stdout).unwrap();
    assert_eq!(observed["commonExecutions"], 1);
    assert_eq!(observed["previewSharedExecutions"], 1);
    assert_eq!(
        observed["values"],
        serde_json::json!(["ACP", "BC", "APPP", "A-LAZY", "B-LAZY"])
    );

    let expose_for = |name: &str| {
        let file = &output
            .chunks
            .iter()
            .find(|chunk| chunk.name == name)
            .unwrap()
            .file_name;
        observed["requests"]
            .as_array()
            .unwrap()
            .iter()
            .find(|request| request["fileName"] == *file)
            .and_then(|request| request.get("expose"))
            .cloned()
    };
    assert_eq!(expose_for("a"), Some(serde_json::json!("./A")));
    assert_eq!(expose_for("a-lazy"), Some(serde_json::json!("./A")));
    assert_eq!(expose_for("b"), Some(serde_json::json!("./B")));
    assert_eq!(expose_for("b-lazy"), Some(serde_json::json!("./B")));
    let common_request = observed["requests"]
        .as_array()
        .unwrap()
        .iter()
        .find(|request| request["fileName"] == common.file_name)
        .expect("shared common chunk request");
    assert!(common_request.get("expose").is_none(), "{common_request}");
    let preview_request = observed["requests"]
        .as_array()
        .unwrap()
        .iter()
        .find(|request| request["fileName"] == preview_shared.file_name)
        .expect("preview shared chunk request");
    assert!(preview_request.get("expose").is_none(), "{preview_request}");
    assert!(
        observed["requests"]
            .as_array()
            .unwrap()
            .iter()
            .all(|request| { request["name"] == "catalog" && request["buildId"] == "build-1" })
    );
}

#[test]
fn federation_shared_dependency_is_externalized_and_read_from_initialized_context() {
    let fs = MemoryFileSystem::from_files([(
        "src/index.js",
        "import View from 'view';export const version=View.version",
    )]);
    let mut bundler = IncrementalBundler::new(Arc::new(fs));
    bundler
        .set_federation_entry_export("catalog", "./Widget")
        .set_federation_shared(vec![("view".into(), "view".into(), "view18".into())]);

    let output = bundler.build(Path::new("src/index.js"));

    assert!(!output.has_errors(), "{:?}", output.diagnostics);
    assert_eq!(
        output.module_count, 1,
        "shared View must not enter the remote graph"
    );
    assert!(
        output
            .bundle
            .contains("__wake_require__.shared(\"view\", \"view18\")"),
        "{}",
        output.bundle
    );
    assert!(output.bundle.contains("wake.federation.share-contexts.v1"));

    if node_available() {
        let script = format!(
            "globalThis[Symbol.for('wake.federation.share-contexts.v1')]={{catalog:{{getSync:(key,scope)=>{{if(key!=='view'||scope!=='view18')throw new Error('bad request');return {{__esModule:true,default:{{version:'18.3'}}}}}}}}}};{}const r=globalThis[Symbol.for('wake.federation.exposes.v1')];process.stdout.write(r.catalog['./Widget'].version);",
            output.bundle
        );
        let executed = std::process::Command::new("node")
            .args(["-e", &script])
            .output()
            .expect("node must execute a shared federation bundle");
        assert!(
            executed.status.success(),
            "{}",
            String::from_utf8_lossy(&executed.stderr)
        );
        assert_eq!(String::from_utf8_lossy(&executed.stdout), "18.3");
    }
}

#[test]
fn federation_shared_fallback_resolves_interdependent_members_locally() {
    let fs = MemoryFileSystem::from_files([
        (
            "src/index.js",
            "export const fallback=()=>import('./fallback.js');export const app=()=>import('./app.js');",
        ),
        (
            "src/fallback.js",
            "import {a} from 'shared-a';import {b} from 'shared-b';export const value=a+b;",
        ),
        (
            "src/app.js",
            "import {a} from 'shared-a';export const value=a;",
        ),
        (
            "node_modules/shared-a/package.json",
            r#"{"name":"shared-a","version":"1.0.0","main":"index.js"}"#,
        ),
        (
            "node_modules/shared-a/index.js",
            "import * as peer from 'shared-b';export const a=typeof peer;",
        ),
        (
            "node_modules/shared-b/package.json",
            r#"{"name":"shared-b","version":"1.0.0","main":"index.js"}"#,
        ),
        (
            "node_modules/shared-b/index.js",
            "import * as peer from 'shared-a';export const b=typeof peer;",
        ),
    ]);
    let mut bundler = IncrementalBundler::new(Arc::new(fs));
    bundler
        .set_federation_build_scoped_entry_export("catalog", "./__wake_container__")
        .set_federation_shared(vec![
            ("shared-a".into(), "shared-a".into(), "group".into()),
            ("shared-b".into(), "shared-b".into(), "group".into()),
        ])
        .set_federation_shared_fallback_roots(vec![PathBuf::from("src/fallback.js")])
        .enable_code_splitting();

    let output = bundler.build(Path::new("src/index.js"));

    assert!(!output.has_errors(), "{:?}", output.diagnostics);
    let fallback = output
        .chunks
        .iter()
        .find(|chunk| chunk.name == "fallback")
        .expect("explicit SharedFallback dynamic root");
    assert!(
        !fallback.code.contains("__wake_require__.shared("),
        "fallback members must be local: {}",
        fallback.code
    );
    let app = output
        .chunks
        .iter()
        .find(|chunk| chunk.name == "app")
        .expect("ordinary application dynamic root");
    assert!(
        app.code
            .contains("__wake_require__.shared(\"shared-a\", \"group\")"),
        "ordinary consumers must still use the broker bridge: {}",
        app.code
    );
}

#[test]
fn federation_shared_fallback_rejects_a_module_reached_in_both_resolution_contexts() {
    let fs = MemoryFileSystem::from_files([
        (
            "src/index.js",
            "import './ambiguous.js';export const fallback=()=>import('./fallback.js');",
        ),
        ("src/fallback.js", "export * from './ambiguous.js';"),
        (
            "src/ambiguous.js",
            "import {value} from 'shared-a';export {value};",
        ),
        (
            "node_modules/shared-a/package.json",
            r#"{"name":"shared-a","version":"1.0.0","main":"index.js"}"#,
        ),
        (
            "node_modules/shared-a/index.js",
            "export const value='shared';",
        ),
    ]);
    let mut bundler = IncrementalBundler::new(Arc::new(fs));
    bundler
        .set_federation_build_scoped_entry_export("catalog", "./__wake_container__")
        .set_federation_shared(vec![("shared-a".into(), "shared-a".into(), "group".into())])
        .set_federation_shared_fallback_roots(vec![PathBuf::from("src/fallback.js")])
        .enable_code_splitting();

    let output = bundler.build(Path::new("src/index.js"));

    assert!(output.has_errors(), "ambiguous graph must fail closed");
    assert!(
        output.diagnostics.iter().any(|diagnostic| {
            diagnostic.code.as_deref() == Some("FED_CONFIG_INVALID")
                && diagnostic
                    .message
                    .contains("both broker and SharedFallback")
        }),
        "{:?}",
        output.diagnostics
    );
}
