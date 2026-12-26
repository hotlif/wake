//! Compile supported math and colour expressions into typed operands. Only
//! element-dependent measurements and computed variable values are read in JS.
use super::*;
use serde_json::{Value, json};

// A sum contains products; each product is evaluated left-to-right.
// Keep wide expressions flat to bound recursion for generated stylesheets.
fn expression(nodes: &[&CssSyntaxNode]) -> Option<Value> {
    if let [one] = nodes {
        return operand(one);
    }
    if nodes.len().is_multiple_of(2) {
        return None;
    }
    let mut sum = vec![json!("sum")];
    let mut product = vec![json!("product"), operand(nodes[0])?];
    for pair in nodes[1..].as_chunks::<2>().0 {
        let Kind::Delim(op @ ('+' | '-' | '*' | '/')) = pair[0].kind else {
            return None;
        };
        if matches!(op, '+' | '-') {
            sum.push(Value::Array(product));
            sum.push(json!(op));
            product = vec![json!("product")];
        } else {
            product.push(json!(op));
        }
        product.push(operand(pair[1])?);
    }
    sum.push(Value::Array(product));
    Some(Value::Array(sum))
}

fn operand(n: &CssSyntaxNode) -> Option<Value> {
    match &n.kind {
        Kind::Dimension { value, unit } if value.is_finite() => {
            Some(json!(["length", value, unit.to_ascii_lowercase()]))
        }
        Kind::Percentage(value) => Some(json!(["length", value * 100.0, "%"])),
        Kind::Number(value) => Some(json!(["length", value, ""])),
        Kind::Function(name) if name.eq_ignore_ascii_case("var") => {
            let parts = significant(&n.children);
            let (key, tail) = parts.split_first()?;
            let Kind::Ident(name) = &key.kind else {
                return None;
            };
            if !name.starts_with("--") {
                return None;
            }
            match tail {
                [] => Some(json!(["var", name])),
                [comma, rest @ ..] if matches!(comma.kind, Kind::Comma) => {
                    Some(json!(["var", name, expression(rest)?]))
                }
                _ => None,
            }
        }
        Kind::Block(wake_css::syntax::CssBlockKind::Parenthesis) => {
            expression(&significant(&n.children))
        }
        Kind::Function(name) if name.eq_ignore_ascii_case("calc") => {
            expression(&significant(&n.children))
        }
        Kind::Function(name) => {
            let op = name.to_ascii_lowercase();
            if !matches!(op.as_str(), "min" | "max" | "clamp") {
                return None;
            }
            let mut args = vec![json!(op)];
            for part in n.children.split(|p| matches!(p.kind, Kind::Comma)) {
                let nodes = significant(part);
                args.push(expression(&nodes)?);
            }
            (op != "clamp" || args.len() == 4).then_some(Value::Array(args))
        }
        _ => None,
    }
}

fn significant(nodes: &[CssSyntaxNode]) -> Vec<&CssSyntaxNode> {
    nodes.iter().filter(|n| !n.is_trivia()).collect()
}

fn color(n: &CssSyntaxNode, name: &str) -> Option<Value> {
    let parts = significant(&n.children);
    if !parts
        .iter()
        .any(|p| matches!(&p.kind,Kind::Function(k) if k.eq_ignore_ascii_case("var")))
    {
        return None;
    }
    if name == "oklch" && parts.len() == 3 {
        return Some(json!([
            name,
            operand(parts[0])?,
            operand(parts[1])?,
            operand(parts[2])?
        ]));
    }
    if name == "color-mix"
        && let [intro, space, c1, a, c2, b] = parts.as_slice()
        && matches!(&intro.kind,Kind::Ident(v) if v.eq_ignore_ascii_case("in"))
        && matches!(&space.kind,Kind::Ident(v) if v.eq_ignore_ascii_case("srgb"))
        && matches!(c1.kind, Kind::Comma)
        && matches!(c2.kind, Kind::Comma)
    {
        let channel = |node: &CssSyntaxNode| match &node.kind {
            Kind::Ident(keyword) => Some(json!(["color", keyword])),
            Kind::Hash(hex) | Kind::IdHash(hex) => Some(json!(["color", format!("#{hex}")])),
            Kind::Function(f) if f.eq_ignore_ascii_case("var") => operand(node),
            _ => None,
        };
        return Some(json!([name, channel(a)?, channel(b)?]));
    }
    None
}

impl Changes {
    pub(super) fn dynamic(
        &mut self,
        plan: CssPolyfills,
        css: &str,
        selector: &str,
        property: &str,
        n: &CssSyntaxNode,
    ) -> bool {
        let (kind, expr) = match &n.kind {
            Kind::Function(f)
                if plan.math
                    && matches!(f.to_ascii_lowercase().as_str(), "min" | "max" | "clamp") =>
            {
                ("math", operand(n))
            }
            Kind::Function(f)
                if f.eq_ignore_ascii_case("calc")
                    || (!plan.math
                        && matches!(f.to_ascii_lowercase().as_str(), "min" | "max" | "clamp")) =>
            {
                for child in &n.children {
                    if !self.dynamic(plan, css, selector, property, child) && plan.viewport {
                        self.value(child);
                    }
                }
                return true;
            }
            Kind::Function(f)
                if plan.colors
                    && (f.eq_ignore_ascii_case("oklch") || f.eq_ignore_ascii_case("color-mix")) =>
            {
                ("colors", color(n, &f.to_ascii_lowercase()))
            }
            Kind::Dimension { unit, .. }
                if (plan.container
                    && matches!(
                        unit.as_str(),
                        "cqw" | "cqh" | "cqi" | "cqb" | "cqmin" | "cqmax"
                    ))
                    || (plan.lh && matches!(unit.as_str(), "lh" | "rlh")) =>
            {
                ("math", operand(n))
            }
            _ => return false,
        };
        let Some(expr) = expr else { return false };
        if selector.is_empty() || property.starts_with("--") {
            return false;
        }
        let from = n.span.lo as usize;
        let to = n.span.hi as usize;
        let value = &css[from..to];
        let key = format!(
            "--wake-{kind}-{:016x}",
            xxh3_64(format!("{selector}\0{property}\0{value}").as_bytes())
        );
        let call = argument(json!([key, selector, property, expr]));
        if kind == "math" {
            self.math_tests.insert(match expr[0].as_str() {
                Some("length") => match expr[2].as_str() {
                    Some("lh") => "'width','1lh'",
                    Some("rlh") => "'width','1rlh'",
                    _ => "'width','1cqw'",
                },
                Some("clamp") => "'width','clamp(1px,2px,3px)'",
                _ => "'width','min(1px,2px)'",
            });
            self.math.insert(call);
        } else {
            self.color_tests.insert(if expr[0] == "oklch" {
                "'color','oklch(50% 0 0)'"
            } else {
                "'color','color-mix(in srgb,red,blue)'"
            });
            self.colors.insert(call);
        }
        self.edits.push((from, to, format!("var({key}, {value})")));
        true
    }
}
