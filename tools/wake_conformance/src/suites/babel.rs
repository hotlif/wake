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
        opts.extend(local);
    }
    cache.insert(dir.to_owned(), opts.clone());
    opts
}
fn classify(name: &str, opts: &Map<String, Value>) -> Result<SourceType, &'static str> {
    if opts.keys().any(|k| {
        k.starts_with("allow") || matches!(k.as_str(), "strictMode" | "annexB" | "ecmaVersion")
    }) {
        return Err("parser-options");
    }
    let mut ts = name.ends_with(".ts") || name.ends_with(".tsx");
    let mut jsx = name.ends_with(".tsx") || name.ends_with(".jsx");
    for plugin in opts
        .get("plugins")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
    {
        let key = plugin.as_str().or_else(|| plugin[0].as_str()).unwrap();
        match key {
            "jsx" => jsx = true,
            "typescript" if plugin.is_string() => ts = true,
            // Babel's JSX directory also enables Flow. Only exercise its
            // standard JSX inputs; explicit Flow fixtures stay out of scope.
            "flow" if name.starts_with("jsx/") => (),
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
            "flow" | "flowComments" => return Err("flow"),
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
pub(super) fn collect(root: &Path) -> Vec<Case> {
    let mut cache = HashMap::new();
    files(root)
        .into_iter()
        .filter(|p| p.file_stem().is_some_and(|s| s == "input"))
        .map(|p| {
            let name = id(root, &p);
            let dir = p.parent().unwrap();
            let opts = options(dir, root, &mut cache);
            let kind = match classify(&name, &opts) {
                Ok(k) => k,
                Err(reason) => return Case::skip(&name, reason),
            };
            let bad = if opts
                .get("throws")
                .is_some_and(|v| v.is_string() || v == true)
            {
                true
            } else {
                let out = dir.join("output.json");
                if !out.exists() {
                    return Case::skip(&name, "no-json-reference");
                }
                let Ok(output) = serde_json::from_slice::<Value>(&fs::read(out).unwrap()) else {
                    return Case::skip(&name, "extended-json");
                };
                output["errors"].as_array().is_some_and(|e| !e.is_empty())
            };
            let Ok(text) = fs::read_to_string(p) else {
                return Case::skip(&name, "encoding");
            };
            let mut case = Case::new(&name, text, kind, bad);
            let category = name.split('/').next().unwrap();
            if category.starts_with("es20") || category == "experimental" {
                case.group = category.into()
            }
            case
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
