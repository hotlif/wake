use super::*;

#[test]
fn state_preview_follows_jsx_mode_across_session_changes() {
    let fs = Arc::new(MemoryFileSystem::from_files([(
        "src/view.js",
        "if (globalThis.__WAKE_DEBUG_STATE__) globalThis.preview = 'dev-only-reader';",
    )]));
    let mut bundler = IncrementalBundler::new(fs);
    for dev in [false, true, false] {
        bundler.set_jsx_runtime(dev, "@crab-dev/aot-dom");
        let result = bundler.build(Path::new("src/view.js"));
        assert!(!result.has_errors(), "{:?}", result.diagnostics);
        assert_eq!(result.bundle.contains("dev-only-reader"), dev);
        assert!(!result.bundle.contains("__WAKE_DEBUG_STATE__"));
    }
}

#[test]
fn bundled_text_state_retains_dev_scope_preview() {
    let fs = Arc::new(MemoryFileSystem::from_files([
        ("src/entry.tsx", "import {mount,useState} from '@crab-dev/aot-dom';
            function Counter(){const [count,set]=useState(0);return <button onClick={()=>set(count+1)}>{count}</button>}
            mount(document.body,<Counter/>)"),
        ("node_modules/@crab-dev/aot-dom/static.js", "export function jsxText(){} export function mountText(){} export function textState(){}"),
    ]));
    let mut bundler = IncrementalBundler::new(fs);
    bundler
        .set_jsx_runtime(true, "@crab-dev/aot-dom")
        .enable_sourcemap();
    let result = bundler.build(Path::new("src/entry.tsx"));
    assert!(!result.has_errors(), "{:?}", result.diagnostics);
    let map: serde_json::Value =
        serde_json::from_str(result.entry().source_map.as_deref().unwrap()).unwrap();
    assert!(map["scopes"].is_array());
    assert!(
        map["names"]
            .as_array()
            .unwrap()
            .contains(&serde_json::json!("count.value"))
    );
}

#[test]
fn dev_maps_select_only_state_bindings_for_scope_previews() {
    let source = r#"import {useState as state} from '@crab-dev/aot-dom';
export function View() {
  const [count, write] = state(0);
  function handleClick() { const next = count + 1; write(next) }
  return <main><button onClick={handleClick}>{count}</button><i/><b/></main>
}"#;
    for (shadow, helper) in [(true, false), (false, false), (true, true), (false, true)] {
        let input = if shadow {
            source.replace("View()", "View(state)")
        } else {
            source.to_owned()
        };
        let input = if helper {
            input
        } else {
            input.replace("<main>", "").replace("<i/><b/></main>", "")
        };
        let fs = Arc::new(MemoryFileSystem::from_files([
            ("src/View.tsx", input.as_str()),
            (
                "node_modules/@crab-dev/aot-dom/index.js",
                "export function useState(){}",
            ),
            (
                "node_modules/@crab-dev/aot-dom/jsx-dev-runtime.js",
                "export function jsxDEV(){}",
            ),
        ]));
        let mut bundler = IncrementalBundler::new(fs);
        bundler
            .set_jsx_runtime(true, "@crab-dev/aot-dom")
            .enable_sourcemap();
        let result = bundler.build(Path::new("src/View.tsx"));
        assert!(!result.has_errors(), "{:?}", result.diagnostics);
        let map: serde_json::Value =
            serde_json::from_str(result.entry().source_map.as_deref().unwrap()).unwrap();
        assert_eq!(map["scopes"].is_array(), !shadow);
        let names = map["names"].as_array().unwrap();
        assert_eq!(names.contains(&serde_json::json!("count.value")), !shadow);
        assert!(!names.contains(&serde_json::json!("next.value")));
    }
}

#[test]
fn dev_maps_use_project_paths_and_ignore_only_runtime_sources() {
    let root = std::env::current_dir().unwrap().join("nested");
    let files = [
        (
            root.join(".wake/entry.tsx"),
            "import '../src/node_modules_demo/user.js'; import '../node_modules/lib/index.js';",
        ),
        (
            root.join("src/node_modules_demo/user.js"),
            "globalThis.result = 42",
        ),
        (
            root.join("node_modules/lib/index.js"),
            "globalThis.loaded = true",
        ),
    ];
    for dev in [true, false] {
        let fs = Arc::new(MemoryFileSystem::from_files(files.clone()));
        let mut bundler = IncrementalBundler::new(fs);
        bundler
            .set_project_root(&root)
            .set_jsx_runtime(dev, "@crab-dev/aot-dom")
            .enable_sourcemap();
        let result = bundler.build(&files[0].0);
        assert!(!result.has_errors(), "{:?}", result.diagnostics);
        let map: serde_json::Value =
            serde_json::from_str(result.entry().source_map.as_deref().unwrap()).unwrap();
        if dev {
            let names = map["sources"].as_array().unwrap();
            assert!(
                names.contains(&serde_json::json!("src/node_modules_demo/user.js")),
                "{names:?}"
            );
            let mut ignored: Vec<_> = map["ignoreList"]
                .as_array()
                .unwrap()
                .iter()
                .map(|i| names[i.as_u64().unwrap() as usize].as_str().unwrap())
                .collect();
            ignored.sort_unstable();
            assert_eq!(ignored, [".wake/entry.tsx", "node_modules/lib/index.js"]);
        } else {
            assert!(map.get("ignoreList").is_none());
            assert!(map.get("scopes").is_none());
        }
    }
}

#[test]
fn dev_maps_distinguish_inline_event_entry_from_the_exact_expression() {
    let source = "export function View() {\r\n  return <main>\r\n    <button title='😀' onClick={() => work()}/>\r\n  </main>\r\n}";
    let fs = Arc::new(MemoryFileSystem::from_files([
        ("src/index.tsx", source),
        (
            "node_modules/@crab-dev/aot-dom/jsx-dev-runtime.js",
            "export function jsxDEV(){}",
        ),
    ]));
    let mut bundler = IncrementalBundler::new(fs);
    bundler
        .set_jsx_runtime(true, "@crab-dev/aot-dom")
        .enable_sourcemap();
    let result = bundler.build(Path::new("src/index.tsx"));
    assert!(!result.has_errors(), "{:?}", result.diagnostics);
    let map: serde_json::Value =
        serde_json::from_str(result.entry().source_map.as_deref().unwrap()).unwrap();
    let decoded = decode_mappings(map["mappings"].as_str().unwrap());
    let line = source.lines().nth(2).unwrap();
    let call = line[..line.find("work").unwrap()].encode_utf16().count() as u32;
    let positions: Vec<_> = decoded
        .iter()
        .filter(|(_, _, si, l, _, _)| *l == 2 && map["sources"][*si as usize] == "src/index.tsx")
        .collect();
    assert!(positions.iter().any(|p| p.4 == call), "{positions:?}");
    assert!(
        positions.iter().any(|p| p.4 == 0
            && positions
                .iter()
                .any(|q| q.4 == call && q.0 == p.0 && q.1 == p.1 + 1)),
        "{positions:?}"
    );
}

/// Decode only generated coordinates and segment arity. This deliberately keeps one-field
/// segments, unlike `decode_mappings`, so wrapper ownership boundaries can be asserted directly.
fn generated_segment_shapes(s: &str) -> Vec<(u32, u32, usize)> {
    fn b64(c: u8) -> i64 {
        match c {
            b'A'..=b'Z' => (c - b'A') as i64,
            b'a'..=b'z' => (c - b'a') as i64 + 26,
            b'0'..=b'9' => (c - b'0') as i64 + 52,
            b'+' => 62,
            b'/' => 63,
            _ => panic!("invalid base64 character: {}", c as char),
        }
    }

    let mut shapes = Vec::new();
    for (line, encoded_line) in s.split(';').enumerate() {
        let mut generated_col = 0i64;
        for segment in encoded_line
            .split(',')
            .filter(|segment| !segment.is_empty())
        {
            let bytes = segment.as_bytes();
            let mut values = Vec::new();
            let mut index = 0;
            while index < bytes.len() {
                let mut value = 0i64;
                let mut shift = 0;
                loop {
                    let digit = b64(bytes[index]);
                    index += 1;
                    value |= (digit & 0x1f) << shift;
                    shift += 5;
                    if digit & 0x20 == 0 {
                        break;
                    }
                }
                let negative = value & 1 == 1;
                let magnitude = value >> 1;
                values.push(if negative { -magnitude } else { magnitude });
            }
            assert!(matches!(values.len(), 1 | 4 | 5), "{segment}");
            generated_col += values[0];
            shapes.push((line as u32, generated_col as u32, values.len()));
        }
    }
    shapes
}

/// 从 map JSON 里取一个字符串数组字段（简易提取，仅用于测试断言）。
fn json_field<'a>(json: &'a str, key: &str) -> &'a str {
    let pat = format!("\"{key}\":");
    let start = json
        .find(&pat)
        .unwrap_or_else(|| panic!("缺字段 {key}: {json}"))
        + pat.len();
    &json[start..]
}

