//! Maps to: CC `components/permissions/FilePermissionDialog/ideDiffConfig.ts`.
//!
//! What the Edit and Write permission requests give their dialog for showing
//! the change in the editor (`hooks/use_diff_in_ide.rs`), and taking it back as
//! it was left there.

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct FileEdit {
    pub old_string: String,
    pub new_string: String,
    pub replace_all: Option<bool>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum IDEDiffEditMode {
    Single,
    Multiple,
}

impl IDEDiffEditMode {
    pub fn official_value(self) -> &'static str {
        match self {
            Self::Single => "single",
            Self::Multiple => "multiple",
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct IDEDiffConfig {
    pub file_path: String,
    pub edits: Vec<FileEdit>,
    pub edit_mode: Option<IDEDiffEditMode>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct IDEDiffChangeInput {
    pub file_path: String,
    pub edits: Vec<FileEdit>,
}

/// Maps to: CC `ideDiffConfig.ts#IDEDiffSupport<TInput>`, over the tool's input
/// as JSON.
#[derive(Clone, Copy)]
pub struct IDEDiffSupport {
    pub get_config: fn(&serde_json::Value) -> IDEDiffConfig,
    pub apply_changes: fn(&serde_json::Value, &[FileEdit]) -> serde_json::Value,
}

/// Maps to: CC `ideDiffConfig.ts#createSingleEditDiffConfig`.
pub fn create_single_edit_diff_config(
    file_path: impl Into<String>,
    old_string: impl Into<String>,
    new_string: impl Into<String>,
    replace_all: Option<bool>,
) -> IDEDiffConfig {
    IDEDiffConfig {
        file_path: file_path.into(),
        edits: vec![FileEdit {
            old_string: old_string.into(),
            new_string: new_string.into(),
            replace_all,
        }],
        edit_mode: Some(IDEDiffEditMode::Single),
    }
}
