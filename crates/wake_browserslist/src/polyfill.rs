use crate::{
    BrowserTarget,
    generated::{MODULES, POLYFILLS},
};

/// Dense indices are local to the pinned snapshot. Persist module names or
/// include the target fingerprint when caching this set.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct PolyfillSet([u64; MODULES.len().div_ceil(64)]);
impl PolyfillSet {
    pub const fn modules() -> &'static [&'static str] {
        MODULES
    }
    pub fn fingerprint(&self) -> u64 {
        self.0
            .iter()
            .fold(0u64, |h, word| (h ^ word).wrapping_mul(0x100000001b3))
    }
    pub fn is_empty(&self) -> bool {
        self.0.iter().all(|word| *word == 0)
    }

    pub(crate) fn missing(targets: &[BrowserTarget]) -> Self {
        let mut set = Self::default();
        for target in targets {
            let engine = target.engine_version(false);
            for (index, row) in POLYFILLS.iter().enumerate() {
                if !engine.is_some_and(|(i, version)| version >= row[i]) {
                    set.insert(index);
                }
            }
        }
        set
    }
    fn insert(&mut self, index: usize) {
        self.0[index / 64] |= 1 << (index % 64);
    }
    fn has(&self, index: usize) -> bool {
        self.0[index / 64] & (1 << (index % 64)) != 0
    }
    pub fn contains(&self, module: &str) -> bool {
        MODULES.binary_search(&module).is_ok_and(|i| self.has(i))
    }
    pub fn from_modules(names: impl IntoIterator<Item = impl AsRef<str>>) -> Result<Self, String> {
        let mut set = Self::default();
        for name in names {
            let module = name.as_ref();
            let index = MODULES
                .binary_search(&module)
                .map_err(|_| format!("未知 Polyfill 模块 `{module}`"))?;
            set.insert(index);
        }
        Ok(set)
    }
    pub fn iter(&self) -> impl Iterator<Item = &'static str> + '_ {
        MODULES
            .iter()
            .enumerate()
            .filter_map(|(i, &name)| self.has(i).then_some(name))
    }
}
impl std::ops::BitAnd for PolyfillSet {
    type Output = Self;
    fn bitand(mut self, rhs: Self) -> Self {
        for (left, right) in self.0.iter_mut().zip(rhs.0) {
            *left &= right
        }
        self
    }
}