/// 端到端：bundle 级映射必须把产物位置正确指回**各自源文件**的对应 token。
#[test]
fn sourcemap_bundle_maps_back_to_original_sources() {
    let mut bundler = IncrementalBundler::new(Arc::new(fixture()));
    bundler.enable_sourcemap();
    let out = bundler.build(Path::new("src/index.js"));
    assert!(!out.has_errors(), "{:?}", out.diagnostics);

    let chunk = out.entry();
    let map = chunk
        .source_map
        .as_ref()
        .expect("启用 sourcemap 后入口 chunk 应带 map");

    assert!(map.contains("\"version\":3"), "须为 V3: {map}");
    // 三个源文件都应登记，且路径用正斜杠
    for f in ["src/index.js", "src/math.js", "src/msg.js"] {
        assert!(map.contains(f), "map 应含源文件 {f}: {map}");
    }

    // 取出 mappings 串并解码
    let m = json_field(map, "mappings");
    let mappings_str = m
        .trim_start_matches('"')
        .split('"')
        .next()
        .expect("mappings 值");
    let decoded = decode_mappings(mappings_str);
    assert!(!decoded.is_empty(), "应有映射: {map}");

    // 源文件内容（与 fixture 一致），按 map 中 sources 的顺序对齐
    let contents: std::collections::HashMap<&str, &str> = [
        (
            "src/index.js",
            "import { add } from './math.js';\n\
             import msg from './msg.js';\n\
             export const result = add(2, 3) + msg.length;",
        ),
        ("src/math.js", "export function add(a, b) { return a + b; }"),
        ("src/msg.js", "export default 'hello';"),
    ]
    .into_iter()
    .collect();

    // sources 数组顺序：按 map JSON 中出现次序解析
    let src_list = json_field(map, "sources");
    let src_names: Vec<&str> = src_list
        .trim_start_matches('[')
        .split(']')
        .next()
        .unwrap()
        .split(',')
        .map(|s| s.trim().trim_matches('"'))
        .collect();

    let bundle_lines: Vec<&str> = chunk.code.lines().collect();
    let parsed_map: serde_json::Value = serde_json::from_str(map).expect("valid source map");
    let original_names: Vec<&str> = parsed_map["names"]
        .as_array()
        .expect("names array")
        .iter()
        .filter_map(serde_json::Value::as_str)
        .collect();
    let ident_of = |s: &str| -> String {
        s.chars()
            .take_while(|c| c.is_alphanumeric() || *c == '_' || *c == '$')
            .collect()
    };

    let mut checked = 0;
    for (gl, gc, si, sl, sc, name_index) in &decoded {
        let name = src_names
            .get(*si as usize)
            .unwrap_or_else(|| panic!("源下标 {si} 越界: {src_names:?}"));
        let content = contents
            .get(name)
            .unwrap_or_else(|| panic!("未知源文件 {name}"));

        // 产物侧 token
        let gline = bundle_lines
            .get(*gl as usize)
            .unwrap_or_else(|| panic!("产物行 {gl} 越界"));
        let gtok = ident_of(&gline[(*gc as usize).min(gline.len())..]);

        // 源侧 token（按行列定位）
        let sline = content.lines().nth(*sl as usize).unwrap_or("");
        let stok = ident_of(&sline[(*sc as usize).min(sline.len())..]);

        // 关键字两侧可**合法地不同**：ESM→CJS 链接把 `import ... from 'x'` 改写成
        // `const _wm0 = __wake_require__(1)`，此时产物 `const` 映射到源 `import` 是正确的。
        // 故只对**非关键字标识符**做等值比对——这些 token 经转换后应原样保留。
        const KEYWORDS: &[&str] = &[
            "import",
            "export",
            "const",
            "let",
            "var",
            "function",
            "return",
            "default",
            "class",
            "new",
            "this",
            "typeof",
            "void",
            "in",
            "of",
            "from",
            "await",
            "async",
            "true",
            "false",
            "null",
            "undefined",
        ];
        let is_kw = |t: &str| KEYWORDS.contains(&t);
        if !gtok.is_empty() && !stok.is_empty() && !is_kw(&gtok) && !is_kw(&stok) {
            if gtok != stok {
                let named =
                    name_index.and_then(|index| original_names.get(index as usize).copied());
                assert_eq!(
                    named,
                    Some(stok.as_str()),
                    "bundle 映射错位：产物 ({gl},{gc}) 是 `{gtok}`，\
                     但映射指向 {name} ({sl},{sc}) 处的 `{stok}` 且没有对应 names 字段"
                );
            }
            checked += 1;
        }
    }
    assert!(checked >= 5, "有效比对过少（{checked}），映射可能未生效");
}

