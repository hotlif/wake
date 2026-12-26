//! Helper bodies emitted into the output program. No host JavaScript execution.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum RuntimeHelper {
    Disposal,
    RegexGroups,
    Class,
    Slot,
    SuperGet,
}

impl RuntimeHelper {
    pub fn source(self) -> &'static str {
        match self {
            Self::Class => crate::es2022::classes::CLASS,
            Self::Slot => crate::es2022::classes::SLOT,
            Self::SuperGet => crate::es2022::classes::SUPER_GET,
            Self::Disposal => crate::es2026::DISPOSAL_FACTORY,
            Self::RegexGroups => crate::groups::GROUPS_HELPER,
        }
    }
}
