//! Stateless dispatch for a single parsed module. Each pass receives its
//! phase-specific inputs by borrowing them in the transform itself.
//! The compiler owns validation and the bundler owns asset publication.

use wake_common::{Interner, Span};
use wake_ecma_ast::Program;

/// A syntax transform consumes a complete construct in the current arena.
/// The output may borrow that arena. No module reparse or dynamic dispatch.
pub trait SyntaxTransform<Input> {
    type Output;
    fn lower(self, input: Input) -> Self::Output;
}

/// Use the interner paired with this program. An output may borrow the
/// parser arena, so a lowering plan cannot outlive its module.
pub trait Transform {
    type Output<'ast>;

    fn transform<'ast>(&self, program: &Program<'ast>, interner: &Interner) -> Self::Output<'ast>;
}

#[derive(Clone, Debug, Hash, PartialEq, Eq)]
struct ExpressionReplacement {
    target: Span,
    source: String,
}

/// Owned structural edits produced by an upper-layer transform such as CSS-in-JS.
///
/// Replacement strings are parsed with the backend's own interner before they enter the optimizer;
/// callers cannot manufacture a lower-layer `TrustedExpression`.
#[derive(Clone, Debug, Default, Hash, PartialEq, Eq)]
pub struct TransformEdits {
    expression_replacements: Vec<ExpressionReplacement>,
    statement_removals: Vec<Span>,
    binding_removals: Vec<Span>,
}

impl TransformEdits {
    pub fn replace_expression(&mut self, target: Span, source: impl Into<String>) {
        self.expression_replacements.push(ExpressionReplacement {
            target,
            source: source.into(),
        });
        self.expression_replacements.sort_unstable_by(|a, b| {
            (a.target.lo, a.target.hi, &a.source).cmp(&(b.target.lo, b.target.hi, &b.source))
        });
    }

    pub fn remove_statement(&mut self, target: Span) {
        insert_span(&mut self.statement_removals, target);
    }

    pub fn remove_binding(&mut self, target: Span) {
        insert_span(&mut self.binding_removals, target);
    }

    pub fn expression_replacements(&self) -> impl Iterator<Item = (Span, &str)> {
        self.expression_replacements
            .iter()
            .map(|edit| (edit.target, edit.source.as_str()))
    }

    pub fn statement_removals(&self) -> &[Span] {
        &self.statement_removals
    }

    pub fn binding_removals(&self) -> &[Span] {
        &self.binding_removals
    }

    pub fn is_empty(&self) -> bool {
        self.expression_replacements.is_empty()
            && self.statement_removals.is_empty()
            && self.binding_removals.is_empty()
    }
}

fn insert_span(spans: &mut Vec<Span>, target: Span) {
    if spans
        .iter()
        .any(|span| span.lo == target.lo && span.hi == target.hi)
    {
        return;
    }
    spans.push(target);
    spans.sort_unstable_by_key(|span| (span.lo, span.hi));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn edit_identity_is_independent_of_visit_order_and_repeated_removals() {
        let first = Span::new(3, 6);
        let second = Span::new(10, 12);
        let build = |order: [Span; 2]| {
            let mut edits = TransformEdits::default();
            for span in order {
                edits.replace_expression(span, "true");
                edits.remove_statement(Span::new(span.lo + 20, span.hi + 20));
                edits.remove_binding(Span::new(span.lo + 40, span.hi + 40));
            }
            edits
        };
        let mut edits = build([second, first]);
        edits.remove_statement(Span::new(23, 26));
        edits.remove_binding(Span::new(43, 46));
        assert_eq!(edits, build([first, second]));
    }
}
