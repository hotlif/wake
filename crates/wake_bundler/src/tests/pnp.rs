use super::*;

/// 构造一个模拟 PnP 项目的内存 FS：
/// - `.pnp.cjs` 内嵌 `RAW_RUNTIME_STATE`（依赖图）；
/// - 包体以普通目录留在 `.pnp-store/`（无 zip，聚焦解析算法 + 虚拟路径）；
/// - `dep-b` 走**虚拟路径**（`.yarn/__virtual__/…/1/…`），验证 `resolveVirtual` 经
///   [`PnpFileSystem`] 透明命中 —— depth=1 恰好把 `.yarn` 抵消回 cwd。
fn pnp_fixture() -> MemoryFileSystem {
    // 依赖图：顶层依赖 dep-a、dep-b（虚拟）；dep-a 传递依赖 dep-c。
    let pnp_data = r#"{
        "enableTopLevelFallback": true,
        "fallbackExclusionList": [],
        "fallbackPool": [],
        "packageRegistryData": [
            [null, [[null, {
                "packageLocation": "./",
                "packageDependencies": [
                    ["dep-a", "npm:1.0.0"],
                    ["dep-b", "virtual:hb#npm:1.0.0"]
                ],
                "linkType": "SOFT"
            }]]],
            ["dep-a", [["npm:1.0.0", {
                "packageLocation": "./.pnp-store/dep-a/",
                "packageDependencies": [["dep-a", "npm:1.0.0"], ["dep-c", "npm:1.0.0"]],
                "linkType": "HARD"
            }]]],
            ["dep-b", [
                ["npm:1.0.0", {
                    "packageLocation": "./.pnp-store/dep-b/",
                    "packageDependencies": [["dep-b", "npm:1.0.0"]],
                    "linkType": "HARD"
                }],
                ["virtual:hb#npm:1.0.0", {
                    "packageLocation": "./.yarn/__virtual__/dep-b-virtual-hb/1/.pnp-store/dep-b/",
                    "packageDependencies": [["dep-b", "virtual:hb#npm:1.0.0"]],
                    "linkType": "HARD"
                }]
            ]],
            ["dep-c", [["npm:1.0.0", {
                "packageLocation": "./.pnp-store/dep-c/",
                "packageDependencies": [["dep-c", "npm:1.0.0"]],
                "linkType": "HARD"
            }]]]
        ]
    }"#;
    // JSON 无单引号/反斜杠，可直接内联进 JS 单引号字符串。
    let pnp_cjs = format!("#!/usr/bin/env node\nconst RAW_RUNTIME_STATE =\n'{pnp_data}';\n");

    MemoryFileSystem::from_files([
        (".pnp.cjs".to_string(), pnp_cjs),
        (
            "src/index.js".to_string(),
            "import { a } from \"dep-a\";\n\
             import { sub } from \"dep-b/sub.js\";\n\
             export const result = a() + sub();"
                .to_string(),
        ),
        (
            ".pnp-store/dep-a/package.json".to_string(),
            r#"{"name":"dep-a","main":"main.js"}"#.to_string(),
        ),
        (
            ".pnp-store/dep-a/main.js".to_string(),
            "import { c } from \"dep-c\";\nexport function a() { return c() + 1; }".to_string(),
        ),
        (
            // dep-c 无 package.json → 走目录 index 解析。
            ".pnp-store/dep-c/index.js".to_string(),
            "export function c() { return 40; }".to_string(),
        ),
        (
            ".pnp-store/dep-b/sub.js".to_string(),
            "export function sub() { return 1; }".to_string(),
        ),
    ])
}

#[test]
fn repeated_physical_edits_reach_the_virtual_module_after_each_refresh() {
    let fs = Arc::new(pnp_fixture());
    let req = crate::BuildRequest::new("src/index.js");
    let mut session = crate::BuildSession::new(fs.clone(), Default::default());
    let first = session.build_current(req.clone());
    assert!(!first.has_errors(), "{:?}", first.diagnostics);
    let path = PathBuf::from(".pnp-store/dep-b/sub.js");
    for n in [2, 3] {
        fs.insert(&path, format!("export function sub() {{ return {n}; }}"));
        let loads = session.load_exec_count();
        session.invalidate_paths(std::slice::from_ref(&path), false);
        let hot = session.build_current(req.clone());
        let cold =
            crate::BuildSession::new(fs.clone(), Default::default()).build_current(req.clone());
        assert!(!hot.has_errors(), "{:?}", hot.diagnostics);
        assert_ne!(hot.bundle, first.bundle);
        assert_eq!(hot.bundle, cold.bundle);
        assert_eq!(session.load_exec_count() - loads, 1);
    }
}

