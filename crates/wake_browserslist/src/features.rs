use std::fmt;
/// 由目标浏览器决定的独立语法转换。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[repr(u8)]
pub enum EcmaFeature {
    OptionalChaining = 0,
    NullishCoalescing = 1,
    LogicalAssignment = 2,
    ClassFields = 3,
    PrivateFields = 4,
    ClassStaticBlock = 5,
    NumericSeparator = 6,
    UnicodeSetsRegex = 7,
    RegexpModifiers = 8,
    ExplicitResourceManagement = 9,
    ExportNamespaceFrom = 10,
    DuplicateNamedGroupsRegex = 11,
    PrivateIn = 12,
}

impl EcmaFeature {
    pub const ALL: [Self; 13] = [
        Self::OptionalChaining,
        Self::NullishCoalescing,
        Self::LogicalAssignment,
        Self::ClassFields,
        Self::PrivateFields,
        Self::ClassStaticBlock,
        Self::NumericSeparator,
        Self::UnicodeSetsRegex,
        Self::RegexpModifiers,
        Self::ExplicitResourceManagement,
        Self::ExportNamespaceFrom,
        Self::DuplicateNamedGroupsRegex,
        Self::PrivateIn,
    ];

    pub const fn babel_plugin(self) -> &'static str {
        match self {
            Self::OptionalChaining => "transform-optional-chaining",
            Self::NullishCoalescing => "transform-nullish-coalescing-operator",
            Self::LogicalAssignment => "transform-logical-assignment-operators",
            Self::ClassFields => "transform-class-properties",
            Self::PrivateFields => "transform-private-methods",
            Self::ClassStaticBlock => "transform-class-static-block",
            Self::NumericSeparator => "transform-numeric-separator",
            Self::UnicodeSetsRegex => "transform-unicode-sets-regex",
            Self::RegexpModifiers => "transform-regexp-modifiers",
            Self::ExplicitResourceManagement => "transform-explicit-resource-management",
            Self::ExportNamespaceFrom => "transform-export-namespace-from",
            Self::DuplicateNamedGroupsRegex => "transform-duplicate-named-capturing-groups-regex",
            Self::PrivateIn => "transform-private-property-in-object",
        }
    }

    pub fn from_babel_plugin(name: &str) -> Option<Self> {
        let name = name
            .strip_prefix("@babel/plugin-")
            .or_else(|| name.strip_prefix("plugin-"))
            .unwrap_or(name);
        Self::ALL
            .into_iter()
            .find(|feature| feature.babel_plugin() == name)
    }
}

/// 紧凑、可复制的 pass 开关集合。
#[derive(Clone, Copy, Default, PartialEq, Eq, Hash)]
pub struct FeatureSet(u64, pub(crate) crate::PolyfillSet);

impl FeatureSet {
    /// Literal, module and resource transforms are dispatched only at their own
    /// syntax sites. They don't need parameter, reference or scope temporaries.
    pub const fn needs_scope_lowering(mut self) -> bool {
        self.remove(EcmaFeature::NumericSeparator);
        self.remove(EcmaFeature::UnicodeSetsRegex);
        self.remove(EcmaFeature::RegexpModifiers);
        self.remove(EcmaFeature::ExplicitResourceManagement);
        self.remove(EcmaFeature::ExportNamespaceFrom);
        self.remove(EcmaFeature::DuplicateNamedGroupsRegex);
        !self.is_empty()
    }

    pub const fn is_empty(self) -> bool {
        self.0 == 0
    }

    pub const fn insert(&mut self, feature: EcmaFeature) {
        self.0 |= 1 << feature as u8;
    }

    pub const fn contains(self, feature: EcmaFeature) -> bool {
        self.0 & (1 << feature as u8) != 0
    }

    pub const fn remove(&mut self, feature: EcmaFeature) {
        self.0 &= !(1 << feature as u8);
    }

    /// Runtime requirements are independent of syntax pass selection.
    pub fn polyfills(&self) -> &crate::PolyfillSet {
        &self.1
    }
    pub const fn bits(self) -> u64 {
        self.0
    }

    pub fn iter(self) -> impl Iterator<Item = EcmaFeature> {
        EcmaFeature::ALL
            .into_iter()
            .filter(move |feature| self.contains(*feature))
    }
}

impl fmt::Debug for FeatureSet {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_set().entries(self.iter()).finish()
    }
}
