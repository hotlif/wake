//! Usage-based runtime support after static CSS lowering and CSS Modules scoping.
mod layout;
mod query;
mod selectors;
mod values;
use std::collections::BTreeSet;
use wake_browserslist::{BrowserVersion, TargetEnv};
use wake_common::Span;
use wake_css::syntax::{
    CssSyntaxItem, CssSyntaxItemKind as Item, CssSyntaxKind as Kind, CssSyntaxNode, CssSyntaxTree,
};
use xxhash_rust::xxh3::xxh3_64;

const HINT_TEXT: &[&str] = &[
    "dvh",
    "dvw",
    "dvi",
    "dvb",
    "dvm",
    "svh",
    "svw",
    "svi",
    "svb",
    "svm",
    "lvh",
    "lvw",
    "lvi",
    "lvb",
    "lvm",
    "min(",
    "max(",
    "clamp(",
    "oklch(",
    "color-mix(",
    ":has(",
    ":where(",
    ":nth-child(",
    ":nth-last-child(",
    "gap",
    "aspect-ratio",
    "container",
    "cq",
    "lh",
    "subgrid",
    "text-wrap",
    "content-visibility",
    "scrollbar-gutter",
    "overflow",
    "@scope",
    "@property",
    "\\",
];
static HINTS: std::sync::LazyLock<aho_corasick::AhoCorasick> = std::sync::LazyLock::new(|| {
    aho_corasick::AhoCorasick::builder()
        .ascii_case_insensitive(true)
        .build(HINT_TEXT)
        .expect("static CSS patterns")
});

#[derive(Default, Clone, Copy, Debug, PartialEq)]
pub struct CssPolyfills {
    viewport: bool,
    has: bool,
    math: bool,
    colors: bool,
    container: bool,
    lh: bool,
    flex_gap: bool,
    ratio: bool,
    where_selector: bool,
    nth: bool,

    scope: bool,
    property: bool,
    grid: bool,
    balance: bool,
    visibility: bool,
    gutter: bool,
    clip: bool,
}

#[derive(Debug, Clone)]
pub struct Output {
    pub assets: Vec<(String, Vec<u8>)>,
    pub css: String,
    pub runtime: String,
    pub warnings: Box<[wake_common::Diagnostic]>,
}

impl CssPolyfills {
    pub fn new(target: &TargetEnv) -> Self {
        let mut plan = Self::default();
        if !target.usage_polyfills() {
            return plan;
        }
        for t in target.targets() {
            // Ordered thresholds: viewport, has, math, dynamic colors, container,
            // lh, flex gap, aspect ratio, where, filtered nth, scope, property,
            // subgrid, balanced text, content visibility, scrollbar gutter, overflow clip.
            let floors = match t.name.as_str() {
                "chrome" | "and_chr" | "chrome-android" | "android" | "edge" => [
                    10800, 10500, 7900, 11100, 10500, 10900, 8400, 8800, 8800, 11100, 11800, 8500,
                    11700, 11400, 8500, 9400, 9000,
                ],
                "firefox" | "and_ff" | "firefox-android" => [
                    10100, 12100, 7900, 11300, 11000, 12000, 6300, 8900, 7800, 11300, 14600, 12800,
                    7100, 12100, 12500, 9700, 8100,
                ],
                "safari" | "ios" => [
                    1504, 1504, 1304, 1602, 1600, 1604, 1405, 1500, 1400, 900, 1704, 1604, 1600,
                    1705, 1800, 1802, 1600,
                ],
                "opera" => [
                    9400, 9100, 6600, 9700, 9100, 9500, 7000, 7400, 7400, 9700, 10400, 7100, 10300,
                    10000, 7100, 8000, 7600,
                ],
                "samsung" => [
                    2100, 2000, 1200, 2200, 2000, 2100, 1400, 1500, 1500, 2200, 2500, 1400, 2400,
                    2300, 1400, 1700, 1500,
                ],
                "node" | "deno" | "bun" | "hermes" => continue,
                _ => [u32::MAX; 17],
            };
            let (major, minor, _) = BrowserVersion::parse(&t.version)
                .map(BrowserVersion::components)
                .unwrap_or_default();
            let v = major.saturating_mul(100).saturating_add(minor.min(99));
            let flags = [
                &mut plan.viewport,
                &mut plan.has,
                &mut plan.math,
                &mut plan.colors,
                &mut plan.container,
                &mut plan.lh,
                &mut plan.flex_gap,
                &mut plan.ratio,
                &mut plan.where_selector,
                &mut plan.nth,
                &mut plan.scope,
                &mut plan.property,
                &mut plan.grid,
                &mut plan.balance,
                &mut plan.visibility,
                &mut plan.gutter,
                &mut plan.clip,
            ];
            for (flag, floor) in flags.into_iter().zip(floors) {
                *flag |= v < floor;
            }
        }
        plan
    }

