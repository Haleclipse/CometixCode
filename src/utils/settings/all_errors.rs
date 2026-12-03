//! Maps to: CC `utils/settings/allErrors.ts`.
//!
//! CC keeps this in a leaf module to break a settings ↔ `services/mcp/config`
//! import cycle; Rust has no such cycle, and the file keeps CC's name.

use crate::services::mcp::config::get_mcp_configs_by_scope;
use crate::services::mcp::types::ConfigScope;

use super::{SettingsWithErrors, ValidationError, get_settings_with_errors};

/// Maps to: CC `allErrors.ts:23-32` `getSettingsWithAllErrors`: the settings
/// errors plus the MCP config errors of the user, project and local scopes
/// (the dynamic scope has none: it throws and is set at CLI startup).
pub fn get_settings_with_all_errors() -> SettingsWithErrors {
    let mut result = get_settings_with_errors();
    // The MCP errors carry a severity CC's `ValidationError` does not; both
    // fatal and warning entries are part of the array there.
    result.errors.extend(
        [ConfigScope::User, ConfigScope::Project, ConfigScope::Local]
            .into_iter()
            .flat_map(|scope| get_mcp_configs_by_scope(scope).errors)
            .map(|error| ValidationError {
                file: error.file,
                path: error.path,
                message: error.message,
                expected: None,
                invalid_value: None,
                doc_link: None,
                suggestion: error.suggestion,
            }),
    );
    result
}
