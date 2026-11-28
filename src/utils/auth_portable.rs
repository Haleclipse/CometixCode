//! Maps to: CC `utils/authPortable.ts`.

/// Maps to: CC `utils/authPortable.ts:4-15`
/// `maybeRemoveApiKeyFromMacOSKeychainThrows`: on macOS, the legacy API-key
/// keychain item is deleted through the shell, a nonzero exit (or a process
/// that does not start) failing with "Failed to delete keychain entry";
/// elsewhere nothing is done.
pub async fn maybe_remove_api_key_from_macos_keychain_throws() -> anyhow::Result<()> {
    delete_with(crate::constants::oauth::USE_CLAUDE_CODE_CREDENTIAL_STORES).await
}

/// [`maybe_remove_api_key_from_macos_keychain_throws`] under the build's
/// credential-store switch, an argument so both values can be tested.
async fn delete_with(use_claude_code_stores: bool) -> anyhow::Result<()> {
    if !cfg!(target_os = "macos") {
        return Ok(());
    }
    let storage_service_name =
        crate::utils::secure_storage::mac_os_keychain_helpers::get_mac_os_keychain_storage_service_name("")?;
    // CC runs this with execa's `shell: true`, `$USER` expanded by the shell.
    let command =
        format!("security delete-generic-password -a $USER -s \"{storage_service_name}\"");
    // Deviation (user-authorized): Claude Code's keychain is read-only.
    crate::constants::oauth::refuse_write_to_claude_code_credential_stores(use_claude_code_stores)?;
    // Deviation (L2, user-authorized OAuth safety gate): closed immediately
    // before the `security` process outlet.
    if !crate::constants::oauth::oauth_credential_side_effects_enabled() {
        return Err(crate::constants::oauth::OAuthCredentialSideEffectsUnavailable.into());
    }

    #[cfg(all(target_os = "macos", not(test)))]
    let deleted = {
        let mut shell = tokio::process::Command::new("/bin/sh");
        // CC execa inherits process.env; the carrier is its counterpart.
        crate::utils::subprocess_env::apply_process_env(&mut shell);
        shell
            .args(["-c", &command])
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status()
            .await
            .is_ok_and(|status| status.success())
    };
    #[cfg(any(not(target_os = "macos"), test))]
    let deleted = {
        let _ = command;
        false
    };

    if !deleted {
        anyhow::bail!("Failed to delete keychain entry");
    }
    Ok(())
}

/// Maps to: CC `utils/authPortable.ts:17-19` `normalizeApiKeyForConfig`.
/// Known difference: the last twenty characters, where CC's `slice(-20)`
/// takes twenty UTF-16 code units; they differ only past the BMP, which a
/// key saved here (checked by `isValidApiKey`) never is, though an
/// `ANTHROPIC_API_KEY` from the environment is not checked. A Rust string
/// cannot hold the lone surrogate CC's slice can leave.
pub fn normalize_api_key_for_config(api_key: &str) -> String {
    api_key
        .chars()
        .rev()
        .take(20)
        .collect::<Vec<_>>()
        .into_iter()
        .rev()
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn block_on<T>(future: impl std::future::Future<Output = T>) -> T {
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap()
            .block_on(future)
    }

    /// Reading Claude Code's keychain, the delete is refused with the
    /// read-only error; on the build's own, the closed OAuth gate refuses it.
    /// Both come before the `security` process.
    #[cfg(target_os = "macos")]
    #[test]
    fn the_keychain_delete_is_refused_before_the_process() {
        crate::constants::oauth::set_oauth_credential_side_effects_for_test(false);
        use crate::constants::oauth::{
            ClaudeCodeCredentialStoresReadOnly, OAuthCredentialSideEffectsUnavailable,
        };
        let _lock = crate::utils::test_env::TEST_ENV_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let read_only = block_on(delete_with(true)).unwrap_err();
        assert!(read_only.is::<ClaudeCodeCredentialStoresReadOnly>());
        let gated = block_on(maybe_remove_api_key_from_macos_keychain_throws()).unwrap_err();
        assert!(gated.is::<OAuthCredentialSideEffectsUnavailable>());
    }

    #[test]
    fn normalize_api_key_for_config_keeps_the_last_twenty_characters() {
        assert_eq!(
            normalize_api_key_for_config("sk-ant-abcdefghijklmnopqrstuvwxyz"),
            "ghijklmnopqrstuvwxyz"
        );
        assert_eq!(normalize_api_key_for_config("short"), "short");
    }
}
