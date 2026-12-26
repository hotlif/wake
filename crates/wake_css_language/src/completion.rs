//! Embedded CSS completion uses host spans for edits and the shared CSS CST for context.
mod context;
mod values;

use super::*;
use context::{Context, Role};
use std::collections::{HashMap, HashSet};
use wake_css_in_js::StaticValue;

#[derive(Default)]
pub(super) struct Index {
    usage: HashMap<String, usize>,
    variables: Vec<String>,
    locals: std::sync::OnceLock<Scope>,
}

impl LanguageDocument {
    fn context(&self, offset: u32) -> Option<Context<'_>> {
        self.virtual_documents
            .iter()
            .zip(&self.syntax_trees)
            .find_map(|(doc, tree)| Context::at(doc, tree, doc.host_to_virtual_offset(offset)?))
    }

    pub fn should_suggest(&self, offset: u32) -> bool {
        self.context(offset).is_some()
    }

    pub fn needs_imports(&self, offset: u32) -> bool {
        matches!(
            self.context(offset).map(|c| c.role),
            Some(Role::Value { .. })
        ) && self
            .static_imports()
            .iter()
            .any(|i| i.specifier != "@crab-dev/css")
    }

    fn index(&self) -> &Index {
        self.index.get_or_init(|| {
            let mut index = Index::default();
            for d in self.syntax_trees.iter().flat_map(|t| &t.declarations) {
                if d.name.starts_with("--") {
                    index.variables.push(d.name.clone())
                }
                *index.usage.entry(d.name.clone()).or_default() += 1;
            }
            index
        })
    }

    pub fn property_usage(&self) -> &HashMap<String, usize> {
        &self.index().usage
    }

    pub fn completions(&self, offset: u32) -> Option<Vec<Completion>> {
        self.complete_with(offset, &Scope::default(), &HashMap::new())
    }

    pub fn complete_with(
        &self,
        offset: u32,
        imports: &Scope,
        usage: &HashMap<String, usize>,
    ) -> Option<Vec<Completion>> {
        let Some(ctx) = self.context(offset) else {
            return self
                .virtual_documents
                .iter()
                .any(|v| v.host_to_virtual_offset(offset).is_some())
                .then(Vec::new);
        };
        let facts = css_facts();
        let mut list = Candidates::new(&ctx);
        match ctx.role {
            Role::AtRule => list.words(&facts.at_rules, "CSS at-rule", CompletionKind::Keyword),
            Role::Pseudo => list.words(&facts.pseudos, "CSS selector", CompletionKind::Keyword),
            Role::Frame => list.words(
                &["from", "to", "0%", "50%", "100%"],
                "Keyframe",
                CompletionKind::Keyword,
            ),
            Role::Priority => list.words(
                &["important"],
                "Declaration priority",
                CompletionKind::Keyword,
            ),
            Role::Media(Some(name)) => {
                let words: &[&str] = match name {
                    "prefers-color-scheme" => &["light", "dark"],
                    "prefers-reduced-motion" => &["reduce", "no-preference"],
                    "orientation" => &["landscape", "portrait"],
                    "hover" | "any-hover" => &["none", "hover"],
                    "pointer" | "any-pointer" => &["none", "fine", "coarse"],
                    _ => &[],
                };
                if words.is_empty() {
                    list.values(
                        name.trim_start_matches("min-").trim_start_matches("max-"),
                        None,
                        0,
                    )
                } else {
                    list.words(words, "Media feature value", CompletionKind::Value)
                }
            }
            Role::Media(None) => list.words(
                &[
                    "min-width",
                    "max-width",
                    "width",
                    "min-height",
                    "max-height",
                    "height",
                    "orientation",
                    "aspect-ratio",
                    "prefers-color-scheme",
                    "prefers-reduced-motion",
                    "hover",
                    "pointer",
                    "screen",
                    "print",
                    "and",
                    "not",
                ],
                "Media feature",
                CompletionKind::Keyword,
            ),
            Role::CustomProperty => list.words(
                &self.index().variables,
                "CSS custom property",
                CompletionKind::Value,
            ),
            Role::Property { colon } => {
                for property in &facts.properties {
                    let name = property.name.as_str();
                    if let Some(item) = list.add(name, "CSS property", CompletionKind::Property) {
                        if !colon {
                            item.insert_text.push_str(": ")
                        }
                        item.documentation = property.description.clone();
                        if let Some(browsers) = facts.browsers.get(name) {
                            item.documentation
                                .push_str(&format!("\n\nBrowser support (MDN) · {browsers}"));
                        }
                    }
                }
            }
            Role::Value {
                name,
                function,
                argument,
            } => {
                let scope = || {
                    self.parsed.module.with_ast(|program| {
                        wake_css_in_js::editor_scope(
                            program,
                            &self.interner,
                            self.source.name(),
                            imports,
                        )
                    })
                };
                list.values(name, function, argument);
                if imports.is_empty() {
                    list.symbols(name, self.index().locals.get_or_init(scope));
                } else {
                    list.symbols(name, &scope());
                }
            }
        }
        Some(list.finish(self.property_usage(), usage))
    }
}

struct Candidates<'a> {
    context: &'a Context<'a>,
    prefix: String,
    seen: HashSet<String>,
    items: Vec<Completion>,
}
impl<'a> Candidates<'a> {
    fn new(context: &'a Context<'a>) -> Self {
        Self {
            context,
            prefix: context.prefix.to_ascii_lowercase(),
            seen: HashSet::new(),
            items: Vec::new(),
        }
    }