fn crab_legacy_pnp_fixture(component_declares_css: bool) -> MemoryFileSystem {
    let mut component_dependencies = vec![serde_json::json!(["@crab-dev/rc-alert", "npm:1.0.0"])];
    if component_declares_css {
        component_dependencies.push(serde_json::json!(["@crab-dev/css", "npm:2.0.0"]));
    }
    let pnp_data = serde_json::json!({
        "enableTopLevelFallback": false,
        "fallbackExclusionList": [],
        "fallbackPool": [],
        "packageRegistryData": [
            [serde_json::Value::Null, [[serde_json::Value::Null, {
                "packageLocation": "./",
                "packageDependencies": [["@crab-dev/rc-alert", "npm:1.0.0"]],
                "linkType": "SOFT"
            }]]],
            ["@crab-dev/rc-alert", [["npm:1.0.0", {
                "packageLocation": "./.pnp-store/rc-alert/",
                "packageDependencies": component_dependencies,
                "linkType": "HARD"
            }]]],
            ["@crab-dev/css", [["npm:2.0.0", {
                "packageLocation": "./.pnp-store/crab-css/",
                "packageDependencies": [["@crab-dev/css", "npm:2.0.0"]],
                "linkType": "HARD"
            }]]]
        ]
    });
    let pnp_cjs = format!(
        "#!/usr/bin/env node\nconst RAW_RUNTIME_STATE =\n'{}';\n",
        pnp_data
    );
    MemoryFileSystem::from_files([
        (".pnp.cjs", pnp_cjs.as_str()),
        (
            "src/index.js",
            "import value from '@crab-dev/rc-alert'; export { value };",
        ),
        (
            ".pnp-store/rc-alert/package.json",
            r#"{"name":"@crab-dev/rc-alert","version":"1.0.0","module":"esm/index.mjs"}"#,
        ),
        (
            ".pnp-store/rc-alert/esm/index.mjs",
            "import { cx } from '@linaria/core'; export default cx('pnp', 'ok');",
        ),
        (
            ".pnp-store/crab-css/package.json",
            r#"{"name":"@crab-dev/css","version":"2.0.0","module":"index.mjs"}"#,
        ),
        (
            ".pnp-store/crab-css/index.mjs",
            "export function cx(a, b) { return 'PNP_CRAB:' + a + '-' + b; }",
        ),
        (
            "alias-css.mjs",
            "export function cx() { return 'ALIAS_MUST_NOT_WIN'; }",
        ),
    ])
}

#[test]
fn crab_legacy_runtime_uses_the_component_pnp_dependency() {
    let mut bundler = IncrementalBundler::new(Arc::new(crab_legacy_pnp_fixture(true)));
    let mut options = wake_resolver::ResolveOptions::default();
    options
        .alias
        .push(("@crab-dev/css".to_string(), PathBuf::from("alias-css.mjs")));
    bundler.set_resolve_options(options);
    let out = bundler.build(Path::new("src/index.js"));
    assert!(bundler.is_pnp(), "fixture must activate PnP");
    assert!(!out.has_errors(), "{:?}", out.diagnostics);
    assert!(out.bundle.contains("PNP_CRAB:"), "{}", out.bundle);
    assert!(!out.bundle.contains("ALIAS_MUST_NOT_WIN"), "{}", out.bundle);
}