    pub fn transform(self, css: String) -> Output {
        self.emit(css, None)
    }

    /// Emit native ES modules, fetched only when a used feature is missing.
    pub fn transform_split(self, css: String, public_path: &str, wait: bool) -> Output {
        self.emit(css, Some((public_path, wait)))
    }

    fn emit(self, css: String, split: Option<(&str, bool)>) -> Output {
        let mut output = Output {
            assets: Vec::new(),
            css,
            runtime: String::new(),
            warnings: Default::default(),
        };
        let css = &output.css;
        if self == Self::default() {
            return output;
        }
        let candidate = HINTS
            .find_iter(css)
            .any(|hit| match HINT_TEXT[hit.pattern().as_usize()] {
                "dvh" | "dvw" | "dvi" | "dvb" | "dvm" | "svh" | "svw" | "svi" | "svb" | "svm"
                | "lvh" | "lvw" | "lvi" | "lvb" | "lvm" => self.viewport,
                "min(" | "max(" | "clamp(" => self.math,
                "oklch(" | "color-mix(" => self.colors,
                ":has(" => self.has,
                ":where(" => self.where_selector,
                ":nth-child(" | ":nth-last-child(" => self.nth,
                "gap" => self.flex_gap,
                "aspect-ratio" => self.ratio,
                "container" | "cq" => self.container,
                "lh" => self.lh,

                "@scope" => self.scope,
                "@property" => self.property,
                "subgrid" => self.grid,
                "text-wrap" => self.balance,
                "content-visibility" => self.visibility,
                "scrollbar-gutter" => self.gutter,
                "overflow" => self.clip,
                _ => true,
            });
        if !candidate {
            return output;
        }
        let tree = CssSyntaxTree::parse(css, Span::new(0, css.len() as u32));
        if !tree.errors.is_empty() {
            return output;
        }
        let mut changes = Changes::default();
        changes.walk(self, css, &tree.nodes, &tree.items, "");
        let mut watching = false;
        let mut external_watch = false;
        let mut parallel = false;
        for (name, args, installer, watch) in [
            (
                "gap",
                &changes.gaps,
                include_str!("../../../npm/wake-css-polyfill/gap.js"),
                false,
            ),
            (
                "property",
                &changes.properties,
                include_str!("../../../npm/wake-css-polyfill/property.js"),
                false,
            ),
            (
                "viewport",
                &changes.units,
                include_str!("../../../npm/wake-css-polyfill/viewport.js"),
                false,
            ),
            (
                "has",
                &changes.rules,
                include_str!("../../../npm/wake-css-polyfill/has.js"),
                false,
            ),
            (
                "gutter",
                &changes.gutters,
                include_str!("../../../npm/wake-css-polyfill/gutter.js"),
                true,
            ),
            (
                "clip",
                &changes.clips,
                include_str!("../../../npm/wake-css-polyfill/clip.js"),
                true,
            ),
            (
                "balance",
                &changes.balance,
                include_str!("../../../npm/wake-css-polyfill/balance.js"),
                true,
            ),
            (
                "subgrid",
                &changes.tracks,
                include_str!("../../../npm/wake-css-polyfill/subgrid.js"),
                true,
            ),
            (
                "ratio",
                &changes.ratios,
                include_str!("../../../npm/wake-css-polyfill/ratio.js"),
                true,
            ),
            (
                "container",
                &changes.queries,
                include_str!("../../../npm/wake-css-polyfill/container.js"),
                true,
            ),
            (
                "scope",
                &changes.scopes,
                include_str!("../../../npm/wake-css-polyfill/scope.js"),
                true,
            ),
            (
                "math",
                &changes.math,
                include_str!("../../../npm/wake-css-polyfill/math.js"),
                true,
            ),
            (
                "colors",
                &changes.colors,
                include_str!("../../../npm/wake-css-polyfill/colors.js"),
                true,
            ),
        ] {
            if args.is_empty() {
                continue;
            }
            if watch && !watching && split.is_none() {
                output.runtime.push_str("\n;(function(watch){");
                watching = true;
            }
            let js = &mut output.runtime;
            if split.is_some_and(|(_, wait)| wait) && !parallel {
                js.push_str("\n{let pending;");
                parallel = true;
            }
            let native = changes.native_test(name);
            js.push_str(&format!(
                "\n;if(typeof window!=='undefined'&&window.document&&!({native})){{"
            ));
            if let Some((path, wait)) = split {
                let body = if watch {
                    external_watch = true;
                    format!(
                        "import watch from './{}';\nconst install = ({});\nexport default function(rules){{install(rules,watch)}}",
                        WATCH_FILE.as_str(),
                        installer.replacen("export default ", "", 1)
                    )
                } else {
                    installer.to_owned()
                };
                let file = format!("wake-css-{name}-{:016x}.js", xxh3_64(body.as_bytes()));
                let slash = if path.is_empty() || path.ends_with('/') {
                    ""
                } else {
                    "/"
                };
                let url = argument(serde_json::json!(format!("{path}{slash}{file}")));
                output.assets.push((file, body.into_bytes()));
                if wait {
                    js.push_str("(pending||(pending=[])).push(");
                }
                // Keep the URL opaque to the JS dependency scanner. Assets are
                // already final and resolve against the page like CSS URLs.
                js.push_str(&format!(
                    "import(new URL({url},document.baseURI).href).then(function(m){{m.default(["
                ));
                for arg in args {
                    js.push_str(arg);
                    js.push(',');
                }
                js.push_str(if wait { "]);}));" } else { "]);});" });
            } else {
                append_installer(js, installer, args, if watch { ",watch" } else { "" });
            }
            js.push_str("}\n");
        }
        if external_watch {
            output
                .assets
                .push((WATCH_FILE.clone(), WATCH_SOURCE.as_bytes().to_vec()));
        }
        if parallel {
            output
                .runtime
                .push_str("if(pending)await Promise.all(pending); }\n");
        }
        if watching {
            output.runtime.push_str("})(");
            output.runtime.push_str(WATCH.as_str());
            output.runtime.push_str(");\n");
        }
        output.warnings = changes
            .warnings
            .into_iter()
            .map(|msg| wake_common::Diagnostic::warning(msg).with_code("WAKE_CSS_COMPAT"))
            .collect();
        // Container descriptors do not inherit. Reset only our internal markers,
        // so intermediate elements cannot impersonate an ancestor container.
        if changes.container_markers {
            changes.edits.insert(
                0,
                (
                    0,
                    0,
                    "*{--wake-container-type:initial;--wake-container-name:initial}".into(),
                ),
            );
        }
        if !changes.edits.is_empty() {
            output.css = render(css, 0, css.len(), &changes.edits);
        }
        output
    }
}