/// minify 与 sourcemap 是正交能力：压缩模块经过 runtime 缩名、链接胶水删除和 scope concat 后，
/// 仍须产出保守但有效的映射；被重命名的标识符映射回原始长名，而被删除的死代码不得制造映射。
#[test]
fn sourcemap_under_minify_maps_renamed_identifiers_and_omits_removed_code() {
    let fs = MemoryFileSystem::from_files([
        (
            "src/index.js",
            "import { compute } from './compute.js'; export const result = compute(4);",
        ),
        (
            "src/compute.js",
            "export function compute(descriptiveParameter) { if (false) { console.log('removed-marker'); } const foldedValue = 1 + 2; return descriptiveParameter + foldedValue; }",
        ),
    ]);
    let mut bundler = IncrementalBundler::new(Arc::new(fs));
    bundler.enable_sourcemap().enable_minify();
    let out = bundler.build(Path::new("src/index.js"));
    assert!(!out.has_errors(), "{:?}", out.diagnostics);
    let map = out
        .entry()
        .source_map
        .as_ref()
        .expect("minify + sourcemap must produce a map");
    assert!(map.contains("src/index.js"), "{map}");
    assert!(map.contains("src/compute.js"), "{map}");
    assert!(
        !out.bundle.contains("descriptiveParameter"),
        "{}",
        out.bundle
    );
    assert!(!out.bundle.contains("removed-marker"), "{}", out.bundle);

    let mappings_value = json_field(map, "mappings");
    let mappings = mappings_value
        .trim_start_matches('"')
        .split('"')
        .next()
        .expect("mappings value");
    let decoded = decode_mappings(mappings);
    assert!(!decoded.is_empty(), "{map}");
    assert!(
        map.contains("descriptiveParameter"),
        "sourcesContent must retain the renamed identifier's source: {map}"
    );
    assert!(
        map.contains("removed-marker"),
        "sourcesContent retains original source even when generated code is removed: {map}"
    );

    let parsed: serde_json::Value = serde_json::from_str(map).unwrap();
    let sources = parsed["sources"].as_array().unwrap();
    let names = parsed["names"].as_array().expect("source-map names array");
    let compute_source = sources
        .iter()
        .position(|source| {
            source
                .as_str()
                .is_some_and(|name| name.ends_with("src/compute.js"))
        })
        .expect("compute source") as u32;
    let source = "export function compute(descriptiveParameter) { if (false) { console.log('removed-marker'); } const foldedValue = 1 + 2; return descriptiveParameter + foldedValue; }";
    let original_col = source.find("descriptiveParameter").unwrap() as u32;
    let (generated_line, generated_col, _, _, _, name_index) = decoded
        .iter()
        .copied()
        .find(|(_, _, source_index, source_line, source_col, _)| {
            *source_index == compute_source && *source_line == 0 && *source_col == original_col
        })
        .expect("renamed parameter binding must retain its original position");
    let name_index = name_index.expect("renamed parameter mapping must contain a fifth field");
    assert_eq!(
        names[name_index as usize].as_str(),
        Some("descriptiveParameter")
    );
    let generated = out
        .bundle
        .lines()
        .nth(generated_line as usize)
        .expect("generated mapping line");
    let generated_ident: String = generated[generated_col as usize..]
        .chars()
        .take_while(|ch| ch.is_alphanumeric() || *ch == '_' || *ch == '$')
        .collect();
    assert!(!generated_ident.is_empty(), "mapping must land on a token");
    assert_ne!(generated_ident, "descriptiveParameter");
}