#[test]
fn crab_legacy_runtime_keeps_pnp_undeclared_authoritative_over_alias() {
    let mut bundler = IncrementalBundler::new(Arc::new(crab_legacy_pnp_fixture(false)));
    let mut options = wake_resolver::ResolveOptions::default();
    options
        .alias
        .push(("@crab-dev/css".to_string(), PathBuf::from("alias-css.mjs")));
    bundler.set_resolve_options(options);
    let out = bundler.build(Path::new("src/index.js"));
    assert!(bundler.is_pnp(), "fixture must activate PnP");
    let diagnostic = out
        .diagnostics
        .iter()
        .find(|diagnostic| diagnostic.code.as_deref() == Some("WAKE0301"))
        .expect("undeclared mapped dependency must be diagnosed");
    assert!(
        diagnostic.message.contains("@linaria/core"),
        "source-facing diagnostic must retain the original specifier: {diagnostic:?}"
    );
    assert!(
        diagnostic.notes.iter().any(|note| {
            note.contains("@crab-dev/css") && note.contains("issuer 未声明该依赖")
        }),
        "resolver-owned PnpDependency::Undeclared reason must survive: {diagnostic:?}"
    );
}

/// PnP 包位置不含 `node_modules`：验证 JSX 兼容识别基于 package identity，而非目录布局。
fn pnp_jsxdev_fixture() -> MemoryFileSystem {
    let pnp_data = r#"{
        "enableTopLevelFallback": true,
        "fallbackExclusionList": [],
        "fallbackPool": [],
        "packageRegistryData": [
            [null, [[null, {
                "packageLocation": "./",
                "packageDependencies": [["broken-ui", "npm:1.0.0"]],
                "linkType": "SOFT"
            }]]],
            ["broken-ui", [["npm:1.0.0", {
                "packageLocation": "./.pnp-store/broken-ui/",
                "packageDependencies": [
                    ["broken-ui", "npm:1.0.0"],
                    ["@crab-dev/aot-dom", "npm:0.1.58"]
                ],
                "linkType": "HARD"
            }]]],
            ["@crab-dev/aot-dom", [["npm:0.1.58", {
                "packageLocation": "./.pnp-store/@crab-dev/aot-dom/",
                "packageDependencies": [["@crab-dev/aot-dom", "npm:0.1.58"]],
                "linkType": "HARD"
            }]]]
        ]
    }"#;
    let pnp_cjs = format!("#!/usr/bin/env node\nconst RAW_RUNTIME_STATE =\n'{pnp_data}';\n");
    MemoryFileSystem::from_files([
        (".pnp.cjs".to_string(), pnp_cjs),
        (
            "src/index.js".to_string(),
            "import value from 'broken-ui';export {value};".to_string(),
        ),
        (
            ".pnp-store/broken-ui/package.json".to_string(),
            r#"{"name":"broken-ui","module":"index.mjs"}"#.to_string(),
        ),
        (
            ".pnp-store/broken-ui/index.mjs".to_string(),
            "import{jsxDEV as h}from'@crab-dev/aot-dom/jsx-dev-runtime';export default h('button',{children:'PnP'},'pnp-key',false);".to_string(),
        ),
        (
            ".pnp-store/@crab-dev/aot-dom/package.json".to_string(),
            r#"{"name":"@crab-dev/aot-dom","main":"index.js"}"#.to_string(),
        ),
        (
            ".pnp-store/@crab-dev/aot-dom/jsx-dev-runtime.js".to_string(),
            "exports.jsxDEV=(type,props,key)=>({factory:'jsx',type,props,key});".to_string(),
        ),
        (
            ".pnp-store/@crab-dev/aot-dom/jsx-runtime.js".to_string(),
            "exports.Fragment='fragment';exports.jsx=(type,props,key)=>({factory:'jsx',type,props,key});exports.jsxs=(type,props,key)=>({factory:'jsxs',type,props,key});".to_string(),
        ),
    ])
}