// Selector text and variable names must be safe in an inline script as well as a JS file.
fn argument(value: serde_json::Value) -> String {
    value
        .to_string()
        .replace('<', "\\u003c")
        .replace('\u{2028}', "\\u2028")
        .replace('\u{2029}', "\\u2029")
}

// The module cache shares one queue implementation across stylesheet chunks.
// A native feature never imports its installer or this dependency.
const WATCH_SOURCE: &str = include_str!("../../../npm/wake-css-polyfill/watch.js");
static WATCH_FILE: std::sync::LazyLock<String> = std::sync::LazyLock::new(|| {
    format!(
        "wake-css-watch-{:016x}.js",
        xxh3_64(WATCH_SOURCE.as_bytes())
    )
});
static WATCH: std::sync::LazyLock<String> =
    std::sync::LazyLock::new(|| WATCH_SOURCE.replacen("export default ", "", 1));

impl Changes {
    fn native_test(&self, name: &str) -> String {
        let supports = |features: &BTreeSet<&str>| {
            let mut test = "window.CSS".to_owned();
            for feature in features {
                test.push_str("&&window.CSS.supports(");
                test.push_str(feature);
                test.push(')');
            }
            test
        };
        let css = match name {
            "property" => return "window.CSSPropertyRule".into(),
            "scope" => return "window.CSSScopeRule".into(),
            // Engines with :has() in our support matrix already implement flex gap.
            // The installer performs the layout test only on earlier engines.
            "gap" => "'selector(:has(*))'",
            "gutter" => "'scrollbar-gutter','stable'",
            "clip" => "'overflow','clip'",
            "balance" => "'text-wrap','balance'",
            "subgrid" => "'grid-template-columns','subgrid'",
            "ratio" => "'aspect-ratio','1 / 1'",
            "container" => "'container-type','inline-size'",
            "has" => return supports(&self.selector_tests),
            "math" => return supports(&self.math_tests),
            "colors" => return supports(&self.color_tests),
            "viewport" => {
                let mut test = "window.CSS".to_owned();
                for unit in &self.units {
                    test.push_str(&format!("&&window.CSS.supports('height','1'+{unit})"));
                }
                return test;
            }
            _ => unreachable!(),
        };
        format!("window.CSS&&window.CSS.supports({css})")
    }
}

