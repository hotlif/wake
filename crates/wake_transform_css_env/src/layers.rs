//! A local fallback for flat, named author layers. Keep native rules for
//! capable engines. Do not guess the ordering of nested or imported layers.
use std::collections::HashMap;
use wake_css::syntax::{
    CssSyntaxItem as Item, CssSyntaxItemKind as Rule, CssSyntaxKind as Kind, CssSyntaxNode as Node,
};

#[derive(Default)]
struct Layer {
    normal: String,
    important: String,
}

fn collect(src: &str, nodes: &[Node], item: &Item, layer: &mut Layer) -> Option<()> {
    if !matches!(item.kind, Rule::QualifiedRule) {
        return None;
    }
    let block = item.block(nodes)?;
    let selector = &src[item.span.lo as usize..block.span.lo as usize];
    let mut opened = [false; 2];
    for child in &item.children {
        let Rule::Declaration(_) = child.kind else {
            return None;
        };
        let mut tokens = child
            .nodes(&block.children)
            .iter()
            .rev()
            .filter(|t| !t.is_trivia() && !matches!(t.kind, Kind::Semicolon));
        let important = matches!(tokens.next().map(|n|&n.kind),Some(Kind::Ident(s)) if s.eq_ignore_ascii_case("important"))
            && matches!(tokens.next().map(|n| &n.kind), Some(Kind::Delim('!')));
        let dest = if important {
            &mut layer.important
        } else {
            &mut layer.normal
        };
        if !opened[important as usize] {
            opened[important as usize] = true;
            dest.push_str(selector);
            dest.push('{');
        }
        dest.push_str(src[child.span.lo as usize..child.span.hi as usize].trim_end_matches(';'));
        dest.push(';');
    }
    if opened[0] {
        layer.normal.push('}');
    }
    if opened[1] {
        layer.important.push('}');
    }
    Some(())
}

pub(super) fn fallback(src: &str, nodes: &[Node], items: &[Item]) -> Option<(String, String)> {
    if !items
        .iter()
        .any(|i| matches!(&i.kind,Rule::AtRule{name} if name=="layer"))
    {
        return None;
    }
    let mut indices = HashMap::new();
    let mut layers = Vec::<Layer>::new();

    for item in items {
        if matches!(item.kind, Rule::QualifiedRule) {
            continue;
        }
        if !matches!(&item.kind,Rule::AtRule{name} if name=="layer") {
            return None;
        }
        let block = item.block(nodes);
        let mut head = item
            .nodes(nodes)
            .iter()
            .filter(|t| !t.is_trivia() && !matches!(t.kind, Kind::Semicolon))
            .skip(1)
            .peekable();
        let mut index = None;
        while let Some(token) = head.next() {
            let Kind::Ident(name) = &token.kind else {
                return None;
            };
            let id = *indices.entry(name.as_str()).or_insert_with(|| {
                layers.push(Layer::default());
                layers.len() - 1
            });
            index = Some(id);
            if head.peek().is_some()
                && (block.is_some()
                    || !matches!(head.next()?.kind, Kind::Comma)
                    || head.peek().is_none())
            {
                return None;
            }
        }
        if let Some(block) = block {
            let id = index.unwrap_or_else(|| {
                layers.push(Layer::default());
                layers.len() - 1
            });
            for child in &item.children {
                collect(src, &block.children, child, &mut layers[id])?;
            }
        }
    }
    if layers.is_empty() {
        return None;
    }
    let mut out = String::from("@supports not (color:revert-layer){");
    for layer in &layers {
        out.push_str(&layer.normal);
    }
    out.push('}');
    // Important layer order is reversed. Place this group after unlayered rules.
    let mut important = String::new();
    for layer in layers.iter().rev() {
        important.push_str(&layer.important);
    }
    Some((out, important))
}