#[test]
fn pnp_production_preserves_package_dev_helper() {
    let mut bundler = IncrementalBundler::new(Arc::new(pnp_jsxdev_fixture()));
    bundler.enable_minify();
    let out = bundler.build(Path::new("src/index.js"));
    assert!(bundler.is_pnp(), "应检测到 .pnp.cjs 并启用 PnP");
    assert!(!out.has_errors(), "{:?}", out.diagnostics);
    assert!(!out.bundle.contains("jsxDEV=undefined"), "{}", out.bundle);

    if std::process::Command::new("node")
        .arg("--version")
        .output()
        .is_err()
    {
        return;
    }
    let dir = std::env::temp_dir().join("wake_pnp_production_jsxdev_compat_e2e");
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("bundle.cjs");
    std::fs::write(&path, &out.bundle).unwrap();
    let script = format!(
        "const r=require({:?});if(r.value.factory!=='jsx'||r.value.type!=='button'||r.value.key!=='pnp-key'||r.value.props.children!=='PnP')process.exit(2);",
        path.to_string_lossy()
    );
    let output = std::process::Command::new("node")
        .arg("-e")
        .arg(script)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "stdout={} stderr={} bundle={}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr),
        out.bundle
    );
}
#[test]
fn pnp_project_resolves_via_manifest() {
    let mut bundler = IncrementalBundler::new(Arc::new(pnp_fixture()));
    let out = bundler.build(Path::new("src/index.js"));
    assert!(bundler.is_pnp(), "应检测到 .pnp.cjs 并启用 PnP");
    assert!(!out.has_errors(), "PnP 解析应无错: {:?}", out.diagnostics);
    // index + dep-a + dep-c + dep-b/sub = 4 模块（全部经 PnP 依赖图定位，无 node_modules）。
    assert_eq!(out.module_count, 4, "应打包 4 个模块");
    assert!(out.bundle.contains("__wake_require__"));
}

