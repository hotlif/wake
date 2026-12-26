//! Resolved language switches. No file discovery or configuration parsing here.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum JsxMode {
    #[default]
    Automatic,
    Classic,
    Preserve,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Hash)]
pub struct ScriptOptions {
    pub no_check: bool,
    pub erasable_syntax_only: bool,
    pub strict_null_checks: bool,
    pub no_implicit_any: bool,
    pub jsx: JsxMode,
    pub factory: Option<String>,
    pub fragment: Option<String>,
    pub development: Option<bool>,
}

impl ScriptOptions {
    pub fn cache_key(&self) -> u64 {
        use std::hash::{Hash, Hasher};
        let mut hash = std::hash::DefaultHasher::new();
        self.hash(&mut hash);
        hash.finish()
    }
}
