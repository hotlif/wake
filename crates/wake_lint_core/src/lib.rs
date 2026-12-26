//! Pure single-file lint analysis. Contracts and staged scope: engineering/LINT.md.
//!
//! This crate owns no filesystem, configuration discovery, runtime, or source publication.
//! All returned diagnostics own their data and refer to the caller's UTF-8 source snapshot.

mod a11y;
mod aria;
mod baseline;
mod bindings;
mod catalog;
mod collections;
mod configuration;
mod constant_binary;
mod directives;
mod fix;
mod flow;
mod globals;
mod hooks;
mod imports;
mod indent;
mod jsx;
mod module_graph;
mod module_requests;
mod prefer_const;
mod registry;
mod rules;
mod scope;
mod source_helpers;
mod style;
mod type_imports;
mod type_source;
mod typed;
mod typescript;
mod undefined;
mod unused;

use std::collections::BTreeMap;
use std::fmt;

pub use baseline::{
    BaselineCandidates, BaselineEntry, BaselineMatch, apply_baseline, baseline_candidates,
    validate_baseline,
};
pub use catalog::{RuleInfo, rule_catalog};
pub use configuration::{
    EffectiveRule, PRESETS, Parameter, ParameterKind, Preset, RuleConfiguration, RuleSetting,
    effective_configuration, resolve_setting,
};
pub use fix::{
    FixApplication, FixResult, LintFix, TextEdit, apply_fixes, fix_text, fix_text_with_baseline,
};
pub use globals::{
    ENVIRONMENT_GLOBALS_VERSION, EffectiveGlobal, GlobalMode, STANDARD_GLOBALS_VERSION,
    effective_globals, validate_environments, validate_globals,
};
pub use module_graph::{
    ModuleFile, ModuleGraph, ModuleId, ModuleResolution, PackageDependency, TypeGroup, TypeOutput,
};
pub use module_requests::{ModuleRequest, ModuleRequestKind, ModuleRequests, inspect_module};
pub use registry::RULES;
use serde::{Deserialize, Serialize};
pub use type_source::TypeSource;
pub use typed::{
    CallArgumentType, CallType, MemberType, TypeId, TypeKind, TypeLiteral, TypeNode, TypedSource,
};
use wake_common::{Diagnostic, Interner};
use wake_ecma_ast::Visit;
pub use wake_ecma_ast::{
    SourceAssertionKind, SourceAssignmentKind, SourceCallKind, SourceCallbackKind,
    SourceConditionKind, SourceMemberKind,
};
pub use wake_ecma_parser::SourceType;
use wake_ecma_parser::{ParseOptions, parse_source};

