//! Maps to: CC `services/SessionMemory/sessionMemoryUtils.ts`. Only
//! `getSessionMemoryContent` (`:107-126`), which `/skillify` reads, is ported;
//! the extraction state and configuration around it are not.

use crate::utils::fs_operations::BufferEncoding;

/// Maps to: CC `getSessionMemoryContent` (`:107-126`): the session's memory
/// summary (`getSessionMemoryPath()`), or `None` when it cannot be reached
/// (`isFsInaccessible`); any other read error is returned. CC awaits the
/// filesystem implementation's `readFile`; this reads with its synchronous
/// twin, as the prompt callers that need it are synchronous here.
pub fn get_session_memory_content() -> anyhow::Result<Option<String>> {
    let fs = crate::utils::fs_operations::get_fs_implementation();
    let memory_path = crate::utils::permissions::filesystem::get_session_memory_path();

    match fs.read_file_sync(&memory_path, BufferEncoding::Utf8) {
        Ok(content) => {
            crate::services::analytics::log_event(
                "tengu_session_memory_loaded",
                serde_json::json!({ "content_length": content.code_units().len() }),
            );
            Ok(Some(content.to_string_lossy()))
        }
        Err(error) if crate::utils::errors::is_fs_inaccessible(&error) => Ok(None),
        Err(error) => Err(error.into()),
    }
}
