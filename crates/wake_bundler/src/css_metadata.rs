//! Library CSS variables travel alongside the ESM entry. Never infer a
//! variable from a string prefix or from a matching value in another export.
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use serde_json::{Value, json};
use wake_common::FileSystem;
use wake_css_in_js::{StaticExports, StaticValue};

pub(crate) fn path(entry: &Path) -> Option<PathBuf> {
    if !entry.ends_with("esm/index.mjs") {
        return None;
    }
    let root = entry.parent()?.parent()?;
    Some(root.join("css/index.meta.json"))
}

pub(crate) fn encode(exports: &StaticExports) -> Option<String> {
    let mut variables = BTreeMap::new();
    for (name, value) in exports {
        if let StaticValue::Variable { key, fallback } = value {
            variables.insert(name, json!({"key":key, "fallback":fallback}));
        }
    }
    (!variables.is_empty()).then(|| json!({"version":1, "variables":variables}).to_string())
}

pub(crate) fn read(fs: &dyn FileSystem, entry: &Path) -> Option<Value> {
    let source = fs.read_to_string(&path(entry)?).ok()?;
    let metadata: Value = serde_json::from_str(&source).ok()?;
    (metadata["version"] == 1 && metadata["variables"].is_object()).then_some(metadata)
}

pub(crate) fn restore(exports: &mut StaticExports, metadata: &Value) {
    for (name, value) in exports {
        let StaticValue::Str(key) = value else {
            continue;
        };
        let variable = &metadata["variables"][name.as_str()];
        if variable["key"].as_str() != Some(key.as_str()) || !key.starts_with("--") {
            continue;
        }
        let fallback = match variable.get("fallback") {
            Some(Value::Null) => None,
            Some(Value::String(value)) => Some(value.clone()),
            _ => continue,
        };
        *value = StaticValue::Variable {
            key: std::mem::take(key),
            fallback,
        };
    }
}
