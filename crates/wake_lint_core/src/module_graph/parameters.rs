use serde::Deserialize;
use serde_json::{Value, json};

const MAX_PATTERN_CHARS: usize = 4096;
pub(crate) const MAX_PATTERNS: usize = 64;
const MAX_ZONES: usize = 64;
const MAX_MESSAGE_CHARS: usize = 4096;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct PathZone {
    pub from: String,
    pub to: String,
    #[serde(default)]
    pub except: Vec<String>,
    pub message: Option<String>,
}

pub(crate) fn regex(pattern: &str) -> bool {
    pattern.chars().count() <= MAX_PATTERN_CHARS && regex::Regex::new(pattern).is_ok()
}

pub(crate) fn regex_list(value: &Value) -> bool {
    value.as_array().is_some_and(|list| {
        list.len() <= MAX_PATTERNS && list.iter().all(|entry| entry.as_str().is_some_and(regex))
    })
}

pub(crate) fn zones(value: &Value) -> bool {
    let Some(list) = value.as_array().filter(|list| list.len() <= MAX_ZONES) else {
        return false;
    };
    list.iter().all(|entry| {
        if entry
            .get("message")
            .is_some_and(|message| !message.is_string())
        {
            return false;
        }
        serde_json::from_value::<PathZone>(entry.clone()).is_ok_and(|zone| {
            regex(&zone.from)
                && regex(&zone.to)
                && zone.except.len() <= MAX_PATTERNS
                && zone.except.iter().all(|pattern| regex(pattern))
                && zone
                    .message
                    .as_ref()
                    .is_none_or(|message| message.chars().count() <= MAX_MESSAGE_CHARS)
        })
    })
}

pub(crate) fn regex_schema() -> Value {
    json!({ "type": "string", "format": "rust-regex", "maxLength": MAX_PATTERN_CHARS })
}

pub(crate) fn zones_schema() -> Value {
    let pattern = regex_schema();
    json!({
        "type": "array",
        "default": [],
        "maxItems": MAX_ZONES,
        "items": {
            "type": "object",
            "additionalProperties": false,
            "required": ["from", "to"],
            "properties": {
                "from": pattern,
                "to": pattern,
                "except": { "type": "array", "maxItems": MAX_PATTERNS, "items": pattern },
                "message": { "type": "string", "maxLength": MAX_MESSAGE_CHARS }
            }
        }
    })
}