#[test]
fn sourcemap_names_include_proof_backed_property_and_private_renames() {
    let fs = MemoryFileSystem::from_files([(
        "src/index.js",
        "const shape={descriptiveProperty:1};class Example{#descriptiveSecret=shape.descriptiveProperty;read(){return this.#descriptiveSecret}}module.exports=new Example().read();",
    )]);
    let mut bundler = IncrementalBundler::new(Arc::new(fs));
    bundler.enable_minify().enable_sourcemap();
    let output = bundler.build(Path::new("src/index.js"));
    assert!(!output.has_errors(), "{:?}", output.diagnostics);
    assert!(!output.bundle.contains("descriptiveProperty"));
    assert!(!output.bundle.contains("descriptiveSecret"));

    let map: serde_json::Value = serde_json::from_str(
        output
            .entry()
            .source_map
            .as_deref()
            .expect("mapped minified output"),
    )
    .unwrap();
    let names: Vec<&str> = map["names"]
        .as_array()
        .expect("names array")
        .iter()
        .filter_map(serde_json::Value::as_str)
        .collect();
    assert!(names.contains(&"descriptiveProperty"), "{map}");
    assert!(names.contains(&"descriptiveSecret"), "{map}");

    let encoded = map["mappings"].as_str().expect("mappings string");
    let decoded = decode_mappings(encoded);
    let named: Vec<&str> = decoded
        .iter()
        .filter_map(|mapping| mapping.5)
        .map(|index| names[index as usize])
        .collect();
    assert!(named.contains(&"descriptiveProperty"), "{map}");
    assert!(named.contains(&"descriptiveSecret"), "{map}");
}

