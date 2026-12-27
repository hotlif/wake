//! Lower constructs where the backend emits syntax unavailable at the Chrome 69 floor.
use lightningcss::targets::Browsers;
use std::ops::Range;
use wake_common::Span;
use wake_css::syntax::{
    CssBlockKind, CssSyntaxItem as Item, CssSyntaxItemKind as Rule, CssSyntaxKind as Kind,
    CssSyntaxNode as Node, CssSyntaxTree,
};

fn range(span: Span) -> Range<usize> {
    span.lo as usize..span.hi as usize
}
struct Prep<'a> {
    src: &'a str,
    edits: Vec<(Range<usize>, String)>,
    ranges: bool,
    selectors: bool,
    inset: bool,
    transforms: bool,
    layers: bool,
    clip: bool,
    visibility: bool,
    gutter: bool,
}
pub(super) fn prepare(css: &str, b: Browsers) -> Option<String> {
    static CANDIDATES: std::sync::LazyLock<aho_corasick::AhoCorasick> =
        std::sync::LazyLock::new(|| {
            aho_corasick::AhoCorasick::builder()
                .ascii_case_insensitive(true)
                .build([
                    "@media",
                    "@supports",
                    "@layer",
                    "\\",
                    ":not(",
                    "border-start-",
                    "border-end-",
                    "round(",
                    "hypot(",
                    "abs(",
                    "rem(",
                    "mod(",
                    "calc(",
                    "translate",
                    "scale",
                    "rotate",
                    "overflow",
                    "content-visibility",
                    "scrollbar-gutter",
                ])
                .expect("static CSS syntax hints")
        });
    if !CANDIDATES.is_match(css) {
        return None;
    }

    let before = |chrome: u32, firefox: u32, safari: u32| {
        b.chrome.into_iter().chain(b.edge).any(|v| v < chrome << 16)
            || b.firefox.is_some_and(|v| v < firefox << 16)
            || b.safari.into_iter().chain(b.ios_saf).any(|v| v < safari)
            || b.opera
                .is_some_and(|v| v < (chrome.saturating_sub(14) << 16))
            || b.samsung.is_some_and(|v| v < 19 << 16)
    };
    let mut p = Prep {
        src: css,
        edits: vec![],
        transforms: before(104, 72, 0xe0100),
        layers: before(99, 97, 0xf0400),
        visibility: before(85, 125, 0x120000),
        gutter: before(94, 97, u32::MAX),
        clip: before(90, 81, 0x100000),
        ranges: before(104, 63, 0x100400),
        selectors: before(88, 84, 0xe0000),
        inset: before(87, 66, 0xe0500),
    };
    let tree = CssSyntaxTree::parse(css, Span::new(0, css.len() as u32));
    if !tree.errors.is_empty() {
        return None;
    }
    let layers = if p.layers {
        super::layers::fallback(css, &tree.nodes, &tree.items)
    } else {
        None
    };
    let important = layers.map(|(prefix, important)| {
        p.edits.push((0..0, prefix));
        important
    });
    p.walk(&tree.nodes, &tree.items);
    if let Some(important) = important
        && !important.is_empty()
    {
        p.edits.push((
            css.len()..css.len(),
            format!("@supports not (color:revert-layer){{{important}}}"),
        ));
    }
    if p.edits.is_empty() {
        return None;
    }
    let mut out = String::with_capacity(css.len());
    let mut offset = 0;
    for (r, value) in p.edits {
        out.push_str(&css[offset..r.start]);
        out.push_str(&value);
        offset = r.end;
    }
    out.push_str(&css[offset..]);
    Some(out)
}

