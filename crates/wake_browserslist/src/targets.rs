use crate::{EcmaFeature, FeatureSet};
use std::cmp::Ordering;
/// 兼容矩阵版本。任何最低版本或判定规则变化都必须递增。
pub const COMPAT_DATA_VERSION: u32 = 9;

/// Wake 零配置和直接 API 使用的现代浏览器基线。
///
/// 边缘层仍可传入更旧或更广的 Browserslist 结果；这组最低版本只定义默认行为。
pub const MODERN_BROWSER_BASELINE: [(&str, &str); 5] = [
    ("chrome", "120"),
    ("edge", "120"),
    ("firefox", "121"),
    ("safari", "17.2"),
    ("ios", "17.2"),
];

/// 一个规范化 Browserslist 结果。
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct BrowserTarget {
    pub name: String,
    pub version: String,
}

impl BrowserTarget {
    pub fn new(name: impl Into<String>, version: impl Into<String>) -> Self {
        let name = name.into().trim().to_ascii_lowercase();
        Self {
            name: match name.as_str() {
                "ios" | "ios_saf" | "ios-saf" | "ios safari" | "ios_safari" => "ios".to_string(),
                _ => name,
            },
            version: version.into().trim().to_ascii_lowercase(),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct BrowserVersion {
    major: u32,
    minor: u32,
    patch: u32,
}

impl BrowserVersion {
    /// Numeric components of the normalized lower endpoint, for target-specific encodings.
    pub const fn components(self) -> (u32, u32, u32) {
        (self.major, self.minor, self.patch)
    }

    // 32 bits for date-based Hermes releases, 16 each for minor and patch.
    pub(crate) fn packed(self) -> u64 {
        (u64::from(self.major) << 32) | (u64::from(self.minor) << 16) | u64::from(self.patch)
    }

    const fn new(major: u32, minor: u32, patch: u32) -> Self {
        Self {
            major,
            minor,
            patch,
        }
    }

    /// Parse the conservative lower endpoint returned by Browserslist.
    ///
    /// Browserslist can return ranges such as `15.2-15.3`; feature support must be valid for the
    /// oldest version in that range. Moving labels such as Safari Technology Preview remain
    /// unknown and therefore take the conservative compatibility path.
    pub fn parse(raw: &str) -> Option<Self> {
        let raw = raw.trim();
        let lower = raw.split('-').next()?;
        let mut components = lower.split('.');
        let major = components.next()?.parse().ok()?;
        let minor = components
            .next()
            .map(str::parse)
            .transpose()
            .ok()?
            .unwrap_or(0);
        let patch = components
            .next()
            .map(str::parse)
            .transpose()
            .ok()?
            .unwrap_or(0);
        if components.next().is_some() || minor > 65535 || patch > 65535 || major == u32::MAX {
            return None;
        }
        Some(Self::new(major, minor, patch))
    }
}

/// 编译核心使用的稳定目标环境。
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct TargetEnv {
    targets: Vec<BrowserTarget>,
    required: FeatureSet,
    usage_polyfills: bool,
}

impl Default for TargetEnv {
    fn default() -> Self {
        Self::baseline()
    }
}

impl TargetEnv {
    /// 构建目标，规范化浏览器别名，并将同一浏览器的单调 `>=` 结果折叠到最低版本。
    pub fn new(targets: Vec<BrowserTarget>) -> Self {
        let mut targets = targets
            .into_iter()
            .map(|target| BrowserTarget::new(target.name, target.version))
            .collect::<Vec<_>>();
        targets.sort_by(compare_browser_targets);
        targets.dedup();

        let mut normalized: Vec<BrowserTarget> = Vec::with_capacity(targets.len());
        for target in targets {
            let parsed = BrowserVersion::parse(&target.version);
            let already_has_numeric_floor = parsed.is_some()
                && normalized.last().is_some_and(|previous| {
                    previous.name == target.name
                        && BrowserVersion::parse(&previous.version).is_some()
                });
            if !already_has_numeric_floor {
                normalized.push(target);
            }
        }

        let required = crate::preset::required_features(&normalized);
        Self {
            targets: normalized,
            usage_polyfills: false,
            required,
        }
    }

    pub const fn required_syntax(&self) -> FeatureSet {
        self.required
    }

    /// Compute only for consumers doing runtime API analysis.
    pub fn required_polyfills(&self) -> crate::PolyfillSet {
        crate::PolyfillSet::missing(&self.targets)
    }

    /// Wake 的零配置 Web 基线。
    pub fn baseline() -> Self {
        Self::new(
            MODERN_BROWSER_BASELINE
                .into_iter()
                .map(|(name, version)| BrowserTarget::new(name, version))
                .collect(),
        )
    }

    /// 显式 ESNext 模式：无运行时目标，不因兼容性自动启用 lowering。
    pub fn modern() -> Self {
        Self::new(Vec::new())
    }

    /// [`Self::modern`] 的语义更明确别名。
    pub fn esnext() -> Self {
        Self::modern()
    }

    /// Resolve the runtime API mask once, when the target is configured.
    pub fn with_polyfills(mut self, usage: bool) -> Self {
        self.usage_polyfills = usage;
        self.required.1 = if usage {
            self.required_polyfills()
        } else {
            crate::PolyfillSet::default()
        };
        self
    }
    /// CSS usage is independent of the number of missing ECMAScript APIs.
    pub const fn usage_polyfills(&self) -> bool {
        self.usage_polyfills
    }

    pub fn targets(&self) -> &[BrowserTarget] {
        &self.targets
    }

    pub const fn required_features(&self) -> FeatureSet {
        self.required
    }

    /// 应用类似 preset-env 的 include/exclude。include 强制启用，exclude 最后生效。
    pub fn apply_overrides(
        &mut self,
        include: impl IntoIterator<Item = impl AsRef<str>>,
        exclude: impl IntoIterator<Item = impl AsRef<str>>,
    ) -> Result<(), String> {
        let mut required = self.required;
        for name in include {
            let raw = name.as_ref();
            let feature = EcmaFeature::from_babel_plugin(raw)
                .ok_or_else(|| format!("未知 transform include `{raw}`"))?;
            required.insert(feature);
        }
        for name in exclude {
            let raw = name.as_ref();
            let feature = EcmaFeature::from_babel_plugin(raw)
                .ok_or_else(|| format!("未知 transform exclude `{raw}`"))?;
            required.remove(feature);
        }
        self.required = required;
        Ok(())
    }

    /// 确定性的 FNV-1a 指纹，供任务键组合；不使用进程随机种子的 `Hash`。
    pub fn fingerprint(&self) -> u64 {
        let mut hash = 0xcbf29ce484222325u64;
        for byte in COMPAT_DATA_VERSION
            .to_le_bytes()
            .into_iter()
            .chain(crate::generated::DATA_HASH.to_le_bytes())
            .chain((self.required.bits() ^ self.required.polyfills().fingerprint()).to_le_bytes())
            .chain(self.usage_polyfills.then_some(1))
            .chain(self.targets.iter().flat_map(|t| {
                t.name
                    .bytes()
                    .chain([0])
                    .chain(t.version.bytes())
                    .chain([0xff])
            }))
        {
            hash ^= u64::from(byte);
            hash = hash.wrapping_mul(0x100000001b3);
        }
        hash
    }
}

fn compare_browser_targets(left: &BrowserTarget, right: &BrowserTarget) -> Ordering {
    left.name.cmp(&right.name).then_with(|| {
        match (
            BrowserVersion::parse(&left.version),
            BrowserVersion::parse(&right.version),
        ) {
            (Some(left_version), Some(right_version)) => left_version
                .cmp(&right_version)
                .then_with(|| left.version.cmp(&right.version)),
            (Some(_), None) => Ordering::Less,
            (None, Some(_)) => Ordering::Greater,
            (None, None) => left.version.cmp(&right.version),
        }
    })
}
