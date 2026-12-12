//! CSS nesting expansion driven by the shared `wake_css` concrete syntax tree.

use wake_common::Span;
use wake_css::syntax::{
    CssSyntaxContext, CssSyntaxItem, CssSyntaxItemKind, CssSyntaxKind, CssSyntaxNode, CssSyntaxTree,
};

pub fn flatten(parent: &str, body: &str) -> String {
    let context = if parent.is_empty() {
        CssSyntaxContext::Stylesheet
    } else {
        CssSyntaxContext::StyleBlock
    };
    let tree = CssSyntaxTree::parse_with_context(body, Span::new(0, body.len() as u32), context);
    flatten_tree(parent, body, &tree)
}

pub fn flatten_tree(parent: &str, body: &str, tree: &CssSyntaxTree) -> String {
    let defined = collect_keyframe_names(body, &tree.nodes, &tree.items);
    let suffix = keyframe_suffix(parent);
    let ctx = KeyframeCtx {
        defined: &defined,
        suffix: &suffix,
    };
    let parents = selector_parts(parent);
    let mut out = String::new();
    flatten_items(&parents, body, &tree.nodes, &tree.items, &ctx, &mut out);
    out
}

struct KeyframeCtx<'a> {
    defined: &'a [String],
    suffix: &'a str,
}

fn keyframe_suffix(parent: &str) -> String {
    parent
        .chars()
        .filter(|character| character.is_ascii_alphanumeric() || matches!(character, '_' | '-'))
        .collect()
}

fn collect_keyframe_names(
    source: &str,
    nodes: &[CssSyntaxNode],
    items: &[CssSyntaxItem],
) -> Vec<String> {
    let mut names = Vec::new();
    collect_keyframes(source, nodes, items, &mut names);
    names
}

fn collect_keyframes(
    source: &str,
    nodes: &[CssSyntaxNode],
    items: &[CssSyntaxItem],
    names: &mut Vec<String>,
) {
    for item in items {
        if matches!(&item.kind, CssSyntaxItemKind::AtRule { name } if name.eq_ignore_ascii_case("keyframes"))
            && let Some((name, global, _)) = keyframe_name(source, item.nodes(nodes))
            && !global
            && !names.contains(&name)
        {
            names.push(name);
        }
        if let Some(block) = item.block(nodes) {
            collect_keyframes(source, &block.children, &item.children, names);
        }
    }
}

fn flatten_items(
    parents: &[String],
    source: &str,
    nodes: &[CssSyntaxNode],
    items: &[CssSyntaxItem],
    ctx: &KeyframeCtx<'_>,
    out: &mut String,
) {
    let mut declarations = String::new();
    for item in items {
        match &item.kind {
            CssSyntaxItemKind::Declaration(declaration) => {
                if !parents.is_empty() {
                    let declaration_nodes = item.nodes(nodes);
                    let span = nodes_span(declaration_nodes, declaration.span);
                    declarations.push_str(&scope_animation_declaration(
                        source,
                        declaration_nodes,
                        span,
                        ctx,
                    ));
                    declarations.push(';');
                }
            }
            CssSyntaxItemKind::AtRule { name } if item.block_index.is_none() => {
                flush_declarations(parents, &mut declarations, out);
                out.push_str(slice(source, item.span).trim());
            }
            CssSyntaxItemKind::AtRule { name } => {
                flush_declarations(parents, &mut declarations, out);
                let Some(block) = item.block(nodes) else {
                    continue;
                };
                let prelude_nodes = item.nodes(nodes);
                let prelude_span = nodes_span(prelude_nodes, item.span);
                if name.eq_ignore_ascii_case("scope") {
                    // Scope start/end selectors and the body have different nesting roots.
                    // Preserve their native context instead of hoisting the group like @media.
                    if !parents.is_empty() {
                        out.push_str(&parents.join(","));
                        out.push('{');
                    }
                    let mut edits = Vec::new();
                    collect_native_animation_edits(
                        source,
                        nodes,
                        std::slice::from_ref(item),
                        ctx,
                        &mut edits,
                    );
                    out.push_str(apply_edits(source, item.span, &edits).trim());
                    if !parents.is_empty() {
                        out.push('}');
                    }
                } else if is_conditional_at_rule(name) {
                    let mut inner = String::new();
                    flatten_items(
                        parents,
                        source,
                        &block.children,
                        &item.children,
                        ctx,
                        &mut inner,
                    );
                    if !inner.is_empty() {
                        out.push_str(slice(source, prelude_span).trim());
                        out.push('{');
                        out.push_str(&inner);
                        out.push('}');
                    }
                } else if name.eq_ignore_ascii_case("keyframes") {
                    out.push_str(&scope_keyframes_prelude(
                        source,
                        prelude_nodes,
                        prelude_span,
                        ctx,
                    ));
                    out.push('{');
                    out.push_str(slice(source, block.content_span()));
                    out.push('}');
                } else {
                    out.push_str(slice(source, prelude_span).trim());
                    out.push('{');
                    out.push_str(slice(source, block.content_span()));
                    out.push('}');
                }
            }
            CssSyntaxItemKind::QualifiedRule => {
                flush_declarations(parents, &mut declarations, out);
                let Some(block) = item.block(nodes) else {
                    continue;
                };
                let prelude_nodes = item.nodes(nodes);
                let prelude_span = nodes_span(prelude_nodes, item.span);
                if is_bare_global(prelude_nodes) {
                    flatten_items(&[], source, &block.children, &item.children, ctx, out);
                } else if !slice(source, prelude_span).trim().is_empty() {
                    let expanded = expand_selectors(parents, source, prelude_nodes, prelude_span);
                    flatten_items(&expanded, source, &block.children, &item.children, ctx, out);
                }
            }
            CssSyntaxItemKind::KeyframeRule => {}
            CssSyntaxItemKind::Raw => {
                let raw = slice(source, item.span).trim();
                if raw.is_empty() {
                    continue;
                }
                if parents.is_empty() {
                    flush_declarations(parents, &mut declarations, out);
                    out.push_str(raw);
                } else {
                    declarations.push_str(raw.trim_end_matches(';'));
                    declarations.push(';');
                }
            }
        }
    }
    flush_declarations(parents, &mut declarations, out);
}

