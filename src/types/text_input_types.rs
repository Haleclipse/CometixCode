//! Maps to: CC `types/textInputTypes.ts`, as far as it is ported: `VimMode`.

/// Maps to: CC `VimMode` (`:222`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum VimMode {
    #[default]
    Insert,
    Normal,
}

impl VimMode {
    /// CC's string values.
    pub fn as_official_str(self) -> &'static str {
        match self {
            Self::Insert => "INSERT",
            Self::Normal => "NORMAL",
        }
    }
}
