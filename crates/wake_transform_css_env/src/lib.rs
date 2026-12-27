//! Browser-targeted lowering for complete stylesheets, after URL and class rewriting.
mod layers;
mod legacy;
use aho_corasick::AhoCorasick;
use lightningcss::{
    stylesheet::{MinifyOptions, PrinterOptions, StyleSheet},
    targets::{Browsers, Features, Targets},
};
use std::sync::LazyLock;
use wake_browserslist::BrowserVersion;
pub use wake_browserslist::{BrowserTarget, TargetEnv};

#[derive(Clone, Copy, Debug, Default)]
pub struct CssEnv {
    browsers: Browsers,
}

fn version(raw: &str) -> u32 {
    let (major, minor, patch) = BrowserVersion::parse(raw)
        .map(BrowserVersion::components)
        .unwrap_or_default();
    major.min(255) << 16 | minor.min(255) << 8 | patch.min(255)
}

fn include(slot: &mut Option<u32>, value: u32) {
    *slot = Some(slot.map_or(value, |old| old.min(value)));
}

impl CssEnv {
    /// Keep the oldest version across aliases. Never compare version numbers across engines.
    pub fn new(env: &TargetEnv) -> Self {
        let mut b = Browsers::default();
        for target in env.targets() {
            let v = version(&target.version);
            match target.name.as_str() {
                "chrome" | "and_chr" | "chrome-android" | "android" => {
                    include(&mut b.chrome, v.max(69 << 16))
                }
                "edge" if v >= 79 << 16 => include(&mut b.edge, v),
                "firefox" | "and_ff" | "firefox-android" => {
                    include(&mut b.firefox, v.max(62 << 16))
                }
                "safari" => include(&mut b.safari, v.max(12 << 16)),
                "ios" => include(&mut b.ios_saf, v.max(12 << 16)),
                "opera" => include(&mut b.opera, v.max(56 << 16)),
                "samsung" => include(&mut b.samsung, v.max(10 << 16)),
                "node" | "deno" | "bun" | "hermes" => continue,
                _ => include(&mut b.chrome, 69 << 16),
            }
        }
        Self { browsers: b }
    }

    /// Keep ownership of the input on the common no-op path. A parse or print error must
    /// never turn a stylesheet into a partially recovered subset of its rules.
    pub fn transform(&self, css: String) -> String {
        if self.browsers == Browsers::default() || !self.candidate(&css) {
            return css;
        }
        let prepared = legacy::prepare(&css, self.browsers);
        let Some(mut result) = self.lower(prepared.as_deref().unwrap_or(&css)) else {
            return css;
        };
        // Without a declared color scheme both var() fallbacks would be active.
        // Use lower specificity than :root so schemes in other modules still win.
        if result.contains("var(--lightningcss-dark,") {
            result.insert_str(0, "html{--lightningcss-dark: ;}\n");
        }
        result
    }

    fn lower(&self, css: &str) -> Option<String> {
        let targets = Targets {
            browsers: Some(self.browsers),
            // Already available at the Chrome 69 floor.
            exclude: Features::HexAlphaColors
                | Features::SpaceSeparatedColorNotation
                | Features::FontFamilySystemUi,
            ..Default::default()
        };
        let mut sheet = StyleSheet::parse(css, Default::default()).ok()?;
        sheet
            .minify(MinifyOptions {
                targets,
                ..Default::default()
            })
            .ok()?;
        Some(
            sheet
                .to_css(PrinterOptions {
                    targets,
                    ..Default::default()
                })
                .ok()?
                .code,
        )
    }

    fn candidate(&self, css: &str) -> bool {
        let b = self.browsers;
        // These group cutoffs only skip work. Use the last supported version in a
        // group (including iOS), leaving the exact per-feature decision to Lightning CSS.
        let before = |chrome: u32, firefox: u32, safari: u32| {
            b.opera.is_some()
                || b.samsung.is_some()
                || b.chrome.into_iter().chain(b.edge).any(|v| v < chrome << 16)
                || b.firefox.is_some_and(|v| v < firefox << 16)
                || b.safari.into_iter().chain(b.ios_saf).any(|v| v < safari)
        };
        let nesting = before(120, 117, (17 << 16) | (2 << 8));
        let logical = before(87, 66, (14 << 16) | (5 << 8));
        let colors = before(111, 113, (15 << 16) | (4 << 8));
        let selection =
            b.safari.is_some() || b.ios_saf.is_some() || b.firefox.is_some_and(|v| v < 69 << 16);
        let ranges = before(104, 63, (16 << 16) | (4 << 8));
        let selectors = before(88, 84, 14 << 16);
        let gradients = before(71, 64, (12 << 16) | (2 << 8));
        let mut open = false;
        for hit in HINTS.find_iter(css) {
            match PATTERNS[hit.pattern().as_usize()] {
                "{" if !open => open = true,
                "}" => open = false,
                "{" | "&" if !nesting => {}
                "@media" if !ranges => {}
                "translate" | "rotate" | "scale"
                    if !before(104, 72, 0xe0100)
                        || !css[hit.end()..].trim_start().starts_with([':', '/']) => {}
                "scrollbar-gutter" if !before(94, 97, u32::MAX) => {}
                "content-visibility" if !before(85, 125, 0x120000) => {}
                "overflow" if !before(90, 81, 0x100000) => {}
                "@layer" if !before(99, 97, 0xf0400) => {}
                ":is(" | ":not(" if !selectors => {}
                "gradient(" if !gradients => {}
                "inset" if !logical => {}
                "user-select" if !selection => {}
                "lab(" | "lch(" | "color(" if !colors => {}
                _ => return true,
            }
        }
        false
    }
}

// Negative filter only. An escaped identifier, nested rule or possible compatibility
// feature routes the entire stylesheet to the parser. Never rewrite tokens here.
const PATTERNS: &[&str] = &[
    "{",
    "}",
    "&",
    "\\",
    "inset",
    "user-select",
    ":is(",
    ":not(",
    ":dir(",
    ":lang(",
    "@media",
    "clamp(",
    "min(",
    "max(",
    "round(",
    "hypot(",
    "abs(",
    "rem(",
    "mod(",
    "calc(",
    "overflow",
    "content-visibility",
    "scrollbar-gutter",
    "translate",
    "rotate",
    "scale",
    "@layer",
    "inline flex",
    "block flex",
    "inline grid",
    ":where(",
    "gradient(",
    "lab(",
    "lch(",
    "color(",
    "color-mix(",
    "light-dark(",
    "color-scheme",
    "hwb(",
    "-inline",
    "-block",
    "inline-size",
    "block-size",
    "border-start-",
    "border-end-",
    "appearance",
    "backdrop-filter",
    "mask",
    "image-set(",
    "text-decoration",
    "text-size-adjust",
    "background-clip",
    "hyphens",
    "print-color-adjust",
    "box-decoration-break",
    "cross-fade(",
    "fit-content",
    "stretch",
    "writing-mode",
];
static HINTS: LazyLock<AhoCorasick> = LazyLock::new(|| {
    AhoCorasick::builder()
        .ascii_case_insensitive(true)
        .build(PATTERNS)
        .expect("static CSS candidate patterns")
});