fn flush_declarations(parents: &[String], declarations: &mut String, out: &mut String) {
    if !declarations.is_empty() && !parents.is_empty() {
        out.push_str(&parents.join(","));
        out.push('{');
        out.push_str(declarations);
        out.push('}');
    }
    declarations.clear();
}

fn nodes_span(nodes: &[CssSyntaxNode], fallback: Span) -> Span {
    nodes
        .first()
        .zip(nodes.last())
        .map_or(fallback, |(first, last)| {
            Span::new(first.span.lo, last.span.hi)
        })
}

fn is_conditional_at_rule(name: &str) -> bool {
    matches!(
        name.to_ascii_lowercase().as_str(),
        "media" | "supports" | "container" | "layer" | "starting-style" | "document"
    )
}

fn collect_native_animation_edits(
    source: &str,
    nodes: &[CssSyntaxNode],
    items: &[CssSyntaxItem],
    ctx: &KeyframeCtx<'_>,
    edits: &mut Vec<(Span, String)>,
) {
    for item in items {
        let item_nodes = item.nodes(nodes);
        let span = nodes_span(item_nodes, item.span);
        let replacement = match &item.kind {
            CssSyntaxItemKind::Declaration(_) => {
                Some(scope_animation_declaration(source, item_nodes, span, ctx))
            }
            CssSyntaxItemKind::AtRule { name } if name.eq_ignore_ascii_case("keyframes") => {
                Some(scope_keyframes_prelude(source, item_nodes, span, ctx))
            }
            _ => None,
        };
        if let Some(replacement) = replacement
            && replacement != slice(source, span).trim()
        {
            edits.push((span, replacement));
        }
        if let Some(block) = item.block(nodes) {
            collect_native_animation_edits(source, &block.children, &item.children, ctx, edits);
        }
    }
}

fn keyframe_name(source: &str, nodes: &[CssSyntaxNode]) -> Option<(String, bool, Span)> {
    let at = nodes.iter().position(|node| {
        matches!(&node.kind, CssSyntaxKind::AtKeyword(name) if name.eq_ignore_ascii_case("keyframes"))
    })?;
    let significant = significant_indices(nodes, at + 1);
    let first = *significant.first()?;
    if matches!(nodes[first].kind, CssSyntaxKind::Colon)
        && let Some(second) = significant.get(1).copied()
        && let CssSyntaxKind::Function(name) = &nodes[second].kind
        && name.eq_ignore_ascii_case("global")
    {
        let function = &nodes[second];
        return Some((
            slice(source, function.content_span()).trim().to_string(),
            true,
            Span::new(nodes[first].span.lo, function.span.hi),
        ));
    }
    let node = &nodes[first];
    if let CssSyntaxKind::Ident(name) = &node.kind {
        Some((name.clone(), false, node.span))
    } else {
        None
    }
}