impl Prep<'_> {
    fn box_fallbacks(&mut self, item: &Item, block: &Node) {
        let (mut x, mut y, mut gutter, mut visibility, mut contained) =
            (None, None, None, None, false);
        for child in &item.children {
            let Rule::Declaration(d) = &child.kind else {
                continue;
            };
            let value = || self.src[range(d.value_span)].trim();
            match d.name.as_str() {
                "overflow" => {
                    let mut parts = value().split_ascii_whitespace();
                    x = parts.next();
                    y = parts.next().or(x);
                    if parts.next().is_some() {
                        x = None;
                        y = None;
                    }
                }
                "overflow-x" => x = Some(value()),
                "overflow-y" => y = Some(value()),
                "scrollbar-gutter" => gutter = Some(value()),
                "content-visibility" => visibility = Some(value()),
                "contain" => contained = true,
                _ => {}
            }
        }
        if x != Some("clip") && y != Some("clip") && gutter.is_none() && visibility.is_none() {
            return;
        }
        let selector = self.src[item.span.lo as usize..block.span.lo as usize].trim();
        let at = block.span.hi as usize;
        let mut extra = String::new();
        let mut fallback = |condition: &str, body: &str| {
            extra.push_str(&format!(
                "@supports not ({condition}){{{selector}{{{body}}}}}"
            ));
        };
        if self.clip && (x == Some("clip") || y == Some("clip")) {
            // A static fallback must not establish a containing block for fixed children.
            let value = match (x, y) {
                (Some("clip"), Some("clip")) => "overflow:hidden",
                (Some("clip"), _) => "overflow-x:hidden",
                _ => "overflow-y:hidden",
            };
            fallback("overflow:clip", value);
        }
        if self.visibility {
            match visibility {
                Some("hidden") => fallback(
                    "content-visibility:hidden",
                    if contained {
                        "visibility:hidden"
                    } else {
                        "contain:strict;visibility:hidden"
                    },
                ),
                Some("auto") if !contained => {
                    fallback("content-visibility:auto", "contain:content")
                }
                _ => {}
            }
        }
        if self.gutter && y == Some("auto") && gutter == Some("stable") {
            fallback("scrollbar-gutter:stable", "overflow-y:scroll");
            // WebKit accepts stable but still changes clientWidth when a
            // custom scrollbar appears. The theme may live in another file.
            // Scope the workaround to WebKit without shipping a JS probe.
            extra.push_str(&format!(
                "@supports (-webkit-nbsp-mode:space) and (scrollbar-gutter:stable){{{selector}{{overflow-y:scroll}}}}"
            ));
            // Never paint an enabled scrollbar. Its author may be a different
            // stylesheet, a lazy chunk or a theme loaded after this module.
            if !selector.contains([',', '&']) && !selector.contains("::") {
                let bar = format!("{selector}::-webkit-scrollbar");
                extra.push_str("@supports not (scrollbar-gutter:stable){");
                for part in ["", "-track", "-track-piece", "-button"] {
                    extra.push_str(&format!("{bar}{part}:disabled{{background:transparent;border-color:transparent;box-shadow:none}}"));
                }
                extra.push('}');
            }
        }
        if !extra.is_empty() {
            self.edits.push((at..at, extra));
        }
    }
    fn walk(&mut self, parent: &[Node], items: &[Item]) {
        for item in items {
            let nodes = item.nodes(parent);
            match &item.kind {
                Rule::AtRule { name } if self.ranges && name.eq_ignore_ascii_case("media") => {
                    for n in nodes {
                        if matches!(n.kind, Kind::Block(CssBlockKind::Parenthesis))
                            && let Some(query) = media(&n.children, self.src)
                        {
                            self.edits.push((range(n.span), query));
                        }
                    }
                }
                Rule::AtRule { name } if self.inset && name.eq_ignore_ascii_case("supports") => {
                    for n in nodes {
                        let parts = significant(&n.children);
                        if let [key, colon, value] = parts.as_slice()
                            && matches!(&key.kind,Kind::Ident(k) if k.eq_ignore_ascii_case("inset"))
                            && matches!(colon.kind, Kind::Colon)
                            && matches!(
                                value.kind,
                                Kind::Dimension { .. } | Kind::Number(0.) | Kind::Percentage(_)
                            )
                        {
                            self.edits.push((range(key.span), "top".into()));
                        }
                    }
                }
                Rule::QualifiedRule if self.selectors => {
                    for n in nodes {
                        if let Kind::Function(name) = &n.kind
                            && name.eq_ignore_ascii_case("not")
                        {
                            let args = n
                                .children
                                .split(|x| matches!(x.kind, Kind::Comma))
                                .collect::<Vec<_>>();
                            if args.len() > 1
                                && args.iter().all(|arg| simple_selector(&significant(arg)))
                            {
                                let list = args
                                    .iter()
                                    .map(|arg| {
                                        self.src[arg[0].span.lo as usize
                                            ..arg.last().unwrap().span.hi as usize]
                                            .trim()
                                    })
                                    .collect::<Vec<_>>();
                                self.edits
                                    .push((range(n.span), format!("not({})", list.join("):not("))));
                            }
                        }
                    }
                }
                Rule::Declaration(d) => {
                    if self.inset {
                        let physical = match d.name.as_str() {
                            "border-start-start-radius" => Some("border-top-left-radius"),
                            "border-start-end-radius" => Some("border-top-right-radius"),
                            "border-end-start-radius" => Some("border-bottom-left-radius"),
                            "border-end-end-radius" => Some("border-bottom-right-radius"),
                            _ => None,
                        };
                        if let Some(prop) = physical {
                            let start = d.name_span.lo as usize;
                            self.edits.push((
                                start..start,
                                format!("{prop}:{};", &self.src[range(d.value_span)]),
                            ));
                        }
                    }
                    for n in nodes {
                        if let Kind::Function(name) = &n.kind
                            && name.eq_ignore_ascii_case("calc")
                            && let Some(value) = typed_product(&significant(&n.children))
                        {
                            self.edits.push((range(n.span), value));
                        }
                        if let Kind::Function(name) = &n.kind
                            && name.eq_ignore_ascii_case("round")
                            && let Some(value) = round(&significant(&n.children))
                        {
                            self.edits.push((range(n.span), value));
                        }
                    }
                }
                _ => {}
            }
            if let Some(block) = item.block(parent) {
                self.walk(&block.children, &item.children);
                if (self.clip || self.visibility || self.gutter)
                    && matches!(item.kind, Rule::QualifiedRule)
                {
                    self.box_fallbacks(item, block);
                }
                if self.transforms
                    && matches!(item.kind, Rule::QualifiedRule)
                    && let Some(fallback) = transform_rule(self.src, item, block)
                {
                    let end = block.span.hi as usize;
                    self.edits.push((end..end, fallback));
                }
            }
        }
    }
}
fn significant(nodes: &[Node]) -> Vec<&Node> {
    nodes.iter().filter(|n| !n.is_trivia()).collect()
}
fn simple_selector(parts: &[&Node]) -> bool {
    match parts {
        [n] => matches!(
            n.kind,
            Kind::Ident(_) | Kind::IdHash(_) | Kind::Block(CssBlockKind::Square)
        ),
        [dot, name] => {
            matches!(dot.kind, Kind::Delim('.'))
                && matches!(name.kind, Kind::Ident(_))
                && dot.span.hi == name.span.lo
        }
        _ => false,
    }
}
fn round(parts: &[&Node]) -> Option<String> {
    let [mode, c1, x, c2, step] = parts else {
        return None;
    };
    let (
        Kind::Ident(mode),
        Kind::Comma,
        Kind::Dimension { value: x, unit },
        Kind::Comma,
        Kind::Dimension { value: y, unit: u },
    ) = (&mode.kind, &c1.kind, &x.kind, &c2.kind, &step.kind)
    else {
        return None;
    };
    if !unit.bytes().all(|b| b.is_ascii_alphabetic()) || u != unit || *y <= 0. {
        return None;
    }
    let n = x / y;
    let result = match mode.as_str() {
        "up" => n.ceil(),
        "down" => n.floor(),
        "nearest" => (n + 0.5).floor(),
        "to-zero" => n.trunc(),
        _ => return None,
    } * y;
    result.is_finite().then(|| format!("{result}{unit}"))
}

