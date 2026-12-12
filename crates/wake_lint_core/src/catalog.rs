use crate::module_graph::parameters;
use crate::{
    Analysis, LintOptions, ParameterKind, RULES, RuleLevel, RuleMetadata, effective_rules,
};
use serde::Serialize;
use serde_json::{Map, Value, json};

/// Owned, serializable descriptions derived from the same registry used by execution.
#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RuleInfo {
    pub id: String,
    pub description: String,
    pub category: String,
    pub languages: Vec<String>,
    pub default_level: RuleLevel,
    pub analysis: String,
    pub options_schema: Value,
    pub message_ids: Vec<String>,
    pub documentation: String,
    pub fixable: bool,
}

pub fn rule_catalog() -> Vec<RuleInfo> {
    let defaults = effective_rules(&LintOptions::default()).expect("built-in defaults are valid");
    let mut rules: Vec<_> = RULES
        .iter()
        .map(|rule| describe_rule(rule, defaults[rule.id]))
        .collect();
    rules.sort_by(|a, b| a.id.cmp(&b.id));
    rules
}

fn describe_rule(rule: &RuleMetadata, default_level: RuleLevel) -> RuleInfo {
    let properties: Map<String, Value> = rule
        .parameters
        .iter()
        .map(|parameter| (parameter.name.into(), parameter_schema(&parameter.kind)))
        .collect();
    let analysis = match rule.analysis {
        Analysis::Syntax => "syntax",
        Analysis::Scope => "scope",
        Analysis::ControlFlow => "control-flow",
        Analysis::ScopeControlFlow => "scope-control-flow",
        Analysis::ModuleGraph => "module-graph",
        Analysis::TypeInformation => "type-information",
    };
    RuleInfo {
        id: rule.id.into(),
        description: rule.description.into(),
        category: rule.category.into(),
        languages: rule
            .languages
            .iter()
            .map(|language| (*language).into())
            .collect(),
        default_level,
        analysis: analysis.into(),
        options_schema: json!({
            "type": "object",
            "additionalProperties": false,
            "properties": properties
        }),
        message_ids: rule.message_ids.iter().map(|id| (*id).into()).collect(),
        documentation: "/reference/cli/lint".into(),
        fixable: rule.fixable,
    }
}

fn parameter_schema(kind: &ParameterKind) -> Value {
    match kind {
        ParameterKind::Boolean(default) => json!({ "type": "boolean", "default": default }),
        ParameterKind::BooleanOrObject { default, keys } => {
            let properties: Map<String, Value> = keys
                .iter()
                .map(|key| ((*key).into(), json!({ "type": "boolean" })))
                .collect();
            json!({
                "oneOf": [
                    { "type": "boolean" },
                    { "type": "object", "additionalProperties": false, "properties": properties }
                ],
                "default": default
            })
        }
        ParameterKind::Integer {
            default,
            minimum,
            maximum,
        } => json!({
            "type": "integer", "default": default, "minimum": minimum, "maximum": maximum
        }),
        ParameterKind::Regex(default) => {
            let mut schema = parameters::regex_schema();
            schema["default"] = json!(default);
            schema
        }
        ParameterKind::RegexList => json!({
            "type": "array", "default": [], "maxItems": parameters::MAX_PATTERNS,
            "items": parameters::regex_schema()
        }),
        ParameterKind::PathZones => parameters::zones_schema(),
        ParameterKind::Permutation(values) => json!({
            "type": "array",
            "default": values,
            "minItems": values.len(),
            "maxItems": values.len(),
            "uniqueItems": true,
            "items": { "type": "string", "enum": values }
        }),
        ParameterKind::Choice { default, values } => json!({
            "type": "string", "default": default, "enum": values
        }),
    }
}