fn scope_keyframes_prelude(
    source: &str,
    nodes: &[CssSyntaxNode],
    span: Span,
    ctx: &KeyframeCtx<'_>,
) -> String {
    let Some((name, global, name_span)) = keyframe_name(source, nodes) else {
        return slice(source, span).trim().to_string();
    };
    let replacement = if global || ctx.suffix.is_empty() {
        name
    } else {
        format!("{name}-{}", ctx.suffix)
    };
    apply_edits(source, span, &[(name_span, replacement)])
        .trim()
        .to_string()
}

fn scope_animation_declaration(
    source: &str,
    nodes: &[CssSyntaxNode],
    span: Span,
    ctx: &KeyframeCtx<'_>,
) -> String {
    let significant = significant_indices(nodes, 0);
    let Some(first) = significant.first().copied() else {
        return slice(source, span).trim().to_string();
    };
    let CssSyntaxKind::Ident(property) = &nodes[first].kind else {
        return slice(source, span).trim().to_string();
    };
    let property = property.trim_start_matches('-').to_ascii_lowercase();
    let property = ["webkit-", "moz-", "ms-", "o-"]
        .iter()
        .find_map(|prefix| property.strip_prefix(prefix))
        .unwrap_or(&property);
    if !matches!(property, "animation" | "animation-name") {
        return slice(source, span).trim().to_string();
    }
    let Some(colon) = significant
        .iter()
        .copied()
        .find(|index| matches!(nodes[*index].kind, CssSyntaxKind::Colon))
    else {
        return slice(source, span).trim().to_string();
    };

    let mut edits = Vec::new();
    collect_animation_edits(source, &nodes[colon + 1..], ctx, &mut edits);
    apply_edits(source, span, &edits).trim().to_string()
}

fn collect_animation_edits(
    source: &str,
    nodes: &[CssSyntaxNode],
    ctx: &KeyframeCtx<'_>,
    edits: &mut Vec<(Span, String)>,
) {
    let significant = significant_indices(nodes, 0);
    let mut skip = None;
    for (position, index) in significant.iter().copied().enumerate() {
        if skip == Some(index) {
            continue;
        }
        let node = &nodes[index];
        if matches!(node.kind, CssSyntaxKind::Colon)
            && let Some(next) = significant.get(position + 1).copied()
            && let CssSyntaxKind::Function(name) = &nodes[next].kind
            && name.eq_ignore_ascii_case("global")
        {
            let function = &nodes[next];
            edits.push((
                Span::new(node.span.lo, function.span.hi),
                slice(source, function.content_span()).trim().to_string(),
            ));
            skip = Some(next);
            continue;
        }
        if let CssSyntaxKind::Ident(name) = &node.kind
            && ctx.defined.iter().any(|defined| defined == name)
            && !ctx.suffix.is_empty()
        {
            edits.push((node.span, format!("{name}-{}", ctx.suffix)));
        }
        if !matches!(&node.kind, CssSyntaxKind::Function(name) if name.eq_ignore_ascii_case("global"))
        {
            collect_animation_edits(source, &node.children, ctx, edits);
        }
    }
}

fn selector_parts(selector: &str) -> Vec<String> {
    let tree = CssSyntaxTree::parse_with_context(
        selector,
        Span::new(0, selector.len() as u32),
        CssSyntaxContext::ComponentValues,
    );
    selector_parts_from_nodes(&tree.nodes, Span::new(0, selector.len() as u32))
        .into_iter()
        .map(|(span, _)| slice(selector, span).trim().to_string())
        .filter(|part| !part.is_empty())
        .collect()
}

fn expand_selectors(
    parents: &[String],
    source: &str,
    nodes: &[CssSyntaxNode],
    span: Span,
) -> Vec<String> {
    let mut expanded = Vec::new();
    for (part_span, part_nodes) in selector_parts_from_nodes(nodes, span) {
        let child = slice(source, part_span).trim();
        if child.is_empty() {
            continue;
        }
        if let Some(global) = extract_global(source, part_nodes, part_span) {
            expanded.push(global);
            continue;
        }

        let ampersands = delimiter_spans(part_nodes, '&');
        if parents.is_empty() {
            // A top-level & has native :scope semantics; it is not an empty selector.
            expanded.push(child.to_string());
        } else {
            let parent = nesting_selector(parents);
            if ampersands.is_empty() {
                expanded.push(format!("{parent} {child}"));
            } else {
                let edits = ampersands
                    .iter()
                    .copied()
                    .map(|span| (span, parent.clone()))
                    .collect::<Vec<_>>();
                expanded.push(apply_edits(source, part_span, &edits).trim().to_string());
            }
        }
    }
    expanded
}

