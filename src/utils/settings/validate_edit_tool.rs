//! Settings-file validation used by Edit.
//!
//! Maps to: CC `utils/settings/validateEditTool.ts` — a thin gate over
//! `validateSettingsFileContent`: only Claude settings paths are checked, an
//! already-invalid file never blocks the edit (repairs stay possible), and a
//! valid→invalid transition returns the full error + schema message.

use std::path::Path;

use super::validation::{SettingsFileValidation, validate_settings_file_content};

/// Maps to: CC `validateInputForSettingsFileEdit(filePath, originalContent,
/// getUpdatedContent)`. Returns the blocking message when the edit would turn
/// a valid settings file invalid; `None` allows the edit. The updated content
/// is computed only for a settings path whose current content is valid, as in
/// CC; the Rust seam also passes the cwd for the path guard.
pub fn validate_input_for_settings_file_edit(
    file_path: &Path,
    original_content: &str,
    get_updated_content: impl FnOnce() -> String,
    cwd: &Path,
) -> Option<String> {
    // Only validate Claude settings files.
    if !crate::utils::permissions::filesystem::is_claude_settings_path(
        &file_path.display().to_string(),
        cwd,
    ) {
        return None;
    }

    // If the before version is invalid, allow the edit (don't block repairs).
    if matches!(
        validate_settings_file_content(original_content),
        SettingsFileValidation::Invalid { .. }
    ) {
        return None;
    }

    // If the before version is valid, ensure the after version is also valid.
    match validate_settings_file_content(&get_updated_content()) {
        SettingsFileValidation::Valid => None,
        SettingsFileValidation::Invalid { error, full_schema } => Some(format!(
            "Claude Code settings.json validation failed after edit:\n{error}\n\nFull schema:\n{full_schema}\nIMPORTANT: Do not update the env unless explicitly instructed to do so."
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn settings_path() -> std::path::PathBuf {
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join(".claude/settings.json")
    }

    fn cwd() -> std::path::PathBuf {
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).to_path_buf()
    }

    #[test]
    fn strict_settings_schema_rejects_unknown_top_level_fields() {
        let message = validate_input_for_settings_file_edit(
            &settings_path(),
            r#"{"model": "opus"}"#,
            || r#"{"model": "opus", "definitelyNotAClaudeSetting": true}"#.to_string(),
            &cwd(),
        )
        .expect("unknown key must block under .strict()");
        assert!(message.contains("Unrecognized field: definitelyNotAClaudeSetting"));
    }

    #[test]
    fn zod_catch_fields_accept_invalid_or_future_values() {
        // .catch(undefined) fields degrade instead of failing the edit.
        assert!(validate_input_for_settings_file_edit(
            &settings_path(),
            r#"{"model": "opus"}"#,
            || r#"{"model": "opus", "effortLevel": "ultra", "strictPluginOnlyCustomization": "skills"}"#
                .to_string(),
            &cwd(),
        )
        .is_none());
    }
}