/// 不启用时不产 map，且产物与启用前**逐字节相同**（sourcemap 不得影响产物）。
#[test]
fn sourcemap_opt_in_does_not_change_bundle() {
    let plain = IncrementalBundler::new(Arc::new(fixture())).build(Path::new("src/index.js"));
    assert!(plain.entry().source_map.is_none());

    let mut b2 = IncrementalBundler::new(Arc::new(fixture()));
    b2.enable_sourcemap();
    let mapped = b2.build(Path::new("src/index.js"));

    assert_eq!(plain.bundle, mapped.bundle, "启用 sourcemap 不得改变产物");
    assert!(mapped.entry().source_map.is_some());
}

#[test]
fn sourcemap_opt_in_does_not_change_minified_bundle() {
    let mut plain_bundler = IncrementalBundler::new(Arc::new(fixture()));
    plain_bundler.enable_minify();
    let plain = plain_bundler.build(Path::new("src/index.js"));

    let mut mapped_bundler = IncrementalBundler::new(Arc::new(fixture()));
    mapped_bundler.enable_minify().enable_sourcemap();
    let mapped = mapped_bundler.build(Path::new("src/index.js"));

    assert_eq!(
        plain.bundle, mapped.bundle,
        "source map collection must not change minified JS bytes"
    );
    assert!(mapped.entry().source_map.is_some());
}

#[test]
fn sourcemap_marks_wrapper_and_module_placement_boundaries_unmapped() {
    let files: Arc<dyn wake_common::FileSystem> = Arc::new(MemoryFileSystem::from_files([(
        "src/index.js",
        "const descriptiveValue=1;globalThis.result=descriptiveValue;",
    )]));
    let mut plain_bundler = IncrementalBundler::new(Arc::clone(&files));
    plain_bundler.enable_minify();
    let plain = plain_bundler.build(Path::new("src/index.js"));

    let mut mapped_bundler = IncrementalBundler::new(files);
    mapped_bundler.enable_minify().enable_sourcemap();
    let mapped = mapped_bundler.build(Path::new("src/index.js"));
    assert_eq!(plain.entry().code, mapped.entry().code);

    let map: serde_json::Value = serde_json::from_str(
        mapped
            .entry()
            .source_map
            .as_deref()
            .expect("mapped build must emit a source map"),
    )
    .expect("valid source map JSON");
    let shapes = generated_segment_shapes(map["mappings"].as_str().expect("mappings"));
    assert_eq!(
        shapes.first(),
        Some(&(0, 0, 1)),
        "the bundler prologue must start unmapped: {shapes:?}"
    );
    assert!(
        shapes.iter().any(|shape| shape.2 >= 4),
        "module source tokens must remain mapped: {shapes:?}"
    );
    assert_eq!(
        shapes.last().map(|shape| shape.2),
        Some(1),
        "the wrapper tail must not inherit the final module mapping: {shapes:?}"
    );
}

