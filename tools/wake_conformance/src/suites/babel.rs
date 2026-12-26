use super::*;
use serde_json::{Map, Value};
use std::collections::HashMap;

fn options(
    dir: &Path,
    root: &Path,
    cache: &mut HashMap<PathBuf, Map<String, Value>>,
) -> Map<String, Value> {
    if let Some(value) = cache.get(dir) {
        return value.clone();
    }
    let mut opts = if dir == root {
        Map::new()
    } else {
        options(dir.parent().unwrap(), root, cache)
    };
    let file = dir.join("options.json");
    if file.exists() {
        let local: Map<String, Value> = serde_json::from_slice(&fs::read(file).unwrap()).unwrap();
        // Babel helper-fixtures replaces root defaults at the suite level.
        // Only an individual test overlays its options on the suite.
        if dir.parent().and_then(Path::parent) == Some(root) {
            opts = local;
        } else {
            opts.extend(local);
        }
    }
    cache.insert(dir.to_owned(), opts.clone());
    opts
}

pub(super) fn flow_directory(name: &str) -> bool {
    name.split('/').any(|part| part == "flow")
}

fn plugin_name(plugin: &Value) -> &str {
    plugin
        .as_str()
        .or_else(|| plugin[0].as_str())
        .expect("Babel plugin name")
}

fn classify(name: &str, opts: &Map<String, Value>) -> Result<SourceType, &'static str> {
    let plugins = opts
        .get("plugins")
        .and_then(Value::as_array)
        .into_iter()
        .flatten();
    // The pinned JSX and ESTree suites enable Flow for whole groups, including
    // ordinary JS/JSX cases. Dedicated Flow subdirectories still stay out.
    let shared = name.starts_with("jsx/") || name.starts_with("estree/");
    if flow_directory(name)
        || plugins.clone().any(|p| match plugin_name(p) {
            "flow" => !shared,
            "flowComments" => true,
            _ => false,
        })
    {
        return Err("flow");
    }
    if opts.keys().any(|k| {
        k.starts_with("allow") || matches!(k.as_str(), "strictMode" | "annexB" | "ecmaVersion")
    }) {
        return Err("parser-options");
    }
    let mut ts = name.ends_with(".ts") || name.ends_with(".tsx");
    let mut jsx = name.ends_with(".tsx") || name.ends_with(".jsx");
    for plugin in plugins {
        match plugin_name(plugin) {
            "jsx" => jsx = true,
            "typescript" if plugin.is_string() => ts = true,
            "flow" => (),
            "estree"
            | "asyncGenerators"
            | "objectRestSpread"
            | "classProperties"
            | "dynamicImport"
            | "optionalChaining"
            | "nullishCoalescingOperator"
            | "bigInt"
            | "importMeta"
            | "numericSeparator"
            | "topLevelAwait"
            | "classPrivateProperties"
            | "classPrivateMethods" => (),
            _ => return Err("plugin"),
        }
    }
    let js = match opts.get("sourceType").and_then(Value::as_str) {
        Some("module") => SourceType::Module,
        Some("script") => SourceType::Script,
        None if name.ends_with(".mjs") => SourceType::Module,
        None => SourceType::Script,
        _ => return Err("source-type"),
    };
    Ok(match (ts, jsx) {
        (true, true) => SourceType::Tsx,
        (true, false) => SourceType::TypeScript,
        (false, true) => SourceType::Jsx,
        _ => js,
    })
}
// Shared JSX fixtures can still contain Flow-only AST nodes. TS has
// TSTypeParameterDeclaration, while Flow uses TypeParameterDeclaration.
fn flow_syntax(node: &Value) -> bool {
    match node {
        Value::Array(items) => items.iter().any(flow_syntax),
        Value::Object(fields) => {
            matches!(
                fields.get("type").and_then(Value::as_str),
                Some("TypeParameterDeclaration" | "TypeCastExpression" | "TypeAnnotation")
            ) || fields.values().any(flow_syntax)
        }
        _ => false,
    }
}
// Babel 8 can infer missing offsets only on the first line. This is a
// configuration error independent of the JavaScript grammar.
fn origin_error(opts: &Map<String, Value>) -> Option<&'static str> {
    let line = opts.get("startLine").and_then(Value::as_u64).unwrap_or(1);
    let supplied = |name: &str| opts.get(name).and_then(Value::as_u64).is_some();
    (line > 1 && !(supplied("startColumn") && supplied("startIndex")))
        .then_some("With a `startLine > 1` you must also specify `startIndex` and `startColumn`.")
}

