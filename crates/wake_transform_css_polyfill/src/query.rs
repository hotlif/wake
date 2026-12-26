//! Parse the size-query grammar once. Runtime code evaluates only typed
//! comparisons against the nearest container eligible for every queried axis.
use super::*;
use serde_json::{Value, json};
use wake_css::syntax::CssBlockKind;

fn ident(node: &CssSyntaxNode) -> Option<&str> {
    match &node.kind {
        Kind::Ident(s) => Some(s),
        _ => None,
    }
}
fn comparison(axis: &str, op: &str, value: &CssSyntaxNode) -> Option<Value> {
    let (n, unit) = match &value.kind {
        Kind::Dimension { value, unit } if value.is_finite() => (*value, unit.to_ascii_lowercase()),
        Kind::Number(0.) => (0., "px".into()),
        _ => return None,
    };
    if !matches!(unit.as_str(), "px" | "em" | "rem" | "vw" | "vh") {
        return None;
    }
    Some(json!([axis, op, n, unit]))
}
fn operator(nodes: &[&CssSyntaxNode]) -> Option<&'static str> {
    match nodes {
        [one] => match one.kind {
            Kind::Delim('>') => Some(">"),
            Kind::Delim('<') => Some("<"),
            Kind::Delim('=') => Some("="),
            _ => None,
        },
        [one, eq] if matches!(eq.kind, Kind::Delim('=')) && one.span.hi == eq.span.lo => {
            match one.kind {
                Kind::Delim('>') => Some(">="),
                Kind::Delim('<') => Some("<="),
                _ => None,
            }
        }
        _ => None,
    }
}
fn size(parts: &[&CssSyntaxNode]) -> Option<Value> {
    let i = parts.iter().position(|n| ident(n).is_some())?;
    let name = ident(parts[i])?.to_ascii_lowercase();
    let (axis, prefix) = if let Some(s) = name.strip_prefix("min-") {
        (s, ">=")
    } else if let Some(s) = name.strip_prefix("max-") {
        (s, "<=")
    } else {
        (name.as_str(), "=")
    };
    if axis == "orientation"
        && prefix == "="
        && let [_, colon, value] = parts
        && matches!(colon.kind, Kind::Colon)
    {
        let op = match ident(value)?.to_ascii_lowercase().as_str() {
            "landscape" => ">",
            "portrait" => "<=",
            _ => return None,
        };
        return Some(json!(["ratio", op, 1, 1]));
    }
    if axis == "aspect-ratio" && i == 0 && parts.len() >= 3 {
        let number = |n: &CssSyntaxNode| match n.kind {
            Kind::Number(value) if value.is_finite() && value >= 0. => Some(value),
            _ => None,
        };
        let (start, num, den) = match parts {
            [.., a, slash, b] if matches!(slash.kind, Kind::Delim('/')) => {
                (parts.len() - 3, number(a)?, number(b)?)
            }
            [.., n] => (parts.len() - 1, number(n)?, 1.),
            _ => return None,
        };
        if den == 0. || start < 2 {
            return None;
        }
        let op = if start == 2 && matches!(parts[1].kind, Kind::Colon) {
            prefix
        } else if prefix == "=" {
            operator(&parts[1..start])?
        } else {
            return None;
        };
        return Some(json!(["ratio", op, num, den]));
    }
    if !matches!(axis, "width" | "height" | "inline-size" | "block-size") {
        return None;
    }
    if let [_, colon, value] = parts
        && matches!(colon.kind, Kind::Colon)
        && i == 0
    {
        return comparison(axis, prefix, value);
    }
    if prefix != "=" {
        return None;
    }
    let (left, right) = (&parts[..i], &parts[i + 1..]);
    if left.is_empty() && right.is_empty() {
        return Some(json!([axis, ">", 0, "px"]));
    }
    let mut conditions = Vec::new();
    let mut direction = None;
    for (side, reverse) in [(left, true), (right, false)] {
        if side.is_empty() {
            continue;
        }
        let (value, ops) = if reverse {
            side.split_first()?
        } else {
            side.split_last()?
        };
        let op = operator(ops)?;
        if let Some(previous) = direction
            && (op.starts_with('=') || previous != op.as_bytes()[0])
        {
            return None;
        }
        direction = Some(op.as_bytes()[0]);
        let normalized = if reverse {
            match op {
                "<" => ">",
                "<=" => ">=",
                ">" => "<",
                ">=" => "<=",
                _ => "=",
            }
        } else {
            op
        };
        conditions.push(comparison(axis, normalized, value)?);
    }
    if conditions.len() == 1 {
        conditions.pop()
    } else {
        Some(json!(["and", conditions]))
    }
}
fn condition(nodes: &[&CssSyntaxNode], depth: usize) -> Option<Value> {
    if depth > 32 {
        return None;
    }
    let atom = |node: &CssSyntaxNode| {
        if !matches!(node.kind, Kind::Block(CssBlockKind::Parenthesis)) {
            return None;
        }
        let parts = node
            .children
            .iter()
            .filter(|n| !n.is_trivia())
            .collect::<Vec<_>>();
        if parts.iter().any(|n| matches!(n.kind, Kind::Block(_))) {
            condition(&parts, depth + 1)
        } else {
            size(&parts)
        }
    };
    match nodes {
        [n] => atom(n),
        [neg, n] if ident(neg)?.eq_ignore_ascii_case("not") => Some(json!(["not", atom(n)?])),
        [first, op, rest @ ..] if rest.len() % 2 == 1 => {
            let op = ident(op)?.to_ascii_lowercase();
            if !matches!(op.as_str(), "and" | "or") {
                return None;
            }
            let mut terms = vec![atom(first)?];
            for pair in nodes[1..].as_chunks::<2>().0 {
                if !ident(pair[0])?.eq_ignore_ascii_case(&op) {
                    return None;
                }
                terms.push(atom(pair[1])?);
            }
            Some(json!([op, terms]))
        }
        _ => None,
    }
}
pub(super) fn parse(head: &[&CssSyntaxNode]) -> Option<Value> {
    let mut parts = head.get(1..)?;
    let mut name = "";
    if let Some(s) = ident(parts.first()?)
        && !s.eq_ignore_ascii_case("not")
    {
        name = s;
        parts = &parts[1..];
    }
    Some(json!([name, condition(parts, 0)?]))
}
