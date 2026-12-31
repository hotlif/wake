use super::*;

/// index.js 导入 styles.css，后者 `@import` base.css。
fn css_fixture() -> MemoryFileSystem {
    MemoryFileSystem::from_files([
        (
            "src/index.js",
            "import './styles.css';\nexport const ok = 1;",
        ),
        (
            "src/styles.css",
            "@import \"./base.css\";\n.title { color: red; }",
        ),
        ("src/base.css", ".base { margin: 0; }"),
    ])
}

#[test]
fn css_import_bundles() {
    let mut bundler = IncrementalBundler::new(Arc::new(css_fixture()));
    let out = bundler.build(Path::new("src/index.js"));
    assert!(!out.has_errors(), "{:?}", out.diagnostics);
    // index + styles.css + base.css = 3 模块（@import 建立依赖边）。
    assert_eq!(out.module_count, 3, "CSS @import 应进入模块图");
    // CSS 文本被注入为 JS 字符串。
    assert!(
        out.bundle.contains(".title { color: red; }"),
        "{}",
        out.bundle
    );
    assert!(
        out.bundle.contains(".base { margin: 0; }"),
        "{}",
        out.bundle
    );
    // 生成的样式注入代码。
    assert!(out.bundle.contains("document.createElement(\"style\")"));
}

#[test]
fn crab_component_styles_auto_import_in_dependency_order() {
    let fs = MemoryFileSystem::from_files([
        (
            "src/index.js",
            "import Card from '@crab-dev/rc-card'; export default Card();",
        ),
        (
            "node_modules/@crab-dev/rc-card/package.json",
            r#"{"name":"@crab-dev/rc-card","module":"esm/index.mjs","main":"cjs/index.cjs"}"#,
        ),
        (
            "node_modules/@crab-dev/rc-card/esm/index.mjs",
            "import Skeleton from '@crab-dev/rc-skeleton'; export default function Card() { return Skeleton(); }",
        ),
        (
            "node_modules/@crab-dev/rc-card/css/index.css",
            ".card { color: purple; }",
        ),
        (
            "node_modules/@crab-dev/rc-skeleton/package.json",
            r#"{"name":"@crab-dev/rc-skeleton","module":"esm/index.mjs","main":"cjs/index.cjs"}"#,
        ),
        (
            "node_modules/@crab-dev/rc-skeleton/esm/index.mjs",
            "export default function Skeleton() { return 1; }",
        ),
        (
            "node_modules/@crab-dev/rc-skeleton/css/index.css",
            ".skeleton { color: gray; }",
        ),
    ]);
    let mut bundler = IncrementalBundler::new(Arc::new(fs));
    bundler.enable_css_extraction();
    let out = bundler.build(Path::new("src/index.js"));
    assert!(!out.has_errors(), "{:?}", out.diagnostics);
    assert_eq!(
        out.module_count, 5,
        "入口、两个组件和两份 CSS 都应进入模块图"
    );
    let css = out
        .assets
        .iter()
        .find(|asset| asset.is_css)
        .map(|asset| String::from_utf8_lossy(&asset.bytes))
        .expect("应生成 CSS 产物");
    let skeleton = css.find(".skeleton").expect("子组件样式");
    let card = css.find(".card").expect("父组件样式");
    assert!(skeleton < card, "依赖样式应先于父组件样式:\n{css}");
}

fn crab_legacy_runtime_fixture() -> MemoryFileSystem {
    MemoryFileSystem::from_files([
        (
            "src/index.js",
            "import esm, { forwarded, lure } from '@crab-dev/rc-esm';\n\
             const cjs = require('@crab-dev/rc-cjs/cjs/index.cjs');\n\
             export const result = [esm, forwarded('forwarded', 'ok'), cjs, lure].join('|');",
        ),
        (
            "node_modules/@crab-dev/rc-esm/package.json",
            r#"{"name":"@crab-dev/rc-esm","version":"1.0.0","module":"esm/index.mjs"}"#,
        ),
        (
            "node_modules/@crab-dev/rc-esm/esm/index.mjs",
            "import { cx } from '@linaria/core';\n\
             export { cx as forwarded } from '@linaria/core';\n\
             const stringBait = '@linaria/core';\n\
             const templateBait = `@linaria/core`;\n\
             const regexBait = /@linaria\\/core/;\n\
             // require('@linaria/core') is only a comment.\n\
             export const lure = stringBait === templateBait && regexBait.test(stringBait);\n\
             export default cx('esm', 'ok');",
        ),
        (
            "node_modules/@crab-dev/rc-cjs/package.json",
            r#"{"name":"@crab-dev/rc-cjs","version":"1.0.0","main":"cjs/index.cjs"}"#,
        ),
        (
            "node_modules/@crab-dev/rc-cjs/cjs/index.cjs",
            "const { cx } = require('@linaria/core'); module.exports = cx('cjs', 'ok');",
        ),
        (
            "node_modules/@crab-dev/css/package.json",
            r#"{"name":"@crab-dev/css","version":"2.0.0","module":"index.mjs"}"#,
        ),
        (
            "node_modules/@crab-dev/css/index.mjs",
            "export function cx(a, b) { return 'CRAB_RUNTIME:' + a + '-' + b; }",
        ),
        (
            "node_modules/@linaria/core/package.json",
            r#"{"name":"@linaria/core","version":"6.0.0","module":"index.mjs"}"#,
        ),
        (
            "node_modules/@linaria/core/index.mjs",
            "export function cx(a, b) { return 'LINARIA_RUNTIME:' + a + '-' + b; }",
        ),
        (
            "alias-css.mjs",
            "export function cx() { return 'ALIAS_MUST_NOT_WIN'; }",
        ),
    ])
}

fn crab_legacy_runtime_bundler() -> IncrementalBundler {
    let mut bundler = IncrementalBundler::new(Arc::new(crab_legacy_runtime_fixture()));
    let mut options = wake_resolver::ResolveOptions::default();
    options
        .alias
        .push(("@crab-dev/css".to_string(), PathBuf::from("alias-css.mjs")));
    bundler.set_resolve_options(options);
    bundler
}