#[test]
fn npm_package_lock_change_recovers_and_reloads_classic_topology() {
    let fs = Arc::new(MemoryFileSystem::from_files([
        (
            "project/src/index.js",
            "import value from 'installed'; export const result = value;",
        ),
        ("project/package-lock.json", "{ deliberately malformed"),
    ]));
    let mut bundler = IncrementalBundler::new(fs.clone());
    bundler.enable_load_cache();

    let missing = bundler.build(Path::new("project/src/index.js"));
    assert!(missing.has_errors(), "the package is not installed yet");
    assert!(!bundler.is_pnp(), "package-lock.json must not activate PnP");

    fs.insert(
        "project/node_modules/installed/package.json",
        r#"{"main":"v1.js"}"#,
    );
    fs.insert(
        "project/node_modules/installed/v1.js",
        "export default 'NPM_VERSION_ONE';",
    );
    fs.insert(
        "project/node_modules/installed/v2.js",
        "export default 'NPM_VERSION_TWO';",
    );
    fs.insert("project/package-lock.json", r#"{"lockfileVersion":3}"#);
    bundler.invalidate_paths(&[PathBuf::from("project/package-lock.json")], false);

    let installed = bundler.build(Path::new("project/src/index.js"));
    assert!(!installed.has_errors(), "{:?}", installed.diagnostics);
    assert!(installed.bundle.contains("NPM_VERSION_ONE"));

    fs.insert(
        "project/node_modules/installed/package.json",
        r#"{"main":"v2.js"}"#,
    );
    fs.insert(
        "project/package-lock.json",
        r#"{"lockfileVersion":3,"packages":{"node_modules/installed":{"version":"2.0.0"}}}"#,
    );
    bundler.invalidate_paths(&[PathBuf::from("project/package-lock.json")], false);

    let switched = bundler.build(Path::new("project/src/index.js"));
    assert!(!switched.has_errors(), "{:?}", switched.diagnostics);
    assert!(switched.bundle.contains("NPM_VERSION_TWO"));
    assert!(!switched.bundle.contains("NPM_VERSION_ONE"));
}

#[test]
fn pnp_second_build_is_fully_cached() {
    // PnP 只探测一次；第二遍构建全管线缓存命中（parse+codegen 零重执行）。
    let mut bundler = IncrementalBundler::new(Arc::new(pnp_fixture()));
    let _ = bundler.build(Path::new("src/index.js"));
    let after_first = bundler.task_exec_count();
    let _ = bundler.build(Path::new("src/index.js"));
    assert_eq!(
        bundler.task_exec_count(),
        after_first,
        "第二遍不应新增任务执行（缓存命中）"
    );
}

#[test]
fn pnp_bundle_runs_in_node() {
    if std::process::Command::new("node")
        .arg("--version")
        .output()
        .is_err()
    {
        eprintln!("node 不可用，跳过 PnP e2e");
        return;
    }
    let mut bundler = IncrementalBundler::new(Arc::new(pnp_fixture()));
    let out = bundler.build(Path::new("src/index.js"));
    assert!(!out.has_errors(), "{:?}", out.diagnostics);

    let dir = std::env::temp_dir().join("wake_bundle_pnp_e2e");
    std::fs::create_dir_all(&dir).unwrap();
    let bundle_path = dir.join("bundle.cjs");
    std::fs::write(&bundle_path, &out.bundle).unwrap();

    // result = a()(c()+1 = 41) + sub()(1) = 42。dep-c 经 dep-a 传递解析、dep-b 经虚拟路径。
    let script = format!(
        "const r = require({:?}); if (r.result !== 42) {{ console.error('result=', r.result); process.exit(2); }} process.stdout.write('OK');",
        bundle_path.to_string_lossy()
    );
    let output = std::process::Command::new("node")
        .arg("-e")
        .arg(&script)
        .output()
        .unwrap();
    assert!(
        output.status.success() && output.stdout == b"OK",
        "node 执行失败 status={:?} stderr={}\n--- bundle ---\n{}",
        output.status.code(),
        String::from_utf8_lossy(&output.stderr),
        out.bundle
    );
}

#[test]
fn only_injected_polyfills_use_the_application_pnp_issuer() {
    let data = r#"{"enableTopLevelFallback":false,"fallbackExclusionList":[],"fallbackPool":[],
      "packageRegistryData":[
        [null,[[null,{"packageLocation":"./","packageDependencies":[["lib","1"],["@crab-dev/wake-polyfill","1"]],"linkType":"SOFT"}]]],
        ["lib",[["1",{"packageLocation":"./store/lib/","packageDependencies":[["lib","1"]],"linkType":"HARD"}]]],
        ["@crab-dev/wake-polyfill",[["1",{"packageLocation":"./store/polyfill/","packageDependencies":[["@crab-dev/wake-polyfill","1"]],"linkType":"HARD"}]]]
      ]}"#;
    let fs = Arc::new(MemoryFileSystem::from_files([
        (
            ".pnp.cjs",
            format!("const RAW_RUNTIME_STATE =\n'{data}';\n"),
        ),
        ("src/index.js", "import 'lib';".into()),
        (
            "store/lib/package.json",
            r#"{"name":"lib","main":"index.js"}"#.into(),
        ),
        (
            "store/lib/index.js",
            "console.log(Object.hasOwn({},'x'));".into(),
        ),
        (
            "store/polyfill/package.json",
            r#"{"name":"@crab-dev/wake-polyfill","exports":{"./*":"./*.js"}}"#.into(),
        ),
        (
            "store/polyfill/es.object.has-own.js",
            "console.log('installed-guard');".into(),
        ),
    ]));
    let dir = tempfile::tempdir().unwrap();
    let create = || {
        let mut bundler = IncrementalBundler::new(fs.clone());
        bundler.set_target_env(
            wake_transform_ecma_env::TargetEnv::new(vec![
                wake_transform_ecma_env::BrowserTarget::new("chrome", "69"),
            ])
            .with_polyfills(true),
        );
        bundler.enable_persistent_cache(dir.path().join("cache"));
        bundler
    };
    let out = create().build(Path::new("src/index.js"));
    assert!(!out.has_errors(), "{:?}", out.diagnostics);
    assert!(out.bundle.contains("installed-guard"));
    let mut b = create();
    let warm = b.build(Path::new("src/index.js"));
    assert!(!warm.has_errors(), "{:?}", warm.diagnostics);
    assert_eq!(warm.bundle, out.bundle);
    assert_eq!(b.task_exec_count(), 0);
    fs.insert(
        "store/lib/index.js",
        "import '@crab-dev/wake-polyfill/es.object.has-own';",
    );
    let out = b.build(Path::new("src/index.js"));
    assert!(
        out.has_errors(),
        "source import must still require a declaration in lib"
    );
}