    fn words(&mut self, words: &[impl AsRef<str>], detail: &str, kind: CompletionKind) {
        for word in words {
            self.add(word.as_ref(), detail, kind);
        }
    }

    fn add(&mut self, label: &str, detail: &str, kind: CompletionKind) -> Option<&mut Completion> {
        if matches!(self.context.role, Role::Pseudo)
            && self.prefix == ":"
            && label.starts_with("::")
        {
            return None;
        }
        let filter = label
            .strip_prefix("${")
            .and_then(|s| s.strip_suffix('}'))
            .unwrap_or(label);
        let prefix = &self.prefix;
        let exact = filter
            .get(..prefix.len())
            .is_some_and(|s| s.eq_ignore_ascii_case(prefix));
        let abbreviation = !exact
            && kind == CompletionKind::Property
            && prefix.len() >= 2
            && abbreviated(filter, prefix);
        if !(exact || abbreviation) || !self.seen.insert(label.into()) {
            return None;
        }
        let mut item = Completion {
            label: label.into(),
            filter_text: if abbreviation {
                format!("{prefix} {label}")
            } else {
                filter.into()
            },
            detail: detail.into(),
            documentation: String::new(),
            insert_text: label.into(),
            kind,
            replace: self.context.replace,
            snippet: None,
        };
        if let Some(name) = label.strip_suffix("()") {
            if self.context.has_parens {
                item.insert_text = name.into()
            } else {
                if let Some((base, _)) = name.split_once(' ') {
                    item.insert_text = format!("{base}()");
                }
                item.snippet = Some(values::snippet(name));
            }
        }
        self.items.push(item);
        self.items.last_mut()
    }

    fn finish(
        mut self,
        local: &HashMap<String, usize>,
        workspace: &HashMap<String, usize>,
    ) -> Vec<Completion> {
        self.items.sort_by_cached_key(|i| {
            let label = i.label.as_str();
            let used = local.get(label).copied().unwrap_or(0) * 2
                + workspace.get(label).copied().unwrap_or(0);
            let popular = match i.kind {
                CompletionKind::Property => matches!(
                    label,
                    "display"
                        | "color"
                        | "padding"
                        | "margin"
                        | "position"
                        | "width"
                        | "height"
                        | "background"
                        | "border"
                        | "font-size"
                        | "flex"
                        | "gap"
                ),
                CompletionKind::Keyword => matches!(
                    label,
                    "@media"
                        | "@supports"
                        | "@container"
                        | ":hover"
                        | ":focus"
                        | ":active"
                        | "::before"
                        | "::after"
                        | "from"
                        | "to"
                ),
                CompletionKind::Value => {
                    matches!(
                        label,
                        "block"
                            | "flex"
                            | "grid"
                            | "auto"
                            | "0"
                            | "px"
                            | "transparent"
                            | "currentColor"
                            | "var()"
                            | "calc()"
                            | "rgb()"
                            | "linear-gradient()"
                    ) || label.starts_with("${")
                }
            };
            let best = match i.kind {
                CompletionKind::Property => {
                    label == "display"
                        || (label == "background-color" && self.prefix.starts_with("bg"))
                }
                CompletionKind::Keyword => matches!(label, ":hover" | "@media" | "from"),
                CompletionKind::Value => label.ends_with("px") || label == "block",
            };
            let vendor =
                label.trim_start_matches(['@', ':']).starts_with('-') && !label.starts_with("--");
            (
                vendor,
                !label.eq_ignore_ascii_case(&self.prefix),
                !i.label.to_ascii_lowercase().starts_with(&self.prefix) && !label.starts_with("${"),
                std::cmp::Reverse(used),
                !best,
                !popular,
                label.starts_with("::") && self.prefix == ":",
            )
        });
        self.items
    }
}

// Match word initials and common compounds such as bgc for background-color.
fn abbreviated(name: &str, prefix: &str) -> bool {
    let initials = name.split('-').filter_map(|s| s.chars().next());
    initials.clone().eq(prefix.chars())
        || (name.starts_with("background-")
            && prefix.starts_with("bg")
            && initials.skip(1).eq(prefix[2..].chars()))
}

impl LanguageDocument {
    pub fn property_position(&self, offset: u32) -> bool {
        matches!(
            self.context(offset).map(|c| c.role),
            Some(Role::Property { .. })
        )
    }

    pub fn css_signature(&self, offset: u32) -> Option<(&str, &'static [&'static str], usize)> {
        let (name, index) = match self.context(offset)?.role {
            Role::CustomProperty => ("var", 0),
            Role::Value {
                function: Some(name),
                argument,
                ..
            } => (name, argument),
            _ => return None,
        };
        let params: &[&str] = match name {
            "var" => &["--name", "fallback?"],
            "calc" => &["expression"],
            "clamp" => &["minimum", "preferred", "maximum"],
            "min" | "max" => &["value", "…values"],
            "linear-gradient" => &["direction or color", "color stop", "…stops"],
            "repeat" => &["count", "tracks"],
            "minmax" => &["minimum", "maximum"],
            "rgb" | "rgba" => &["red", "green", "blue", "alpha?"],
            "hsl" | "hsla" => &["hue", "saturation", "lightness", "alpha?"],
            "cubic-bezier" => &["x1", "y1", "x2", "y2"],
            "translate" | "scale" => &["x", "y?"],
            "rotate" => &["angle"],
            _ => return None,
        };
        Some((name, params, index.min(params.len() - 1)))
    }
}
