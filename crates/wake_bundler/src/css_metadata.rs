//! CSS 变量跟随解析后的库入口。只恢复静态求值已确认的导出及其成员，
//! 不根据字符串前缀推断变量，也不从元数据构造新的对象或冻结标记。
use std::path::{Path, PathBuf};

use serde_json::{Map, Value, json};
use wake_common::FileSystem;
use wake_css_in_js::{StaticExports, StaticValue};

pub(crate) fn path(entry: &Path) -> Option<PathBuf> {
    let directory = entry.parent()?;
    if !matches!(directory.file_name()?.to_str()?, "esm" | "dist")
        || !matches!(entry.extension()?.to_str()?, "mjs" | "js")
    {
        return None;
    }
    Some(
        directory
            .parent()?
            .join("css")
            .join(entry.with_extension("meta.json").file_name()?),
    )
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

pub(crate) fn encode(exports: &StaticExports) -> Option<String> {
    let variables: Map<String, Value> = exports
        .iter()
        .filter_map(|(name, value)| Some((name.clone(), describe(value)?)))
        .collect();
    (!variables.is_empty()).then(|| json!({"version": 1, "variables": variables}).to_string())
}

pub(crate) fn read(fs: &dyn FileSystem, entry: &Path) -> Option<Value> {
    let source = fs.read_to_string(&path(entry)?).ok()?;
    let metadata: Value = serde_json::from_str(&source).ok()?;
    (metadata["version"] == 1 && metadata["variables"].is_object()).then_some(metadata)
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
        if let Some(record) = metadata["variables"].get(name.as_str()) {
            restore_value(value, record);
        }
    }
}