fn nesting_selector(parents: &[String]) -> String {
    if let [parent] = parents {
        let parent = parent.trim();
        let tree = CssSyntaxTree::parse_with_context(
            parent,
            Span::new(0, parent.len() as u32),
            CssSyntaxContext::ComponentValues,
        );
        // Keep compact output for a single class/id. Compound selectors, type selectors,
        // pseudo-elements and lists require :is() to preserve matching and specificity for every &.
        let nodes = tree
            .nodes
            .iter()
            .filter(|node| !matches!(node.kind, CssSyntaxKind::Comment))
            .collect::<Vec<_>>();
        if matches!(nodes.as_slice(), [dot, ident]
            if matches!(dot.kind, CssSyntaxKind::Delim('.')) && matches!(ident.kind, CssSyntaxKind::Ident(_)))
            || matches!(nodes.as_slice(), [id] if matches!(id.kind, CssSyntaxKind::IdHash(_)))
        {
            return parent.to_string();
        }
    }
    format!(":is({})", parents.join(","))
}

fn selector_parts_from_nodes(nodes: &[CssSyntaxNode], span: Span) -> Vec<(Span, &[CssSyntaxNode])> {
    let mut parts = Vec::new();
    let mut start_span = span.lo;
    let mut start_index = 0usize;
    for (index, node) in nodes.iter().enumerate() {
        if matches!(node.kind, CssSyntaxKind::Comma) {
            parts.push((
                Span::new(start_span, node.span.lo),
                &nodes[start_index..index],
            ));
            start_span = node.span.hi;
            start_index = index + 1;
        }
    }
    parts.push((Span::new(start_span, span.hi), &nodes[start_index..]));
    parts
}

fn is_bare_global(nodes: &[CssSyntaxNode]) -> bool {
    let significant = significant_indices(nodes, 0);
    matches!(significant.as_slice(), [colon, function]
        if matches!(nodes[*colon].kind, CssSyntaxKind::Colon)
            && matches!(&nodes[*function].kind, CssSyntaxKind::Function(name)
                if name.eq_ignore_ascii_case("global")
                    && nodes[*function].children.iter().all(CssSyntaxNode::is_trivia)))
}

fn extract_global(source: &str, nodes: &[CssSyntaxNode], span: Span) -> Option<String> {
    let significant = significant_indices(nodes, 0);
    for pair in significant.windows(2) {
        let colon = &nodes[pair[0]];
        let function = &nodes[pair[1]];
        if matches!(colon.kind, CssSyntaxKind::Colon)
            && matches!(&function.kind, CssSyntaxKind::Function(name) if name.eq_ignore_ascii_case("global"))
        {
            return Some(
                apply_edits(
                    source,
                    span,
                    &[(
                        Span::new(colon.span.lo, function.span.hi),
                        slice(source, function.content_span()).trim().to_string(),
                    )],
                )
                .trim()
                .to_string(),
            );
        }
    }
    None
}

fn delimiter_spans(nodes: &[CssSyntaxNode], delimiter: char) -> Vec<Span> {
    let mut spans = Vec::new();
    visit_nodes(nodes, &mut |node| {
        if matches!(node.kind, CssSyntaxKind::Delim(value) if value == delimiter) {
            spans.push(node.span);
        }
    });
    spans
}

fn visit_nodes(nodes: &[CssSyntaxNode], visitor: &mut impl FnMut(&CssSyntaxNode)) {
    for node in nodes {
        visitor(node);
        visit_nodes(&node.children, visitor);
    }
}

fn significant_indices(nodes: &[CssSyntaxNode], start: usize) -> Vec<usize> {
    nodes
        .iter()
        .enumerate()
        .skip(start)
        .filter_map(|(index, node)| (!node.is_trivia()).then_some(index))
        .collect()
}

fn apply_edits(source: &str, span: Span, edits: &[(Span, String)]) -> String {
    let mut output = slice(source, span).to_string();
    let mut edits = edits
        .iter()
        .filter(|(edit, _)| span.contains(*edit))
        .collect::<Vec<_>>();
    edits.sort_by_key(|(edit, _)| std::cmp::Reverse(edit.lo));
    for (edit, replacement) in edits {
        let lo = (edit.lo - span.lo) as usize;
        let hi = (edit.hi - span.lo) as usize;
        output.replace_range(lo..hi, replacement);
    }
    output
}

fn slice(source: &str, span: Span) -> &str {
    source.get(span.lo as usize..span.hi as usize).unwrap_or("")
}

#[cfg(test)]
mod tests;