#[test]
fn crab_public_entry_static_esm_and_cjs_resolve_to_css_with_cold_retained_equivalence() {
    let mut retained = crab_legacy_runtime_bundler();
    retained.enable_load_cache();
    let first = retained.build(Path::new("src/index.js"));
    let second = retained.build(Path::new("src/index.js"));
    let cold = crab_legacy_runtime_bundler().build(Path::new("src/index.js"));

    for output in [&first, &second, &cold] {
        assert!(!output.has_errors(), "{:?}", output.diagnostics);
        assert_eq!(output.module_count, 4, "entry + two components + Crab CSS");
        assert!(output.bundle.contains("CRAB_RUNTIME:"), "{}", output.bundle);
        assert!(
            !output.bundle.contains("LINARIA_RUNTIME:"),
            "the predecessor package must not enter the static component graph: {}",
            output.bundle
        );
        assert!(
            !output.bundle.contains("ALIAS_MUST_NOT_WIN"),
            "the host-owned target must bypass source aliases: {}",
            output.bundle
        );
    }
    assert_eq!(second.bundle, first.bundle, "retained build must be stable");
    assert_eq!(
        cold.bundle, first.bundle,
        "cold and retained builds must agree"
    );

    let mut minified_bundler = crab_legacy_runtime_bundler();
    minified_bundler.enable_minify();
    let minified = minified_bundler.build(Path::new("src/index.js"));
    assert!(!minified.has_errors(), "{:?}", minified.diagnostics);
    assert!(
        minified.bundle.contains("CRAB_RUNTIME:"),
        "{}",
        minified.bundle
    );
    assert!(!minified.bundle.contains("LINARIA_RUNTIME:"));
    assert!(!minified.bundle.contains("ALIAS_MUST_NOT_WIN"));

    if !node_available() {
        eprintln!("node unavailable; skipping Crab legacy runtime execution proof");
        return;
    }
    let unique = format!(
        "wake_crab_legacy_runtime_{}_{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    );
    let dir = std::env::temp_dir().join(unique);
    std::fs::create_dir_all(&dir).unwrap();
    for (mode, output) in [("readable", &second), ("minified", &minified)] {
        let bundle_path = dir.join(format!("{mode}.cjs"));
        std::fs::write(&bundle_path, &output.bundle).unwrap();
        let script = format!(
            "const result=require({:?}).result;\n\
             if(result!=='CRAB_RUNTIME:esm-ok|CRAB_RUNTIME:forwarded-ok|CRAB_RUNTIME:cjs-ok|true'){{console.error(result);process.exit(2)}}",
            bundle_path.to_string_lossy()
        );
        let executed = std::process::Command::new("node")
            .arg("-e")
            .arg(script)
            .output()
            .unwrap();
        assert!(
            executed.status.success(),
            "{mode}: stderr={} bundle={}",
            String::from_utf8_lossy(&executed.stderr),
            output.bundle
        );
    }
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn crab_public_entry_resolution_is_identical_after_persistent_cache_restore() {
    let cache_path = std::env::temp_dir().join(format!(
        "wake_crab_resolution_cache_{}_{}.bin",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    let mut cold = crab_legacy_runtime_bundler();
    cold.enable_persistent_cache(cache_path.clone());
    let cold_output = cold.build(Path::new("src/index.js"));
    assert!(!cold_output.has_errors(), "{:?}", cold_output.diagnostics);

    let mut warm = crab_legacy_runtime_bundler();
    warm.enable_persistent_cache(cache_path.clone());
    let warm_output = warm.build(Path::new("src/index.js"));
    assert!(!warm_output.has_errors(), "{:?}", warm_output.diagnostics);
    assert_eq!(
        warm_output.bundle, cold_output.bundle,
        "cache summaries must retain the original specifier/kind while resolution remaps again"
    );
    assert_eq!(
        warm.task_exec_count(),
        0,
        "persistent restore may skip parse/optimize/codegen without skipping package resolution"
    );
    let _ = std::fs::remove_file(cache_path);
}

#[test]
fn crab_resolution_bridge_rejects_application_third_party_internal_and_directory_spoofs() {
    let fs = MemoryFileSystem::from_files([
        (
            "src/index.js",
            "import { cx } from '@linaria/core';\n\
             import third from 'other-ui';\n\
             import internal from '@crab-dev/rc-real/esm/internal.mjs';\n\
             import nested from '@crab-dev/rc-real/dist/esm/index.mjs';\n\
             import spoof from '@crab-dev/rc-spoof';\n\
             export const result = [cx('app','ok'), third, internal, nested, spoof].join('|');",
        ),
        (
            "node_modules/other-ui/package.json",
            r#"{"name":"other-ui","version":"1.0.0","module":"index.mjs"}"#,
        ),
        (
            "node_modules/other-ui/index.mjs",
            "import { cx } from '@linaria/core'; export default cx('third','ok');",
        ),
        (
            "node_modules/@crab-dev/rc-real/package.json",
            r#"{"name":"@crab-dev/rc-real","version":"1.0.0","module":"esm/index.mjs"}"#,
        ),
        (
            "node_modules/@crab-dev/rc-real/esm/internal.mjs",
            "import { cx } from '@linaria/core'; export default cx('internal','ok');",
        ),
        (
            "node_modules/@crab-dev/rc-real/dist/esm/index.mjs",
            "import { cx } from '@linaria/core'; export default cx('nested','ok');",
        ),
        (
            "node_modules/@crab-dev/rc-spoof/package.json",
            r#"{"name":"not-a-crab-component","version":"1.0.0","module":"esm/index.mjs"}"#,
        ),
        (
            "node_modules/@crab-dev/rc-spoof/esm/index.mjs",
            "import { cx } from '@linaria/core'; export default cx('spoof','ok');",
        ),
        (
            "node_modules/@linaria/core/package.json",
            r#"{"name":"@linaria/core","version":"6.0.0","module":"index.mjs"}"#,
        ),
        (
            "node_modules/@linaria/core/index.mjs",
            "export function cx(a, b) { return 'LINARIA_RUNTIME:' + a + '-' + b; }",
        ),
        (
            "node_modules/@crab-dev/css/package.json",
            r#"{"name":"@crab-dev/css","version":"2.0.0","module":"index.mjs"}"#,
        ),
        (
            "node_modules/@crab-dev/css/index.mjs",
            "export function cx(a, b) { return 'CRAB_RUNTIME:' + a + '-' + b; }",
        ),
    ]);
    let out = IncrementalBundler::new(Arc::new(fs)).build(Path::new("src/index.js"));
    assert!(!out.has_errors(), "{:?}", out.diagnostics);
    assert!(out.bundle.contains("LINARIA_RUNTIME:"), "{}", out.bundle);
    assert!(!out.bundle.contains("CRAB_RUNTIME:"), "{}", out.bundle);

    if !node_available() {
        return;
    }
    let dir =
        std::env::temp_dir().join(format!("wake_crab_bridge_negative_{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("bundle.cjs");
    std::fs::write(&path, &out.bundle).unwrap();
    let script = format!(
        "const result=require({:?}).result;\n\
         const expected='LINARIA_RUNTIME:app-ok|LINARIA_RUNTIME:third-ok|LINARIA_RUNTIME:internal-ok|LINARIA_RUNTIME:nested-ok|LINARIA_RUNTIME:spoof-ok';\n\
         if(result!==expected){{console.error(result);process.exit(2)}}",
        path.to_string_lossy()
    );
    let executed = std::process::Command::new("node")
        .arg("-e")
        .arg(script)
        .output()
        .unwrap();
    assert!(
        executed.status.success(),
        "stderr={} bundle={}",
        String::from_utf8_lossy(&executed.stderr),
        out.bundle
    );
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn crab_public_entry_dynamic_import_remains_linaria_owned() {
    let fs = MemoryFileSystem::from_files([
        (
            "src/index.js",
            "import { load } from '@crab-dev/rc-dynamic'; export const result = load();",
        ),
        (
            "node_modules/@crab-dev/rc-dynamic/package.json",
            r#"{"name":"@crab-dev/rc-dynamic","version":"1.0.0","module":"esm/index.mjs"}"#,
        ),
        (
            "node_modules/@crab-dev/rc-dynamic/esm/index.mjs",
            "export function load() { return import('@linaria/core').then(function(runtime) { return runtime.cx('dynamic', 'ok'); }); }",
        ),
        (
            "node_modules/@linaria/core/package.json",
            r#"{"name":"@linaria/core","version":"6.0.0","module":"index.mjs"}"#,
        ),
        (
            "node_modules/@linaria/core/index.mjs",
            "export function cx(a, b) { return 'LINARIA_RUNTIME:' + a + '-' + b; }",
        ),
        (
            "node_modules/@crab-dev/css/package.json",
            r#"{"name":"@crab-dev/css","version":"2.0.0","module":"index.mjs"}"#,
        ),
        (
            "node_modules/@crab-dev/css/index.mjs",
            "export function cx(a, b) { return 'CRAB_RUNTIME:' + a + '-' + b; }",
        ),
    ]);
    let mut bundler = IncrementalBundler::new(Arc::new(fs));
    bundler.enable_code_splitting();
    let out = bundler.build(Path::new("src/index.js"));
    assert!(!out.has_errors(), "{:?}", out.diagnostics);
    assert_eq!(
        out.chunks.len(),
        2,
        "Linaria dynamic import must remain async"
    );
    assert!(
        out.chunks
            .iter()
            .any(|chunk| chunk.code.contains("LINARIA_RUNTIME:")),
        "dynamic target must be Linaria-owned"
    );
    assert!(
        out.chunks
            .iter()
            .all(|chunk| !chunk.code.contains("CRAB_RUNTIME:")),
        "dynamic import is outside the compatibility bridge"
    );

    if !node_available() {
        return;
    }
    let dir = std::env::temp_dir().join(format!("wake_crab_dynamic_{}", std::process::id()));
    let entry = write_chunks(&out, &dir);
    let script = format!(
        "require({:?}).result.then(function(value){{if(value!=='LINARIA_RUNTIME:dynamic-ok'){{console.error(value);process.exit(2)}}}}).catch(function(error){{console.error(error);process.exit(3)}})",
        entry.to_string_lossy()
    );
    let executed = std::process::Command::new("node")
        .arg("-e")
        .arg(script)
        .output()
        .unwrap();
    assert!(
        executed.status.success(),
        "stderr={} entry={}",
        String::from_utf8_lossy(&executed.stderr),
        out.bundle
    );
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn css_bundle_runs_in_node() {
    if std::process::Command::new("node")
        .arg("--version")
        .output()
        .is_err()
    {
        eprintln!("node 不可用，跳过 CSS e2e");
        return;
    }
    let mut bundler = IncrementalBundler::new(Arc::new(css_fixture()));
    let out = bundler.build(Path::new("src/index.js"));
    assert!(!out.has_errors(), "{:?}", out.diagnostics);

    let dir = std::env::temp_dir().join("wake_bundle_css_e2e");
    std::fs::create_dir_all(&dir).unwrap();
    let bundle_path = dir.join("bundle.cjs");
    std::fs::write(&bundle_path, &out.bundle).unwrap();

    // 用 document mock 收集注入的样式；断言 base 先于 title 注入（@import 依赖先行）。
    let script = format!(
        "const styles = [];\n\
         global.document = {{\n\
           head: {{ appendChild(el) {{ styles.push(el.textContent); }} }},\n\
           createElement() {{ return {{ textContent: '' }}; }}\n\
         }};\n\
         require({:?});\n\
         if (styles.length !== 2) {{ console.error('count=', styles.length, styles); process.exit(2); }}\n\
         if (!styles[0].includes('.base')) {{ console.error('order0=', styles[0]); process.exit(3); }}\n\
         if (!styles[1].includes('.title')) {{ console.error('order1=', styles[1]); process.exit(4); }}\n\
         process.stdout.write('OK');",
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
fn css_modules_scopes_and_exports() {
    let fs = MemoryFileSystem::from_files([
        (
            "src/index.js",
            "import styles from './app.module.css';\nexport const cls = styles.title;",
        ),
        (
            "src/app.module.css",
            ".title { color: red; }\n.title:hover { color: blue; }",
        ),
    ]);
    let mut bundler = IncrementalBundler::new(Arc::new(fs));
    let out = bundler.build(Path::new("src/index.js"));
    assert!(!out.has_errors(), "{:?}", out.diagnostics);
    assert_eq!(out.module_count, 2);
    // 作用域名形如 title_xxxxxx；裸 `.title {` 不再出现。
    assert!(
        out.bundle.contains("title_"),
        "应含作用域化类名:\n{}",
        out.bundle
    );
    // 导出映射存在。
    assert!(
        out.bundle.contains("\"title\":"),
        "应导出 title 映射:\n{}",
        out.bundle
    );
}

#[test]
fn css_modules_run_in_node() {
    if std::process::Command::new("node")
        .arg("--version")
        .output()
        .is_err()
    {
        eprintln!("node 不可用，跳过 CSS Modules e2e");
        return;
    }
    let fs = MemoryFileSystem::from_files([
        (
            "src/index.js",
            "import styles from './app.module.css';\n\
             export const title = styles.title;\n\
             export const box = styles['data-box'];",
        ),
        (
            "src/app.module.css",
            ".title { color: red; }\n.data-box { padding: 4px; }",
        ),
    ]);
    let mut bundler = IncrementalBundler::new(Arc::new(fs));
    let out = bundler.build(Path::new("src/index.js"));
    assert!(!out.has_errors(), "{:?}", out.diagnostics);

    let dir = std::env::temp_dir().join("wake_bundle_cssmod_e2e");
    std::fs::create_dir_all(&dir).unwrap();
    let bundle_path = dir.join("bundle.cjs");
    std::fs::write(&bundle_path, &out.bundle).unwrap();

    // styles.title / styles['data-box'] 都应是作用域化字符串（以局部名打头 + 下划线）。
    let script = format!(
        "const styles = [];\n\
         global.document = {{ head: {{ appendChild(el){{ styles.push(el.textContent); }} }}, createElement(){{ return {{ textContent: '' }}; }} }};\n\
         const r = require({:?});\n\
         if (!/^title_[0-9a-f]{{6}}$/.test(r.title)) {{ console.error('title=', r.title); process.exit(2); }}\n\
         if (!/^data-box_[0-9a-f]{{6}}$/.test(r.box)) {{ console.error('box=', r.box); process.exit(3); }}\n\
         if (!styles[0].includes(r.title)) {{ console.error('注入 CSS 未含作用域名'); process.exit(4); }}\n\
         process.stdout.write('OK');",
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

/// `.scss`/`.sass`/`.less` 须**明确报错**，而不是当普通 CSS 透传。
///
/// 回归点：曾把这些扩展名并入 `is_css_path`，嵌套/变量/mixin 会原样落进产物，
/// 形成非法 CSS 或静默错误样式——「看似构建成功」比构建失败更危险。
#[test]
fn sass_and_less_are_rejected_with_clear_error() {
    for (file, ext) in [("src/a.scss", "scss"), ("src/b.less", "less")] {
        let fs = MemoryFileSystem::from_files([
            (file, "$c: red;\n.a { color: $c; .b { margin: 0 } }"),
            (
                "src/index.ts",
                &format!(
                    "import \"./{}\";\nexport default 1;",
                    std::path::Path::new(file)
                        .file_name()
                        .unwrap()
                        .to_string_lossy()
                ),
            ),
        ]);
        let out = IncrementalBundler::new(Arc::new(fs)).build(Path::new("src/index.ts"));
        assert!(out.has_errors(), "`.{ext}` 应报错而非静默透传");
        let d = out
            .diagnostics
            .iter()
            .find(|d| d.code.as_deref() == Some("WAKE0302"))
            .unwrap_or_else(|| panic!("应有 WAKE0302 诊断: {:?}", out.diagnostics));
        // 提示必须可操作：说明不内置预处理器 + 给出替代做法
        let note = d.notes.join(" ");
        assert!(note.contains("预处理器"), "{note}");
        assert!(note.contains(".css"), "应指出改用 .css: {note}");
        // 产物里不得残留未编译的预处理器语法
        assert!(!out.bundle.contains("$c"), "不得把 SCSS 变量透传进产物");
    }
}

/// 普通 `.css` 不受上一条影响。
#[test]
fn plain_css_still_loads() {
    let fs = MemoryFileSystem::from_files([
        ("src/a.css", ".p { color: blue }"),
        ("src/index.ts", "import \"./a.css\";\nexport default 1;"),
    ]);
    let out = IncrementalBundler::new(Arc::new(fs)).build(Path::new("src/index.ts"));
    assert!(!out.has_errors(), "{:?}", out.diagnostics);
    assert!(out.bundle.contains("color: blue"));
}

#[test]
fn extracted_css_follows_dependency_order() {
    // CSS 层叠靠顺序定胜负。prod 抽取必须与 dev 的 `<style>` 注入顺序一致——都是模块求值序
    // （依赖先行）。此前按模块 id（BFS 发现序）排，`base.css` 被排到 `styles.css` 之后，
    // 覆盖关系整个反过来。dev 侧的顺序断言见 `css_bundle_runs_in_node`。
    let mut bundler = IncrementalBundler::new(Arc::new(css_fixture()));
    bundler.enable_css_extraction();
    let out = bundler.build(Path::new("src/index.js"));
    assert!(!out.has_errors(), "{:?}", out.diagnostics);

    let css = out
        .assets
        .iter()
        .find(|a| a.is_css)
        .expect("应有抽取的 CSS 产物");
    let text = String::from_utf8_lossy(&css.bytes);
    let base = text.find(".base").expect("缺 .base");
    let title = text.find(".title").expect("缺 .title");
    assert!(
        base < title,
        "被 @import 的 base.css 必须排在 styles.css 之前:\n{text}"
    );
}

/// CSS 通过 `url()` 引用字体与图片——这是字体/图片**主要**的引用方式，不是 JS import。
fn css_url_fixture() -> MemoryFileSystem {
    MemoryFileSystem::from_files([
        (
            "src/index.js",
            "import './theme.css';\nexport const ok = 1;",
        ),
        (
            "src/theme.css",
            "@font-face{font-family:\"F\";src:url(\"./fonts/big.woff2\") format(\"woff2\"),\
             url(./fonts/small.woff) format(\"woff\")}\
             .hero{background-image:url(../img/dot.png)}\
             .ext{background:url(https://cdn.example/x.png)}\
             .frag{filter:url(#blur)}",
        ),
        ("src/fonts/big.woff2", &"F".repeat(5000)),
        ("src/fonts/small.woff", "SMALLFONT"),
        ("img/dot.png", "PNGBYTES"),
    ])
}

#[test]
fn css_url_assets_are_emitted_and_rewritten() {
    let mut bundler = IncrementalBundler::new(Arc::new(css_url_fixture()));
    bundler
        .enable_css_extraction()
        .set_asset_inline_limit(4096)
        .set_public_path("/");
    let out = bundler.build(Path::new("src/index.js"));
    assert!(!out.has_errors(), "{:?}", out.diagnostics);

    let css = out
        .assets
        .iter()
        .find(|a| a.is_css)
        .expect("应有抽取的 CSS 产物");
    let text = String::from_utf8_lossy(&css.bytes);

    // 超阈值字体 → 独立产物 + publicPath URL；产物字节与源一致。
    let font = out
        .assets
        .iter()
        .find(|a| a.file_name.starts_with("big.") && a.file_name.ends_with(".woff2"))
        .expect("超阈值字体应产出独立文件");
    assert_eq!(font.bytes.len(), 5000);
    assert!(
        text.contains(&format!("/{}", font.file_name)),
        "CSS 里的字体 url 应改写为产物 URL:\n{text}"
    );
    // 阈值内的字体与图片 → data URI（MIME 按扩展名）。
    assert!(text.contains("data:font/woff;base64,"), "{text}");
    assert!(text.contains("data:image/png;base64,"), "{text}");
    // 原相对路径全部消失，否则产物里是死链。
    assert!(!text.contains("./fonts/big.woff2"), "{text}");
    assert!(!text.contains("./fonts/small.woff"), "{text}");
    assert!(!text.contains("../img/dot.png"), "{text}");
    // 反例：外部 URL 与 SVG 片段引用不得被改写。
    assert!(text.contains("https://cdn.example/x.png"), "{text}");
    assert!(text.contains("url(#blur)"), "{text}");
}

#[test]
fn css_url_assets_work_in_dev_injection_path() {
    // dev（不抽取、全内联）下同样要改写——`<style>` 注入后相对路径的基准变成 HTML 文档，
    // 不改写必然 404。
    let mut bundler = IncrementalBundler::new(Arc::new(css_url_fixture()));
    let out = bundler.build(Path::new("src/index.js"));
    assert!(!out.has_errors(), "{:?}", out.diagnostics);
    assert!(
        out.bundle.contains("data:font/woff2;base64,"),
        "{}",
        out.bundle
    );
    assert!(
        out.bundle.contains("data:image/png;base64,"),
        "{}",
        out.bundle
    );
    assert!(!out.bundle.contains("./fonts/big.woff2"), "{}", out.bundle);
    // dev 默认全内联 → 无独立资源产物。
    assert!(
        out.assets.iter().all(|a| a.is_css),
        "dev 不应产出独立资源文件"
    );
}

#[test]
fn public_path_injected_into_chunk_loader() {
    // `set_public_path` 必须贯穿到 async chunk 的加载 URL：否则子路径部署下 import() 按当前
    // 页面 URL 相对解析 → 404（WAKE-COMPATIBILITY 切片 2）。
    let mut b = IncrementalBundler::new(Arc::new(split_fixture()));
    b.enable_code_splitting().set_public_path("/app/");
    let out = b.build(Path::new("src/index.js"));
    assert!(!out.has_errors(), "{:?}", out.diagnostics);

    assert!(
        out.bundle.contains("__wake__.publicPath = \"/app/\";"),
        "entry chunk 应注入 publicPath:\n{}",
        out.bundle
    );
    // 注入点与消费点对齐：运行时先用 publicPath 拼普通 chunk URL，再赋给 script.src。
    assert!(
        out.bundle.contains("var url = W.publicPath + file;")
            && out.bundle.contains("s.src = url;"),
        "运行时应用 publicPath 拼 chunk URL:\n{}",
        out.bundle
    );
    // async chunk 体内不含文件名/前缀（保持 hash 无环）——URL 只在 entry 的 f 映射里拼。
    let async_chunk = out.chunks.iter().find(|c| !c.is_entry).unwrap();
    assert!(!async_chunk.code.contains("/app/"), "{}", async_chunk.code);
}

#[test]
fn public_path_defaults_and_escapes() {
    // 默认 `/`（与 wake_html 注入 `<script src>` 的默认一致）。
    let mut b = IncrementalBundler::new(Arc::new(split_fixture()));
    b.enable_code_splitting();
    let out = b.build(Path::new("src/index.js"));
    assert!(
        out.bundle.contains("__wake__.publicPath = \"/\";"),
        "{}",
        out.bundle
    );

    // Electron/file URL 使用显式相对前缀；异步 chunk 不能退回域名或文件系统根目录。
    let mut b = IncrementalBundler::new(Arc::new(split_fixture()));
    b.enable_code_splitting().set_public_path("./");
    let out = b.build(Path::new("src/index.js"));
    assert!(
        out.bundle.contains("__wake__.publicPath = \"./\";"),
        "{}",
        out.bundle
    );

    // 值作为 JS 字符串字面量发出 → 反斜杠/引号须转义，不能截断字面量。
    let mut b = IncrementalBundler::new(Arc::new(split_fixture()));
    b.enable_code_splitting().set_public_path("/a\"b\\c/");
    let out = b.build(Path::new("src/index.js"));
    assert!(
        out.bundle
            .contains("__wake__.publicPath = \"/a\\\"b\\\\c/\";"),
        "{}",
        out.bundle
    );
}

#[test]
fn css_compat_changes_with_target_in_both_output_modes() {
    let fs = Arc::new(MemoryFileSystem::from_files([
        ("index.js", "import './a.module.css';"),
        (
            "a.module.css",
            ".box { inset: 2px; user-select: none; &:hover { color: oklch(60% 0.1 20); } }",
        ),
    ]));
    for extract in [false, true] {
        let mut bundler = IncrementalBundler::new(fs.clone());
        if extract {
            bundler.enable_css_extraction();
        }
        for (browser, version, prefix) in [
            ("chrome", "69", false),
            ("safari", "13", true),
            ("chrome", "130", false),
        ] {
            bundler.set_target_env(TargetEnv::new(vec![
                wake_transform_ecma_env::BrowserTarget::new(browser, version),
            ]));
            let out = bundler.build(Path::new("index.js"));
            assert!(!out.has_errors(), "{:?}", out.diagnostics);
            let css = if extract {
                String::from_utf8(out.assets.iter().find(|a| a.is_css).unwrap().bytes.clone())
                    .unwrap()
            } else {
                out.bundle
            };
            assert_eq!(css.contains("top:"), version != "130", "{css}");
            assert_eq!(css.contains("-webkit-user-select:"), prefix, "{css}");
            assert_eq!(css.contains("&:hover"), version == "130", "{css}");
        }
    }
}

#[test]
fn css_compat_preserves_import_order_and_rewritten_asset_urls() {
    let fs = MemoryFileSystem::from_files([
        ("index.js", "import './theme.css';"),
        (
            "theme.css",
            "@import './base.css';.hero{inset:2px;background-image:url(./dot.png?v=2#icon)}",
        ),
        ("base.css", ".base{inset:1px}"),
        ("dot.png", "IMAGE"),
    ]);
    let mut b = IncrementalBundler::new(Arc::new(fs));
    b.enable_css_extraction()
        .set_asset_inline_limit(0)
        .set_public_path("/assets/")
        .set_target_env(TargetEnv::new(vec![
            wake_transform_ecma_env::BrowserTarget::new("chrome", "69"),
        ]));
    let out = b.build(Path::new("index.js"));
    assert!(!out.has_errors(), "{:?}", out.diagnostics);
    let css = String::from_utf8_lossy(&out.assets.iter().find(|a| a.is_css).unwrap().bytes);
    let img = out
        .assets
        .iter()
        .find(|a| a.file_name.ends_with(".png"))
        .unwrap();
    assert!(
        css.contains(&format!("/assets/{}?v=2#icon", img.file_name)),
        "{css}"
    );
    assert!(css.find(".base").unwrap() < css.find(".hero").unwrap());
    assert_eq!(css.matches("top:").count(), 2, "{css}");
}

#[test]
fn css_polyfills_follow_usage_targets_and_lazy_chunks() {
    let fs = Arc::new(MemoryFileSystem::from_files([
        (
            "index.js",
            "import './base.css'; export function load(){return import('./lazy.js')}",
        ),
        ("base.css", ".base{color:red}"),
        ("lazy.js", "import './panel.module.css'; export const n=1;"),
        ("panel.module.css", ".panel:has(> .active){height:100dvh}"),
    ]));
    for extract in [false, true] {
        let mut b = IncrementalBundler::new(fs.clone());
        b.enable_code_splitting().enable_minify();
        if extract {
            b.enable_css_extraction();
        }
        for (version, usage, expected) in [
            ("69", false, false),
            ("69", true, true),
            ("130", true, false),
            ("69", false, false),
        ] {
            b.set_target_env(
                TargetEnv::new(vec![wake_transform_ecma_env::BrowserTarget::new(
                    "chrome", version,
                )])
                .with_polyfills(usage),
            );
            let out = b.build(Path::new("index.js"));
            assert!(!out.has_errors(), "{:?}", out.diagnostics);
            let lazy = out.chunks.iter().find(|c| !c.is_entry).unwrap();
            for (key, asset) in [
                ("__wake_css_viewport__", "wake-css-viewport-"),
                ("__wake_css_has__", "wake-css-has-"),
            ] {
                assert!(!lazy.code.contains(key));
                assert!(!out.entry().code.contains(asset));
                assert_eq!(
                    out.assets.iter().any(|a| a.file_name.starts_with(asset)
                        && String::from_utf8_lossy(&a.bytes).contains(key)),
                    expected
                );
                assert!(!out.entry().code.contains(key));
                assert_eq!(
                    lazy.code.contains(asset),
                    expected,
                    "{key} {version} {usage} {extract}"
                );
            }
            let css = if extract {
                out.assets
                    .iter()
                    .filter(|a| a.is_css)
                    .map(|a| String::from_utf8_lossy(&a.bytes))
                    .collect::<String>()
            } else {
                lazy.code.clone()
            };
            assert_eq!(css.contains("--wake-dvh"), expected, "{css}");
            assert_eq!(css.contains("data-wake-has-"), expected, "{css}");
        }
    }
}

#[test]
fn css_compat_warnings_survive_incremental_reuse() {
    let fs = Arc::new(MemoryFileSystem::from_files([
        ("index.js", "import './base.css'"),
        ("base.css", ".x{scrollbar-gutter:stable}"),
    ]));
    let mut b = IncrementalBundler::new(fs);
    for version in ["69", "69", "130"] {
        b.set_target_env(
            TargetEnv::new(vec![wake_transform_ecma_env::BrowserTarget::new(
                "chrome", version,
            )])
            .with_polyfills(true),
        );
        let output = b.build(Path::new("index.js"));
        assert_eq!(
            output
                .diagnostics
                .iter()
                .filter(|d| d.message.contains("scrollbar-gutter"))
                .count(),
            usize::from(version == "69")
        );
    }
}

#[test]
fn auto_import_style_changes_invalidate_retained_graph() {
    let fs = MemoryFileSystem::from_files([
        ("pkg/package.json", r#"{"name":"@crab-dev/rc-card"}"#),
        ("pkg/index.js", "export default 1;"),
        ("pkg/css/index.css", ".card { color: red }"),
        ("pkg/theme.css", ".custom { color: blue }"),
    ]);
    let mut bundler = IncrementalBundler::new(Arc::new(fs));
    bundler.enable_css_extraction();
    bundler.enable_load_cache();
    let custom =
        serde_json::from_str(r#"[{"package":"@crab-dev/rc-card","style":"theme.css"}]"#).unwrap();
    for (rules, expected) in [
        (crate::AutoImportStyle::default(), Some(".card")),
        (crate::AutoImportStyle::disabled(), None),
        (custom, Some(".custom")),
        (crate::AutoImportStyle::default(), Some(".card")),
    ] {
        bundler.set_auto_import_style(rules);
        let out = bundler.build(Path::new("pkg/index.js"));
        assert!(!out.has_errors(), "{:?}", out.diagnostics);
        let styles: Vec<_> = out.assets.iter().filter(|asset| asset.is_css).collect();
        assert_eq!(styles.len(), usize::from(expected.is_some()));
        if let Some(selector) = expected {
            assert!(String::from_utf8_lossy(&styles[0].bytes).contains(selector));
        }
    }
}

#[test]
fn retained_component_tracks_style_presence_and_package_changes() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let entry = root.join("esm/Button.js");
    let style = root.join("css/Button.css");
    let manifest = root.join("package.json");
    std::fs::create_dir(root.join("esm")).unwrap();
    std::fs::create_dir(root.join("css")).unwrap();
    std::fs::write(&entry, "export default 1;").unwrap();
    let package = r#"{"name":"@crab-dev/rc-button"}"#;
    std::fs::write(&manifest, package).unwrap();
    let mut bundler = IncrementalBundler::new(Arc::new(OsFileSystem));
    bundler.enable_css_extraction();
    bundler.enable_load_cache();
    let mut check = |path: &Path, structural: bool, expected: bool| {
        bundler.invalidate_paths(&[path.to_owned()], structural);
        let out = bundler.build(&entry);
        assert!(!out.has_errors(), "{:?}", out.diagnostics);
        assert_eq!(out.assets.iter().any(|a| a.is_css), expected);
    };
    check(&entry, true, false);
    std::fs::write(&style, ".button{color:green}").unwrap();
    check(&style, true, true);
    std::fs::write(&manifest, r#"{"name":"other"}"#).unwrap();
    check(&manifest, false, false);
    std::fs::write(&manifest, package).unwrap();
    check(&manifest, false, true);
    std::fs::remove_file(&style).unwrap();
    check(&style, true, false);
}

fn extract_fixture_css(files: &[(&str, &str)]) -> BuildOutput {
    let fs = MemoryFileSystem::from_files(files.iter().copied());
    let mut bundler = IncrementalBundler::new(Arc::new(fs));
    bundler
        .enable_css_extraction()
        .enable_code_splitting()
        .enable_minify();
    let out = bundler.build(Path::new("index.js"));
    assert!(!out.has_errors(), "{:?}", out.diagnostics);
    out
}

#[test]
fn css_dedup_keeps_module_owners_and_cascade() {
    for (middle, expected) in [
        (".x{color:red}", ".x{color:red}"),
        (".x{color:blue}", ".x{color:blue}.x{color:red}"),
    ] {
        let out = extract_fixture_css(&[
            (
                "index.js",
                "import './a.css'; import './sub/../a.css'; import './b.css'; import './c.css';",
            ),
            ("a.css", ".x{color:red}"),
            ("b.css", middle),
            ("c.css", ".x{color:red}"),
        ]);
        let asset = &out.assets[0];
        let text = std::str::from_utf8(&asset.bytes).unwrap();
        assert_eq!(text, expected);
        assert_eq!(asset.owner_module_ids.len(), 3);
        assert_eq!(asset.owner_module_ids, asset.unscoped_css_owner_module_ids);
    }
}

#[test]
fn css_dedup_reuses_lazy_bytes_unless_cascade_can_change() {
    for (other, count) in [
        (".other{opacity:1}", 2),
        (".x{color:blue}", 3),
        ("@layer { .x{color:blue} }", 3),
    ] {
        let out = extract_fixture_css(&[
            (
                "index.js",
                "export const pages=[()=>import('./a.js'),()=>import('./b.js'),()=>import('./c.js')];",
            ),
            ("a.js", "import './a.css'; export default 1"),
            ("b.js", "import './b.css'; export default 2"),
            ("c.js", "import './c.css'; export default 3"),
            ("a.css", ".x{color:red}"),
            ("b.css", other),
            ("c.css", ".x{color:red}"),
        ]);
        assert!(out.entry().styles.is_empty());
        assert_eq!(out.assets.len(), count, "{other}");
        let style = |name: &str| &out.chunks.iter().find(|c| c.name == name).unwrap().styles[0];
        assert_eq!(style("a") == style("c"), count == 2);
        if count == 2 {
            let asset = out
                .assets
                .iter()
                .find(|a| a.file_name == *style("a"))
                .unwrap();
            assert_eq!(asset.owner_module_ids.len(), 2);
            assert_eq!(asset.owner_module_ids, asset.unscoped_css_owner_module_ids);
        }
    }
}

#[test]
fn css_dedup_preserves_anonymous_layers() {
    let out = extract_fixture_css(&[
        ("index.js", "import './a.css';import './b.css';"),
        ("a.css", "@layer{.x{color:red}}"),
        ("b.css", "@layer{.x{color:red}}"),
    ]);
    assert_eq!(
        std::str::from_utf8(&out.assets[0].bytes)
            .unwrap()
            .matches("@layer")
            .count(),
        2
    );
}

#[test]
fn css_dedup_entry_and_lazy_refresh_with_content_changes() {
    let fs = Arc::new(MemoryFileSystem::from_files([
        (
            "index.js",
            "import './entry.css'; export const load=()=>import('./lazy.js');",
        ),
        ("lazy.js", "import './lazy.css';export default 1;"),
        ("entry.css", ".x{margin:4px}"),
        ("lazy.css", ".x{margin:4px}"),
    ]));
    let mut b = IncrementalBundler::new(fs.clone());
    b.enable_css_extraction()
        .enable_code_splitting()
        .enable_minify();
    for (value, count) in [(4, 1), (8, 2), (4, 1)] {
        fs.insert("lazy.css", format!(".x{{margin:{value}px}}"));
        b.invalidate_paths(&["lazy.css".into()], false);
        let out = b.build(Path::new("index.js"));
        assert!(!out.has_errors(), "{:?}", out.diagnostics);
        assert_eq!(out.assets.len(), count);
        let entry = out
            .assets
            .iter()
            .find(|a| a.file_name == out.entry().styles[0])
            .unwrap();
        assert_eq!(entry.owner_module_ids.len(), 3 - count);
        let lazy = out.chunks.iter().find(|c| c.name == "lazy").unwrap();
        assert_eq!(lazy.styles.len(), count - 1);
    }
}

#[test]
fn css_dedup_distinct_module_scopes_stay_separate() {
    let out = extract_fixture_css(&[
        (
            "index.js",
            "import './a.module.css';import './b.module.css';",
        ),
        ("a.module.css", ".x{color:red}"),
        ("b.module.css", ".x{color:red}"),
    ]);
    let css = std::str::from_utf8(&out.assets[0].bytes).unwrap();
    assert_eq!(css.matches(".x_").count(), 2);
}

#[test]
fn css_dedup_reuses_one_artifact_for_many_lazy_routes() {
    let fs = MemoryFileSystem::from_files([("index.js", "")]);
    let mut entry = String::new();
    for i in 0..32 {
        entry.push_str(&format!("export const load{i}=()=>import('./page{i}.js');"));
        fs.insert(
            format!("page{i}.js"),
            format!("import './copy{i}.css';export default {i}"),
        );
        fs.insert(
            format!("copy{i}.css"),
            ".panel{padding:8px;background:#fff}",
        );
    }
    fs.insert("index.js", entry);
    let mut b = IncrementalBundler::new(Arc::new(fs));
    b.enable_css_extraction()
        .enable_code_splitting()
        .enable_minify();
    let out = b.build(Path::new("index.js"));
    assert!(!out.has_errors(), "{:?}", out.diagnostics);
    assert_eq!(out.assets.len(), 1);
    assert_eq!(out.assets[0].owner_module_ids.len(), 32);
    assert!(out.entry().styles.is_empty());
    assert_eq!(out.chunks.len(), 33);
    for chunk in out.chunks.iter().filter(|c| !c.is_entry) {
        assert_eq!(
            chunk.styles.as_slice(),
            std::slice::from_ref(&out.assets[0].file_name)
        );
    }
}

#[test]
fn p1_css_rule_dedup_keeps_last_cascade_position_and_at_rules() {
    let out = extract_fixture_css(&[
        ("index.js", "import './a.css';"),
        (
            "a.css",
            ".x{color:red}.x{color:blue}.x{color:red}@layer{.x{color:red}}@layer{.x{color:red}}",
        ),
    ]);
    let text = String::from_utf8_lossy(&out.assets[0].bytes);
    assert_eq!(text.matches("red").count(), 3, "{text}");
    assert!(text.starts_with(".x{color:blue}.x{color:red}"), "{text}");
    assert_eq!(text.matches("@layer").count(), 2);
}

#[test]
fn module_styles_share_and_shake() {
    for effects in ["false", r#"["**/*.css"]"#] {
        let manifest = format!(r#"{{"name":"@crab-dev/rc-spin","sideEffects":{effects}}}"#);
        for (entry, expected) in [
            ("console.log(1)", false),
            (
                "import Spin from './pkg/esm/_wake/src/Spin.mjs';console.log(1)",
                false,
            ),
            (
                "import Spin from './pkg/esm/_wake/src/Spin.mjs'; console.log(Spin())",
                true,
            ),
        ] {
            let fs = MemoryFileSystem::from_files([
                ("app.tsx", entry),
                ("pkg/package.json", manifest.as_str()),
                (
                    "pkg/esm/_wake/src/Spin.mjs",
                    "export default function Spin(){return 'SPIN_MARK'}",
                ),
                ("pkg/css/_wake/src/Spin.css", ".spinner{color:red}"),
            ]);
            let mut b = IncrementalBundler::new(Arc::new(fs));
            b.enable_tree_shaking()
                .enable_dead_module_elimination()
                .enable_css_extraction();
            let out = b.build(Path::new("app.tsx"));
            assert!(!out.has_errors(), "{:?}", out.diagnostics);
            assert_eq!(out.module_count > 1, expected, "{entry}: {}", out.bundle);
            assert_eq!(
                out.assets.iter().filter(|a| a.is_css).count(),
                usize::from(expected),
                "{entry}"
            );
        }
    }
}

#[test]
fn shared_module_styles_use_resolved_identity_and_dependency_order() {
    for extra in ["", "import './pkg/css/_wake/src/Spin.css';"] {
        let entry = format!(
            "{extra} import {{ Button, Select }} from './pkg/esm/index.mjs'; console.log(Button(), Select())"
        );
        let fs = MemoryFileSystem::from_files([
            ("index.js", entry.as_str()),
            (
                "pkg/package.json",
                r#"{"name":"@crab-dev/rc-controls","sideEffects":["**/*.css"]}"#,
            ),
            (
                "pkg/esm/index.mjs",
                "export {Button} from './Button.mjs'; export {Select} from './Select.mjs'; export {Tree} from './Tree.mjs';",
            ),
            (
                "pkg/esm/Button.mjs",
                "import {spin} from './_wake/src/Spin.mjs'; export function Button(){return spin()}",
            ),
            (
                "pkg/esm/Select.mjs",
                "import {spin} from './_wake/src/Spin.mjs'; export function Select(){return spin()}",
            ),
            ("pkg/esm/Tree.mjs", "export function Tree(){return 'TREE'}"),
            (
                "pkg/esm/_wake/src/Spin.mjs",
                "export function spin(){return 'SPIN'}",
            ),
            ("pkg/css/_wake/src/Spin.css", ".spin{display:block}"),
            ("pkg/css/Button.css", ".button{display:flex}"),
            ("pkg/css/Select.css", ".select{display:flex}"),
            ("pkg/css/Tree.css", ".tree{display:flex}"),
        ]);
        let mut b = IncrementalBundler::new(Arc::new(fs));
        b.enable_tree_shaking()
            .enable_minify()
            .enable_dead_module_elimination()
            .enable_css_extraction();
        for _ in 0..2 {
            let out = b.build(Path::new("index.js"));
            assert!(!out.has_errors(), "{:?}", out.diagnostics);
            let css = out
                .assets
                .iter()
                .filter(|a| a.is_css)
                .map(|a| String::from_utf8_lossy(&a.bytes))
                .collect::<String>();
            assert_eq!(css.matches(".spin").count(), 1, "{css}");
            assert!(
                css.contains(".button") && css.contains(".select") && !css.contains(".tree"),
                "{css}"
            );
            assert!(css.find(".spin") < css.find(".button"), "{css}");
        }
    }
}

#[test]
fn lazy_module_styles_stay_off_the_entry() {
    let fs = MemoryFileSystem::from_files([
        (
            "index.js",
            "export function load() { return import('./pkg/esm/Tree.mjs'); }",
        ),
        (
            "pkg/package.json",
            r#"{"name":"@crab-dev/rc-tree","sideEffects":false}"#,
        ),
        ("pkg/esm/Tree.mjs", "export const Tree = 'tree';"),
        ("pkg/css/Tree.css", ".tree{display:flex}"),
    ]);
    let mut b = IncrementalBundler::new(Arc::new(fs));
    b.enable_code_splitting()
        .enable_css_extraction()
        .enable_tree_shaking()
        .enable_dead_module_elimination();
    let out = b.build(Path::new("index.js"));
    assert!(!out.has_errors(), "{:?}", out.diagnostics);
    assert!(out.chunks.iter().any(|c| c.is_entry && c.styles.is_empty()));
    assert!(
        out.chunks
            .iter()
            .any(|c| !c.is_entry && c.styles.len() == 1)
    );
}
