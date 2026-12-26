//! Target planning. Only configuration consumers enable the query engine.
mod features;
#[rustfmt::skip]
mod generated;
mod polyfill;
mod preset;
#[cfg(feature = "query")]
mod query;
mod targets;

pub use features::{EcmaFeature, FeatureSet};
pub use polyfill::PolyfillSet;
#[cfg(feature = "query")]
pub use query::resolve_queries;
pub use targets::TargetEnv as Targets;
pub use targets::{
    BrowserTarget, BrowserVersion, COMPAT_DATA_VERSION, MODERN_BROWSER_BASELINE, TargetEnv,
};

/// Browserslist spelling for the same baseline used by TargetEnv.
pub const DEFAULT_BROWSER_TARGETS: [(&str, &str); 5] = {
    let mut list = MODERN_BROWSER_BASELINE;
    list[4].0 = "ios_saf";
    list
};

impl BrowserTarget {
    fn engine_version(&self, syntax: bool) -> Option<(usize, u64)> {
        let name = match self.name.as_str() {
            "and_chr" | "chrome-android" if syntax => "chrome",
            "and_ff" | "firefox-android" if syntax => "firefox",
            "and_chr" => "chrome-android",
            "and_ff" => "firefox-android",
            "ie_mob" => "ie",
            "op_mob" if syntax => "opera_mobile",
            "op_mob" | "opera_mobile" if !syntax => "opera-android",
            "react" | "reactnative" if !syntax => "react-native",
            "ya_android" if !syntax => "yandex-android",
            "oculus" if !syntax => "quest",
            name => name,
        };
        let index = generated::ENGINES.binary_search(&name).ok()?;
        Some((index, BrowserVersion::parse(&self.version)?.packed()))
    }
}
