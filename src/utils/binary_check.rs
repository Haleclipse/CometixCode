//! Maps to: CC `utils/binaryCheck.ts`: whether a command is on `PATH`,
//! remembered for the session. `clearBinaryCache` has no caller in CC and is
//! not ported.

use std::collections::HashMap;
use std::sync::{LazyLock, Mutex, PoisonError};

/// Maps to: CC `binaryCheck.ts:5` `binaryCache`.
static BINARY_CACHE: LazyLock<Mutex<HashMap<String, bool>>> = LazyLock::new(Default::default);

/// Maps to: CC `binaryCheck.ts:14-46` `isBinaryInstalled(command)`.
pub async fn is_binary_installed(command: &str) -> bool {
    use crate::utils::debug::log_for_debugging;
    use crate::utils::string_utils::JsTrim as _;
    let trimmed = command.js_trim();
    if trimmed.is_empty() {
        log_for_debugging("[binaryCheck] Empty command provided, returning false");
        return false;
    }
    let cached = BINARY_CACHE
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .get(trimmed)
        .copied();
    if let Some(cached) = cached {
        log_for_debugging(&format!(
            "[binaryCheck] Cache hit for '{trimmed}': {cached}"
        ));
        return cached;
    }
    let exists = crate::utils::which::which(trimmed).await.is_some();
    BINARY_CACHE
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .insert(trimmed.to_string(), exists);
    log_for_debugging(&format!(
        "[binaryCheck] Binary '{trimmed}' {}",
        if exists { "found" } else { "not found" }
    ));
    exists
}