#[test]
fn sourcemap_is_emitted_for_every_minified_code_split_chunk_without_changing_code() {
    let files = [
        (
            "src/index.js",
            "export const load = () => import('./lazy.js');",
        ),
        (
            "src/lazy.js",
            "export function calculate(descriptiveParameter) { return descriptiveParameter + 1; }",
        ),
    ];
    let mut plain_bundler = IncrementalBundler::new(Arc::new(MemoryFileSystem::from_files(files)));
    plain_bundler.enable_minify().enable_code_splitting();
    let plain = plain_bundler.build(Path::new("src/index.js"));
    assert!(!plain.has_errors(), "{:?}", plain.diagnostics);

    let mut mapped_bundler = IncrementalBundler::new(Arc::new(MemoryFileSystem::from_files(files)));
    mapped_bundler
        .enable_minify()
        .enable_code_splitting()
        .enable_sourcemap();
    let mapped = mapped_bundler.build(Path::new("src/index.js"));
    assert!(!mapped.has_errors(), "{:?}", mapped.diagnostics);

    assert!(mapped.chunks.len() > 1, "expected a split output");
    assert_eq!(plain.chunks.len(), mapped.chunks.len());
    let mut saw_original_name = false;
    for (plain_chunk, mapped_chunk) in plain.chunks.iter().zip(&mapped.chunks) {
        assert_eq!(plain_chunk.file_name, mapped_chunk.file_name);
        assert_eq!(plain_chunk.code, mapped_chunk.code);
        let map = mapped_chunk
            .source_map
            .as_ref()
            .expect("every generated JS chunk must carry its map");
        assert!(map.contains("\"version\":3"), "{map}");
        let parsed: serde_json::Value = serde_json::from_str(map).unwrap();
        saw_original_name |= parsed["names"]
            .as_array()
            .expect("names array")
            .iter()
            .any(|name| name.as_str() == Some("descriptiveParameter"));
        assert!(
            map.contains(&format!("\"file\":{:?}", mapped_chunk.file_name)),
            "{map}"
        );
    }
    assert!(
        saw_original_name,
        "the lazy chunk must retain its renamed parameter's original name"
    );
}

#[test]
fn enabling_source_map_in_a_live_session_reuses_optimization_and_body_tasks() {
    let files = [
        (
            "src/index.js",
            "import {answer} from './dep.js';export default answer(40);",
        ),
        (
            "src/dep.js",
            "export function answer(descriptiveParameter){return descriptiveParameter+2}",
        ),
    ];
    let mut bundler = IncrementalBundler::new(Arc::new(MemoryFileSystem::from_files(files)));
    bundler.enable_minify();
    let plain = bundler.build(Path::new("src/index.js"));
    assert!(!plain.has_errors(), "{:?}", plain.diagnostics);
    assert!(plain.entry().source_map.is_none());
    let tasks_before_map = bundler.task_exec_count();

    bundler.enable_sourcemap();
    let mapped = bundler.build(Path::new("src/index.js"));

    assert!(!mapped.has_errors(), "{:?}", mapped.diagnostics);
    assert_eq!(
        mapped.updated_module_count, 0,
        "source-map collection must not rerun module-body emission"
    );
    assert_eq!(
        bundler.task_exec_count() - tasks_before_map,
        mapped.module_count as u64,
        "only one source-map-facts task per module may execute"
    );
    assert_eq!(plain.entry().code, mapped.entry().code);
    assert!(mapped.entry().source_map.is_some());
}

