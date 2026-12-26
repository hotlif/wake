use super::*;
use serde_json::json;

fn tokens(nodes: &[CssSyntaxNode]) -> Vec<&CssSyntaxNode> {
    nodes.iter().filter(|n| !n.is_trivia()).collect()
}

fn text(src: &str, span: Span) -> &str {
    src[span.lo as usize..span.hi as usize].trim()
}
fn ratio(value: &str) -> Option<f64> {
    let (w, h) = value.split_once('/').unwrap_or((value, "1"));
    let ratio = w.trim().parse::<f64>().ok()? / h.trim().parse::<f64>().ok()?;
    (ratio.is_finite() && ratio > 0.).then_some(ratio)
}

impl Changes {
    pub(super) fn at_rule(
        &mut self,
        plan: CssPolyfills,
        css: &str,
        parent: &[CssSyntaxNode],
        item: &CssSyntaxItem,
        block: &CssSyntaxNode,
        first: usize,
    ) {
        let Item::AtRule { name } = &item.kind else {
            return;
        };
        let head = tokens(item.nodes(parent));
        if plan.property
            && name == "property"
            && let [_, key] = head.as_slice()
        {
            let name = text(css, key.span);
            let get = |key: &str| {
                item.children.iter().find_map(|child| {
                    if let Item::Declaration(d) = &child.kind
                        && d.name == key
                    {
                        Some(text(css, d.value_span))
                    } else {
                        None
                    }
                })
            };
            if let (Some(syntax), Some(inherits), Some(initial)) =
                (get("syntax"), get("inherits"), get("initial-value"))
                && name.starts_with("--")
                && name
                    .bytes()
                    .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'-' | b'_'))
                && !initial.contains([';', '{', '}'])
            {
                self.properties.insert(argument(json!([
                    name,
                    syntax.trim_matches(['\'', '"']),
                    inherits == "true",
                    initial
                ])));
            }
            return;
        }
        let condition = match name.as_str() {
            "container" if plan.container => query::parse(&head),
            "scope" if plan.scope && head.len() == 2 && !head[1].children.is_empty() => {
                Some(json!([text(css, head[1].content_span())]))
            }
            "scope"
                if plan.scope
                    && head.len() == 4
                    && matches!(&head[2].kind,Kind::Ident(word) if word.eq_ignore_ascii_case("to"))
                    && !head[1].children.is_empty()
                    && !head[3].children.is_empty() =>
            {
                Some(json!([
                    text(css, head[1].content_span()),
                    text(css, head[3].content_span())
                ]))
            }
            _ => None,
        };
        let Some(condition) = condition else {
            if plan.container && name == "container" {
                self.warnings
                    .insert("@container 当前仅支持尺寸查询及其布尔组合");
            }
            if plan.scope && name == "scope" {
                self.warnings.insert("@scope 暂不支持复杂边界");
            }
            return;
        };
        let mut fallback = String::new();
        for child in &item.children {
            let Some(body) = child.block(&block.children) else {
                continue;
            };
            if !matches!(child.kind, Item::QualifiedRule) {
                continue;
            }
            let subject = css[child.span.lo as usize..body.span.lo as usize].trim();
            if subject.contains('&') || subject.contains("::") {
                continue;
            }
            let key = format!(
                "data-wake-{name}-{:016x}",
                xxh3_64(format!("{condition}:{subject}").as_bytes())
            );
            let args = argument(json!([key, subject, condition]));
            if name == "scope" {
                self.scopes.insert(args);
            } else {
                self.queries.insert(args);
            }
            let start = body.span.lo as usize;
            let end = body.span.hi as usize;
            let edits = &self.edits[first..];
            let lo = edits.partition_point(|e| e.0 < start);
            let hi = edits.partition_point(|e| e.0 < end);
            let mut from = child.span.lo as usize;
            for comma in child
                .nodes(&block.children)
                .iter()
                .filter(|n| matches!(n.kind, Kind::Comma))
            {
                fallback.push_str(css[from..comma.span.lo as usize].trim());
                fallback.push_str(&format!("[{key}],"));
                from = comma.span.hi as usize;
            }
            fallback.push_str(css[from..start].trim());
            fallback.push_str(&format!(
                "[{key}]{}",
                render(css, start, end, &edits[lo..hi])
            ));
        }
        if !fallback.is_empty() {
            let at = block.span.hi as usize;
            self.edits.push((at, at, fallback));
        }
    }

    pub(super) fn layout(
        &mut self,
        plan: CssPolyfills,
        css: &str,
        item: &CssSyntaxItem,
        block: &CssSyntaxNode,
        selector: &str,
    ) {
        if !matches!(item.kind, Item::QualifiedRule) || selector.contains("::") {
            return;
        }
        let get = |key: &str| {
            item.children.iter().rev().find_map(|child| {
                if let Item::Declaration(d) = &child.kind
                    && d.name == key
                {
                    Some(text(css, d.value_span))
                } else {
                    None
                }
            })
        };
        let mut extra = String::new();
        if plan.container {
            for name in ["container-type", "container-name"] {
                if let Some(value) = get(name) {
                    extra.push_str(&format!("--wake-{name}:{value};"));
                }
            }
            if let Some(shorthand) = get("container")
                && let Some((name, kind)) = shorthand.split_once('/')
            {
                extra.push_str(&format!(
                    "--wake-container-name:{name};--wake-container-type:{kind};"
                ));
            }
        }
        if plan.gutter
            && !selector.contains([',', '&'])
            && get("scrollbar-gutter") == Some("stable")
        {
            let vertical = item.children.iter().rev().find_map(|child| {
                let Item::Declaration(d) = &child.kind else {
                    return None;
                };
                match d.name.as_str() {
                    "overflow-y" => Some(text(css, d.value_span)),
                    "overflow" => text(css, d.value_span).split_ascii_whitespace().last(),
                    _ => None,
                }
            });
            if vertical == Some("auto") {
                let attr = format!("data-wake-gutter-{:016x}", xxh3_64(selector.as_bytes()));
                self.gutters.insert(argument(json!([attr, selector])));
                let at = block.span.hi as usize;
                let rule = format!(
                    "@supports not (scrollbar-gutter:stable){{{selector}[{attr}]::-webkit-scrollbar{{background:transparent}}}}"
                );
                self.edits.push((at, at, rule));
            }
        }
        if plan.clip
            && !selector.contains([',', '&'])
            && matches!(get("overflow"), Some("clip" | "clip clip"))
            && ["overflow-x", "overflow-y", "contain", "content-visibility"]
                .iter()
                .all(|name| get(name).is_none())
        {
            let attr = format!("data-wake-clip-{:016x}", xxh3_64(selector.as_bytes()));
            self.clips.insert(argument(json!([attr, selector])));
            let at = block.span.hi as usize;
            let rule = format!(
                "@supports not (overflow:clip){{@supports (contain:paint){{{selector}[{attr}]{{contain:paint;overflow:visible}}}}}}"
            );
            self.edits.push((at, at, rule));
        }
        if plan.balance
            && !selector.contains([',', '&'])
            && get("text-wrap-style").or_else(|| get("text-wrap")) == Some("balance")
        {
            let id = xxh3_64(selector.as_bytes());
            let key = format!("--wake-balance-{id:016x}");
            let attr = format!("data-wake-balance-{id:016x}");
            self.balance.insert(argument(json!([key, selector, attr])));
            let at = block.span.hi as usize;
            let rule = format!(
                "@supports not (text-wrap:balance){{{selector}[{attr}]{{padding-left:var({key}-l);padding-right:var({key}-r)}}}}"
            );
            self.edits.push((at, at, rule));
        }
        if plan.ratio
            && let Some(value) = get("aspect-ratio").and_then(ratio)
            && get("height").is_none_or(|h| h == "auto")
        {
            let key = format!(
                "--wake-ratio-{:016x}",
                xxh3_64(format!("{selector}:{value}").as_bytes())
            );
            self.ratios.insert(argument(json!([key, selector, value])));
            let at = block.span.hi as usize;
            self.edits.push((
                at,
                at,
                format!("@supports not (aspect-ratio:1/1){{{selector}{{height:var({key},auto)}}}}"),
            ));
        }
        if plan.flex_gap
            && (get("gap").is_some() || get("row-gap").is_some() || get("column-gap").is_some())
            && get("display").is_none_or(|v| !v.contains("grid"))
        {
            if get("flex-wrap").is_some_and(|value| value != "nowrap") {
                self.warnings.insert("Flex gap 仅支持不换行的布局");
            } else {
                self.gaps.insert(argument(json!(selector)));
            }
        }
        if !extra.is_empty() {
            self.container_markers = true;
            let end = block.content_span().hi as usize;
            self.edits.insert(
                self.edits.partition_point(|e| e.0 <= end),
                (end, end, format!(";{extra}")),
            );
        }
    }
}
