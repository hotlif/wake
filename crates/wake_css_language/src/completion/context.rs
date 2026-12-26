use super::*;

pub(super) enum Role<'a> {
    Property {
        colon: bool,
    },
    Value {
        name: &'a str,
        function: Option<&'a str>,
        argument: usize,
    },
    CustomProperty,
    Pseudo,
    AtRule,
    Media(Option<&'a str>),
    Priority,
    Frame,
}

pub(super) struct Context<'a> {
    pub role: Role<'a>,
    pub prefix: &'a str,
    pub replace: Span,
    pub has_parens: bool,
}

// Keep the active statement and its innermost function. Only descend into
// blocks containing the cursor, including unterminated blocks while typing.
fn statement(mut nodes: &[CssSyntaxNode], pos: u32) -> (&[CssSyntaxNode], bool) {
    let mut nested = false;
    loop {
        let mut start = 0;
        let mut block = None;
        for (i, node) in nodes.iter().enumerate() {
            if node.span.lo >= pos {
                break;
            }
            if node.block_kind() == Some(CssBlockKind::Curly) {
                if node.content_span().contains_offset(pos) || node.content_span().hi == pos {
                    block = Some(&node.children[..]);
                    break;
                }
                start = i + 1;
            } else if node.kind == CssSyntaxKind::Semicolon {
                start = i + 1;
            }
        }
        if let Some(inner) = block {
            nodes = inner;
            nested = true;
        } else {
            return (&nodes[start..], nested);
        }
    }
}

impl<'a> Context<'a> {
    pub(super) fn at(
        doc: &'a VirtualCssDocument,
        tree: &'a CssSyntaxTree,
        pos: u32,
    ) -> Option<Self> {
        if font_feature_rule_at(&tree.items, Span::at(pos)).is_some() {
            return None;
        }
        let (statement, nested) = statement(&tree.nodes, pos);
        let mut nodes = statement;
        let mut function = None;
        let mut argument = 0;
        while let Some(block) = nodes.iter().find(|n| {
            n.block_kind().is_some() && n.head_span.hi <= pos && pos <= n.content_span().hi
        }) {
            if let CssSyntaxKind::Function(name) = &block.kind {
                if name.eq_ignore_ascii_case("url") {
                    return None;
                }
                function = Some(name.as_str());
                argument = block
                    .children
                    .iter()
                    .take_while(|n| n.span.lo < pos)
                    .filter(|n| n.kind == CssSyntaxKind::Comma)
                    .count();
            }
            nodes = &block.children;
        }
        let text = &doc.text;
        let previous = nodes.iter().find(|n| n.span.lo < pos && pos <= n.span.hi);
        let word = nodes
            .iter()
            .find(|n| {
                n.span.lo == pos
                    && matches!(n.kind, CssSyntaxKind::Ident(_) | CssSyntaxKind::Function(_))
            })
            .or(previous);
        let mut span = Span::at(pos);
        let mut has_parens = false;
        if let Some(node) = word {
            match &node.kind {
                CssSyntaxKind::Comment
                | CssSyntaxKind::QuotedString(_)
                | CssSyntaxKind::Url(_)
                | CssSyntaxKind::BadString
                | CssSyntaxKind::BadUrl
                | CssSyntaxKind::Hash(_)
                | CssSyntaxKind::IdHash(_)
                | CssSyntaxKind::Delim('#') => return None,
                CssSyntaxKind::Ident(_)
                | CssSyntaxKind::AtKeyword(_)
                | CssSyntaxKind::Number(_)
                | CssSyntaxKind::Dimension { .. }
                | CssSyntaxKind::Percentage(_)
                | CssSyntaxKind::Delim('@' | '-') => span = node.span,
                CssSyntaxKind::Function(_) if pos < node.head_span.hi => {
                    span = Span::new(node.span.lo, node.head_span.hi - 1);
                    has_parens = true;
                }
                _ => {}
            }
        }
        let supports = statement
            .iter()
            .find(|n| !n.is_trivia())
            .is_some_and(|n| matches!(&n.kind,CssSyntaxKind::AtKeyword(name) if name=="supports"));
        let mut significant = if supports { nodes } else { statement }
            .iter()
            .filter(|n| !n.is_trivia());
        let first = significant.next();
        let second = significant.next();
        let mut declaration = None;
        if let (Some(name), Some(colon)) = (first, second)
            && let CssSyntaxKind::Ident(id) = &name.kind
            && colon.kind == CssSyntaxKind::Colon
            && colon.span.hi <= pos
            && (id.starts_with("--")
                || facts::property(id).is_some()
                || tree.declaration_at(name.span.lo).is_some())
        {
            declaration = Some(id.as_str());
        }
        let at_rule = matches!(
            word.map(|n| &n.kind),
            Some(CssSyntaxKind::AtKeyword(_) | CssSyntaxKind::Delim('@'))
        );
        let media = first.is_some_and(|n| matches!(&n.kind, CssSyntaxKind::AtKeyword(name) if matches!(name.as_str(), "media" | "container")));
        let role = if at_rule {
            Role::AtRule
        } else if function.is_some_and(|n| n.eq_ignore_ascii_case("var")) && argument == 0 {
            Role::CustomProperty
        } else if let Some(name) = declaration {
            let previous = nodes
                .iter()
                .rev()
                .find(|n| n.span.hi <= span.lo && !n.is_trivia());
            if previous.is_some_and(|n| n.kind == CssSyntaxKind::Delim('!')) {
                Role::Priority
            } else {
                Role::Value {
                    name,
                    function,
                    argument,
                }
            }
        } else if media {
            let mut query = nodes.iter().filter(|n| !n.is_trivia());
            let feature = match (query.next(), query.next()) {
                (
                    Some(CssSyntaxNode {
                        kind: CssSyntaxKind::Ident(name),
                        ..
                    }),
                    Some(colon),
                ) if colon.kind == CssSyntaxKind::Colon && colon.span.hi <= pos => {
                    Some(name.as_str())
                }
                _ => None,
            };
            Role::Media(feature)
        } else {
            // Include existing colons in the replacement, even when the user
            // has already typed both colons of a pseudo-element.
            for n in nodes.iter().rev().filter(|n| n.span.hi <= pos) {
                if n.span.hi > span.lo {
                    continue;
                }
                if n.kind != CssSyntaxKind::Colon || n.span.hi != span.lo {
                    break;
                }
                span.lo = n.span.lo;
            }
            if span.slice(text).starts_with(':') {
                Role::Pseudo
            } else if !nested && doc.kind == CssTemplateKind::Keyframes {
                Role::Frame
            } else {
                let selector = first.is_some_and(|n| {
                    n.span.lo < pos
                        && !matches!(n.kind, CssSyntaxKind::Ident(_) | CssSyntaxKind::Delim('-'))
                });
                if selector || (!nested && !supports && doc.kind == CssTemplateKind::GlobalStyle) {
                    return None;
                }
                Role::Property {
                    colon: second.is_some_and(|n| n.kind == CssSyntaxKind::Colon),
                }
            }
        };
        Some(Self {
            role,
            prefix: text.get(span.lo as usize..pos as usize)?,
            replace: doc.virtual_to_host_span(span)?,
            has_parens,
        })
    }
}