#[test]
fn minified_code_and_source_maps_are_deterministic_across_worker_counts() {
    let files = [
        (
            "src/index.js",
            "import { left } from './left.js';import { right } from './right.js';\
             export const result=left()+right();export const load=()=>import('./lazy.js');",
        ),
        ("src/left.js", "export function left(){return 20}"),
        ("src/right.js", "export function right(){return 22}"),
        (
            "src/lazy.js",
            "export function descriptiveLazyValue(){return 7}",
        ),
    ];
    let build = |threads| {
        let mut bundler = IncrementalBundler::new(Arc::new(MemoryFileSystem::from_files(files)));
        bundler
            .set_test_thread_count(threads)
            .enable_minify()
            .enable_sourcemap()
            .enable_code_splitting();
        bundler.build(Path::new("src/index.js"))
    };

    let serial = build(1);
    let parallel = build(4);
    assert!(!serial.has_errors(), "{:?}", serial.diagnostics);
    assert!(!parallel.has_errors(), "{:?}", parallel.diagnostics);
    assert_eq!(serial.bundle, parallel.bundle);
    assert_eq!(serial.chunks.len(), parallel.chunks.len());
    for (serial_chunk, parallel_chunk) in serial.chunks.iter().zip(&parallel.chunks) {
        assert_eq!(serial_chunk.file_name, parallel_chunk.file_name);
        assert_eq!(serial_chunk.code, parallel_chunk.code);
        assert_eq!(serial_chunk.source_map, parallel_chunk.source_map);
    }
    assert_eq!(serial.assets.len(), parallel.assets.len());
    for (serial_asset, parallel_asset) in serial.assets.iter().zip(&parallel.assets) {
        assert_eq!(serial_asset.file_name, parallel_asset.file_name);
        assert_eq!(serial_asset.bytes, parallel_asset.bytes);
        assert_eq!(
            serial_asset.owner_module_ids,
            parallel_asset.owner_module_ids
        );
        assert_eq!(
            serial_asset.unscoped_css_owner_module_ids,
            parallel_asset.unscoped_css_owner_module_ids
        );
    }
}

#[test]
fn binary_asset_owners_union_duplicate_css_importers_and_are_worker_deterministic() {
    let build = |threads| {
        let fs = MemoryFileSystem::new();
        fs.insert(
            "src/index.js",
            "export const alpha=()=>import('./alpha.js');export const beta=()=>import('./beta.js')",
        );
        fs.insert(
            "src/alpha.js",
            "import './alpha.css';export const value='alpha'",
        );
        fs.insert(
            "src/beta.js",
            "import './beta.css';export const value='beta'",
        );
        fs.insert(
            "src/alpha.css",
            "@font-face{font-family:x;src:url('./shared.woff2')} .alpha{background:url('./alpha.png')}",
        );
        fs.insert(
            "src/beta.css",
            "@font-face{font-family:x;src:url('./shared.woff2')} .beta{background:url('./beta.png')}",
        );
        fs.insert("src/shared.woff2", vec![7_u8; 64]);
        fs.insert("src/alpha.png", vec![1_u8; 64]);
        fs.insert("src/beta.png", vec![2_u8; 64]);
        let mut bundler = IncrementalBundler::new(Arc::new(fs));
        bundler
            .set_test_thread_count(threads)
            .set_asset_inline_limit(0)
            .enable_css_extraction()
            .enable_code_splitting();
        bundler.build(Path::new("src/index.js"))
    };

    let serial = build(1);
    let parallel = build(4);
    assert!(!serial.has_errors(), "{:?}", serial.diagnostics);
    assert!(!parallel.has_errors(), "{:?}", parallel.diagnostics);
    assert_eq!(serial.assets.len(), parallel.assets.len());
    for (serial_asset, parallel_asset) in serial.assets.iter().zip(&parallel.assets) {
        assert_eq!(serial_asset.file_name, parallel_asset.file_name);
        assert_eq!(serial_asset.bytes, parallel_asset.bytes);
        assert_eq!(serial_asset.is_css, parallel_asset.is_css);
        assert_eq!(
            serial_asset.owner_module_ids,
            parallel_asset.owner_module_ids
        );
        assert_eq!(
            serial_asset.unscoped_css_owner_module_ids,
            parallel_asset.unscoped_css_owner_module_ids
        );
    }

    let shared = serial
        .assets
        .iter()
        .find(|asset| asset.file_name.ends_with(".woff2"))
        .expect("shared font asset");
    for css in serial.assets.iter().filter(|asset| asset.is_css) {
        assert_eq!(
            css.unscoped_css_owner_module_ids, css.owner_module_ids,
            "ordinary CSS owners must be marked unscoped"
        );
    }
    assert_eq!(
        shared.owner_module_ids.len(),
        2,
        "the same content file emitted by two CSS modules must union both owners"
    );
    let owner_chunks = serial
        .chunks
        .iter()
        .filter(|chunk| {
            chunk
                .module_ids
                .iter()
                .any(|id| shared.owner_module_ids.contains(id))
        })
        .map(|chunk| chunk.name.as_str())
        .collect::<Vec<_>>();
    assert!(owner_chunks.contains(&"alpha"), "{owner_chunks:?}");
    assert!(owner_chunks.contains(&"beta"), "{owner_chunks:?}");

    let private = serial
        .assets
        .iter()
        .filter(|asset| asset.file_name.ends_with(".png"))
        .collect::<Vec<_>>();
    assert_eq!(private.len(), 2);
    assert!(
        private
            .iter()
            .all(|asset| asset.owner_module_ids.len() == 1),
        "private image ownership must stay local: {:?}",
        private
            .iter()
            .map(|asset| (&asset.file_name, &asset.owner_module_ids))
            .collect::<Vec<_>>()
    );
}

