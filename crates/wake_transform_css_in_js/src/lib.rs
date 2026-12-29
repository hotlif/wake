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
        CssOutput {
            edits,
            style: publish.then_some(result.css),
            local_classes: result.local_classes,
            diagnostics: result.diagnostics,
        }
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
