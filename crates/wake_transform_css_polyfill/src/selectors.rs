use super::*;
use serde_json::{Value, json};

// Relative selectors are split on top-level commas only. Quoted attribute
// content and commas inside nested functions remain part of their tokens.
fn relative(css: &str, nodes: &[CssSyntaxNode]) -> Option<Value> {
    let mut list = Vec::new();
    for segment in nodes.split(|n| matches!(n.kind, Kind::Comma)) {
        // Encode combinator/compound pairs. A whitespace inside a function
        // or an attribute selector belongs to that token, not to this chain.
        let mut chain = Vec::new();
        let mut rest = segment;
        loop {
            let pos = rest.iter().position(|n| !n.is_trivia())?;
            rest = &rest[pos..];
            let relation = if let Kind::Delim(c @ ('>' | '+' | '~')) = rest[0].kind {
                rest = &rest[1..];
                rest = &rest[rest.iter().position(|n| !n.is_trivia())?..];
                c
            } else {
                ' '
            };
            let end = rest
                .iter()
                .position(|n| matches!(n.kind, Kind::Whitespace | Kind::Delim('>' | '+' | '~')))
                .unwrap_or(rest.len());
            if end == 0 {
                return None;
            }
            chain.push(json!(relation));
            chain.push(json!(
                &css[rest[0].span.lo as usize..rest[end - 1].span.hi as usize]
            ));
            rest = &rest[end..];
            if rest.iter().all(|n| n.is_trivia()) {
                break;
            }
        }
        list.push(Value::Array(chain));
    }
    Some(Value::Array(list))
}

fn predicate(plan: CssPolyfills, css: &str, node: &CssSyntaxNode) -> Option<(&'static str, Value)> {
    let Kind::Function(name) = &node.kind else {
        return None;
    };
    let inner = node.content_span();
    let text = &css[inner.lo as usize..inner.hi as usize];
    match name.to_ascii_lowercase().as_str() {
        "has" if plan.has => Some(("has", relative(css, &node.children)?)),
        "not" if plan.has => {
            let children = node
                .children
                .iter()
                .filter(|n| !n.is_trivia())
                .collect::<Vec<_>>();
            let [colon, func] = children.as_slice() else {
                return None;
            };
            if matches!(colon.kind, Kind::Colon)
                && matches!(&func.kind,Kind::Function(f) if f.eq_ignore_ascii_case("has"))
            {
                Some(("without", relative(css, &func.children)?))
            } else {
                None
            }
        }
        "where" if plan.where_selector => Some(("where", json!(text))),
        "nth-child" | "nth-last-child" if plan.nth => {
            let of = node
                .children
                .iter()
                .find(|n| matches!(&n.kind,Kind::Ident(id) if id.eq_ignore_ascii_case("of")))?;
            let formula = css[inner.lo as usize..of.span.lo as usize]
                .replace(char::is_whitespace, "")
                .to_ascii_lowercase();
            let (a, b) = match formula.as_str() {
                "odd" => (2, 1),
                "even" => (2, 0),
                other => {
                    if let Some((a, b)) = other.split_once('n') {
                        (
                            match a {
                                "" | "+" => 1,
                                "-" => -1,
                                _ => a.parse::<i32>().ok()?,
                            },
                            if b.is_empty() {
                                0
                            } else {
                                b.parse::<i32>().ok()?
                            },
                        )
                    } else {
                        (0, other.parse::<i32>().ok()?)
                    }
                }
            };
            let filter = css[of.span.hi as usize..inner.hi as usize].trim();
            Some((
                "nth",
                json!([a, b, filter, name.eq_ignore_ascii_case("nth-last-child")]),
            ))
        }
        _ => None,
    }
}

type SelectorRule = (&'static str, String);
pub(super) fn fallback_selector(
    plan: CssPolyfills,
    css: &str,
    nodes: &[CssSyntaxNode],
    end: usize,
) -> Option<(String, Vec<SelectorRule>)> {
    let mut rules = vec![];
    let mut edits = vec![];
    for pair in nodes.windows(2) {
        let [colon, function] = pair else { continue };
        if !matches!(colon.kind, Kind::Colon) {
            continue;
        }
        let Some((mode, args)) = predicate(plan, css, function) else {
            continue;
        };
        let key = format!(
            "data-wake-{mode}-{:016x}",
            xxh3_64(args.to_string().as_bytes())
        );
        rules.push((mode, argument(json!([key, mode, args]))));
        edits.push((
            colon.span.lo as usize,
            function.span.hi as usize,
            format!("[{key}]"),
        ));
    }
    if edits.is_empty() {
        return None;
    }
    Some((
        render(css, nodes.first()?.span.lo as usize, end, &edits),
        rules,
    ))
}