pub(super) fn collect(root: &Path) -> Vec<Case> {
    let mut cache = HashMap::new();
    files(root)
        .into_iter()
        .filter(|p| p.file_stem().is_some_and(|s| s == "input"))
        .filter_map(|p| {
            let name = id(root, &p);
            let dir = p.parent().unwrap();
            let opts = options(dir, root, &mut cache);
            let kind = match classify(&name, &opts) {
                Ok(k) => k,
                Err("flow") => return None,
                Err(reason) => return Some(Case::skip(&name, reason)),
            };
            let bad = if opts
                .get("throws")
                .is_some_and(|v| v.is_string() || v == true)
            {
                true
            } else {
                let out = dir.join("output.json");
                if !out.exists() {
                    return Some(Case::skip(&name, "no-json-reference"));
                }
                let Ok(output) = serde_json::from_slice::<Value>(&fs::read(out).unwrap()) else {
                    return Some(Case::skip(&name, "extended-json"));
                };
                if opts
                    .get("plugins")
                    .and_then(Value::as_array)
                    .is_some_and(|ps| ps.iter().any(|p| plugin_name(p) == "flow"))
                    && flow_syntax(&output)
                {
                    return None;
                }
                output["errors"].as_array().is_some_and(|e| !e.is_empty())
            };
            let Ok(text) = fs::read_to_string(p) else {
                return Some(Case::skip(&name, "encoding"));
            };
            let mut case = Case::new(&name, text, kind, bad);
            case.option_error = origin_error(&opts);
            if case.option_error.is_some() {
                assert_eq!(
                    opts.get("throws").and_then(Value::as_str),
                    case.option_error,
                    "unexpected source offset error for {name}"
                );
            }
            case.syntax.strict_namespaces = kind.is_typescript();
            case.syntax.script_comments = kind != SourceType::Module
                && opts.get("sourceType").and_then(Value::as_str) != Some("module")
                && !name.ends_with(".mjs");
            case.syntax.script_goal =
                opts.get("sourceType").and_then(Value::as_str) == Some("script");
            case.syntax.disable_decorators = opts
                .get("plugins")
                .is_some_and(|v| v.is_null() || v.as_array().is_some_and(Vec::is_empty));
            let category = name.split('/').next().unwrap();
            if category.starts_with("es20") || category == "experimental" {
                case.group = category.into()
            }
            Some(case)
        })
        .collect()
}
#[test]
fn plugin_modes() {
    let opts = serde_json::from_str(r#"{"plugins":["jsx","typescript"]}"#).unwrap();
    assert_eq!(classify("input.js", &opts), Ok(SourceType::Tsx));
    let opts = serde_json::from_str(r#"{"plugins":["flow"]}"#).unwrap();
    assert_eq!(classify("flow/input.js", &opts), Err("flow"));
}

#[test]
fn flow_is_excluded_before_plugin_classification() {
    let opts = serde_json::from_str(r#"{"plugins":["jsx","flow","estree"]}"#).unwrap();
    assert_eq!(
        classify("estree/literal/string/input.js", &opts),
        Ok(SourceType::Jsx)
    );
    assert_eq!(
        classify("jsx/basic/text/input.js", &opts),
        Ok(SourceType::Jsx)
    );
    let opts = serde_json::from_str(r#"{"plugins":["other",["flow",{}]]}"#).unwrap();
    assert_eq!(classify("experimental/test/input.js", &opts), Err("flow"));
    assert_eq!(
        classify("flow/expect-plugin/test/input.js", &Map::new()),
        Err("flow")
    );
    assert_eq!(
        classify("estree/flow/test/input.js", &Map::new()),
        Err("flow")
    );
}

#[test]
fn flow_type_parameters_in_shared_jsx_fixtures() {
    assert!(flow_syntax(
        &serde_json::json!({"body":[{"typeParameters":{"type":"TypeParameterDeclaration"}}]})
    ));
    assert!(!flow_syntax(
        &serde_json::json!({"body":[{"type":"JSXElement"},{"type":"TSTypeParameterDeclaration"}]})
    ));
}

#[test]
fn first_line_offsets_are_independent_but_later_lines_need_both() {
    for line in [1, 2] {
        for mask in 0..4 {
            let mut opts = Map::from_iter([("startLine".to_owned(), Value::from(line))]);
            if mask & 1 != 0 {
                opts.insert("startColumn".to_owned(), Value::from(0));
            }
            if mask & 2 != 0 {
                opts.insert("startIndex".to_owned(), Value::from(7));
            }
            assert_eq!(origin_error(&opts).is_some(), line > 1 && mask != 3);
        }
    }
}