fn media(children: &[Node], src: &str) -> Option<String> {
    let parts = significant(children);
    let idx=parts.iter().position(|n|matches!(&n.kind,Kind::Ident(k) if matches!(k.as_str(),"width"|"height"|"device-width"|"device-height")))?;
    let name = &src[range(parts[idx].span)];
    let mut conditions = Vec::new();
    for (left, side) in [(true, &parts[..idx]), (false, &parts[idx + 1..])] {
        if side.is_empty() {
            continue;
        }
        let (op, value, inclusive) = match (left, side) {
            (true, [v, op]) | (false, [op, v]) => (*op, *v, false),
            (true, [v, op, eq]) | (false, [op, eq, v]) if matches!(eq.kind, Kind::Delim('=')) => {
                (*op, *v, true)
            }
            _ => return None,
        };
        let Kind::Delim(dir @ ('<' | '>')) = op.kind else {
            return None;
        };
        let min = (dir == '<') == left;
        let prefix = if min { "min" } else { "max" };
        let Kind::Dimension { value: num, unit } = &value.kind else {
            return None;
        };
        if !num.is_finite() || *num < 0. {
            return None;
        }
        let text = &src[range(value.span)];
        let bound = if inclusive {
            text.to_owned()
        } else if unit.eq_ignore_ascii_case("px") {
            // Epsilon smaller than a Chromium layout unit, to exclude equality.
            format!("{}px", f64::from(*num) + if min { 0.001 } else { -0.001 })
        } else {
            format!("calc({text} {} 0.001px)", if min { "+" } else { "-" })
        };
        conditions.push(format!("({prefix}-{name}: {bound})"));
    }
    (!conditions.is_empty()).then(|| conditions.join(" and "))
}

