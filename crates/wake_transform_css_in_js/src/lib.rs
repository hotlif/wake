//! Convert static Crab CSS evaluation into module edits and a style update.
//! Resolution, graph traversal and asset placement stay with the caller.

mod scope;
pub use scope::{ScopeTarget, blocked_providers, check_exports, static_scope};

use wake_common::{Diagnostic, Interner};
use wake_css_in_js::value::Scope;
use wake_ecma_ast::Program;
use wake_transform::{Transform, TransformEdits};

/// Only application builds can prune exports using linker observations.
pub enum CssInJs<'a> {
    Bundle {
        seed: &'a str,
        imported: &'a Scope,
        observed: Option<&'a [String]>,
        paths: Option<&'a [Vec<String>]>,
    },
    Library {
        seed: &'a str,
        imported: &'a Scope,
        source: &'a str,
        class_prefix: &'a str,
    },
}

pub struct CssOutput {
    /// JS providers whose styles are still needed after static substitution.
    pub style_providers: Vec<String>,
    pub edits: TransformEdits,
    /// None leaves the existing slot untouched. An empty string removes it.
    pub style: Option<String>,
    pub local_classes: Vec<String>,
    pub diagnostics: Vec<Diagnostic>,
}

impl Transform for CssInJs<'_> {
    type Output<'ast> = CssOutput;

    fn transform(&self, program: &Program<'_>, interner: &Interner) -> CssOutput {
        let result = match *self {
            Self::Bundle {
                seed,
                imported,
                observed,
                paths,
            } => wake_css_in_js::transform_for_bundle(
                program, interner, seed, imported, observed, paths,
            ),
            Self::Library {
                seed,
                imported,
                source,
                class_prefix,
            } => wake_css_in_js::transform_with_class_prefix(
                program,
                interner,
                source,
                seed,
                imported,
                Some(class_prefix),
            ),
        };
        let mut edits = TransformEdits::default();
        for (span, replacement) in result.replacements {
            edits.replace_expression(span, replacement);
        }
        for span in result.removable_import_spans {
            edits.remove_statement(span);
        }
        for span in result.removable_import_binding_spans {
            edits.remove_binding(span);
        }
        let publish =
            result.owns_style_slot && !result.diagnostics.iter().any(Diagnostic::is_error);
        let imported = match *self {
            Self::Bundle { imported, .. } | Self::Library { imported, .. } => imported,
        };
        let mut style_providers = Vec::new();
        if publish && !result.css.is_empty() && !imported.is_empty() {
            for (local, request, _) in wake_css_in_js::value::collect_imports(program, interner) {
                if imported
                    .get(&local)
                    .is_some_and(|v| uses_style(v, &result.css))
                    && !style_providers.contains(&request)
                {
                    style_providers.push(request);
                }
            }
        }
        CssOutput {
            style_providers,
            edits,
            style: publish.then_some(result.css),
            local_classes: result.local_classes,
            diagnostics: result.diagnostics,
        }
    }
}

// Only generated identifiers carry stylesheet provenance. Ordinary tokens
// (including strings with the same spelling) do not keep a module alive.
fn uses_style(value: &wake_css_in_js::StaticValue, css: &str) -> bool {
    use wake_css_in_js::StaticValue::*;
    match value {
        Keyframes(name) | Class(name) => css.contains(name),
        Variable { key, .. } => css.contains(key),
        Obj(values) => values.iter().any(|(_, v)| uses_style(v, css)),
        Arr(values) => values.iter().any(|v| uses_style(v, css)),
        Frozen(v) | Checked(v) => uses_style(v, css),
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use wake_ecma_ast::SourceType;

    fn bundle(source: &str) -> CssOutput {
        let interner = Interner::new();
        let parsed = wake_ecma_parser::parse(source, &interner, SourceType::Module);
        assert!(!parsed.has_errors());
        parsed.module.with_ast(|program| {
            CssInJs::Bundle {
                seed: "view.js",
                imported: &Scope::default(),
                observed: None,
                paths: None,
            }
            .transform(program, &interner)
        })
    }

    #[test]
    fn bundle_preserves_removes_or_replaces_the_style_slot() {
        let runtime = bundle(
            "import { createVar } from '@crab-dev/css'; export const accent = createVar('accent');",
        );
        assert!(runtime.diagnostics.is_empty());
        assert_eq!(runtime.style, None);

        let empty = bundle("import { globalStyle } from '@crab-dev/css'; globalStyle``;");
        assert!(empty.diagnostics.is_empty());
        assert_eq!(empty.style.as_deref(), Some(""));

        let styled =
            bundle("import { css } from '@crab-dev/css'; export const box = css`color: red;`;");
        assert!(styled.diagnostics.is_empty());
        let (_, class) = styled.edits.expression_replacements().next().unwrap();
        assert!(styled.style.unwrap().contains(class.trim_matches('"')));
    }
}