fn append_installer(js: &mut String, source: &str, args: &BTreeSet<String>, extra: &str) {
    js.push_str("\n;(");
    js.push_str(source.replacen("export default ", "", 1).trim());
    js.push_str(")([");
    for arg in args {
        js.push_str(arg);
        js.push(',');
    }
    js.push(']');
    js.push_str(extra);
    js.push_str(");\n");
}

#[derive(Default)]
struct Changes {
    selector_tests: BTreeSet<&'static str>,
    math_tests: BTreeSet<&'static str>,
    color_tests: BTreeSet<&'static str>,
    container_markers: bool,
    edits: Vec<(usize, usize, String)>,
    units: BTreeSet<String>,
    rules: BTreeSet<String>,
    warnings: BTreeSet<&'static str>,
    gutters: BTreeSet<String>,
    clips: BTreeSet<String>,
    balance: BTreeSet<String>,
    tracks: BTreeSet<String>,
    ratios: BTreeSet<String>,
    gaps: BTreeSet<String>,
    queries: BTreeSet<String>,
    scopes: BTreeSet<String>,
    properties: BTreeSet<String>,
    math: BTreeSet<String>,
    colors: BTreeSet<String>,
}

fn render(css: &str, mut start: usize, end: usize, edits: &[(usize, usize, String)]) -> String {
    let mut out = String::with_capacity(end - start);
    for (lo, hi, replacement) in edits {
        out.push_str(&css[start..*lo]);
        out.push_str(replacement);
        start = *hi;
    }
    out.push_str(&css[start..end]);
    out
}