// Compose the individual transform properties in spec order. Keep modern
// browsers on the original declarations so animations do not run twice.
fn transform_rule(src: &str, item: &Item, block: &Node) -> Option<String> {
    let mut values: [Option<String>; 4] = Default::default();
    for child in &item.children {
        let Rule::Declaration(d) = &child.kind else {
            return None;
        };
        let index = match d.name.as_str() {
            "translate" => 0,
            "rotate" => 1,
            "scale" => 2,
            "transform" => 3,
            _ => continue,
        };
        let text = src[range(d.value_span)].trim();
        if text.contains('!')
            || text.contains("var(")
            || matches!(text, "initial" | "inherit" | "unset" | "revert")
        {
            return None;
        }
        if index == 3 {
            values[index] = Some(text.to_owned());
            continue;
        }
        if text == "none" {
            values[index] = Some("none".into());
            continue;
        }
        let parts = text.split_ascii_whitespace().collect::<Vec<_>>();
        let name = match (index, parts.len()) {
            (0, 1 | 2) => "translate",
            (0, 3) => "translate3d",
            (1, 1) => "rotate",
            (2, 1 | 2) => "scale",
            (2, 3) => "scale3d",
            _ => return None,
        };
        if values[index].is_some() {
            return None;
        }
        values[index] = Some(format!("{name}({})", parts.join(",")));
    }
    if values[..3].iter().all(Option::is_none) {
        return None;
    }
    let list = values
        .into_iter()
        .flatten()
        .filter(|x| x != "none")
        .collect::<Vec<_>>();
    if list.is_empty() {
        return None;
    }
    let selector = src[item.span.lo as usize..block.span.lo as usize].trim();
    Some(format!(
        "@supports not (translate: 1px){{{selector}{{transform:{}}}}}",
        list.join(" ")
    ))
}

fn typed_product(nodes: &[&Node]) -> Option<String> {
    let [a, div, b, mul, c] = nodes else {
        return None;
    };
    let (
        Kind::Dimension { value: x, unit: u },
        Kind::Delim('/'),
        Kind::Dimension { value: y, unit: v },
        Kind::Delim('*'),
        Kind::Dimension { value: z, unit },
    ) = (&a.kind, &div.kind, &b.kind, &mul.kind, &c.kind)
    else {
        return None;
    };
    let result = x / y * z;
    (u.eq_ignore_ascii_case(v)
        && result.is_finite()
        && unit.bytes().all(|b| b.is_ascii_alphabetic()))
    .then(|| format!("{result}{unit}"))
}
