//! CSS 变量跟随解析后的库入口。只恢复静态求值已确认的导出及其成员，
//! 不根据字符串前缀推断变量，也不从元数据构造新的对象或冻结标记。
use std::path::{Path, PathBuf};

use serde_json::{Map, Value, json};
use wake_common::{FileSystem, FxHashMap};
use wake_css_in_js::{StaticExports, StaticValue};

// All preserved modules from one library travel with its entry manifest.
fn location(entry: &Path) -> Option<(PathBuf, Option<String>)> {
    if !matches!(entry.extension()?.to_str()?, "js" | "mjs") {
        return None;
    }
    let directory = entry.parent()?;
    // A preserved source directory can itself be named dist or esm.
    // Prefer the enclosing _wake module map over an adjacent flat entry.
    let mut flat = None;
    for root in directory.ancestors() {
        let Some(name) = root.file_name() else { break };
        if name == "node_modules" {
            break;
        }
        if name != "esm" && name != "dist" {
            continue;
        }
        let relative = entry.strip_prefix(root).ok()?;
        let css = root.parent()?.join("css");
        if relative.starts_with("_wake") {
            return Some((
                css.join("index.meta.json"),
                Some(crate::path_to_slash(relative)),
            ));
        }
        if root == directory {
            flat = Some((css.join(relative.with_extension("meta.json")), None));
        }
    }
    flat
}

pub(crate) fn path(entry: &Path) -> Option<PathBuf> {
    Some(location(entry)?.0)
}

fn describe(value: &StaticValue) -> Option<Value> {
    let members: Map<String, Value> = match value {
        StaticValue::Variable { key, fallback } => {
            return Some(json!({ "key": key, "fallback": fallback }));
        }
        StaticValue::Checked(inner) | StaticValue::Frozen(inner) => return describe(inner),
        StaticValue::Obj(entries) => entries
            .iter()
            .filter_map(|(name, child)| Some((name.clone(), describe(child)?)))
            .collect(),
        StaticValue::Arr(entries) => entries
            .iter()
            .enumerate()
            .filter_map(|(index, child)| Some((index.to_string(), describe(child)?)))
            .collect(),
        _ => return None,
    };
    if members.is_empty() {
        return None;
    }
    let mut record = Map::new();
    record.insert("members".into(), Value::Object(members));
    Some(Value::Object(record))
}

fn variables(exports: &StaticExports) -> Map<String, Value> {
    exports
        .iter()
        .filter_map(|(name, value)| Some((name.clone(), describe(value)?)))
        .collect()
}

pub(crate) fn encode(
    entry: u32,
    modules: &[crate::library::LibraryOutputModule],
    exports: &FxHashMap<u32, StaticExports>,
) -> Option<String> {
    let root = variables(&exports[&entry]);
    let mut records = Map::new();
    for module in modules {
        if module.id == entry {
            continue;
        }
        let vars = variables(&exports[&module.id]);
        if !vars.is_empty() {
            records.insert(module.file_name.clone(), Value::Object(vars));
        }
    }
    if root.is_empty() && records.is_empty() {
        return None;
    }
    Some(json!({"version":1,"variables":root,"modules":records}).to_string())
}

/// Reuse parsed manifests only within a single graph evaluation. A later
/// generation must see metadata-only edits, including deletion and creation.
#[derive(Default)]
pub(crate) struct Manifests(FxHashMap<PathBuf, Option<Value>>);
impl Manifests {
    pub(crate) fn read(&mut self, fs: &dyn FileSystem, entry: &Path) -> Option<&Value> {
        let (path, module) = location(entry)?;
        let manifest = self
            .0
            .entry(path.clone())
            .or_insert_with(|| {
                let source = fs.read_to_string(&path).ok()?;
                let value: Value = serde_json::from_str(&source).ok()?;
                (value["version"] == 1 && value["variables"].is_object()).then_some(value)
            })
            .as_ref()?;
        if let Some(module) = module
            && let Some(records) = manifest.get("modules")
        {
            return records.get(module);
        }
        // Legacy manifests only described root exports. restore_value still
        // requires the exact export name, member path and evaluated JS key.
        manifest.get("variables")
    }
}

fn restore_value(value: &mut StaticValue, record: &Value) {
    match value {
        StaticValue::Str(key) if record["key"].as_str() == Some(key) && key.starts_with("--") => {
            let fallback = match record.get("fallback") {
                Some(Value::Null) => None,
                Some(Value::String(value)) => Some(value.clone()),
                _ => return,
            };
            *value = StaticValue::Variable {
                key: std::mem::take(key),
                fallback,
            };
        }
        StaticValue::Checked(inner) | StaticValue::Frozen(inner) => restore_value(inner, record),
        StaticValue::Obj(entries) => {
            for (name, child) in entries {
                if let Some(member) = record["members"].get(name.as_str()) {
                    restore_value(child, member);
                }
            }
        }
        StaticValue::Arr(entries) => {
            for (index, child) in entries.iter_mut().enumerate() {
                if let Some(member) = record["members"].get(index.to_string()) {
                    restore_value(child, member);
                }
            }
        }
        _ => {}
    }
}

pub(crate) fn restore(exports: &mut StaticExports, metadata: &Value) {
    for (name, value) in exports {
        if let Some(record) = metadata.get(name.as_str()) {
            restore_value(value, record);
        }
    }
}