impl Changes {
    fn walk(
        &mut self,
        plan: CssPolyfills,
        css: &str,
        nodes: &[CssSyntaxNode],
        items: &[CssSyntaxItem],
        selector: &str,
    ) {
        for item in items {
            if let Item::Declaration(d) = &item.kind {
                if !selector.is_empty() {
                    let value = css[d.value_span.lo as usize..d.value_span.hi as usize].trim();
                    match d.name.as_str() {
                        "text-wrap" | "text-wrap-style"
                            if plan.balance && value.contains("balance") =>
                        {
                            self.warnings.insert(
                                "text-wrap: balance 仅近似支持短文本和简单行内标签，复杂排版保留常规换行",
                            );
                        }
                        "content-visibility" if plan.visibility && value != "visible" => {
                            self.warnings.insert(
                                "目标浏览器不支持 content-visibility，无法模拟原生渲染跳过行为",
                            );
                        }
                        "scrollbar-gutter" if plan.gutter && value.contains("stable") => {
                            self.warnings.insert(
                                "scrollbar-gutter: stable 仅对同一规则内纵向 auto 预留滚动条宽度",
                            );
                        }
                        "overflow" | "overflow-x" | "overflow-y"
                            if plan.clip && value == "clip" =>
                        {
                            self.warnings.insert(
                                "overflow: clip 复杂子树和单轴回退使用 hidden，仍可能产生滚动容器",
                            );
                        }
                        "grid-template-columns" | "grid-template-rows"
                            if plan.grid && value == "subgrid" =>
                        {
                            let key = format!(
                                "--wake-grid-{:016x}",
                                xxh3_64(format!("{selector}:{}", d.name).as_bytes())
                            );
                            self.tracks
                                .insert(argument(serde_json::json!([key, selector, d.name])));
                            self.edits.push((
                                d.value_span.lo as usize,
                                d.value_span.hi as usize,
                                format!("var({key},subgrid)"),
                            ));
                            self.warnings.insert("subgrid 回退仅支持可确定起点和跨度的像素轨道，无法参与父网格的内在尺寸计算");
                            continue;
                        }
                        _ => {}
                    }
                    for n in item.nodes(nodes) {
                        if n.span.lo >= d.value_span.lo
                            && !self.dynamic(plan, css, selector, &d.name, n)
                            && plan.viewport
                        {
                            self.value(n);
                        }
                    }
                }
                continue;
            }
            let Some(block) = item.block(nodes) else {
                continue;
            };
            let first = self.edits.len();
            let subject = if matches!(item.kind, Item::QualifiedRule) {
                css[item.span.lo as usize..block.span.lo as usize].trim()
            } else {
                selector
            };
            self.walk(plan, css, &block.children, &item.children, subject);
            self.layout(plan, css, item, block, subject);
            self.at_rule(plan, css, nodes, item, block, first);
            if let Item::AtRule { name } = &item.kind
                && name.eq_ignore_ascii_case("supports")
                && self.edits[first..]
                    .iter()
                    .any(|(_, _, value)| value.contains("[data-wake-has-"))
            {
                let head = item
                    .nodes(nodes)
                    .iter()
                    .filter(|n| !n.is_trivia())
                    .collect::<Vec<_>>();
                if let [_, test] = head.as_slice()
                    && matches!(&test.kind,Kind::Function(n) if n.eq_ignore_ascii_case("selector"))
                    && test.children.iter().any(
                        |v| matches!(&v.kind,Kind::Function(k) if k.eq_ignore_ascii_case("has")),
                    )
                {
                    self.edits.insert(
                        first,
                        (
                            test.span.lo as usize,
                            test.span.hi as usize,
                            "(display: block)".into(),
                        ),
                    );
                }
            }
            if !(plan.has || plan.where_selector || plan.nth)
                || !matches!(item.kind, Item::QualifiedRule)
                || !item
                    .children
                    .iter()
                    .all(|i| matches!(i.kind, Item::Declaration(_)))
            {
                continue;
            }
            let Some((selector, rules)) =
                selectors::fallback_selector(plan, css, item.nodes(nodes), block.span.lo as usize)
            else {
                continue;
            };
            // Separate rules: an unsupported selector invalidates an entire selector list.
            let end = block.span.hi as usize;
            let edits = &self.edits[first..];
            let body = render(
                css,
                block.span.lo as usize,
                end,
                &edits[..edits.partition_point(|e| e.0 < end)],
            );
            self.edits.push((end, end, format!("{selector}{body}")));
            for (mode, rule) in rules {
                self.selector_tests.insert(match mode {
                    "nth" => "'selector(:nth-child(1 of *))'",
                    "where" => "'selector(:where(*))'",
                    _ => "'selector(:has(*))'",
                });
                self.rules.insert(rule);
            }
        }
    }

    fn value(&mut self, n: &CssSyntaxNode) {
        match &n.kind {
            Kind::Dimension { value, unit } if value.is_finite() => {
                let unit = unit.to_ascii_lowercase();
                if !matches!(
                    unit.as_str(),
                    "dvh"
                        | "dvw"
                        | "svh"
                        | "svw"
                        | "lvh"
                        | "lvw"
                        | "dvi"
                        | "dvb"
                        | "dvmin"
                        | "dvmax"
                        | "svi"
                        | "svb"
                        | "svmin"
                        | "svmax"
                        | "lvi"
                        | "lvb"
                        | "lvmin"
                        | "lvmax"
                ) {
                    return;
                }
                self.units.insert(format!("\"{unit}\""));
                // A native browser uses the original unit via var()'s fallback.
                self.edits.push((
                    n.span.lo as usize,
                    n.span.hi as usize,
                    format!("calc({value} * var(--wake-{unit}, 1{unit}))"),
                ));
            }
            Kind::Function(name) if name.eq_ignore_ascii_case("url") => {}
            _ => {
                for child in &n.children {
                    self.value(child);
                }
            }
        }
    }
}