#[test]
fn extracted_css_modules_are_scoped_metadata() {
    let fs = MemoryFileSystem::from_files([
        (
            "src/index.js",
            "import styles from './button.module.css';export default styles.button",
        ),
        ("src/button.module.css", ".button { color: rebeccapurple; }"),
    ]);
    let mut bundler = IncrementalBundler::new(Arc::new(fs));
    bundler.enable_css_extraction();
    let output = bundler.build(Path::new("src/index.js"));

    assert!(!output.has_errors(), "{:?}", output.diagnostics);
    let css = output
        .assets
        .iter()
        .find(|asset| asset.is_css)
        .expect("CSS Module asset");
    assert!(!css.owner_module_ids.is_empty());
    assert!(css.unscoped_css_owner_module_ids.is_empty());
}

/// `sources` 路径规整：去 Windows `\\?\` 扩展长度前缀、相对化、统一正斜杠。
#[test]
fn sourcemap_source_names_are_normalized() {
    use crate::incremental::map_source_name;

    // 扩展长度前缀必须去掉（否则泄漏成 `//?/C:/…`，DevTools 无法定位源文件）
    let p = Path::new(r"\\?\C:\proj\src\a.js");
    let cwd = Path::new(r"\\?\C:\proj");
    assert_eq!(map_source_name(p, Some(cwd)), "src/a.js");

    // cwd 未加前缀、路径加了前缀（dev server 的真实情形）也应相对化
    assert_eq!(map_source_name(p, Some(Path::new(r"C:\proj"))), "src/a.js");

    // 相对化不能依赖 runner 的宿主路径语义；UNC 与普通 Unix 路径都应稳定。
    assert_eq!(
        map_source_name(
            Path::new(r"\\?\UNC\server\share\proj\src\a.js"),
            Some(Path::new(r"\\server\share\proj")),
        ),
        "src/a.js"
    );
    assert_eq!(
        map_source_name(Path::new("/proj/src/a.js"), Some(Path::new("/proj"))),
        "src/a.js"
    );

    // 只允许在路径段边界相对化，不能把 `project` 当成 `proj` 的子路径。
    assert_eq!(
        map_source_name(
            Path::new(r"C:\project\src\a.js"),
            Some(Path::new(r"C:\proj")),
        ),
        "C:/project/src/a.js"
    );

    // 不在 cwd 之下 → 保留绝对路径，但仍去前缀并转正斜杠
    let outside = map_source_name(p, Some(Path::new(r"C:\other")));
    assert!(
        !outside.contains(r"\\?\") && !outside.starts_with("//?/"),
        "不应残留 verbatim 前缀: {outside}"
    );
    assert!(!outside.contains('\\'), "应统一正斜杠: {outside}");
    assert!(outside.ends_with("src/a.js"), "{outside}");

    // 无 cwd 时不 panic，且同样去前缀
    let no_cwd = map_source_name(p, None);
    assert!(!no_cwd.starts_with("//?/"), "{no_cwd}");
}