pub const PIPELINE_VERSION: &str = "wake-lint-core-v80";
/// Included alongside the lint pipeline in all persistent single-file identities.
pub const PARSER_PIPELINE_VERSION: &str = wake_ecma_parser::PIPELINE_VERSION;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum RuleLevel {
    Off,
    Info,
    Warn,
    Error,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct LintOptions {
    /// Enable the versioned built-in recommended preset before explicit overrides.
    pub recommended: bool,
    pub presets: Vec<String>,
    pub report_unused_disable: RuleLevel,
    pub rules: BTreeMap<String, RuleSetting>,
    pub globals: BTreeMap<String, GlobalMode>,
    pub environments: Vec<String>,
}

impl Default for LintOptions {
    fn default() -> Self {
        Self {
            recommended: true,
            presets: Vec::new(),
            report_unused_disable: RuleLevel::Warn,
            rules: BTreeMap::new(),
            globals: BTreeMap::new(),
            environments: Vec::new(),
        }
    }
}

pub struct RuleMetadata {
    pub id: &'static str,
    pub description: &'static str,
    pub parameters: &'static [Parameter],
    pub analysis: Analysis,
    pub category: &'static str,
    pub languages: &'static [&'static str],
    pub fixable: bool,
    pub message_ids: &'static [&'static str],
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Analysis {
    Syntax,
    Scope,
    ControlFlow,
    ScopeControlFlow,
    ModuleGraph,
    TypeInformation,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LintDiagnostic {
    pub rule_id: String,
    pub level: RuleLevel,
    pub message_id: String,
    pub message: String,
    pub start: u32,
    pub end: u32,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub fix: Option<LintFix>,
}

#[derive(Debug)]
pub struct LintResult {
    pub diagnostics: Vec<LintDiagnostic>,
    /// Full original parser diagnostics, including labels and notes. Never suppressed by rules.
    pub parse_diagnostics: Vec<Diagnostic>,
}

impl LintResult {
    pub fn has_errors(&self) -> bool {
        self.parse_diagnostics.iter().any(Diagnostic::is_error)
            || self.diagnostics.iter().any(|d| d.level == RuleLevel::Error)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LintError {
    Configuration(String),
    InvalidData(String),
    Fix(String),
    Analysis(String),
}

impl fmt::Display for LintError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let message = match self {
            Self::Configuration(message)
            | Self::InvalidData(message)
            | Self::Fix(message)
            | Self::Analysis(message) => message,
        };
        f.write_str(message)
    }
}

impl std::error::Error for LintError {}

/// Validate decoded single-file findings after the caller has verified the cache content key.
/// This checks protocol invariants; it does not prove that a caller fabricated no diagnostics.
pub fn validate_cached_diagnostics(
    source: &str,
    options: &LintOptions,
    diagnostics: &[LintDiagnostic],
) -> Result<(), LintError> {
    let levels = effective_rules(options)?;
    for (index, diagnostic) in diagnostics.iter().enumerate() {
        let (expected_level, valid_message, fixable) = match diagnostic.rule_id.as_str() {
            "wake/invalid-directive" => {
                (RuleLevel::Error, diagnostic.message_id == "invalid", false)
            }
            "wake/unused-disable" => (
                options.report_unused_disable,
                diagnostic.message_id == "unused",
                false,
            ),
            id => {
                let rule = RULES
                    .iter()
                    .find(|rule| rule.id == id)
                    .ok_or_else(|| LintError::InvalidData("Unknown cached rule".into()))?;
                (
                    levels[id],
                    rule.message_ids.contains(&diagnostic.message_id.as_str()),
                    rule.fixable,
                )
            }
        };
        if expected_level == RuleLevel::Off
            || expected_level != diagnostic.level
            || !valid_message
            || diagnostic.start > diagnostic.end
            || diagnostic.end as usize > source.len()
            || !source.is_char_boundary(diagnostic.start as usize)
            || !source.is_char_boundary(diagnostic.end as usize)
        {
            return Err(LintError::InvalidData("Invalid cached diagnostic".into()));
        }
        if let Some(fix) = &diagnostic.fix {
            if !fixable {
                return Err(LintError::InvalidData("Unexpected cached fix".into()));
            }
            fix::validate_fixes(source, std::slice::from_ref(fix))?;
        }
        if let Some(previous) = index.checked_sub(1).map(|index| &diagnostics[index])
            && ((
                previous.start,
                previous.end,
                &previous.rule_id,
                &previous.message_id,
            ) > (
                diagnostic.start,
                diagnostic.end,
                &diagnostic.rule_id,
                &diagnostic.message_id,
            ) || previous == diagnostic)
        {
            return Err(LintError::InvalidData(
                "Unsorted or duplicate cached diagnostic".into(),
            ));
        }
    }
    Ok(())
}

/// Validate rule identities and materialize effective levels without parsing a source file.
pub fn effective_rules(options: &LintOptions) -> Result<BTreeMap<String, RuleLevel>, LintError> {
    Ok(effective_configuration(options)?
        .into_iter()
        .map(|(id, rule)| (id, rule.configuration.level))
        .collect())
}

pub fn lint_text(
    source: &str,
    source_type: SourceType,
    options: &LintOptions,
) -> Result<LintResult, LintError> {
    lint_text_inner(source, source_type, options, None, None)
}

fn lint_text_inner(
    source: &str,
    source_type: SourceType,
    options: &LintOptions,
    module: Option<(&ModuleGraph, ModuleId)>,
    typed: Option<&TypedSource>,
) -> Result<LintResult, LintError> {
    let configuration = effective_configuration(options)?;
    if let Some(typed) = typed {
        typed.validate(&configuration)?;
    }
    if typed.is_none()
        && RULES.iter().any(|rule| {
            rule.analysis == Analysis::TypeInformation
                && configuration[rule.id].configuration.level != RuleLevel::Off
        })
    {
        return Err(LintError::Analysis(
            "Enabled type rules require source-bound type facts".into(),
        ));
    }
    if module.is_none()
        && module_graph::RULE_IDS
            .iter()
            .any(|id| configuration[*id].configuration.level != RuleLevel::Off)
    {
        return Err(LintError::Analysis(
            "Enabled module rules require a source-bound project graph".into(),
        ));
    }
    let levels = configuration
        .iter()
        .map(|(id, rule)| (id.clone(), rule.configuration.level))
        .collect();
    let interner = Interner::new();
    let parsed = parse_source(source, &interner, source_type, ParseOptions::default());
    if parsed.parsed.has_errors() {
        return Ok(LintResult {
            diagnostics: Vec::new(),
            parse_diagnostics: parsed.parsed.diagnostics,
        });
    }
    let mut visitor = rules::RuleVisitor::new(
        source,
        &interner,
        &parsed.comments,
        &parsed.tokens,
        &levels,
        &configuration,
    );
    parsed
        .parsed
        .module
        .with_ast(|program| visitor.visit_program(program));
    let mut diagnostics = visitor.diagnostics;
    parsed.parsed.module.with_ast(|program| {
        collections::check_keys(
            source,
            program,
            &interner,
            &parsed,
            &levels,
            &mut diagnostics,
        );
    });
    imports::check(&parsed.imports, &configuration, &mut diagnostics);
    if RULES.iter().any(|rule| {
        matches!(rule.analysis, Analysis::Scope | Analysis::ScopeControlFlow)
            && levels[rule.id] != RuleLevel::Off
    }) {
        let globals = effective_globals(options)?;
        parsed
            .parsed
            .module
            .with_ast(|program| -> Result<(), LintError> {
                let mut semantic = wake_ecma_semantic::analyze_source(
                    program,
                    &interner,
                    wake_ecma_semantic::SourceSemanticInput {
                        identifiers: &parsed.identifiers,
                        exports: &parsed.exports,
                        syntax: &parsed.syntax,
                        functions: &parsed.functions,
                        namespaces: &parsed.namespaces,
                    },
                );
                if let Some((graph, _)) = module {
                    semantic
                        .project_external_ambient_values(graph.global_ambient_names(), &interner);
                }
                hooks::check(
                    program,
                    &parsed,
                    &interner,
                    &semantic,
                    &configuration,
                    &mut diagnostics,
                )?;
                scope::check(program, &interner, &semantic, &levels, &mut diagnostics);
                prefer_const::check(
                    source,
                    program,
                    &interner,
                    &parsed,
                    &semantic,
                    &configuration,
                    &mut diagnostics,
                );
                undefined::check(
                    program,
                    &interner,
                    &semantic,
                    &parsed.syntax,
                    &configuration,
                    &globals,
                    &mut diagnostics,
                );
                bindings::check(
                    &interner,
                    &parsed,
                    &semantic,
                    &configuration,
                    &mut diagnostics,
                );
                let types = (source_type.is_typescript()
                    && [
                        "ts/consistent-type-imports",
                        "ts/consistent-type-exports",
                        "js/no-unused-vars",
                        "compiler/unused-binding",
                    ]
                    .iter()
                    .any(|id| levels[*id] != RuleLevel::Off))
                .then(|| {
                    wake_ecma_semantic::analyze_source_types(
                        &interner,
                        wake_ecma_semantic::SourceTypeInput {
                            identifiers: &parsed.identifiers,
                            syntax: &parsed.syntax,
                            scopes: &parsed.type_scopes,
                            declarations: &parsed.type_declarations,
                            imports: &parsed.imports,
                            exports: &parsed.exports,
                            namespaces: &parsed.namespaces,
                        },
                    )
                });
                if let Some(types) = &types {
                    type_imports::check(
                        &interner,
                        &parsed,
                        &semantic,
                        types,
                        &levels,
                        &mut diagnostics,
                    );
                }
                unused::check(
                    program,
                    &interner,
                    &parsed,
                    &semantic,
                    types.as_ref(),
                    &configuration,
                    &mut diagnostics,
                );
                collections::check_indexes(
                    source,
                    program,
                    &interner,
                    &parsed,
                    &semantic,
                    &levels,
                    &mut diagnostics,
                );
                Ok(())
            })?;
    }
    typescript::check(&parsed.syntax, &levels, &mut diagnostics);
    typescript::check_array_type(&parsed, &configuration, &mut diagnostics);
    if RULES
        .iter()
        .any(|rule| rule.analysis == Analysis::ControlFlow && levels[rule.id] != RuleLevel::Off)
    {
        parsed.parsed.module.with_ast(|program| {
            let facts = wake_ecma_semantic::analyze_control_flow(program);
            flow::check(
                source,
                &parsed.syntax,
                &parsed.comments,
                &facts,
                &levels,
                &mut diagnostics,
            );
        });
    }
    typescript::check_comments(source, &parsed.comments, &levels, &mut diagnostics);
    style::check(source, &parsed.tokens, &configuration, &mut diagnostics);
    style::check_terminators(&parsed.terminators, &configuration, &mut diagnostics);
    style::check_commas(source, &parsed.lists, &configuration, &mut diagnostics);
    indent::check(source, &parsed, &configuration, &mut diagnostics);
    jsx::check(
        source,
        &parsed.syntax,
        &parsed.comments,
        &levels,
        &mut diagnostics,
    );
    a11y::check(source, &parsed, &levels, &mut diagnostics);
    if levels["style/eol-last"] != RuleLevel::Off
        && !source.is_empty()
        && !source.ends_with(['\n', '\r', '\u{2028}', '\u{2029}'])
    {
        diagnostics.push(LintDiagnostic {
            rule_id: "style/eol-last".into(),
            level: levels["style/eol-last"],
            message_id: "missing".into(),
            message: "Missing final line terminator.".into(),
            start: source.len() as u32,
            end: source.len() as u32,
            fix: Some(LintFix {
                edits: vec![TextEdit {
                    start: source.len() as u32,
                    end: source.len() as u32,
                    text: if configuration["style/eol-last"].configuration.options["linebreak"]
                        == "crlf"
                    {
                        "\r\n"
                    } else {
                        "\n"
                    }
                    .into(),
                }],
            }),
        });
    }
    if let Some((graph, id)) = module {
        graph.check(id, &configuration, &mut diagnostics)?;
    }
    if let Some(typed) = typed {
        typed.check(&configuration, &mut diagnostics);
    }
    directives::apply(
        source,
        &parsed.comments,
        &mut diagnostics,
        options.report_unused_disable,
    );
    diagnostics.sort_by(|a, b| {
        (a.start, a.end, &a.rule_id, &a.message_id).cmp(&(
            b.start,
            b.end,
            &b.rule_id,
            &b.message_id,
        ))
    });
    // Nested condition roots can visit the same source assignment; each finding is returned
    // once, independent of the number of grammar paths which discover it.
    diagnostics.dedup();
    Ok(LintResult {
        diagnostics,
        parse_diagnostics: parsed.parsed.diagnostics,
    })
}
